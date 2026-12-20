//! Versioned directory followed by separately fetched, content-addressed shards.
//! Ranges are implicit. Records consume each shard in order, without gaps.
#[cfg(test)]
mod tests;
mod writer;
pub use writer::{Encoded, Writer};

use std::fmt;
use std::ops::Range;

use miniz_oxide::inflate::{
    TINFLStatus,
    core::{
        DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    },
};

use crate::{
    Asset, AssetKey, Completion, Epoch, Error, Link, Result, Tier,
    schema::{Id, Page},
    wire::{Reader, Wire, tags, wire},
};

const MAGIC: &[u8; 8] = b"GD2PACK\0";
pub const VERSION: u16 = 12;
pub const MAX_INDEX: usize = 32 << 20;
const MAX_ENTRIES: usize = 1 << 18;
const MAX_SHARD: usize = 64 << 20;
const MAX_TOTAL: u64 = 4 << 30;
const MAX_BATCH: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    cooker: [u8; 32],
    install: [u8; 32],
    recipe: [u8; 32],
    pub tier: Tier,
}
wire!(Identity {
    cooker,
    install,
    recipe,
    tier
});

impl Identity {
    /// Construct a pack identity from the cooker source/toolchain fingerprint,
    /// installed archive digest, recipe digest (requested roots, quality settings,
    /// and extra inputs), and target texture tier.
    pub const fn new(cooker: [u8; 32], install: [u8; 32], recipe: [u8; 32], tier: Tier) -> Self {
        Self {
            cooker,
            install,
            recipe,
            tier,
        }
    }

    pub const fn cooker_digest(self) -> [u8; 32] {
        self.cooker
    }
    pub const fn install_digest(self) -> [u8; 32] {
        self.install
    }
    pub const fn recipe_digest(self) -> [u8; 32] {
        self.recipe
    }

    pub fn digest(self) -> [u8; 32] {
        let mut bytes = VERSION.to_le_bytes().to_vec();
        self.write(&mut bytes);
        *blake3::hash(&bytes).as_bytes()
    }
}
impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}/{}", self.tier, blake3::Hash::from(self.digest()))
    }
}

tags!(
    enum Codec {
        Raw = 0,
        Deflate = 1,
    }
);

struct Location {
    shard: u32,
    codec: Codec,
    stored: u32,
    raw: u32,
}
wire!(Location {
    shard,
    codec,
    stored,
    raw
});

impl Location {
    fn check(&self) -> Result<()> {
        if self.raw == 0 || self.stored == 0 || self.raw as usize > MAX_SHARD {
            return Err(Error::Limit("entry size"));
        }
        let valid = match self.codec {
            Codec::Raw => self.stored == self.raw,
            Codec::Deflate => {
                self.stored < self.raw
                    && u64::from(self.raw) <= (u64::from(self.stored) * 512).max(4096)
            }
        };
        if !valid {
            return Err(Error::Invalid("codec sizes"));
        }
        Ok(())
    }

    fn unpack<'a>(&self, data: &'a [u8], scratch: &'a mut Vec<u8>) -> Result<&'a [u8]> {
        if self.codec == Codec::Raw {
            return Ok(data);
        }
        scratch.resize(self.raw as usize, 0);
        let (status, consumed, written) = decompress(
            &mut DecompressorOxide::new(),
            data,
            scratch,
            0,
            TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        );
        if status != TINFLStatus::Done || consumed != data.len() || written != scratch.len() {
            return Err(Error::Invalid("DEFLATE stream extent"));
        }
        Ok(scratch)
    }
}

struct Entry {
    id: Id,
    refs: Vec<Id>,
    location: Option<Location>,
}
wire!(Entry { id, refs, location });

struct Shard {
    len: u32,
    digest: [u8; 32],
}
wire!(Shard { len, digest });

/// Verified metadata only. Sharing this with a worker does not retain any payloads.
pub struct Pack {
    pub(crate) graph: [u8; 32],
    identity: Identity,
    entries: Vec<Entry>,
    shards: Vec<Shard>,
    ranges: Vec<Range<usize>>,
    raw_bytes: u64,
}

