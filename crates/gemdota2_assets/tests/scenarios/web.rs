use gemdota2_assets::{
    AssetState, Assets, Epoch, Error, Identity, Link, Pack, SourcePanorama, SourceSound, Tier,
    Writer,
    web::{Budget, bundle_rel_url, check_bundle_http_headers, check_pack_budget, manifest_rel_url},
};

fn identity() -> Identity {
    Identity::new([9; 32], [3; 32], [4; 32], Tier::Bc)
}

#[test]
fn static_http_200_checks_reject_wrong_status_length_and_over_budget() {
    let mut writer = Writer::new(identity(), 16).unwrap();
    let a = Link::from_digest([1; 16]);
    let b = Link::from_digest([2; 16]);
    writer
        .insert(
            a,
            &SourceSound {
                bytes: vec![4; 32].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            b,
            &SourceSound {
                bytes: vec![7; 32].into(),
            },
        )
        .unwrap();
    let encoded = writer.finish().unwrap();
    let pack =
        Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(identity())).unwrap();

    assert!(manifest_rel_url(encoded.root_b3).starts_with("roots/"));
    assert!(manifest_rel_url(encoded.root_b3).ends_with(".gd2m"));

    let mut tight = Budget::FIRST_FRAME;
    tight.decoded_bytes = 1;
    assert!(matches!(
        check_pack_budget(&pack, tight),
        Err(Error::Limit("web decoded payload"))
    ));
    check_pack_budget(&pack, Budget::FIRST_FRAME).unwrap();

    let mut assets = Assets::new(&pack, Epoch::new(12));
    let key_b = pack.key(b).unwrap();
    let req_b = pack.request(key_b, assets.epoch()).unwrap();
    assert!(bundle_rel_url(req_b.digest()).starts_with("blobs/"));
    assert!(bundle_rel_url(req_b.digest()).ends_with(".gd2b"));

    // Reject HTTP 206 or mismatched Content-Length before buffering.
    assert!(check_bundle_http_headers(req_b, 206, req_b.byte_len()).is_err());
    assert!(check_bundle_http_headers(req_b, 200, req_b.byte_len() + 1).is_err());
    check_bundle_http_headers(req_b, 200, req_b.byte_len()).unwrap();

    assets
        .publish(
            pack.decode(req_b, &encoded.bundles[req_b.ordinal()].bytes)
                .unwrap(),
        )
        .unwrap();
    assert!(matches!(assets.get(key_b), AssetState::Ready(_)));
    assert!(matches!(
        assets.get(pack.key(a).unwrap()),
        AssetState::Pending
    ));
}

#[test]
fn requesting_a_page_never_fetches_the_adjacent_audio_bank() {
    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    let panel = Link::from_digest([4; 16]);
    let wave = Link::from_digest([7; 16]);
    writer
        .insert(
            panel,
            &SourcePanorama {
                bytes: vec![5; 100].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            wave,
            &SourceSound {
                bytes: vec![9; 1000].into(),
            },
        )
        .unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.manifest, identity()).unwrap();
    let epoch = Epoch::new(1);
    let only = pack.closure(pack.key(panel).unwrap(), epoch).unwrap();
    assert_eq!(only.len(), 1);
    let audio = pack.request(pack.key(wave).unwrap(), epoch).unwrap();
    assert_ne!(only[0], audio);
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
