//! Unified Pack v13 Content-Addressed Store (`store/`) serving BOTH native disk and static HTTP:
//! ```text
//! store/
//!   current.json          # ONLY mutable file (Cache-Control: no-cache)
//!   roots/<b3>.gd2m       # immutable manifest (Cache-Control: public, max-age=31536000, immutable)
//!   blobs/<b3>.gd2b       # immutable logical bundles (Cache-Control: public, max-age=31536000, immutable)
//! ```
use crate::{
    Abi, CLIENT_ABI, Completion, EncodedStore, Epoch, Error, Pack, Request, Result, Tier,
    pack::MAX_MANIFEST,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const MAX_CURRENT_JSON: usize = 64 << 10;

/// Parsed contents of `store/current.json` (zero `serde_json` dependency).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurrentIndex {
    pub abi: Abi,
    pub roots: BTreeMap<Tier, [u8; 32]>,
}

/// Garbage-collection summary returned by [`Cache::gc`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcStats {
    pub kept_roots: usize,
    pub removed_roots: usize,
    pub kept_blobs: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
}

impl CurrentIndex {
    /// Encode `current.json` canonically (sorted keys, stable formatting).
    #[must_use]
    pub fn to_json(&self) -> String {
        let shape_hex = blake3::Hash::from(self.abi.shape).to_hex();
        let mut out = format!(
            "{{\n  \"format\": {},\n  \"schema\": {},\n  \"shape\": \"{}\",\n  \"roots\": {{",
            self.abi.format, self.abi.schema, shape_hex
        );
        for (idx, (&tier, &root)) in self.roots.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\n    \"{}\": \"{}\"",
                tier.as_str(),
                blake3::Hash::from(root).to_hex()
            ));
        }
        if !self.roots.is_empty() {
            out.push_str("\n  ");
        }
        out.push_str("}\n}\n");
        out
    }

    /// Parse `current.json` without `serde_json`, enforcing strict ABI compatibility immediately.
    pub fn from_json(text: &str) -> Result<Self> {
        let mut p = JsonCursor::new(text);
        p.expect_byte(b'{')?;
        let mut format: Option<u16> = None;
        let mut schema: Option<u32> = None;
        let mut shape: Option<[u8; 32]> = None;
        let mut roots: Option<BTreeMap<Tier, [u8; 32]>> = None;
        loop {
            p.skip_ws();
            if p.eat_byte(b'}') {
                break;
            }
            let key = p.read_string()?;
            p.expect_byte(b':')?;
            match key.as_str() {
                "format" => {
                    let v = p.read_u64()?;
                    format =
                        Some(u16::try_from(v).map_err(|_| Error::Invalid("current.json format"))?);
                }
                "schema" => {
                    let v = p.read_u64()?;
                    schema =
                        Some(u32::try_from(v).map_err(|_| Error::Invalid("current.json schema"))?);
                }
                "shape" => {
                    let hex = p.read_string()?;
                    shape = Some(parse_hex32(&hex)?);
                }
                "roots" => {
                    p.expect_byte(b'{')?;
                    let mut map = BTreeMap::new();
                    loop {
                        p.skip_ws();
                        if p.eat_byte(b'}') {
                            break;
                        }
                        let tier_str = p.read_string()?;
                        p.expect_byte(b':')?;
                        let hash_str = p.read_string()?;
                        let tier = Tier::parse(&tier_str)?;
                        let hash = parse_hex32(&hash_str)?;
                        if map.insert(tier, hash).is_some() {
                            return Err(Error::Invalid("duplicate tier in current.json"));
                        }
                        p.skip_ws();
                        if p.eat_byte(b',') {
                            continue;
                        }
                        p.expect_byte(b'}')?;
                        break;
                    }
                    roots = Some(map);
                }
                _ => return Err(Error::Invalid("unknown field in current.json")),
            }
            p.skip_ws();
            if p.eat_byte(b',') {
                continue;
            }
            p.expect_byte(b'}')?;
            break;
        }
        p.skip_ws();
        if !p.is_eof() {
            return Err(Error::Invalid("trailing bytes in current.json"));
        }
        let abi = Abi {
            format: format.ok_or(Error::Invalid("current.json missing format"))?,
            schema: schema.ok_or(Error::Invalid("current.json missing schema"))?,
            shape: shape.ok_or(Error::Invalid("current.json missing shape"))?,
        };
        if abi != CLIENT_ABI {
            return Err(Error::Incompatible {
                found: abi,
                expected: CLIENT_ABI,
            });
        }
        Ok(Self {
            abi,
            roots: roots.ok_or(Error::Invalid("current.json missing roots"))?,
        })
    }
}

