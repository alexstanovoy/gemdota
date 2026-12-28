use crate::support::Install;
use gemdota2_audio::*;

fn table() -> (Bindings, Cooker) {
    let src = Install::open();
    let mut read = |p: &str| src.read(p);
    let mut cook = Cooker::default();
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    let mut rows = Bindings::read(&mut read).unwrap();
    rows.load(&mut cook, &mut read).unwrap();
    (rows, cook)
}

#[test]
#[ignore = "requires the build 6997 install"]
fn a_dispenser_and_a_stance_switch_require_the_disclosed_result_not_the_next_view() {
    let (map, cook) = table();
    let bank = Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap();
    let hooks = map.bind(&bank).unwrap();
    let ids = hooks
        .registry([(1, "item_ward_dispenser"), (2, "kez_switch_weapons")])
        .unwrap();
    assert!(ids.hook(&1, Trigger::ItemUsed).is_none());
    assert!(ids.hook(&2, Trigger::AbilityCast).is_none());
    assert!(hooks.result("withheld").is_none());
    for (id, key, mode, sound) in [
        (
            1,
            "item_ward_dispenser",
            "item_ward_observer",
            "DOTA_Item.ObserverWard.Activate",
        ),
        (
            1,
            "item_ward_dispenser",
            "item_ward_sentry",
            "DOTA_Item.SentryWard.Activate",
        ),
        (2, "kez_switch_weapons", "sai", "Hero_Kez.SwitchWeapon.Sai"),
        (
            2,
            "kez_switch_weapons",
            "katana",
            "Hero_Kez.SwitchWeapon.Katana",
        ),
    ] {
        let edge = hooks.result(mode).unwrap();
        assert_eq!(map.events(edge, key).collect::<Vec<_>>(), [sound]);
        assert!(ids.hook(&id, edge).is_some());
        assert!(ids.hook(&(3 - id), edge).is_none());
        assert_eq!(map.bindings(edge, key)[0].origin, Origin::Caster);
        assert!(!bank.silent(bank.event(sound).unwrap()));
    }
}

#[test]
#[ignore = "requires the build 6997 install"]
fn high_use_item_and_channel_observations_bind_their_disclosed_origin() {
    let (map, cook) = table();
    for (edge, key, event, source) in [
        (
            Trigger::ChannelStart,
            "ability_lamp_use",
            "Lantern.Channel",
            Origin::Caster,
        ),
        (
            Trigger::TreeCut,
            "item_quelling_blade",
            "Tree.CutDown",
            Origin::Point,
        ),
        (
            Trigger::TreePlanted,
            "item_branches",
            "Tree.GrowBack",
            Origin::Point,
        ),
        (
            Trigger::ItemUsed,
            "item_mana_draught",
            "item_mana_draught.cast",
            Origin::Supplied,
        ),
        (
            Trigger::ItemUsed,
            "item_hand_of_midas",
            "DOTA_Item.Hand_Of_Midas",
            Origin::Caster,
        ),
        (
            Trigger::ItemUsed,
            "item_essence_distiller",
            "item_essence_distiller.cast",
            Origin::Supplied,
        ),
        (
            Trigger::ItemUsed,
            "item_helm_of_the_dominator",
            "DOTA_Item.HotD.Activate",
            Origin::Target,
        ),
        (
            Trigger::ItemUsed,
            "item_disperser",
            "Item.Disperser.Cast",
            Origin::Caster,
        ),
    ] {
        let rows = map.bindings(edge, key);
        assert_eq!(rows.len(), 1, "{key}");
        assert_eq!((&*rows[0].event, rows[0].origin), (event, source));
        assert!(
            cook.graph
                .resolve(event)
                .unwrap()
                .unwrap()
                .tracks()
                .any(|track| track.files().next().is_some())
        );
    }
    assert!(
        map.events(Trigger::ItemUsed, "item_quelling_blade")
            .next()
            .is_none()
    );
    assert!(
        map.events(Trigger::AbilityCast, "ability_lamp_use")
            .next()
            .is_none()
    );
}

