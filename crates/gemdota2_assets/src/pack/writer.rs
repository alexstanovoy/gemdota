use std::collections::BTreeMap;

use super::{
    Asset, Codec, Entry, Error, Id, Identity, Link, Location, MAGIC, MAX_BATCH, MAX_ENTRIES,
    MAX_INDEX, MAX_SHARD, MAX_TOTAL, Pack, Result, Shard, VERSION, Wire,
};
use miniz_oxide::deflate::compress_to_vec;

#[derive(Debug, PartialEq, Eq)]
pub struct Encoded {
    pub index: Vec<u8>,
    pub shards: Vec<Vec<u8>>,
}

struct Payload {
    refs: Vec<Id>,
    codec: Codec,
    bytes: Vec<u8>,
    raw: u32,
}

/// Format writer. Entry order and shard boundaries are canonical for a given
/// target size, independent of worker completion order. Entries never straddle shards.
pub struct Writer {
    identity: Identity,
    target: usize,
    total: u64,
    entries: BTreeMap<Id, Option<Payload>>,
}

impl Writer {
    pub fn new(identity: Identity, target_bytes: usize) -> Result<Self> {
        if !(1..=MAX_SHARD).contains(&target_bytes) {
            return Err(Error::Limit("shard target"));
        }
        Ok(Self {
            identity,
            target: target_bytes,
            total: 0,
            entries: BTreeMap::new(),
        })
    }

    pub fn insert<T: Asset>(&mut self, link: Link<T>, value: &T) -> Result<()> {
        self.check(link.id())?;
        let refs = value.inspect(self.identity.tier)?;
        let mut bytes = Vec::new();
        value.write(&mut bytes);
        if bytes.is_empty()
            || bytes.len() > MAX_SHARD
            || self.total + bytes.len() as u64 > MAX_TOTAL
        {
            return Err(Error::Limit("raw payload"));
        }
        let raw = bytes.len();
        let compressed = compress_to_vec(&bytes, 6);
        let codec = if compressed.len() < raw && raw <= (compressed.len() * 512).max(4096) {
            bytes = compressed;
            Codec::Deflate
        } else {
            Codec::Raw
        };
        self.total += raw as u64;
        self.entries.insert(
            link.id(),
            Some(Payload {
                refs,
                codec,
                bytes,
                raw: raw as u32,
            }),
        );
        Ok(())
    }

    pub fn missing<T: Asset>(&mut self, link: Link<T>) -> Result<()> {
        self.absent(link.id())
    }
    pub(crate) fn absent(&mut self, id: Id) -> Result<()> {
        self.check(id)?;
        self.entries.insert(id, None);
        Ok(())
    }

    fn check(&self, id: Id) -> Result<()> {
        if self.entries.len() >= MAX_ENTRIES {
            return Err(Error::Limit("entries"));
        }
        if self.entries.contains_key(&id) {
            return Err(Error::Duplicate);
        }
        Ok(())
    }

    pub fn finish(self) -> Result<Encoded> {
        let mut index = MAGIC.to_vec();
        VERSION.write(&mut index);
        self.identity.write(&mut index);
        (self.entries.len() as u32).write(&mut index);
        let mut shards: Vec<Vec<u8>> = Vec::new();
        let mut count = 0;
        let mut expanded = 0;
        let mut previous_kind = None;
        for (id, payload) in self.entries {
            let mut row = Entry {
                id,
                refs: Vec::new(),
                location: None,
            };
            if let Some(data) = payload {
                // Keep independent media classes out of each other's fetches.
                if previous_kind != Some(id.kind)
                    || count == 0
                    || count == MAX_BATCH
                    || expanded + data.raw as usize > MAX_SHARD
                    || shards
                        .last()
                        .is_none_or(|s| s.len() + data.bytes.len() > self.target)
                {
                    shards.push(Vec::new());
                    count = 0;
                    expanded = 0;
                }
                previous_kind = Some(id.kind);
                count += 1;
                expanded += data.raw as usize;
                row.refs = data.refs;
                row.location = Some(Location {
                    codec: data.codec,
                    shard: (shards.len() - 1) as u32,
                    stored: data.bytes.len() as u32,
                    raw: data.raw,
                });
                shards.last_mut().expect("open shard").extend(data.bytes);
            } else {
                count = 0;
            }
            row.write(&mut index);
            if index.len() > MAX_INDEX {
                return Err(Error::Limit("pack index"));
            }
        }
        (shards.len() as u32).write(&mut index);
        for bytes in &shards {
            Shard {
                len: bytes.len() as u32,
                digest: *blake3::hash(bytes).as_bytes(),
            }
            .write(&mut index);
        }
        index.extend(blake3::hash(&index).as_bytes());
        Pack::open(&index, self.identity)?;
        Ok(Encoded { index, shards })
    }
}
