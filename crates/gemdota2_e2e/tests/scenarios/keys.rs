use gemdota2_engine::api::{AbilityKeybind, Chord, Hotkey, KeyError, Keys};
use gemdota2_testkit::{Expected, Install, expect};

#[test]
fn the_installed_template_and_modifier_dependencies_define_each_chord() {
    let list = Install::open().read("cfg/dotakeys.lst").unwrap();
    let cooked = gemdota2_cooker::cook_keymap(&list).unwrap();
    let arrow = Keys::from_keymap(&cooked, Some("ARROW")).unwrap();
    let wasd = Keys::from_keymap(&cooked, Some("WASD")).unwrap();
    for (map, key, action) in [
        (&arrow, "q", Hotkey::Cast(AbilityKeybind::Slot(0))),
        (&arrow, "Alt+Q", Hotkey::Alternate(AbilityKeybind::Slot(0))),
        (&arrow, "R", Hotkey::Cast(AbilityKeybind::Ultimate)),
        (&wasd, "Alt+F", Hotkey::Alternate(AbilityKeybind::Ultimate)),
        (&arrow, "SHIFT+ENTER", Hotkey::AllChat),
        (&arrow, "A", Hotkey::Attack),
        (&wasd, "SPACE", Hotkey::Attack),
        (&arrow, "H", Hotkey::Hold),
        (&arrow, "S", Hotkey::Stop),
    ] {
        expect(
            map.lookup(key.parse().unwrap()),
            Expected::contract(
                "cfg/dotakeys.lst template and declared dependency",
                Some(action),
            ),
        );
    }
    expect(
        Keys::from_keymap(&cooked, Some("missing")).err(),
        Expected::contract("no replacement template", Some(KeyError::Template)),
    );
}

#[test]
fn rebinding_an_ability_moves_its_derived_chord_and_rejects_ambiguous_input() {
    let data=br#""DOTAKeys"{
        "Templates"{"LOCAL"{"Keys"{"AbilityPrimary1"{"Key" "G"}"HeroStop"{"Key" "V"}}}}
        "Commands"{"Abilities"{"AbilityPrimary1AutoCast"{"Dependency" "AbilityPrimary1" "DependencyModifier" "ALT"}}}
    }"#;
    let cooked = gemdota2_cooker::cook_keymap(data).unwrap();
    let map = Keys::from_keymap(&cooked, Some("LOCAL")).unwrap();
    expect(
        map.lookup("Alt+G".parse().unwrap()),
        Expected::contract(
            "current dependency",
            Some(Hotkey::Alternate(AbilityKeybind::Slot(0))),
        ),
    );
    expect(
        map.lookup("Alt+Q".parse().unwrap()),
        Expected::contract("previous chord unbound", None),
    );
    for text in ["Alt+Alt+Q", "Untrusted+Q", "Q\n", "Alt+", ""] {
        expect(
            text.parse::<Chord>(),
            Expected::contract(
                "one physical key with known modifiers",
                Err(KeyError::Chord),
            ),
        );
    }
    let conflict = br#""DOTAKeys"{"Templates"{"LOCAL"{"Keys"{"HeroMove" "K" "HeroAttack" "K"}}}}"#;
    let cooked_conflict = gemdota2_cooker::cook_keymap(conflict).unwrap();
    expect(
        Keys::from_keymap(&cooked_conflict, Some("LOCAL")).err(),
        Expected::contract(
            "same physical input has two intents",
            Some(KeyError::Conflict),
        ),
    );
}

#[test]
fn a_literal_backslash_key_does_not_consume_the_next_binding() {
    let bytes = br#""DOTAKeys" { "Templates" { "TEST" { "Keys" {
        "HeroHold" {
            "Key" "\"
        }
        "HeroStop" { "Key" "S" }
    } } } }"#;
    let cooked = gemdota2_cooker::cook_keymap(bytes).unwrap();
    let keys = Keys::from_keymap(&cooked, Some("TEST")).unwrap();
    expect(
        keys.lookup("\\".parse().unwrap()),
        Expected::contract("literal backslash binder", Some(Hotkey::Hold)),
    );
    expect(
        keys.lookup("S".parse().unwrap()),
        Expected::contract("independent next binder", Some(Hotkey::Stop)),
    );
}

fn router() -> gemdota2_engine::api::InputRouter {
    gemdota2_engine::api::InputRouter::new(super::load_keys("ARROW"))
}

