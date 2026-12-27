//! One server, one player app, no synthetic world snapshots or screenshots.
use super::{appearance::ActorPack, audio::local_call, device::verify_actor, input::overhead, ui};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Audience, Body, ClientMsg, EntityId, EventKind, Fixed, HeroId, Order,
    SlotId, Target, Vec2,
};
use gemdota2_anim as anim;
use gemdota2_audio as sound;
use gemdota2_engine::api::{
    Action, AllyClick, EffectStream, Input, Phase, SceneReader, WorldFrame, ability_key,
};
use gemdota2_particles as fx;
use gemdota2_testkit::{Client, Expected, Install, Server, expect};
use gemdota2_ui::{Pointer, PointerEvent};

const LOCAL: SlotId = SlotId::of::<0>();
const SPELL: AbilityId = AbilityId::BERSERKERS_CALL;

#[test]
fn join_chat_pick_move_attack_and_cast_through_the_live_presentation() {
    let _gpu = super::gpu_permit();
    let server = Server::demo();
    let mut player = server.connect("june");
    player.until("lobby", |app| app.lobby().seats.len() == 2);
    player.act(Input::Chat {
        audience: Audience::All,
        text: "ready?".into(),
    });
    player.until("chat", |app| !app.chat().is_empty());
    let line = &player.app().chat()[0].heard;
    expect(
        (&line.line.body, line.tick),
        Expected::contract(
            "authorized lobby echo",
            (&Body::Text("ready?".into()), None),
        ),
    );

    let mut other = server.connect("march");
    for client in [&mut player, &mut other] {
        client.until("selection", |app| app.phase() == Phase::Selecting);
    }
    ui::inspect_and_lock(&mut player, HeroId::AXE);
    other.act(Input::LockIn(HeroId::PUDGE));
    for client in [&mut player, &mut other] {
        client.until("playing", |app| app.phase() == Phase::Playing);
    }
    let frame = player.frame();
    let templates = [LOCAL, SlotId::of::<1>()]
        .map(|seat| frame.hero(seat).unwrap().observation().template.unwrap());
    ActorPack::cook(templates).deliver(&mut player);
    let mut reader = SceneReader::default();
    let baseline = player.app().next_scene(&mut reader).unwrap();
    expect(
        (baseline.baseline(), baseline.cut().tick),
        Expected::contract("first published scene", (true, 1)),
    );

    let actor = move_and_strike(&mut player, &mut other);
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    click_ability(&mut player);
    follow_cast(&mut player, &mut other, actor);
    let latest = player.app().latest_tick().unwrap().index();
    let mut ticks = Vec::new();
    while let Some(batch) = player.app().next_scene(&mut reader) {
        ticks.push(batch.cut().tick);
    }
    expect(
        ticks,
        Expected::contract(
            "the slow scene consumer missed no cuts",
            (2..=latest).collect(),
        ),
    );
    player.act(Input::Leave);
    other.act(Input::EndTurn);
    player.until("server ended", |app| matches!(app.phase(), Phase::Ended(_)));
}

fn move_and_strike(player: &mut Client, other: &mut Client) -> EntityId {
    let frame = player.frame();
    let actor = frame.hero(LOCAL).unwrap().observation().id;
    let camera = overhead(Vec2::from_ints(7104, 10560));
    let ray = frame
        .picker(&camera, [992, 540], Fixed::from_int(512))
        .unwrap();
    let movement = ray.context(LOCAL, AllyClick::Follow).unwrap();
    let sent = player.act(movement);
    expect(
        sent[0].message(),
        Expected::contract(
            "right-click ground",
            &ClientMsg::Order {
                seq: 1,
                unit: None,
                order: Order::Move {
                    target: dotaoss_proto::NavTarget::Pos(Vec2::from_ints(7120, 10560)),
                },
                seen: Some(dotaoss_proto::Tick::new(1)),
                layout: None,
                queue: dotaoss_proto::QueueMode::Now,
            },
        ),
    );
    Client::step(player, other);

    let now = player.now();
    let frame = player.app().sample(now).unwrap();
    let enemy = frame.hero(SlotId::of::<1>()).unwrap();
    let id = enemy.observation().id;
    let camera = overhead(enemy.observation().pos);
    let art = player.app().appearance(&enemy).unwrap();
    let graph =
        anim::SequenceGraph::read(&heatel::Resource::parse(&art.source.bytes).unwrap()).unwrap();
    let mut boxes = art
        .pick_mesh(
            &graph,
            art.model.levels().next().unwrap(),
            art.model.default_mask,
            "default",
        )
        .unwrap();
    let mut ray = frame
        .picker(&camera, [960, 540], Fixed::from_int(512))
        .unwrap();
    ray.consider(id, &mut boxes, graph.bind_pose(), Fixed::ZERO)
        .unwrap();
    let attack = ray.context(LOCAL, AllyClick::Follow).unwrap();
    let sent = player.act(attack);
    expect(
        sent[0].message(),
        Expected::contract(
            "attack the shown enemy",
            &ClientMsg::Order {
                seq: 2,
                unit: None,
                order: Order::Attack {
                    target: dotaoss_proto::AttackTarget::Unit(id),
                },
                seen: Some(dotaoss_proto::Tick::new(1)),
                layout: None,
                queue: dotaoss_proto::QueueMode::Now,
            },
        ),
    );
    let hits = |client: &Client| {
        client.events().iter().filter(|e|matches!(e, EventKind::Damaged{source:Some(source),target,inflictor:None,..} if *target==id && *source==actor)).count()
    };
    for _ in 0..player.app().rate().unwrap().per_second() {
        Client::step(player, other);
        if hits(player) > 0 {
            break;
        }
    }
    expect(
        hits(player),
        Expected::contract("one normal hit landed before the cast", 1),
    );
    actor
}

