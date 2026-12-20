use gemdota2_assets::{
    AssetState, Assets, Epoch, Error, Identity, Link, SourceSound, Tier, Writer,
    web::{Budget, Manifest},
};
fn identity() -> Identity {
    Identity::new([9; 32], [3; 32], [4; 32], Tier::Bc)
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
    let stale_cooker = Identity::new([8; 32], [3; 32], [4; 32], Tier::Bc);
    assert!(matches!(
        Manifest::decode(&manifest.encode(), stale_cooker, Budget::FIRST_FRAME),
        Err(Error::Identity { .. })
    ));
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

#[test]
fn requesting_a_page_never_fetches_the_adjacent_audio_bank() {
    use gemdota2_assets::SourcePanorama;
    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    let panel = Link::from_digest([4; 16]);
    let wave = Link::from_digest([7; 16]);
    writer
        .insert(
            panel,
            &SourcePanorama {
                bytes: vec![5; 100],
            },
        )
        .unwrap();
    writer
        .insert(
            wave,
            &SourceSound {
                bytes: vec![9; 1000],
            },
        )
        .unwrap();
    let mut content = Vec::new();
    let packed = writer.finish().unwrap();
    let manifest = packed.write_web(identity(), &mut content).unwrap();
    let range = manifest.index();
    let bundle = manifest
        .open(206, &range.content_range(), &packed.index)
        .unwrap();
    let epoch = Epoch::new(1);
    let pack = bundle.pack();
    let only = pack.closure(pack.key(panel).unwrap(), epoch).unwrap();
    assert_eq!(only.len(), 1);
    let audio = pack.request(pack.key(wave).unwrap(), epoch).unwrap();
    assert_ne!(only[0], audio);
    let ready = bundle.range(only[0]).unwrap();
    assert_eq!(
        ready.byte_len() + range.byte_len() + bundle.range(audio).unwrap().byte_len(),
        content.len()
    );
}

#[test]
fn the_adapter_must_support_the_selected_delivery_tier_before_fetch() {
    use gemdota2_assets::{Compression, Target};
    let mut formats = Compression {
        bc: true,
        astc: true,
        etc2: true,
    };
    assert_eq!(formats.tier(Target::Desktop).unwrap(), Tier::Bc);
    assert_eq!(formats.tier(Target::Mobile).unwrap(), Tier::Astc);
    formats.astc = false;
    assert_eq!(formats.tier(Target::Mobile).unwrap(), Tier::Etc2);
    formats.etc2 = false;
    assert!(formats.tier(Target::Mobile).is_err());
    formats.bc = false;
    assert!(formats.tier(Target::Desktop).is_err());
}