/// Host-owned Pack v13 CAS store directory (`current.json`, `roots/`, `blobs/`).
/// Zero filenames are ever derived from untrusted pack strings (strictly hex BLAKE3).
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn current_path(&self) -> PathBuf {
        self.root.join("current.json")
    }

    #[must_use]
    pub fn manifest_path(&self, root_b3: [u8; 32]) -> PathBuf {
        self.root
            .join("roots")
            .join(format!("{}.gd2m", blake3::Hash::from(root_b3).to_hex()))
    }

    #[must_use]
    pub fn blob_path(&self, bundle_b3: [u8; 32]) -> PathBuf {
        self.root
            .join("blobs")
            .join(format!("{}.gd2b", blake3::Hash::from(bundle_b3).to_hex()))
    }

    #[must_use]
    pub fn bundle_path(&self, request: Request) -> PathBuf {
        self.blob_path(request.digest())
    }

    /// Read and validate `store/current.json`.
    pub fn read_current(&self) -> Result<CurrentIndex> {
        let bytes = read(&self.current_path(), MAX_CURRENT_JSON)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Invalid("current.json UTF-8"))?;
        CurrentIndex::from_json(text)
    }

    /// Open a manifest directly by its 32-byte BLAKE3 root digest (`roots/<b3>.gd2m`).
    pub fn open_root(&self, root_b3: [u8; 32]) -> Result<Pack> {
        let bytes = read(&self.manifest_path(root_b3), MAX_MANIFEST)?;
        Pack::open_manifest(&bytes, Some(root_b3), None)
    }

    /// Open the active manifest for `tier` from `current.json`.
    pub fn open_tier(&self, tier: Tier) -> Result<Pack> {
        let current = self.read_current()?;
        let &root_b3 = current
            .roots
            .get(&tier)
            .ok_or(Error::Invalid("requested tier missing from current.json"))?;
        let pack = self.open_root(root_b3)?;
        if pack.identity().tier != tier {
            return Err(Error::Invalid("current.json tier mismatch"));
        }
        Ok(pack)
    }

    /// Open the default active pack from `current.json` (prefers `Tier::Bc`, else first root).
    pub fn open_current(&self) -> Result<Pack> {
        let current = self.read_current()?;
        let (&tier, &root_b3) = current
            .roots
            .get_key_value(&Tier::Bc)
            .or_else(|| current.roots.iter().next())
            .ok_or(Error::Invalid("empty current.json roots"))?;
        let pack = self.open_root(root_b3)?;
        if pack.identity().tier != tier {
            return Err(Error::Invalid("current.json tier mismatch"));
        }
        Ok(pack)
    }

    /// Load and verify one logical bundle off the engine thread.
    pub fn load(&self, pack: &Pack, request: Request) -> Result<Completion> {
        let bytes = read(&self.bundle_path(request), request.byte_len())?;
        pack.decode(request, &bytes)
    }

    /// Atomically publish all `.gd2b` blobs, the `.gd2m` manifest, and `current.json`
    /// after verifying every bundle decodes cleanly.
    pub fn store_encoded(&self, encoded: &EncodedStore) -> Result<Pack> {
        let pack = Pack::open_manifest(
            &encoded.manifest,
            Some(encoded.root_b3),
            Some(encoded.identity),
        )?;
        let requests: Vec<Request> = pack.requests(Epoch::new(0)).collect();
        if requests.len() != encoded.bundles.len() {
            return Err(Error::Invalid("store bundle count"));
        }
        fs::create_dir_all(self.root.join("roots"))?;
        fs::create_dir_all(self.root.join("blobs"))?;
        for (req, bundle) in requests.into_iter().zip(&encoded.bundles) {
            if bundle.bundle_b3 != req.digest() || bundle.bytes.len() != req.byte_len() {
                return Err(Error::Invalid("store bundle digest or length"));
            }
            pack.decode(req, &bundle.bytes)?;
            replace(&self.blob_path(bundle.bundle_b3), &bundle.bytes)?;
        }
        replace(&self.manifest_path(encoded.root_b3), &encoded.manifest)?;

        let mut current = self.read_current().unwrap_or_else(|_| CurrentIndex {
            abi: CLIENT_ABI,
            roots: BTreeMap::new(),
        });
        current.abi = CLIENT_ABI;
        current.roots.insert(encoded.identity.tier, encoded.root_b3);
        replace(&self.current_path(), current.to_json().as_bytes())?;
        Ok(pack)
    }

    /// Cryptographically verify a root manifest AND every bundle it references on disk.
    pub fn verify_root(&self, root_b3: [u8; 32]) -> Result<Pack> {
        let pack = self.open_root(root_b3)?;
        for req in pack.requests(Epoch::new(0)) {
            let _ = self.load(&pack, req)?;
        }
        Ok(pack)
    }

    /// Remove unreferenced `roots/*.gd2m` and `blobs/*.gd2b` not reachable from `keep_roots`
    /// or `current.json`.
    pub fn gc(&self, keep_roots: &[[u8; 32]]) -> Result<GcStats> {
        let mut live_roots: BTreeSet<[u8; 32]> = keep_roots.iter().copied().collect();
        if let Ok(current) = self.read_current() {
            live_roots.extend(current.roots.values().copied());
        }
        let mut live_blobs: BTreeSet<[u8; 32]> = BTreeSet::new();
        for &root in &live_roots {
            let pack = self.open_root(root)?;
            for bucket in pack.buckets() {
                live_blobs.insert(bucket.bundle_b3);
            }
        }
        let mut stats = GcStats::default();
        let roots_dir = self.root.join("roots");
        if roots_dir.is_dir() {
            for entry in fs::read_dir(&roots_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let keep = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| s.strip_suffix(".gd2m"))
                    .and_then(|hex| parse_hex32(hex).ok())
                    .is_some_and(|h| live_roots.contains(&h));
                if keep {
                    stats.kept_roots += 1;
                } else {
                    stats.freed_bytes += entry.metadata().map_or(0, |m| m.len());
                    fs::remove_file(&path)?;
                    stats.removed_roots += 1;
                }
            }
        }
        let blobs_dir = self.root.join("blobs");
        if blobs_dir.is_dir() {
            for entry in fs::read_dir(&blobs_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let keep = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| s.strip_suffix(".gd2b"))
                    .and_then(|hex| parse_hex32(hex).ok())
                    .is_some_and(|h| live_blobs.contains(&h));
                if keep {
                    stats.kept_blobs += 1;
                } else {
                    stats.freed_bytes += entry.metadata().map_or(0, |m| m.len());
                    fs::remove_file(&path)?;
                    stats.removed_blobs += 1;
                }
            }
        }
        Ok(stats)
    }
}

