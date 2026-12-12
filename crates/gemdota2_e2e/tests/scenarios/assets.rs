use gemdota2_assets::{AssetState, Identity, Link, Pack, SourceModel, Tier, Writer};
use gemdota2_engine::api::{AssetEvent, ClientApp, Clock, Duration};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, expect};
use std::sync::Arc;

#[test]
fn completion_is_an_event_and_a_late_shard_cannot_fill_a_replacement_mount() {
    let identity = Identity::new([1; 32], [2; 32], Tier::Bc);
    let link = Link::<SourceModel>::from_digest([4; 16]);
    let mut writer = Writer::new(identity, 4096).unwrap();
    writer
        .insert(
            link,
            &SourceModel {
                bytes: vec![1, 3, 5],
            },
        )
        .unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Arc::new(Pack::open(&encoded.index, identity).unwrap());
    let key = pack.key(link).unwrap();
    let mut app = ClientApp::new(Session::default());
    let now = Clock::new(Manual::default()).now().unwrap();
    let at = |n| now.after(Duration::from_nanos(n)).unwrap();
    app.assets_event(now, AssetEvent::Mount(pack.clone()))
        .unwrap();
    app.advance_to(now, |_| {}).unwrap();
    let decode = |app: &ClientApp<Session>| {
        let epoch = app.assets().unwrap().epoch();
        let request = pack.request(key, epoch).unwrap();
        pack.decode(request, &encoded.shards[request.ordinal()])
            .unwrap()
    };
    let stale = decode(&app);
    app.assets_event(at(3), AssetEvent::Ready(stale)).unwrap();
    app.assets_event(at(1), AssetEvent::Mount(pack.clone()))
        .unwrap();
    app.advance_to(at(1), |_| {}).unwrap();
    let fresh = decode(&app);
    app.assets_event(at(5), AssetEvent::Ready(fresh)).unwrap();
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
