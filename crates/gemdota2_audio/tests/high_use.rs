mod support;
use gemdota2_audio::*;
use support::Install;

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