#[test]
fn alt_ability_toggles_autocast_via_the_installed_key_and_live_admission() {
    use dotaoss_proto::{AbilityId, AbilitySlot, ClientMsg, HeroId, Order, SlotId};
    use gemdota2_engine::api::{Action, Input, KeyRoute};
    use gemdota2_testkit::{Client, Server};
    let mut router = router();
    let server = Server::demo();
    let [mut player, mut opponent] = server.playing([HeroId::VIPER, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
    for _ in 0..4 {
        Client::step(&mut player, &mut opponent);
    }
    let frame = player.frame();
    let button = &frame
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .abilities[0];
    let before = button.on;
    let seen = frame.header().tick;
    expect(
        button.id,
        Expected::contract("Viper first slot", AbilityId::POISON_ATTACK),
    );
    let KeyRoute::Issue(input) = router
        .press("Alt+Q".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap()
    else {
        panic!("expected the advertised autocast action")
    };
    let out = player.act(input);
    expect(
        out[0].message(),
        Expected::owner(
            "Alt+Q toggles autocast",
            &ClientMsg::Order {
                seq: 2,
                unit: None,
                queue: dotaoss_proto::QueueMode::Now,
                seen: Some(dotaoss_proto::Tick::new(seen)),
                layout: Some(0),
                order: Order::ToggleAuto {
                    slot: AbilitySlot::of::<0>(),
                },
            },
        ),
    );
    for _ in 0..4 {
        Client::step(&mut player, &mut opponent);
    }
    let on = player
        .frame()
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .abilities[0]
        .on;
    expect(
        on,
        Expected::contract("one server-confirmed toggle", !before),
    );
}

#[test]
fn targeting_rechecks_the_disclosed_slot_at_release_and_consumes_cancellation() {
    use dotaoss_proto::{Aim, Fixed, HeroId, SlotId, Team, Vec2};
    use gemdota2_engine::api::{Duration, InputError, KeyRoute};
    use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
    use gemdota2_testkit::Server;
    let mut router = router();
    let server = Server::demo();
    let [mut player, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let rate = player.app().rate().unwrap();
    let mut view = player.frame().snapshot().clone();
    let at = player.now();
    let mut world = start_live_seat(rate, Team::Radiant, 1, at);
    ingest_tick(&mut world, at, view.clone(), vec![], |_| {}).unwrap();
    let frame = world.sample(at).unwrap();
    let start = router
        .press("W".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap();
    expect(
        matches!(start, KeyRoute::Aim(Aim::Unit)),
        Expected::contract("arm a unit-targeted spell", true),
    );
    let actor = frame.hero(SlotId::of::<0>()).unwrap().observation().id;
    view.tick = view.tick.next().unwrap();
    let unit = view.units.iter_mut().find(|u| u.id == actor).unwrap();
    let epoch = unit.ability_layout_epoch() + 2;
    unit.set_ability_layout_epoch(epoch);
    ingest_tick(&mut world, at, view, vec![], |_| {}).unwrap();
    let next = world
        .sample(at.after(Duration::from_nanos(500_000_000)).unwrap())
        .unwrap();
    let camera = super::input::overhead(Vec2::from_ints(7200, 10500));
    let ray = next
        .picker(&camera, [960, 540], Fixed::from_int(512))
        .unwrap();
    expect(
        router.release(&ray).err(),
        Expected::contract(
            "same spell ID after a rebind is stale",
            Some(InputError::ChangedBinding),
        ),
    );
    expect(
        router.release(&ray).unwrap().is_none(),
        Expected::contract("a stale command cannot leak into another click", true),
    );
    let attack = router
        .press("A".parse().unwrap(), &next, SlotId::of::<0>())
        .unwrap();
    expect(
        matches!(attack, KeyRoute::Aim(_)),
        Expected::owner("attack waits for the pointer", true),
    );
    router.cancel();
    expect(
        router.release(&ray).unwrap().is_none(),
        Expected::owner("cancellation consumes the pending intent", true),
    );
}

#[test]
fn an_armed_slot_cannot_be_retargeted_to_a_different_spell_even_if_a_revision_is_missing() {
    use dotaoss_proto::{AbilityId, Fixed, HeroId, SlotId, Team, Vec2};
    use gemdota2_engine::api::{Duration, InputError, KeyRoute};
    use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
    use gemdota2_testkit::Server;
    let server = Server::demo();
    let [mut player, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut view = player.frame().snapshot().clone();
    let at = player.now();
    let mut world = start_live_seat(player.app().rate().unwrap(), Team::Radiant, 1, at);
    ingest_tick(&mut world, at, view.clone(), vec![], |_| {}).unwrap();
    let frame = world.sample(at).unwrap();
    let mut router = router();
    let result = router
        .press("W".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap();
    expect(
        matches!(result, KeyRoute::Aim(_)),
        Expected::contract("arm the first displayed W", true),
    );
    let actor = frame.hero(SlotId::of::<0>()).unwrap().observation().id;
    view.tick = view.tick.next().unwrap();
    let slot = &mut view
        .units
        .iter_mut()
        .find(|u| u.id == actor)
        .unwrap()
        .abilities[1];
    slot.id = AbilityId::POISON_ATTACK;
    ingest_tick(&mut world, at, view, vec![], |_| {}).unwrap();
    let frame = world
        .sample(at.after(Duration::from_nanos(300_000_000)).unwrap())
        .unwrap();
    let camera = super::input::overhead(Vec2::from_ints(7104, 10560));
    let ray = frame
        .picker(&camera, [960, 540], Fixed::from_int(512))
        .unwrap();
    expect(
        router.release(&ray).err(),
        Expected::contract(
            "ID mismatch precedes aim shape checks",
            Some(InputError::ChangedBinding),
        ),
    );
}
