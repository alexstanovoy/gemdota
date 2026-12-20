use gemdota2_assets::{
    AssetState, Assets, BulkBytes, Epoch, Error, Identity, Link, Pack, SourceModel, Tier, Writer,
};

fn identity() -> Identity {
    Identity::new([9; 32], [1; 32], [2; 32], Tier::Bc)
}

#[test]
fn order_independent_bundles_require_the_matching_epoch_and_identity() {
    let a = Link::<SourceModel>::from_digest([1; 16]);
    let b = Link::<SourceModel>::from_digest([2; 16]);
    let missing = Link::<SourceModel>::from_digest([3; 16]);
    let cook = |order: [Link<SourceModel>; 2]| {
        let mut writer = Writer::new(identity(), 32).unwrap();
        for key in order {
            writer
                .insert(
                    key,
                    &SourceModel {
                        bytes: BulkBytes::from(if key == a { vec![1; 256] } else { vec![2; 8] }),
                    },
                )
                .unwrap();
        }
        writer.missing(missing).unwrap();
        writer.finish().unwrap()
    };
    let store = cook([a, b]);
    assert_eq!(store, cook([b, a]));
    let stale = Identity::new([9; 32], [5; 32], [2; 32], Tier::Bc);
    let error = Pack::open(&store.manifest, stale).err().unwrap();
    assert!(matches!(error, Error::Identity { .. }));
    assert!(error.to_string().contains(&identity().to_string()));
    assert!(error.to_string().contains(&stale.to_string()));

    let stale_cooker = Identity::new([8; 32], [1; 32], [2; 32], Tier::Bc);
    let cooker_error = Pack::open(&store.manifest, stale_cooker).err().unwrap();
    assert!(matches!(cooker_error, Error::Identity { .. }));
    assert!(cooker_error.to_string().contains(&identity().to_string()));
    assert!(cooker_error.to_string().contains(&stale_cooker.to_string()));

    let pack = Pack::open(&store.manifest, identity()).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(4));
    let key = pack.key(a).unwrap();
    assert!(matches!(assets.get(key), AssetState::Pending));
    assert!(matches!(
        assets.get(pack.key(missing).unwrap()),
        AssetState::Missing(_)
    ));
    let request = pack.request(key, Epoch::new(3)).unwrap();
    let chunk = &store.bundles[request.ordinal()].bytes;
    assert!(matches!(
        assets.publish(pack.decode(request, chunk).unwrap()),
        Err(Error::Stale)
    ));
    assert_eq!(assets.census().ready, 0);
    let request = pack.request(key, assets.epoch()).unwrap();
    assert!(pack.decode(request, &chunk[1..]).is_err());
    assets
        .publish(pack.decode(request, chunk).unwrap())
        .unwrap();
    let AssetState::Ready(data) = assets.get(key) else {
        panic!("source missing")
    };
    assert_eq!(data.bytes.as_slice(), &[1; 256]);
    assert_eq!(assets.census().missing, 1);
}

#[test]
fn truncation_corruption_and_unknown_version_are_refused() {
    let mut bytes = Writer::new(identity(), 4096)
        .unwrap()
        .finish()
        .unwrap()
        .manifest;
    for i in 0..bytes.len() {
        assert!(Pack::open(&bytes[..i], identity()).is_err());
        bytes[i] ^= 1;
        assert!(Pack::open(&bytes, identity()).is_err());
        bytes[i] ^= 1;
    }
    bytes[8] = 99;
    bytes[9] = 0;
    let err = Pack::open(&bytes, identity()).err().unwrap();
    assert!(matches!(err, Error::Incompatible { .. }));
    assert!(err.to_string().contains("run gemdota2_cooker cook"));
}

#[path = "scenarios/cache.rs"]
mod cache;

#[path = "scenarios/material.rs"]
mod material;

#[path = "scenarios/web.rs"]
mod web;