#[test]
#[ignore = "requires the build 6997 install"]
fn a_target_hit_can_play_without_the_caster_but_each_pulse_has_one_owner() {
    let (map, cook) = table();
    let bank = std::sync::Arc::new(
        Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap(),
    );
    let clips = map.roots().collect::<Vec<_>>();
    let hooks = map.bind(&bank).unwrap();
    let mut media = Media::new(1 << 20);
    for (role, key, event) in [
        (Trigger::Damaged, "item_bfury", "DOTA_Item.BattleFury"),
        (
            Trigger::Damaged,
            "miniboss_reflect",
            "Miniboss.Tormenter.Target",
        ),
        (
            Trigger::Damaged,
            "sven_great_cleave",
            "Hero_Sven.GreatCleave",
        ),
        (
            Trigger::Damaged,
            "bristleback_quill_spray",
            "Hero_Bristleback.QuillSpray.Target",
        ),
        (
            Trigger::Damaged,
            "juggernaut_blade_fury",
            "Hero_Juggernaut.BladeFury.Impact",
        ),
        (Trigger::Damaged, "pudge_dismember", "Hero_Pudge.Dismember"),
        (
            Trigger::ChainJump,
            "item_maelstrom",
            "Item.Maelstrom.Chain_Lightning.Jump",
        ),
        (
            Trigger::ItemProc,
            "item_gunpowder_gauntlets",
            "item_gunpowder_gauntlet",
        ),
    ] {
        assert!(clips.contains(&event), "{key}");
        let binding = &map.bindings(role, key)[0];
        assert_eq!((&*binding.event, binding.origin), (event, Origin::Target));
        for id in bank.files(bank.event(event).unwrap()) {
            if media.get(id).is_none() {
                media
                    .insert(id, Clip::pcm(SAMPLE_RATE, 1, vec![0.125; 16]).unwrap())
                    .unwrap();
            }
        }
    }
    for key in [
        "primal_beast_trample",
        "pangolier_shield_crash",
        "roshan_slam",
    ] {
        assert!(hooks.lookup(Trigger::Pulse, key).is_some());
        assert_eq!(hooks.lookup(Trigger::Damaged, key), None);
    }
    assert_eq!(hooks.lookup(Trigger::Damaged, "item_maelstrom"), None);
    assert_eq!(
        hooks.lookup(Trigger::Damaged, "item_gunpowder_gauntlets"),
        None
    );
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 2,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let hit = hooks.lookup(Trigger::Damaged, "item_bfury").unwrap();
    let request = Request {
        epoch: Epoch::default(),
        key: Key::default(),
        at: Time::Ui(Sample(0)),
        source: None,
        audience: Audience::Public,
    };
    let target = Source::WorldPoint(Point([650000, 0, 0]));
    hooks
        .fire_at(
            &mut e,
            hit,
            request,
            Origins {
                caster: Some(Source::Listener),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(e.pending_count(), 0);
    hooks
        .fire_at(
            &mut e,
            hit,
            request,
            Origins {
                target: Some(target),
                ..Default::default()
            },
        )
        .unwrap();
    e.advance(Sample(1), &media).unwrap();
    let Action::Start(start) = e.commands()[0].action else {
        panic!("missing first authorized hit")
    };
    assert_eq!(
        (start.source, bank.name(start.event)),
        (target, "DOTA_Item.BattleFury")
    );
}

#[test]
#[ignore = "requires the build 6997 install"]
fn phase_and_qualified_edges_resolve_stock_layers_without_installing_cosmetic_defaults() {
    let (map, cook) = table();
    let bank = Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap();
    let hooks = map.bind(&bank).unwrap();
    for line in include_str!("../../data/edges_disclosed.tsv")
        .lines()
        .filter(|s| !s.starts_with('#'))
    {
        let fields: Vec<_> = line.split('\t').collect();
        let event = bank
            .event(fields[2])
            .unwrap_or_else(|| panic!("missing stock program {}", fields[2]));
        assert!(!bank.silent(event), "{line}");
        assert!(bank.files(event).next().is_some(), "{line}");
    }
    assert_eq!(
        map.events(Trigger::CastStart, "beastmaster_hawk_dive")
            .next(),
        Some("Hero_Beastmaster.Hawk.Reveal")
    );
    assert!(
        hooks
            .lookup(Trigger::AbilityCast, "beastmaster_hawk_dive")
            .is_none()
    );
    assert_eq!(
        map.events(Trigger::PointStrike, "nevermore_shadowraze3")
            .next(),
        Some("Hero_Nevermore.Shadowraze")
    );
    let key = "item_berserkers_sabatons";
    assert!(hooks.lookup(Trigger::ItemUsed, key).is_none());
    assert_eq!(
        map.events(hooks.result("on").unwrap(), key)
            .collect::<Vec<_>>(),
        ["DOTA_Item.PhaseBoots.Activate", "DOTA_Item.Armlet.Activate"]
    );
    assert_eq!(
        map.events(hooks.result("off").unwrap(), key)
            .collect::<Vec<_>>(),
        ["DOTA_Item.Armlet.DeActivate"]
    );
}

#[test]
#[ignore = "requires the build 6997 install"]
fn a_bash_and_a_pierce_need_their_own_disclosed_proc_and_class() {
    let (map, cook) = table();
    let bank = Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap();
    let hooks = map.bind(&bank).unwrap();
    let melee = hooks.result("melee").unwrap();
    let ranged = hooks.result("ranged").unwrap();
    for (trigger, key, event) in [
        (melee, "item_monkey_king_bar", "DOTA_Item.MKB.melee"),
        (ranged, "item_monkey_king_bar", "DOTA_Item.MKB.ranged"),
        (ranged, "item_witch_blade", "Item.WitchBlade.Target.Ranged"),
        (Trigger::ItemProc, "item_basher", "DOTA_Item.SkullBasher"),
        (Trigger::AbilityProc, "roshan_bash", "Roshan.Bash"),
        (
            Trigger::AbilityCrit,
            "juggernaut_blade_dance",
            "Hero_Juggernaut.BladeDance",
        ),
        (
            Trigger::Healed,
            "dawnbreaker_luminosity",
            "Hero_Dawnbreaker.Luminosity.Heal",
        ),
        (
            Trigger::Damaged,
            "doom_bringer_lvl_pain",
            "Hero_DoomBringer.LvlPain",
        ),
        (
            hooks.result("radiant").unwrap(),
            "item_horn_of_battle_greater",
            "GameStart.RadiantAncient",
        ),
        (
            hooks.result("dire").unwrap(),
            "item_horn_of_battle_greater",
            "GameStart.DireAncient",
        ),
    ] {
        assert_eq!(map.events(trigger, key).collect::<Vec<_>>(), [event]);
        assert!(!bank.silent(bank.event(event).unwrap()));
        assert!(bank.files(bank.event(event).unwrap()).next().is_some());
    }
    for key in [
        "item_monkey_king_bar",
        "item_witch_blade",
        "item_basher",
        "item_desolator",
    ] {
        assert!(hooks.lookup(Trigger::ItemUsed, key).is_none());
        assert!(hooks.lookup(Trigger::Damaged, key).is_none());
    }
    assert!(
        hooks
            .lookup(Trigger::ItemProc, "item_monkey_king_bar")
            .is_none()
    );
    assert!(hooks.lookup(Trigger::Damaged, "centaur_return").is_none());
}

#[test]
#[ignore = "requires the build 6997 install"]
fn installed_loops_follow_one_disclosed_lifetime_and_cancel_at_the_exact_sample() {
    let (map, cook) = table();
    let src = Install::open();
    let bank = std::sync::Arc::new(
        Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap(),
    );
    let hooks = map.bind(&bank).unwrap();
    let mut media = Media::new(16 << 20);
    for (edge, name, event, origin) in [
        (
            Trigger::EffectStart,
            "pudge_rot",
            "Hero_Pudge.Rot",
            Origin::Caster,
        ),
        (
            Trigger::EffectStart,
            "item_radiance",
            "DOTA_Item.Radiance.Target.Loop",
            Origin::Target,
        ),
        (
            Trigger::ChannelStart,
            "lion_mana_drain",
            "Hero_Lion.ManaDrain",
            Origin::Supplied,
        ),
    ] {
        let [binding] = map.bindings(edge, name) else {
            panic!("missing {name}")
        };
        assert_eq!(
            (binding.event.as_str(), binding.origin, binding.evidence),
            (event, origin, Evidence::Installed)
        );
        for other in [Trigger::AbilityCast, Trigger::ItemUsed, Trigger::Damaged] {
            assert!(hooks.lookup(other, name).is_none());
        }
        let id = bank.event(event).unwrap();
        for clip in bank.files(id) {
            media
                .insert(
                    clip,
                    Clip::decode(&src.read(bank.path(clip)).unwrap()).unwrap(),
                )
                .unwrap();
        }
        let mut engine = AudioEngine::new(
            bank.clone(),
            Epoch::default(),
            Perspective::Spectator,
            Seed {
                match_id: 7,
                perspective: 0,
            },
            Sample(0),
            AudioTime::default(),
        );
        let key = Key {
            occurrence: 1,
            ..Default::default()
        };
        let pos = Source::WorldPoint(Point([120000, 0, 0]));
        let mut req = Request {
            epoch: Epoch::default(),
            key,
            at: Time::Game(AudioTime::default()),
            source: None,
            audience: Audience::Public,
        };
        let hook = hooks.lookup(edge, name).unwrap();
        hooks
            .fire_at(&mut engine, hook, req, Origins::default())
            .unwrap();
        assert_eq!(engine.pending_count(), 0);
        req.source = Some(pos);
        hooks.fire(&mut engine, hook, req).unwrap();
        hooks.fire(&mut engine, hook, req).unwrap();
        engine.advance(Sample(200), &media).unwrap();
        let [start] = engine.commands() else {
            panic!("{name} {:?}", engine.commands())
        };
        let Action::Start(voice) = start.action else {
            panic!("{name}")
        };
        assert_eq!(
            (start.header.at, voice.event, voice.source),
            (Sample(0), id, pos)
        );
        assert!(voice.looping.is_some(), "{event}");
        engine.cancel(key, End::VisibilityLost).unwrap();
        let end = &engine.commands()[1];
        assert_eq!((end.header.key, end.header.at), (key, Sample(200)));
        assert_eq!(
            end.action,
            Action::Stop {
                id: voice.id,
                reason: End::VisibilityLost,
                fade: 0
            }
        );
    }
}

#[test]
#[ignore = "requires the build 6997 install"]
fn resolved_releases_and_neutral_contacts_have_exact_emitter_and_multiplicity() {
    let (map, cook) = table();
    let bank = std::sync::Arc::new(
        Catalog::compile(&cook.graph, Routing::default(), map.roots()).unwrap(),
    );
    let hooks = map.bind(&bank).unwrap();
    for (trigger, key, event, origin) in [
        (
            Trigger::Spawned,
            "dark_troll_warlord_raise_dead",
            "n_creep_TrollWarlord.RaiseDead",
            Origin::Caster,
        ),
        (
            Trigger::EffectStart,
            "dark_troll_warlord_ensnare",
            "n_creep_TrollWarlord.Ensnare",
            Origin::Target,
        ),
        (
            Trigger::ChainStart,
            "harpy_storm_chain_lightning",
            "n_creep_HarpyStorm.ChainLighting",
            Origin::Target,
        ),
        (
            Trigger::Pulse,
            "big_thunder_lizard_slam",
            "n_creep_Thunderlizard_Big.Stomp",
            Origin::Caster,
        ),
    ] {
        let [row] = map.bindings(trigger, key) else {
            panic!("{key}")
        };
        assert_eq!((row.event.as_str(), row.origin), (event, origin));
        assert!(bank.files(bank.event(event).unwrap()).next().is_some());
        for other in [Trigger::Damaged, Trigger::AbilityCast, Trigger::CastStart] {
            assert!(hooks.lookup(other, key).is_none());
        }
    }
    let mut engine = AudioEngine::new(
        bank,
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 2,
        },
        Sample(0),
        AudioTime::default(),
    );
    let origins = Origins {
        caster: Some(Source::Listener),
        point: Some(Point::default()),
        target: None,
    };
    let mut count = 0;
    for (edge, key, modifier_edge, modifier, layers) in [
        (
            hooks.result("on").unwrap(),
            "largo_amphibian_rhapsody",
            Trigger::ModifierApplied,
            "modifier_largo_amphibian_rhapsody_self",
            1,
        ),
        (
            hooks.result("off").unwrap(),
            "largo_amphibian_rhapsody",
            Trigger::ModifierRemoved,
            "modifier_largo_amphibian_rhapsody_self",
            1,
        ),
        (
            Trigger::Release,
            "primal_beast_onslaught_release",
            Trigger::ModifierApplied,
            "modifier_primal_beast_onslaught_movement_adjustable",
            2,
        ),
        (
            Trigger::Release,
            "hoodwink_sharpshooter_release",
            Trigger::ModifierRemoved,
            "modifier_hoodwink_sharpshooter_windup",
            2,
        ),
        (
            Trigger::Release,
            "phoenix_icarus_dive_stop",
            Trigger::ModifierRemoved,
            "modifier_phoenix_icarus_dive",
            1,
        ),
        (
            Trigger::Release,
            "phoenix_sun_ray_stop",
            Trigger::ModifierRemoved,
            "modifier_phoenix_sun_ray",
            1,
        ),
    ] {
        assert!(hooks.lookup(Trigger::AbilityCast, key).is_none());
        let signature = |trigger, subject| {
            map.bindings(trigger, subject)
                .iter()
                .map(|r| (&r.event, r.origin))
                .collect::<Vec<_>>()
        };
        assert_eq!(signature(edge, key), signature(modifier_edge, modifier));
        let req = Request {
            epoch: Epoch::default(),
            key: Key {
                occurrence: count as u64,
                ..Default::default()
            },
            at: Time::Game(AudioTime::default()),
            audience: Audience::Public,
            source: None,
        };
        count += layers;
        for (role, name) in [(edge, key), (modifier_edge, modifier)] {
            hooks
                .fire_at(&mut engine, hooks.lookup(role, name).unwrap(), req, origins)
                .unwrap();
            assert_eq!(engine.pending_count(), count, "{name}");
        }
    }
}
