use gemdota2_assets::{
    AssetState, BulkBytes, Identity, Link, Pack, SourceModel, Tier, Writer,
    pack::bundle::{decode_bundle_wire, pack_decoded_bundle_flat},
    web::{Budget, check_bundle_http_headers, check_pack_budget},
};
use gemdota2_engine::api::{AssetEvent, ClientApp, Clock, Duration};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, expect};
use std::sync::Arc;

#[test]
fn completion_is_an_event_and_a_late_shard_cannot_fill_a_replacement_mount() {
    let identity = Identity::new([9; 32], [1; 32], [2; 32], Tier::Bc);
    let link = Link::<SourceModel>::from_digest([4; 16]);
    let mut writer = Writer::new(identity, 4096).unwrap();
    writer
        .insert(
            link,
            &SourceModel {
                bytes: BulkBytes::from_bytes(&[1, 3, 5]),
            },
        )
        .unwrap();
    let store = writer.finish().unwrap();
    let pack = Arc::new(
        Pack::open_manifest(&store.manifest, Some(store.root_b3), Some(identity)).unwrap(),
    );
    let key = pack.key(link).unwrap();
    let mut app = ClientApp::new(Session::default());
    let now = Clock::new(Manual::default()).now().unwrap();
    let at = |n| now.after(Duration::from_nanos(n)).unwrap();
    app.push_asset(now, AssetEvent::Mount { pack: pack.clone() })
        .unwrap();
    app.advance_to(now, |_| {}).unwrap();
    let decode = |app: &ClientApp<Session>| {
        let epoch = app.assets().unwrap().epoch();
        let request = pack.request(key, epoch).unwrap();
        pack.decode(request, &store.bundles[request.ordinal()].bytes)
            .unwrap()
    };
    let stale = decode(&app);
    app.push_asset(at(3), AssetEvent::Ready(stale)).unwrap();
    app.push_asset(at(1), AssetEvent::Mount { pack: pack.clone() })
        .unwrap();
    app.advance_to(at(1), |_| {}).unwrap();
    let fresh = decode(&app);
    app.push_asset(at(5), AssetEvent::Ready(fresh)).unwrap();
    app.advance_to(at(4), |_| {}).unwrap();
    expect(
        matches!(app.assets().unwrap().get(key), AssetState::Pending),
        Expected::contract("no early publication", true),
    );
    expect(
        app.stale_assets(),
        Expected::contract("foreign epoch discarded", 1),
    );
    app.advance_to(at(5), |_| {}).unwrap();
    let bytes = match app.assets().unwrap().get(key) {
        AssetState::Ready(source) => Some(source.bytes.as_slice()),
        _ => None,
    };
    expect(
        bytes,
        Expected::contract(
            "the replacement mount owns the decoded resource",
            Some([1, 3, 5].as_slice()),
        ),
    );
}

#[test]
fn cas_bundle_responses_share_the_verified_manifest_and_publish_only_at_completion() {
    let identity = Identity::new([9; 32], [3; 32], [7; 32], Tier::Bc);
    let link = Link::<SourceModel>::from_digest([9; 16]);
    let mut writer = Writer::new(identity, 4096).unwrap();
    writer
        .insert(
            link,
            &SourceModel {
                bytes: BulkBytes::from_bytes(&[5, 8, 13]),
            },
        )
        .unwrap();
    let store = writer.finish().unwrap();
    let pack = Arc::new(
        Pack::open_manifest(&store.manifest, Some(store.root_b3), Some(identity)).unwrap(),
    );
    check_pack_budget(&pack, Budget::FIRST_FRAME).unwrap();
    let mut app = ClientApp::new(Session::default());
    let at = Clock::new(Manual::default()).now().unwrap();
    app.push_asset(at, AssetEvent::Mount { pack: pack.clone() })
        .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        std::ptr::eq(app.pack().unwrap(), pack.as_ref()),
        Expected::contract("one validated graph on host and engine", true),
    );
    let key = pack.key(link).unwrap();
    let request = pack.request(key, app.assets().unwrap().epoch()).unwrap();
    let wire = &store.bundles[request.ordinal()].bytes;
    check_bundle_http_headers(request, 200, wire.len()).unwrap();
    let decoded = decode_bundle_wire(
        request.ordinal() as u16,
        Some(request.digest()),
        request.raw_len(),
        request.raw_digest(),
        wire,
    )
    .unwrap();
    let flat = pack_decoded_bundle_flat(request.ordinal() as u16, &decoded).unwrap();
    let completion = pack.decode_flat(request, &flat).unwrap();
    let ready = at.after(Duration::from_nanos(37)).unwrap();
    app.push_asset(ready, AssetEvent::Ready(completion))
        .unwrap();
    expect(
        app.assets().unwrap().census().ready,
        Expected::contract("unpublished transfer", 0),
    );
    app.advance_to(ready, |_| {}).unwrap();
    expect(
        app.assets().unwrap().census().ready,
        Expected::contract("one completed transfer", 1),
    );
}
