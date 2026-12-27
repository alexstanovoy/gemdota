use dotaoss_proto::{HeroId, SlotId, Team, Vec2, WorldView};
use gemdota2_engine::api::{Clock, InstanceKey, SceneChange, SceneReader, TickRate, Transform};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_testkit::{Expected, Manual, Server, expect};
use std::collections::BTreeMap;

#[test]
fn ordered_cuts_reconstruct_exact_positions_and_revoke_before_slot_reuse() {
    let server = Server::demo();
    let [mut client, _] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut source = client.frame().snapshot().clone();
    let own = source.player(SlotId::of::<0>()).unwrap().unit.unwrap();
    let key = InstanceKey {
        slot: own.index(),
        generation: own.generation(),
    };
    source.units.retain(|unit| unit.id == own);
    let zero = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(TickRate::new(20).unwrap(), Team::Radiant, 1, zero);
    let mut cursor = SceneReader::default();
    let mut mirror = BTreeMap::new();
    let mut stamps = Vec::new();
    let mut starts = Vec::new();
    let mut stops = Vec::new();
    for tick in 1_u32..=5 {
        let mut view = source.clone();
        view.tick = dotaoss_proto::Tick::new(tick);
        let unit = &mut view.units[0];
        unit.pos = Vec2::from_ints(tick as i32, 2);
        if tick >= 4 {
            unit.id = dotaoss_proto::EntityId::new(unit.id.index(), unit.id.generation() + 1);
        }
        if tick == 3 {
            view.units.clear();
        }
        let now = Clock::new(Manual {
            nanos: u64::from(tick) * 50_000_000,
        })
        .now()
        .unwrap();
        ingest_tick(&mut world, now, view, vec![], |_| {}).unwrap();
        if tick == 3 {
            expect(
                world.sample(now).unwrap().unit(own).is_none(),
                Expected::contract("latest revocation hides even a delayed unit", true),
            );
        }
        if tick == 1 || tick == 5 {
            while let Some(batch) = world.next_scene(&mut cursor) {
                let tick = batch.cut().tick;
                stamps.push((batch.baseline(), batch.cut().sequence, tick));
                for change in batch.changes() {
                    match *change {
                        SceneChange::Spawn(instance) => {
                            starts.push((tick, instance.key));
                            mirror.insert(instance.key, instance.transform);
                        }
                        SceneChange::Update(instance) => {
                            *mirror.get_mut(&instance.key).unwrap() = instance.transform;
                        }
                        SceneChange::Revoke(id) => {
                            stops.push((tick, id));
                            mirror.remove(&id).unwrap();
                        }
                    }
                }
                let xy = mirror
                    .values()
                    .map(|t: &Transform| t.xy)
                    .collect::<Vec<_>>();
                let expected = if tick == 3 {
                    vec![]
                } else {
                    vec![[(tick as i32) << 16, 2 << 16]]
                };
                expect(
                    xy,
                    Expected::contract(
                        "synthetic linear path, absent on third observation",
                        expected,
                    ),
                );
            }
        }
    }
    let reused = InstanceKey {
        slot: key.slot,
        generation: key.generation + 1,
    };
    expect(
        stamps,
        Expected::contract(
            "no lost lifecycle edges under delayed consumption",
            vec![
                (true, 0, 1),
                (false, 1, 2),
                (false, 2, 3),
                (false, 3, 4),
                (false, 4, 5),
            ],
        ),
    );
    expect(
        starts,
        Expected::contract("separate generations", vec![(1, key), (4, reused)]),
    );
    expect(
        stops,
        Expected::contract("revoke exactly once", vec![(3, key)]),
    );
    expect(
        world.next_scene(&mut cursor).is_none(),
        Expected::owner("idle publishes nothing", true),
    );
}

#[test]
fn fallen_behind_reader_gets_an_atomic_baseline_then_contiguous_cuts() {
    let mut reader = SceneReader::default();
    let zero = Clock::new(Manual::default()).now().unwrap();
    let mut world = start_live_seat(TickRate::new(10).unwrap(), Team::Radiant, 0, zero);
    for tick in 1..=70 {
        let now = Clock::new(Manual {
            nanos: u64::from(tick) * 100_000_000,
        })
        .now()
        .unwrap();
        let view = WorldView {
            tick: dotaoss_proto::Tick::new(tick),
            viewer: Some(Team::Radiant),
            ..WorldView::default()
        };
        ingest_tick(&mut world, now, view, vec![], |_| {}).unwrap();
        if tick == 1 {
            world.next_scene(&mut reader).unwrap();
        }
    }
    let restart = world.next_scene(&mut reader).unwrap();
    let first = restart.cut().sequence;
    expect(
        (restart.baseline(), first > 1),
        Expected::contract(
            "a cursor overrun requires complete replacement",
            (true, true),
        ),
    );
    let next = world.next_scene(&mut reader).unwrap();
    expect(
        (next.baseline(), next.cut().sequence),
        Expected::contract("continuity restored", (false, first + 1)),
    );
}