fn click_ability(player: &mut Client) {
    let at = player.now();
    let frame = player.app().sample(at).unwrap();
    let abilities = &frame.hero(LOCAL).unwrap().observation().abilities;
    let mut hud = ui::bar(abilities.len());
    super::bind_hud(&mut hud, at, player.app()).unwrap();
    let cursor = hud.ui().viewport().point(851, 973);
    hud.pointer(at, Pointer::Mouse, PointerEvent::Down(cursor))
        .unwrap();
    let press = hud
        .pointer(at, Pointer::Mouse, PointerEvent::Up(cursor))
        .unwrap()
        .unwrap();
    let seen = frame.header().tick;
    let gemdota2_engine::api::HudPress::Ability(press) = press else {
        panic!("expected an ability button")
    };
    let sent = player.act(press.cast(Target::None));
    expect(
        sent[0].message(),
        Expected::contract(
            "displayed stock HUD slot",
            &ClientMsg::Order {
                seq: 4,
                unit: None,
                order: Order::Cast {
                    slot: AbilitySlot::of::<0>(),
                    target: Target::None,
                },
                seen: Some(dotaoss_proto::Tick::new(seen)),
                layout: Some(0),
                queue: dotaoss_proto::QueueMode::Now,
            },
        ),
    );
}

fn follow_cast(player: &mut Client, other: &mut Client, actor: EntityId) {
    let rate = player.app().rate().unwrap();
    let hz = u64::from(rate.per_second());
    let (mut track, catalog, media, follow, name) = local_call(actor, rate);
    let mut effects = EffectStream::default();
    let mut releases = Vec::new();
    let mut sampled = false;
    for _ in 0..rate.per_second() {
        Client::step_observing(player, other, |context| {
            track
                .commits(context, sound::Audience::Player(0), 0, |_| None)
                .unwrap();
            for cast in context
                .casts()
                .filter(|e| e.caster() == actor && e.ability() == SPELL)
            {
                let position = context.view().unwrap().unit(actor).unwrap().pos;
                let fact = cast.fact();
                let start = effects.start(fact, actor, 1, false).unwrap().unwrap();
                releases.push((
                    fact.tick().index(),
                    fact.ordinal(),
                    cast.level(),
                    start,
                    position,
                ));
            }
        });
        let at = player.now();
        let frame = player.app().sample(at).unwrap();
        if !sampled
            && let Some(windup) = frame.windup(actor)
            && windup.age.micros() > 0
        {
            verify_windup(player, &frame, windup);
            sampled = true;
        }
    }
    expect(
        (sampled, releases.len()),
        Expected::contract("one observed windup sample and one cast edge", (true, 1)),
    );
    let (tick, ordinal, level, start, position) = releases.pop().unwrap();
    let since_horn = u64::from(tick - 1);
    expect(
        (level, start.id.get(), start.at.micros()),
        Expected::contract(
            "one root at the displayed ability's first level, demo starts at tick one",
            (Some(1), 1, (since_horn * 1_000_000 / hz) as i64),
        ),
    );
    let onset = sound::Sample(since_horn * 48_000 / hz);
    track
        .commit_until(sound::Sample(onset.0 + 1), &media)
        .unwrap();
    let actual = track
        .commands()
        .iter()
        .filter_map(|cmd| match &cmd.action {
            sound::Action::Start(s) if catalog.name(s.event) == name => {
                Some((cmd.header.at, cmd.header.key.occurrence, s.source))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    expect(
        actual,
        Expected::contract(
            "typed cast sound retains the actual release ordinal and local grant",
            vec![(
                onset,
                (u64::from(tick) << 32) | u64::from(ordinal),
                sound::Source::Follow(follow),
            )],
        ),
    );
    super::audio::verify_pcm(&mut track, &catalog, &media, onset);
    verify_burst(start, position);
}

fn verify_windup(player: &Client, frame: &WorldFrame<'_>, windup: gemdota2_engine::api::Windup) {
    let hero = frame.hero(LOCAL).unwrap();
    let art = player.app().appearance(&hero).unwrap();
    let graph =
        anim::SequenceGraph::read(&heatel::Resource::parse(&art.source.bytes).unwrap()).unwrap();
    let install = Install::open();
    let script = |path| {
        heatel::keyvalues::parse_kv(heatel::keyvalues::text(&install.read(path).unwrap()).unwrap())
            .unwrap()
    };
    let data = script("scripts/npc/npc_abilities.txt");
    let file = script("scripts/npc/heroes/npc_dota_hero_axe.txt");
    let actor = file
        .get("DOTAHeroes")
        .unwrap()
        .get("npc_dota_hero_axe")
        .unwrap();
    let mut book = anim::CastBindings::new(&graph, anim::GestureSlots::new(0, 1, 2).unwrap());
    book.bind(
        ability_key(SPELL),
        data.get("DOTAAbilities").unwrap(),
        actor,
        "axe_berserkers_call",
    )
    .unwrap();
    let binding = hero.cast_binding(&book).unwrap();
    let anim::ActivityLink::Model(activity) = binding.cast else {
        panic!("missing authored activity")
    };
    let variants = graph.variants(activity).unwrap();
    let clip = graph.sequence_named("berserkers_call").unwrap();
    expect(
        (
            windup.ability,
            binding.cast_point(1),
            variants.iter().any(|v| v.sequence == clip),
        ),
        Expected::contract(
            "cast matches the script and installed activity",
            (SPELL, Some(anim::Span(300_000)), true),
        ),
    );
    let inputs = anim::PoseInputs::new(&graph);
    let cycle = windup
        .age
        .cycle(graph.duration(clip, &inputs).unwrap(), false);
    let mut sampler = anim::PoseSampler::new(&graph);
    sampler
        .layer(clip, cycle, anim::Weight::ONE, &inputs)
        .unwrap();
    expect(
        sampler.local() != graph.bind_pose(),
        Expected::contract("observed cast point drives the pose", true),
    );
    verify_actor(player.app(), frame, &graph, sampler.local());
}

fn verify_burst(start: fx::Start, position: Vec2) {
    // Explicit diagnostic hook. The installed program and the level-one
    // radius are independently known. The actual CP recipe still needs a trace.
    let archive = gemdota2_testkit::particles::install();
    let name = archive.hero("axe_beserkers_call");
    let source = archive.read(&name).unwrap();
    let program = fx::bridge::compile(&name, archive).unwrap();
    let mut points = fx::ControlPoints::default();
    points.set_transform(
        fx::CpIndex::ORIGIN,
        fx::Vec3::new(position.x.to_f32(), position.y.to_f32(), 0.),
        fx::Quat::IDENTITY,
    );
    points.set_transform(
        fx::CpIndex::new(1).unwrap(),
        fx::Vec3::splat(315.),
        fx::Quat::IDENTITY,
    );
    let cpu = fx::CpuParticleSim::new(program.definition, start, &points);
    let births = source
        .emitters
        .iter()
        .filter_map(|v| match v.class {
            heatel::particle::Emitter::Instantaneous {
                count: heatel::particle::FloatInput::Literal(count),
                start_time: heatel::particle::FloatInput::Literal(0.),
                ..
            } => Some(count as u64),
            _ => None,
        })
        .sum::<u64>()
        + u64::from(source.initial_particles);
    expect(
        (
            program.coverage.program_complete(),
            cpu.root().counts().emitted,
        ),
        Expected::contract("raw build 6997 root burst at start only", (true, births)),
    );
}
