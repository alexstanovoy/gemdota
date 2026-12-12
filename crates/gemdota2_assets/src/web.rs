//! A web file is the ordinary index followed by its shards in ordinal order.
//! The application pins a small manifest per URL. A browser reads only the
//! index and requested closure. Serve identity-encoded bytes with HTTP 206.
use crate::{
    Completion, Encoded, Error, Identity, Pack, Request, Result,
    pack::{MAX_INDEX, VERSION},
    wire::{Reader, Wire, wire},
};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"GD2RANGE";

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub transfer_bytes: u64,
    pub decoded_bytes: u64,
    pub requests: usize,
}

impl Budget {
    /// Keep boot CPU and network admission separate from the match payload.
    pub const FIRST_FRAME: Self = Self {
        transfer_bytes: 1 << 20,
        decoded_bytes: 2 << 20,
        requests: 4,
    };
    pub const MATCH: Self = Self {
        transfer_bytes: (4 << 30) + (MAX_INDEX as u64),
        decoded_bytes: 4 << 30,
        requests: (1 << 18) + 1,
    };
}

#[derive(Clone, Copy, Debug)]
struct Header {
    identity: Identity,
    graph: [u8; 32],
    index: u32,
    total: u64,
}
wire!(Header {
    identity,
    graph,
    index,
    total
});

#[derive(Clone, Copy, Debug)]
pub struct Manifest {
    header: Header,
    budget: Budget,
}

impl Encoded {
    /// Stream the file without joining shards in a second buffer. Publish
    /// the returned manifest only once the file is available in full.
    pub fn write_web(
        &self,
        expected: Identity,
        mut target: impl std::io::Write,
    ) -> Result<Manifest> {
        let pack = Pack::open(&self.index, expected)?;
        let requests = pack.requests(crate::Epoch::new(0));
        if requests.len() != self.shards.len() {
            return Err(Error::Invalid("web shard count"));
        }
        let mut total = self.index.len() as u64;
        target.write_all(&self.index)?;
        for (req, bytes) in requests.zip(&self.shards) {
            if req.byte_len() != bytes.len() || req.digest() != *blake3::hash(bytes).as_bytes() {
                return Err(Error::Invalid("web shard bytes"));
            }
            total += bytes.len() as u64;
            target.write_all(bytes)?;
        }
        Ok(Manifest {
            header: Header {
                identity: expected,
                graph: pack.graph(),
                total,
                index: self.index.len() as u32,
            },
            budget: Budget::MATCH,
        })
    }
}

impl Manifest {
    pub fn encode(self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        VERSION.write(&mut bytes);
        self.header.write(&mut bytes);
        bytes
    }

    pub fn decode(bytes: &[u8], expected: Identity, budget: Budget) -> Result<Self> {
        let mut reader = Reader::new(bytes, 0);
        if reader.take(MAGIC.len())? != MAGIC {
            return Err(Error::Invalid("web manifest magic"));
        }
        let version = u16::read(&mut reader)?;
        if version != VERSION {
            return Err(Error::Version(version));
        }
        let header = Header::read(&mut reader)?;
        reader.end()?;
        if header.identity != expected {
            return Err(Error::Identity {
                expected: Box::new(expected),
                found: Box::new(header.identity),
            });
        }
        if header.index == 0
            || header.index as usize > MAX_INDEX
            || u64::from(header.index) > header.total
        {
            return Err(Error::Invalid("web index length"));
        }
        if header.total > budget.transfer_bytes.min(Budget::MATCH.transfer_bytes) {
            return Err(Error::Limit("web transfer"));
        }
        Ok(Self { header, budget })
    }
    pub fn byte_len(&self) -> u64 {
        self.header.total
    }
    pub fn index(&self) -> ByteRange {
        ByteRange {
            start: 0,
            len: self.header.index,
            total: self.header.total,
        }
    }
    /// Check the index and budget before scheduling any shard request.
    pub fn open(self, status: u16, content_range: &str, index: &[u8]) -> Result<WebPack> {
        self.index().check(status, content_range, index)?;
        let pack = Pack::open(index, self.header.identity)?;
        if pack.graph() != self.header.graph {
            return Err(Error::Stale);
        }
        if pack.raw_bytes() > self.budget.decoded_bytes {
            return Err(Error::Limit("web decoded payload"));
        }
        let requests = pack.requests(crate::Epoch::new(0));
        if requests.len() + 1 > self.budget.requests {
            return Err(Error::Limit("web requests"));
        }
        let mut offset = index.len() as u64;
        let mut offsets = Vec::with_capacity(requests.len());
        for request in requests {
            offsets.push(offset);
            offset += request.byte_len() as u64;
        }
        if offset != self.header.total {
            return Err(Error::Invalid("web file length"));
        }
        Ok(WebPack {
            pack: Arc::new(pack),
            offsets,
            total: offset,
        })
    }
}

/// Validated offsets are 64-bit even on wasm32. Each range fits a single
/// bounded JS ArrayBuffer. Check the expected length before reading the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    start: u64,
    len: u32,
    total: u64,
}

impl ByteRange {
    pub fn offset(self) -> u64 {
        self.start
    }
    pub fn byte_len(self) -> usize {
        self.len as usize
    }
    fn end(self) -> u64 {
        self.start + u64::from(self.len) - 1
    }
    pub fn header(self) -> String {
        format!("bytes={}-{}", self.start, self.end())
    }
    pub fn content_range(self) -> String {
        format!("bytes {}-{}/{}", self.start, self.end(), self.total)
    }
    fn check(self, status: u16, content_range: &str, bytes: &[u8]) -> Result<()> {
        self.check_headers(status, content_range, bytes.len())
    }
    /// Check before reading the body. Never buffer an ignored Range response.
    pub fn check_headers(
        self,
        status: u16,
        content_range: &str,
        content_length: usize,
    ) -> Result<()> {
        if status != 206
            || content_length != self.byte_len()
            || content_range != self.content_range()
        {
            return Err(Error::Invalid("HTTP range response"));
        }
        Ok(())
    }
}

pub struct WebPack {
    pack: Arc<Pack>,
    offsets: Vec<u64>,
    total: u64,
}

impl WebPack {
    pub fn shared(&self) -> Arc<Pack> {
        self.pack.clone()
    }
    pub fn pack(&self) -> &Pack {
        &self.pack
    }
    pub fn range(&self, request: Request) -> Result<ByteRange> {
        if request.graph != self.pack.graph() {
            return Err(Error::Stale);
        }
        Ok(ByteRange {
            start: self.offsets[request.ordinal()],
            len: request.byte_len() as u32,
            total: self.total,
        })
    }
    pub fn decode(
        &self,
        request: Request,
        status: u16,
        content_range: &str,
        bytes: &[u8],
    ) -> Result<Completion> {
        self.range(request)?.check(status, content_range, bytes)?;
        self.pack.decode(request, bytes)
    }
}
