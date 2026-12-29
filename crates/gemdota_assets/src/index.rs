//! Pure, zero-I/O Pack v13 `current.json` index parser/encoder and canonical BLAKE3 hex helpers
//! shared identically across native `Cache` and browser `wasm32` hosts (zero `serde_json`).
use crate::{Abi, CLIENT_ABI, Compression, Error, Result, Tier};
use std::collections::BTreeMap;

/// Parsed contents of `store/current.json` (zero `serde_json` dependency).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurrentIndex {
    pub abi: Abi,
    pub roots: BTreeMap<Tier, [u8; 32]>,
}

impl CurrentIndex {
    /// Encode `current.json` canonically (sorted keys, stable formatting).
    #[must_use]
    pub fn to_json(&self) -> String {
        let shape_hex = format_hex32(&self.abi.shape);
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
                format_hex32(&root)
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

    /// Select the best root digest matching the GPU adapter's supported texture compression
    /// (`Bc` -> `Astc` -> `Etc2`).
    pub fn select_root(&self, compression: Compression) -> Result<(Tier, [u8; 32])> {
        [Tier::Bc, Tier::Astc, Tier::Etc2]
            .iter()
            .filter(|tier| match tier {
                Tier::Bc => compression.bc,
                Tier::Astc => compression.astc,
                Tier::Etc2 => compression.etc2,
            })
            .find_map(|tier| self.roots.get(tier).map(|&root| (*tier, root)))
            .ok_or(Error::Invalid("no compatible texture tier in current.json"))
    }
}

/// Parse a 64-character hex BLAKE3 digest via `blake3::Hash::from_hex`.
pub fn parse_hex32(hex: &str) -> Result<[u8; 32]> {
    blake3::Hash::from_hex(hex.trim())
        .map(|h| *h.as_bytes())
        .map_err(|_| Error::Invalid("hex digest"))
}

/// Format a 32-byte BLAKE3 digest as lowercase 64-character hex via `blake3::Hash::to_hex`.
#[must_use]
pub fn format_hex32(bytes: &[u8; 32]) -> String {
    blake3::Hash::from(*bytes).to_hex().to_string()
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
