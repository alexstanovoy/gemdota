use super::*;
use crate::{AssetState, Assets, MissingReason, SourceSound};

fn identity() -> Identity {
    Identity::new([3; 32], [4; 32], Tier::Bc)
}

fn index(entries: Vec<Entry>, shards: Vec<Shard>) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    VERSION.write(&mut out);
    identity().write(&mut out);
    entries.write(&mut out);
    shards.write(&mut out);
    out.extend(blake3::hash(&out).as_bytes());
    out
}

fn sound() -> Link<SourceSound> {
    Link::from_digest([7; 16])
}
fn row(stored: u32, raw: u32, codec: Codec) -> Entry {
    Entry {
        id: sound().id(),
        refs: vec![],
        location: Some(Location {
            shard: 0,
            stored,
            raw,
            codec,
        }),
    }
}

#[test]
fn checksummed_but_inconsistent_indexes_are_rejected() {
    let shard = || Shard {
        len: 4,
        digest: [0; 32],
    };
    let entry = || row(4, 4, Codec::Raw);
    let open = |entries| Pack::open(&index(entries, vec![shard()]), identity());
    assert!(matches!(
        open(vec![entry(), entry()]),
        Err(Error::Invalid("index order"))
    ));
    let mut cycle = entry();
    cycle.refs.push(cycle.id);
    assert!(matches!(open(vec![cycle]), Err(Error::Dependency)));
    assert!(matches!(
        open(vec![row(4, 4097, Codec::Deflate)]),
        Err(Error::Invalid("codec sizes"))
    ));
    assert!(matches!(
        open(vec![row(4, 8, Codec::Raw)]),
        Err(Error::Invalid("codec sizes"))
    ));
    assert!(matches!(
        open(vec![row(3, 3, Codec::Raw)]),
        Err(Error::Invalid("shard order or size"))
    ));
    let mut count = MAGIC.to_vec();
    VERSION.write(&mut count);
    identity().write(&mut count);
    u32::MAX.write(&mut count);
    count.extend(blake3::hash(&count).as_bytes());
    assert!(matches!(
        Pack::open(&count, identity()),
        Err(Error::Limit("entries"))
    ));
}

#[test]
fn trailing_deflate_and_oversized_nested_collection_never_publish() {
    let reject = |payload: Vec<u8>, raw: u32, codec| {
        let len = payload.len() as u32;
        let shard = Shard {
            len,
            digest: *blake3::hash(&payload).as_bytes(),
        };
        let pack = Pack::open(&index(vec![row(len, raw, codec)], vec![shard]), identity()).unwrap();
        let mut assets = Assets::new(&pack, Epoch::new(5));
        let key = pack.key(sound()).unwrap();
        let req = pack.request(key, assets.epoch()).unwrap();
        let error = pack.decode(req, &payload).err().unwrap();
        assert!(matches!(assets.get(key), AssetState::Pending));
        assets.failed(&pack, req, true).unwrap();
        assert!(matches!(
            assets.get(key),
            AssetState::Missing(MissingReason::Rejected)
        ));
        assert!(matches!(
            assets.failed(&pack, req, true),
            Err(Error::Duplicate)
        ));
        error
    };
    let mut compressed = miniz_oxide::deflate::compress_to_vec(&[1; 128], 6);
    compressed.push(0);
    assert!(matches!(
        reject(compressed, 128, Codec::Deflate),
        Error::Invalid("DEFLATE stream extent")
    ));
    assert!(matches!(
        reject(u32::MAX.to_le_bytes().to_vec(), 4, Codec::Raw),
        Error::Invalid("collection length")
    ));
}

#[test]
fn a_foreign_graph_cannot_address_an_equal_slot_in_another_pack() {
    let build = |data| {
        let mut writer = Writer::new(identity(), 1024).unwrap();
        writer
            .insert(sound(), &SourceSound { bytes: vec![data] })
            .unwrap();
        let bytes = writer.finish().unwrap();
        Pack::open(&bytes.index, identity()).unwrap()
    };
    let first = build(1);
    let second = build(2);
    let key = first.key(sound()).unwrap();
    let mut assets = Assets::new(&second, Epoch::new(1));
    assert!(matches!(
        assets.get(key),
        AssetState::Missing(MissingReason::ForeignGraph)
    ));
    assert!(second.request(key, assets.epoch()).is_none());
    let foreign = first.request(key, assets.epoch()).unwrap();
    assert!(matches!(
        assets.failed(&first, foreign, false),
        Err(Error::Stale)
    ));
}