/// Parse a lowercase 64-character hex BLAKE3 digest.
pub fn parse_hex32(hex: &str) -> Result<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err(Error::Invalid("hex digest length"));
    }
    let mut out = [0_u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(Error::Invalid("hex digest character")),
    }
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_whitespace())
        {
            self.pos += 1;
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn eat_byte(&mut self, expected: u8) -> bool {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<()> {
        if self.eat_byte(expected) {
            Ok(())
        } else {
            Err(Error::Invalid("current.json syntax"))
        }
    }

    fn read_u64(&mut self) -> Result<u64> {
        self.skip_ws();
        let start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(Error::Invalid("current.json integer"));
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or(Error::Invalid("current.json integer"))
    }

    fn read_string(&mut self) -> Result<String> {
        self.expect_byte(b'"')?;
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b == b'"' {
                let s = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|_| Error::Invalid("current.json string"))?;
                self.pos += 1;
                return Ok(s.to_owned());
            }
            if b == b'\\' || b < 0x20 {
                return Err(Error::Invalid("current.json string control char"));
            }
            self.pos += 1;
        }
        Err(Error::Invalid("unterminated current.json string"))
    }
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(Error::Limit("cache file type or size"));
    }
    let mut file = File::open(path)?;
    let mut bytes = vec![0; meta.len() as usize];
    file.read_exact(&mut bytes)?;
    if file.read(&mut [0])? != 0 {
        return Err(Error::Invalid("cache length changed"));
    }
    Ok(bytes)
}

/// Concurrent writers never share a staging file and readers see only complete files.
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    if read(path, bytes.len()).is_ok_and(|existing| existing == bytes) {
        return Ok(());
    }
    for attempt in 0..32 {
        let staging = path.with_added_extension(format!("{}.{}.tmp", std::process::id(), attempt));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = result.and_then(|()| fs::rename(&staging, path)) {
            if let Err(cleanup_err) = fs::remove_file(&staging)
                && cleanup_err.kind() != ErrorKind::NotFound
            {
                return Err(cleanup_err.into());
            }
            return Err(e.into());
        }
        return Ok(());
    }
    Err(Error::Limit("concurrent cache stores"))
}
