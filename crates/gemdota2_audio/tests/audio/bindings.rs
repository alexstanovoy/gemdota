use crate::support::Install;
use gemdota2_audio::*;
use std::sync::Arc;

#[test]
#[ignore = "requires original build 7029 archives"]
fn all_definition_tables_account_for_every_row_and_bind_installed_facts() {
    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let (mut cook, mut map) = (Cooker::default(), Bindings::read(&mut read).unwrap());
    let stats = map.inventory();
    assert_eq!(stats.heroes, 128);
    assert_eq!(stats.items, 566);
    assert_eq!(stats.hero_abilities, 1323);
    assert_eq!(stats.authored_abilities, 545);
    assert_eq!(stats.authored_items, 2);
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    map.load(&mut cook, &mut read).unwrap();
    eprintln!(
        "inventory {stats:?}; loaded events={} programs={}",
        cook.graph.event_names().len(),
        cook.graph.stack_names().len()
    );
    assert_eq!(stats.units, 359);
    assert_eq!(stats.shared_abilities, 675);
    assert_eq!(map.definitions(Definition::Ability).count(), 1323);
    assert_eq!(map.definitions(Definition::Item).count(), 566);
    for kind in [
        Definition::Hero,
        Definition::Ability,
        Definition::SharedAbility,
        Definition::Item,
    ] {
        for trigger in [
            Trigger::AbilityCast,
            Trigger::ItemUsed,
            Trigger::AttackLaunched,
            Trigger::Death,
        ] {
            let n = map.definitions(kind).count() - map.unbound(kind, trigger).count();
            if n > 0 {
                eprintln!("{kind:?} {trigger:?}: {n}");
            }
        }
    }
    for miss in &map.missing {
        eprintln!("missing {:?} {} {}", miss.trigger, miss.subject, miss.event);
    }
    let coverage = map.coverage();
    assert_eq!(coverage[&Trigger::RuneActivated], 9);
    assert_eq!(coverage[&Trigger::ItemPickup], 14);
    assert_eq!(coverage[&Trigger::ItemDrop], 14);
    assert_eq!(coverage[&Trigger::WorldDrop], 14);
    for (kind, name, expected) in [
        (
            Trigger::AbilityCast,
            "pudge_meat_hook",
            "Hero_Pudge.AttackHookExtend",
        ),
        (
            Trigger::Contact,
            "pudge_meat_hook",
            "Hero_Pudge.AttackHookImpact",
        ),
        (
            Trigger::AbilityCast,
            "phoenix_supernova",
            "Hero_Phoenix.SuperNova.Begin",
        ),
        (
            Trigger::AbilityCast,
            "faceless_void_chronosphere",
            "Hero_FacelessVoid.Chronosphere",
        ),
        (
            Trigger::AbilityCast,
            "legion_commander_duel",
            "Hero_LegionCommander.Duel",
        ),
        (
            Trigger::AbilityKill,
            "axe_culling_blade",
            "Hero_Axe.Culling_Blade_Success",
        ),
        (
            Trigger::ItemUsed,
            "item_blink",
            "DOTA_Item.BlinkDagger.Activate",
        ),
        (
            Trigger::AttackLaunched,
            "npc_dota_hero_axe",
            "Hero_Axe.Attack",
        ),
        (Trigger::Interface, "shop_open", "Shop.PanelUp"),
        (Trigger::RuneActivated, "haste", "Rune.Haste"),
    ] {
        assert_eq!(map.events(kind, name).next(), Some(expected), "{name}");
    }
    assert!(
        map.events(Trigger::AbilityCast, "axe_culling_blade")
            .next()
            .is_none()
    );
    let routing = Routing::read(&read("scripts/soundmixers.txt").unwrap(), None).unwrap();
    let bank = Arc::new(Catalog::compile(&cook.graph, routing, map.roots()).unwrap());
    let hooks = map.bind(&bank).unwrap();
    eprintln!(
        "fact table: {:?}, compiled events {} clips {}",
        map.coverage(),
        bank.event_count(),
        bank.clips().len()
    );
    let mut media = Media::new(8 << 20);
    let id = bank.event("General.Coins").unwrap();
    for clip in bank.files(id) {
        media
            .insert(clip, Clip::decode(&read(bank.path(clip)).unwrap()).unwrap())
            .unwrap();
    }
    let mut engine = AudioEngine::new(
        bank,
        Epoch::default(),
        Perspective::Player { seat: 2, team: 0 },
        Seed {
            match_id: 1,
            perspective: 2,
        },
        Sample(0),
        AudioTime::default(),
    );
    let trigger = hooks.lookup(Trigger::GoldAward, "").unwrap();
    for seat in 1..=2 {
        let request = Request {
            epoch: Epoch::default(),
            key: Key {
                occurrence: seat as u64,
                ..Default::default()
            },
            at: Time::Ui(Sample(0)),
            audience: Audience::Player(seat),
            source: Some(Source::Listener),
        };
        hooks.fire(&mut engine, trigger, request).unwrap();
    }
    engine.advance(Sample(1), &media).unwrap();
    assert_eq!(engine.commands().len(), 1);
    assert_eq!(engine.commands()[0].header.key.occurrence, 2);
    assert!(matches!(engine.commands()[0].action,Action::Start(s) if s.event==id));
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn projection_layers_route_duel_and_a_disclosed_rupture_target_without_naming_the_hidden_caster() {
    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let mut map = Bindings::read(&mut read).unwrap();
    let mut cook = Cooker::default();
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    map.load(&mut cook, &mut read).unwrap();
    for row in &map.missing {
        if row.trigger != Trigger::AbilityCast {
            eprintln!(
                "unavailable {:?} {} {}",
                row.trigger, row.subject, row.event
            );
        }
    }
    let bank = Arc::new(Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap());
    let hooks = map.bind(&bank).unwrap();
    let roles = hooks
        .registry([
            (1, "legion_commander_duel"),
            (2, "bloodseeker_rupture"),
            (3, "no_binding_in_install"),
        ])
        .unwrap();
    assert!(roles.get(&3).unwrap().is_empty());
    assert!(roles.get(&4).is_none());
    let duel = roles.hook(&1, Trigger::AbilityCast).unwrap();
    let rupture = roles.hook(&2, Trigger::AbilityCast).unwrap();
    let mut media = Media::new(4096);
    for key in ["legion_commander_duel", "bloodseeker_rupture"] {
        for name in map.events(Trigger::AbilityCast, key) {
            for clip in bank.files(bank.event(name).unwrap()) {
                if media.get(clip).is_none() {
                    media
                        .insert(clip, Clip::pcm(SAMPLE_RATE, 1, vec![1.; 64]).unwrap())
                        .unwrap();
                }
            }
        }
    }
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Player { seat: 1, team: 2 },
        Seed {
            match_id: 3,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let own = Source::WorldPoint(Point([1_000_000, 0, 0]));
    let request = Request {
        epoch: Epoch::default(),
        key: Key {
            occurrence: 1,
            ..Default::default()
        },
        at: Time::Ui(Sample(0)),
        audience: Audience::Public,
        source: Some(own),
    };
    hooks
        .fire_at(
            &mut e,
            duel,
            request,
            Origins {
                caster: Some(own),
                ..Default::default()
            },
        )
        .unwrap();
    let mut request = request;
    request.key.occurrence = 2;
    request.source = None;
    assert_eq!(
        hooks.fire(&mut e, rupture, request),
        Err(Error::OriginsRequired)
    );
    let target = Source::WorldPoint(Point([-1_000_000, 0, 0]));
    hooks
        .fire_at(
            &mut e,
            rupture,
            request,
            Origins {
                target: Some(target),
                ..Default::default()
            },
        )
        .unwrap();
    e.advance(Sample(1), &media).unwrap();
    let events: Vec<_> = e
        .commands()
        .iter()
        .filter_map(|c| match c.action {
            Action::Start(s) => Some((bank.name(s.event).to_ascii_lowercase(), s.source)),
            _ => None,
        })
        .collect();
    assert_eq!(
        events,
        [
            ("hero_legioncommander.duel".into(), own),
            ("hero_legioncommander.duel.cast".into(), own),
            ("hero_bloodseeker.rupture".into(), target),
        ]
    );
    eprintln!(
        "direct {:?} events {} clips {}",
        map.coverage(),
        bank.event_count(),
        bank.clips().len()
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn homing_and_sibling_active_items_bind_stock_cast_target_and_proc_events() {
    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let (mut cook, mut map) = (Cooker::default(), Bindings::read(&mut read).unwrap());
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    map.load(&mut cook, &mut read).unwrap();
    for (trigger, key, expected) in [
        (
            Trigger::ItemUsed,
            "item_ethereal_blade",
            "DOTA_Item.EtherealBlade.Activate",
        ),
        (
            Trigger::ItemOutcome,
            "item_ethereal_blade",
            "DOTA_Item.EtherealBlade.Target",
        ),
        (
            Trigger::ItemUsed,
            "item_rod_of_atos",
            "DOTA_Item.RodOfAtos.Cast",
        ),
        (
            Trigger::ItemOutcome,
            "item_rod_of_atos",
            "DOTA_Item.RodOfAtos.Target",
        ),
        (Trigger::ItemUsed, "item_gungir", "Item.Gleipnir.Cast"),
        (Trigger::ItemOutcome, "item_gungir", "Item.Gleipnir.Target"),
        (
            Trigger::ItemUsed,
            "item_nullifier",
            "DOTA_Item.Nullifier.Cast",
        ),
        (
            Trigger::ItemOutcome,
            "item_nullifier",
            "DOTA_Item.Nullifier.Target",
        ),
        (Trigger::ItemUsed, "item_harpoon", "Item.Harpoon.Cast"),
        (Trigger::ItemOutcome, "item_harpoon", "Item.Harpoon.Target"),
        (
            Trigger::ItemUsed,
            "item_crippling_crossbow",
            "item_crippling_crossbow.cast",
        ),
        (
            Trigger::ItemOutcome,
            "item_crippling_crossbow",
            "item_crippling_crossbow.target",
        ),
        (
            Trigger::ItemAlly,
            "item_hurricane_pike",
            "DOTA_Item.ForceStaff.Activate",
        ),
        (
            Trigger::ItemEnemy,
            "item_hurricane_pike",
            "DOTA_Item.HurricanePike.Activate",
        ),
        (
            Trigger::ItemUsed,
            "item_spirit_vessel",
            "DOTA_Item.SpiritVessel.Cast",
        ),
        (
            Trigger::ItemAlly,
            "item_spirit_vessel",
            "DOTA_Item.SpiritVessel.Target.Ally",
        ),
        (
            Trigger::ItemEnemy,
            "item_spirit_vessel",
            "DOTA_Item.SpiritVessel.Target.Enemy",
        ),
        (
            Trigger::ItemProc,
            "item_phylactery",
            "Item.Phylactery.Target",
        ),
        (Trigger::ItemProc, "item_caduceus", "Item.Phylactery.Target"),
    ] {
        let events: Vec<&str> = map.events(trigger, key).collect();
        assert!(
            events.contains(&expected),
            "{trigger:?} {key}: expected {expected}, got {events:?}"
        );
    }
    assert!(
        map.events(Trigger::ItemUsed, "item_hurricane_pike")
            .next()
            .is_none(),
        "item_hurricane_pike splits ally ForceStaff vs enemy HurricanePike"
    );
}