impl Pack {
    pub fn open(index: &[u8], expected: Identity) -> Result<Self> {
        if index.len() > MAX_INDEX {
            return Err(Error::Limit("pack index"));
        }
        let (body, digest) = index
            .split_last_chunk::<32>()
            .ok_or(Error::Invalid("index header"))?;
        let mut reader = Reader::new(body, MAX_INDEX * 3);
        if reader.take(8)? != MAGIC {
            return Err(Error::Invalid("pack magic"));
        }
        let version = u16::read(&mut reader)?;
        if version != VERSION {
            return Err(Error::Version(version));
        }
        if blake3::hash(body).as_bytes() != digest {
            return Err(Error::Invalid("index digest"));
        }
        let identity = Identity::read(&mut reader)?;
        if identity != expected {
            return Err(Error::Identity {
                expected: Box::new(expected),
                found: Box::new(identity),
            });
        }
        let entries = read_table(&mut reader)?;
        let shards = read_table(&mut reader)?;
        reader.end()?;
        let mut pack = Self {
            graph: *digest,
            identity,
            entries,
            shards,
            ranges: Vec::new(),
            raw_bytes: 0,
        };
        pack.validate()?;
        Ok(pack)
    }

    fn validate(&mut self) -> Result<()> {
        if !self.entries.windows(2).all(|pair| pair[0].id < pair[1].id) {
            return Err(Error::Invalid("index order"));
        }
        for entry in &self.entries {
            // Kind order is topological, so cycles are unrepresentable.
            if (entry.location.is_none() && !entry.refs.is_empty())
                || !entry.refs.windows(2).all(|pair| pair[0] < pair[1])
                || entry
                    .refs
                    .iter()
                    .any(|id| id.kind >= entry.id.kind || self.lookup(*id).is_none())
            {
                return Err(Error::Dependency);
            }
        }
        let mut rows = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(slot, e)| e.location.as_ref().map(|l| (slot, l)))
            .peekable();
        for (ordinal, shard) in self.shards.iter().enumerate() {
            let Some(&(start, _)) = rows.peek() else {
                return Err(Error::Invalid("empty shard"));
            };
            let mut end = start;
            let mut stored = 0_u64;
            let mut expanded = 0_u64;
            while let Some((slot, location)) = rows.next_if(|(_, l)| l.shard as usize == ordinal) {
                if slot != end {
                    return Err(Error::Invalid("discontiguous shard"));
                }
                end += 1;
                location.check()?;
                stored += u64::from(location.stored);
                expanded += u64::from(location.raw);
            }
            if start == end || stored != u64::from(shard.len) {
                return Err(Error::Invalid("shard order or size"));
            }
            self.raw_bytes += expanded;
            if end - start > MAX_BATCH || expanded > MAX_SHARD as u64 || self.raw_bytes > MAX_TOTAL
            {
                return Err(Error::Limit("decoded pack"));
            }
            self.ranges.push(start..end);
        }
        if rows.next().is_some() {
            return Err(Error::Invalid("shard ordinal"));
        }
        Ok(())
    }

    fn lookup(&self, id: Id) -> Option<usize> {
        self.entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
    }

    pub fn key<T: Asset>(&self, link: Link<T>) -> Option<AssetKey<T>> {
        Some(AssetKey::new(self.graph, self.lookup(link.id())?))
    }

    pub fn keys<T: Asset>(&self) -> impl Iterator<Item = AssetKey<T>> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.kind == T::KIND)
            .map(|(slot, _)| AssetKey::new(self.graph, slot))
    }

    /// Yield only keys of type `T` within the slot slice `range` (O(range.len())).
    pub fn keys_in<T: Asset>(&self, range: Range<usize>) -> impl Iterator<Item = AssetKey<T>> + '_ {
        let end = range.end.min(self.entries.len());
        let start = range.start.min(end);
        self.entries[start..end]
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.kind == T::KIND)
            .map(move |(offset, _)| AssetKey::new(self.graph, start + offset))
    }

    pub fn identity(&self) -> Identity {
        self.identity
    }
    pub fn raw_bytes(&self) -> u64 {
        self.raw_bytes
    }
    pub fn graph(&self) -> [u8; 32] {
        self.graph
    }
    pub fn slots(&self) -> impl Iterator<Item = (crate::Kind, bool)> {
        self.entries
            .iter()
            .map(|entry| (entry.id.kind, entry.location.is_some()))
    }

    pub fn request<T: Asset>(&self, key: AssetKey<T>, epoch: Epoch) -> Option<Request> {
        if key.graph != self.graph {
            return None;
        }
        let location = self.entries.get(key.slot)?.location.as_ref()?;
        Some(self.request_at(location.shard as usize, epoch))
    }

    /// Distinct shard requests for the transitive closure, in dependency order.
    /// Run on the loader when scheduling work, never per frame.
    pub fn closure<T: Asset>(&self, key: AssetKey<T>, epoch: Epoch) -> Result<Vec<Request>> {
        if key.graph != self.graph {
            return Err(Error::Stale);
        }
        let mut pending = std::collections::BTreeSet::from([key.slot]);
        let mut shards = std::collections::BTreeSet::new();
        while let Some(slot) = pending.pop_last() {
            let entry = &self.entries[slot];
            if let Some(location) = &entry.location {
                shards.insert(location.shard as usize);
            }
            // A child's slot is always smaller. Popping the greatest slot visits it once.
            for id in &entry.refs {
                pending.insert(self.lookup(*id).ok_or(Error::Dependency)?);
            }
        }
        Ok(shards
            .into_iter()
            .map(|i| self.request_at(i, epoch))
            .collect())
    }

    pub(crate) fn texture_count(&self, range: Range<usize>) -> usize {
        self.entries[range]
            .iter()
            .filter(|e| e.id.kind == crate::Kind::Texture)
            .count()
    }

    pub fn requests(&self, epoch: Epoch) -> impl ExactSizeIterator<Item = Request> + '_ {
        (0..self.shards.len()).map(move |slot| self.request_at(slot, epoch))
    }

    fn request_at(&self, ordinal: usize, epoch: Epoch) -> Request {
        let shard = &self.shards[ordinal];
        Request {
            ordinal,
            epoch,
            graph: self.graph,
            len: shard.len,
            digest: shard.digest,
        }
    }

    pub(crate) fn range(&self, request: Request) -> Result<Range<usize>> {
        if request.graph != self.graph {
            return Err(Error::Stale);
        }
        Ok(self.ranges[request.ordinal].clone())
    }

    /// Worker side. No object can be published until the entire shard validates.
    pub fn decode(&self, request: Request, bytes: &[u8]) -> Result<Completion> {
        let range = self.range(request)?;
        if bytes.len() != request.byte_len() || blake3::hash(bytes).as_bytes() != &request.digest {
            return Err(Error::Invalid("shard size or digest"));
        }
        let mut pages = Vec::with_capacity(range.len());
        let mut input = Reader::new(bytes, 0);
        let mut scratch = Vec::new();
        let mut heap_bytes = 0;
        for entry in &self.entries[range.clone()] {
            let location = entry.location.as_ref().ok_or(Error::Invalid("shard row"))?;
            let data = location.unpack(input.take(location.stored as usize)?, &mut scratch)?;
            let (page, used) = Page::decode(entry.id.kind, self.identity.tier, &entry.refs, data)?;
            heap_bytes += used;
            pages.push(page);
        }
        input.end()?;
        Ok(Completion {
            request,
            heap_bytes,
            start: range.start,
            pages: pages.into(),
        })
    }
}

fn read_table<T: Wire>(reader: &mut Reader<'_>) -> Result<Vec<T>> {
    let n = u32::read(reader)? as usize;
    if n > MAX_ENTRIES {
        return Err(Error::Limit("entries"));
    }
    reader.reserve::<T>(n)?;
    Ok(T::read_vec(reader, n)?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub(crate) epoch: Epoch,
    pub(crate) graph: [u8; 32],
    ordinal: usize,
    len: u32,
    digest: [u8; 32],
}
impl Request {
    pub fn ordinal(self) -> usize {
        self.ordinal
    }
    pub fn byte_len(self) -> usize {
        self.len as usize
    }
    pub fn digest(self) -> [u8; 32] {
        self.digest
    }
    pub fn epoch(self) -> Epoch {
        self.epoch
    }
}
