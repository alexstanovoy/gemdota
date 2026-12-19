use gemdota2_assets::{AssetState, Identity, Link, Pack, SourceModel, Tier, Writer};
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
    app.push_asset(
        now,
        AssetEvent::Mount {
            pack: pack.clone(),
            descriptor: None,
        },
    )
    .unwrap();
    app.advance_to(now, |_| {}).unwrap();
    let decode = |app: &ClientApp<Session>| {
        let epoch = app.assets().unwrap().epoch();
        let request = pack.request(key, epoch).unwrap();
        pack.decode(request, &encoded.shards[request.ordinal()])
            .unwrap()
    };
    let stale = decode(&app);
    app.push_asset(at(3), AssetEvent::Ready(stale)).unwrap();
    app.push_asset(
        at(1),
        AssetEvent::Mount {
            pack: pack.clone(),
            descriptor: None,
        },
    )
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
fn range_responses_share_the_verified_index_and_publish_only_at_completion() {
    use gemdota2_assets::web::{Budget, Manifest};
    let identity = Identity::new([9; 32], [3; 32], [7; 32], Tier::Bc);
    let link = Link::<SourceModel>::from_digest([9; 16]);
    let mut writer = Writer::new(identity, 4096).unwrap();
    writer
        .insert(
            link,
            &SourceModel {
                bytes: vec![5, 8, 13],
            },
        )
        .unwrap();
    let bytes = writer.finish().unwrap();
    let mut file = Vec::new();
    let manifest = bytes.write_web(identity, &mut file).unwrap();
    let manifest = Manifest::decode(&manifest.encode(), identity, Budget::FIRST_FRAME).unwrap();
    let range = manifest.index();
    let web = manifest
        .open(206, &range.content_range(), &file[..range.byte_len()])
        .unwrap();
    let mut app = ClientApp::new(Session::default());
    let at = Clock::new(Manual::default()).now().unwrap();
    app.push_asset(
        at,
        AssetEvent::Mount {
            pack: web.shared(),
            descriptor: None,
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        std::ptr::eq(app.pack().unwrap(), web.pack()),
        Expected::contract("one validated graph on host and engine", true),
    );
    let key = web.pack().key(link).unwrap();
    let request = web
        .pack()
        .request(key, app.assets().unwrap().epoch())
        .unwrap();
    let range = web.range(request).unwrap();
    let payload = &file[range.offset() as usize..];
    let completion = web
        .decode(request, 206, &range.content_range(), payload)
        .unwrap();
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
