use gemdota2_assets::{
    AssetState, Assets, Epoch, Error, Identity, Link, SourceSound, Tier, Writer,
    web::{Budget, Manifest},
};
fn identity() -> Identity {
    Identity::new([3; 32], [4; 32], Tier::Bc)
}

#[test]
fn range_load_rejects_ignored_stale_short_and_over_budget_responses() {
    let mut writer = Writer::new(identity(), 5).unwrap();
    let a = Link::from_digest([1; 16]);
    let b = Link::from_digest([2; 16]);
    writer.insert(a, &SourceSound { bytes: vec![4] }).unwrap();
    writer.insert(b, &SourceSound { bytes: vec![7] }).unwrap();
    let bytes = writer.finish().unwrap();
    let mut file = Vec::new();
    let manifest = bytes.write_web(identity(), &mut file).unwrap();
    let boot = Manifest::decode(&manifest.encode(), identity(), Budget::FIRST_FRAME).unwrap();
    let index = boot.index();
    let span = index.content_range();
    assert_eq!(index.header(), format!("bytes=0-{}", bytes.index.len() - 1));
    assert!(boot.open(200, &span, &bytes.index).is_err());
    assert!(boot.open(206, "bytes 0-1/2", &bytes.index).is_err());
    assert!(boot.open(206, &span, &bytes.index[1..]).is_err());
    let mut small = Budget::FIRST_FRAME;
    small.transfer_bytes = file.len() as u64 - 1;
    assert!(matches!(
        Manifest::decode(&manifest.encode(), identity(), small),
        Err(Error::Limit("web transfer"))
    ));
    small = Budget::FIRST_FRAME;
    small.decoded_bytes = 9;
    assert!(
        Manifest::decode(&manifest.encode(), identity(), small)
            .unwrap()
            .open(206, &span, &bytes.index)
            .is_err()
    );
    let web = boot.open(206, &span, &bytes.index).unwrap();
    let pack = web.pack();
    let mut assets = Assets::new(pack, Epoch::new(12));
    let key = pack.key(b).unwrap();
    let request = pack.request(key, assets.epoch()).unwrap();
    let range = web.range(request).unwrap();
    assert_eq!(range.offset(), (bytes.index.len() + 5) as u64);
    assert!(
        web.decode(request, 206, &range.content_range(), &bytes.shards[0])
            .is_err()
    );
    let fetched = &file[range.offset() as usize..];
    assets
        .publish(
            web.decode(request, 206, &range.content_range(), fetched)
                .unwrap(),
        )
        .unwrap();
    assert!(matches!(assets.get(key), AssetState::Ready(_)));
    assert!(matches!(
        assets.get(pack.key(a).unwrap()),
        AssetState::Pending
    ));
}
