//! What items show and sound like when used or triggered, plus channel and toggle cleanup.
use super::bodies::stage::{DirectStage, Film, Stage};
use dotaoss_proto::{
    AbilityView, Aim, AttackTarget, Cheat, CheatNeutralTier, DamageKind, EntityId, EventKind,
    HeroId, Inflictor, ItemId, ItemSlot, Order, RulePreset, Target, Team, Vec2,
};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

fn hero(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).unwrap_or_else(|| panic!("stock hero {key}"))
}

fn dist_xy(point: [f32; 3], pos: Vec2) -> f32 {
    (point[0] - pos.x.to_f32()).hypot(point[1] - pos.y.to_f32())
}

fn armed_stage(hero_key: &str, item: &str, apart: i32) -> (Stage, EntityId) {
    let mut stage = Stage::against(hero(hero_key), HeroId::AXE, [apart, 0]);
    let foe = stage.foe().id;
    stage.cheat(Cheat::Wtf { on: false });
    stage.give(item);
    stage.ticks(5);
    stage.forget();
    stage.order(Action::Attack(Target::Unit(foe)));
    (stage, foe)
}

fn strike_until(
    stage: &mut Stage,
    film: &mut Film,
    is_due: impl Fn(&Stage, &Film) -> bool,
) -> bool {
    for _ in 0..360 {
        stage.record_ticks(1, film);
        if is_due(stage, film) {
            stage.record_ticks(13, film);
            return true;
        }
    }
    false
}

fn verify_chain_lightning_sounds(item: &str) {
    let (mut stage, _) = armed_stage("npc_dota_hero_antimage", item, 140);
    stage.summon(HeroId::LION, true, [320, 120]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    let mut film = Film::default();
    let procced = strike_until(&mut stage, &mut film, |_, film| {
        film.saw("chain_lightning.vpcf")
    });
    stage.expect_aloud(0.05);
    expect(
        (item, procced),
        Expected::contract(
            "chain lightning procs and draws chain_lightning.vpcf",
            (item, true),
        ),
    );
    let strikes = stage.heard("Item.Maelstrom.Chain_Lightning");
    let leaps = stage.heard("Item.Maelstrom.Chain_Lightning.Jump");
    expect(
        (item, strikes > 0, leaps > 0, strikes, leaps),
        Expected::contract(
            "chain lightning plays both its primary strike and jump sounds",
            (item, true, true, strikes, leaps),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-006a: nothing raises the triggers that Maelstrom chain sounds are bound to"]
fn the_bolts_of_a_maelstrom_are_heard() {
    verify_chain_lightning_sounds("item_maelstrom");
}

#[test]
#[ignore = "red: GD-G01-006b: Mjollnir chain lightning plays no strike or jump sounds"]
fn the_bolts_of_a_mjollnir_are_heard() {
    verify_chain_lightning_sounds("item_mjollnir");
}

#[test]
#[ignore = "red: GD-G01-007: Desolator hits play no Item_Desolator.Target sound on the hit tick"]
fn a_blow_with_a_desolator_is_heard_to_land() {
    let (mut stage, _) = armed_stage("npc_dota_hero_lina", "item_desolator", 500);
    let mut film = Film::default();
    let landed = strike_until(&mut stage, &mut film, |stage, _| {
        stage.heard("Hero_Lina.ProjectileImpact") > 1
    });
    stage.expect_aloud(0.05);
    expect(
        (landed, film.saw("desolator_projectile.vpcf")),
        Expected::contract("Desolator projectiles fly and strike Axe", (true, true)),
    );
    let events = stage.heard_events();
    let impact_ticks: BTreeSet<u32> = events
        .iter()
        .filter_map(|(tick, ev)| (ev == "Hero_Lina.ProjectileImpact").then_some(*tick))
        .collect();
    let deso_on_hit = events
        .iter()
        .any(|(tick, ev)| ev == "Item_Desolator.Target" && impact_ticks.contains(tick));
    expect(
        (deso_on_hit, stage.heard("Item_Desolator.Target") > 0),
        Expected::contract(
            "Item_Desolator.Target plays on the tick the attack lands",
            (true, true),
        ),
    );
}

#[test]
fn a_bash_is_seen_and_heard() {
    let (mut stage, _) = armed_stage("npc_dota_hero_antimage", "item_basher", 140);
    let mut film = Film::default();
    let bashed = strike_until(&mut stage, &mut film, |stage, _| {
        stage.heard("DOTA_Item.SkullBasher") > 0
    });
    stage.expect_aloud(0.05);
    expect(
        (bashed, film.saw("generic_bashed.vpcf")),
        Expected::contract(
            "Skull Basher procs with its sound and bash swirl",
            (true, true),
        ),
    );
}

fn party_with(item: &str) -> (Stage, EntityId) {
    let mut stage = Stage::alone(HeroId::AXE);
    let base = stage.spot([0, -500]);
    stage.cheat(Cheat::Teleport { at: base });
    stage.ticks(4);
    let foe = stage.summon(HeroId::LINA, true, [500, -200]);
    let ally = stage.summon(HeroId::SVEN, false, [250, 100]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.focus(stage.spot([100, 0]));
    let own = stage.own().id;
    for unit in [foe, ally] {
        stage.select(unit);
        stage.order(Action::Hold);
    }
    stage.select(own);
    stage.give(item);
    stage.set_pools(50, 50);
    stage.set_hp(ally, 900);
    stage.ticks(6);
    stage.forget();
    (stage, ally)
}

fn use_party_heal(stage: &mut Stage, ally: EntityId, item: &str, recipient: &str) -> bool {
    let ally_pos = stage.unit(ally).pos;
    stage.cast(item, Target::None);
    let film = stage.film_ticks(24);
    film.saw(recipient)
        && film
            .points_of(recipient)
            .iter()
            .any(|pts| dist_xy(pts[0], ally_pos) < 100.0)
}

#[test]
#[ignore = "red: GD-G02-004: Mekansm heal draws no mekanism_recipient_subtle on healed allies"]
fn mekansm_is_seen_and_heard_on_an_ally_that_it_heals() {
    let (mut stage, ally) = party_with("item_mekansm");
    let on_ally = use_party_heal(
        &mut stage,
        ally,
        "item_mekansm",
        "mekanism_recipient_subtle",
    );
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("DOTA_Item.Mekansm.Activate") > 0,
            stage.heard("DOTA_Item.Mekansm.Target") > 0,
        ),
        Expected::contract("Mekansm activate and target sounds play", (true, true)),
    );
    expect(
        on_ally,
        Expected::contract("mekanism_recipient_subtle draws on the healed ally", true),
    );
}

#[test]
#[ignore = "red: GD-G02-005: Guardian Greaves heal is neither drawn nor heard on healed allies"]
fn guardian_greaves_are_seen_and_heard_on_an_ally_that_they_heal() {
    let (mut stage, ally) = party_with("item_guardian_greaves");
    let on_ally = use_party_heal(
        &mut stage,
        ally,
        "item_guardian_greaves",
        "warmage_recipient",
    );
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Item.GuardianGreaves.Activate") > 0,
        Expected::contract("Guardian Greaves activate sound plays", true),
    );
    expect(
        (on_ally, stage.heard("Item.GuardianGreaves.Target") > 0),
        Expected::contract(
            "warmage_recipient draws on the healed ally and Target sound plays",
            (true, true),
        ),
    );
}

#[test]
fn crimson_guard_sparks_when_it_blocks_a_blow() {
    let mut stage = Stage::against(HeroId::AXE, HeroId::SVEN, [150, 0]);
    stage.order(Action::Hold);
    stage.give("item_crimson_guard");
    stage.ticks(8);
    stage.forget();
    stage.cast("item_crimson_guard", Target::None);
    stage.ticks(10);
    let mut film = Film::default();
    for tick in 0..150 {
        if tick % 60 == 0 {
            stage.cast("axe_berserkers_call", Target::None);
        }
        stage.record_ticks(1, &mut film);
    }
    let axe_pos = stage.own().pos;
    let sven_pos = stage.foe().pos;
    stage.expect_aloud(0.05);
    let aimed = film
        .points_of("vanguard_active_impact")
        .iter()
        .any(|pts| dist_xy(pts[0], axe_pos) < 120.0 && dist_xy(pts[3], sven_pos) < 120.0);
    expect(
        (
            stage.heard("Item.CrimsonGuard.Cast") > 0,
            stage.heard("Hero_Sven.Attack") > 0,
            film.saw("vanguard_active_impact"),
            aimed,
        ),
        Expected::contract(
            "Crimson Guard sparks over Axe with CP3 on Sven when blocking a blow",
            (true, true, true, true),
        ),
    );
}

#[test]
fn every_blink_is_drawn_at_both_ends_and_heard() {
    struct BlinkCase {
        item: &'static str,
        start_fx: &'static str,
        end_fx: &'static str,
        extras: &'static [&'static str],
        sounds: &'static [&'static str],
    }
    let mut stage = Stage::alone(HeroId::BLOODSEEKER);
    let blinks = [
        BlinkCase {
            item: "item_blink",
            start_fx: "blink_dagger_start.vpcf",
            end_fx: "blink_dagger_end.vpcf",
            extras: &[],
            sounds: &["DOTA_Item.BlinkDagger.Activate"],
        },
        BlinkCase {
            item: "item_overwhelming_blink",
            start_fx: "blink_overwhelming_start.vpcf",
            end_fx: "blink_overwhelming_end.vpcf",
            extras: &["blink_overwhelming_burst.vpcf"],
            sounds: &[
                "DOTA_Item.Overwhelming_Blink.Activate",
                "Blink_Layer.Overwhelming",
            ],
        },
        BlinkCase {
            item: "item_swift_blink",
            start_fx: "blink_swift_start.vpcf",
            end_fx: "blink_swift_end.vpcf",
            extras: &["blink_swift_buff.vpcf"],
            sounds: &["DOTA_Item.Swift_Blink.Activate", "Blink_Layer.Swift"],
        },
        BlinkCase {
            item: "item_arcane_blink",
            start_fx: "blink_arcane_start.vpcf",
            end_fx: "blink_arcane_end.vpcf",
            extras: &[],
            sounds: &["DOTA_Item.Arcane_Blink.Activate", "Blink_Layer.Arcane"],
        },
    ];
    let mut failed = Vec::new();
    for BlinkCase {
        item,
        start_fx,
        end_fx,
        extras,
        sounds,
    } in blinks
    {
        stage.give(item);
        let origin = stage.own().pos;
        let dest = stage.spot([350, 0]);
        stage.forget();
        stage.cast(item, Target::Pos(dest));
        let film = stage.film_ticks(30);
        let landed = stage.own().pos;
        stage.expect_aloud(0.05);
        let start_at_origin = film.saw(start_fx)
            && film
                .points_of(start_fx)
                .iter()
                .any(|pts| dist_xy(pts[0], origin) < 100.0);
        let end_at_dest = film.saw(end_fx)
            && film
                .points_of(end_fx)
                .iter()
                .any(|pts| dist_xy(pts[0], landed) < 100.0);
        let extras_ok = extras.iter().all(|fx| film.saw(fx));
        let sounds_ok = sounds.iter().all(|ev| stage.heard(ev) > 0);
        if !(start_at_origin && end_at_dest && extras_ok && sounds_ok) {
            failed.push(format!(
                "{item}: start={start_at_origin} end={end_at_dest} extras={extras_ok} sounds={sounds_ok}"
            ));
        }
        stage.drop_item(item);
    }
    expect(
        failed,
        Expected::contract(
            "every Blink Dagger variant draws start at origin, end at destination, and plays its sounds",
            Vec::<String>::new(),
        ),
    );
}

#[test]
fn a_push_and_a_run_are_drawn_and_heard() {
    let mut stage = Stage::alone(HeroId::BLOODSEEKER);
    let own = stage.own().id;
    let acts = [
        (
            "item_force_staff",
            Target::Unit(own),
            "force_staff.vpcf",
            "DOTA_Item.ForceStaff.Activate",
        ),
        (
            "item_phase_boots",
            Target::None,
            "phase_boots.vpcf",
            "DOTA_Item.PhaseBoots.Activate",
        ),
        (
            "item_hurricane_pike",
            Target::Unit(own),
            "force_staff.vpcf",
            "DOTA_Item.ForceStaff.Activate",
        ),
    ];
    let mut failed = Vec::new();
    for (item, target, fx, sound) in acts {
        stage.give(item);
        stage.forget();
        stage.cast(item, target);
        let film = stage.film_ticks(30);
        stage.expect_aloud(0.05);
        if !film.saw(fx) || stage.heard(sound) == 0 {
            failed.push(item);
        }
        stage.drop_item(item);
    }
    expect(
        failed,
        Expected::contract(
            "Force Staff, Phase Boots, and self-cast Hurricane Pike draw and sound",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G03-015: Harpoon pull leaves no trail on the pulled units"]
fn a_harpoon_is_drawn_and_heard_as_it_pulls() {
    let mut stage = Stage::against(HeroId::BLOODSEEKER, HeroId::AXE, [550, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    let back = stage.foe().pos + Vec2::from_ints(-550, 0);
    stage.cheat(Cheat::Teleport { at: back });
    stage.order(Action::Hold);
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.ticks(4);
    stage.give("item_harpoon");
    stage.forget();
    stage.cast("item_harpoon", Target::Unit(foe));
    let film = stage.film_ticks(45);
    stage.expect_aloud(0.05);
    let mut missing = Vec::new();
    for fx in ["harpoon_projectile.vpcf", "harpoon_pull.vpcf"] {
        if !film.saw(fx) {
            missing.push(fx);
        }
    }
    for ev in ["Item.Harpoon.Cast", "Item.Harpoon.Target"] {
        if stage.heard(ev) == 0 {
            missing.push(ev);
        }
    }
    expect(
        missing,
        Expected::contract(
            "Harpoon draws both projectile and pull trail and plays cast and target sounds",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
fn boots_of_travel_take_a_hero_home_in_light_and_sound() {
    let mut stage = Stage::alone(HeroId::BLOODSEEKER);
    stage.give("item_tpscroll");
    stage.give("item_travel_boots");
    stage.cheat(Cheat::Refresh);
    stage.ticks(6);
    stage.forget();
    let before = stage.own().pos;
    let home = Vec2::from_ints(7000, 7900);
    let mid = Vec2::from_ints(
        (before.x.to_int() + home.x.to_int()) / 2,
        (before.y.to_int() + home.y.to_int()) / 2,
    );
    stage.focus(mid);
    stage.ticks(2);
    stage.order(Action::Use(ItemSlot::TOWN_PORTAL, Target::Pos(home)));
    let film = stage.film_ticks(180);
    let after = stage.own().pos;
    let moved_y = (after.y.raw - before.y.raw).abs() >> 16;
    stage.expect_aloud(0.05);
    let mut missing = Vec::new();
    for fx in ["teleport_start.vpcf", "teleport_end.vpcf"] {
        if !film.saw(fx) {
            missing.push(fx);
        }
    }
    for ev in [
        "Portal.Loop_Disappear",
        "Portal.Loop_Appear",
        "Portal.Hero_Disappear",
        "Portal.Hero_Appear",
    ] {
        if stage.heard(ev) == 0 {
            missing.push(ev);
        }
    }
    expect(
        (moved_y > 1_000, missing),
        Expected::contract(
            "Boots of Travel teleport the hero home with both lights and all four portal sounds",
            (true, Vec::<&str>::new()),
        ),
    );
}

fn use_restoring_item(
    stage: &mut Stage,
    item: &str,
    event: &str,
    effect: &str,
    target: Target,
) -> Option<String> {
    stage.set_pools(40, 60);
    stage.give(item);
    stage.ticks(4);
    stage.forget();
    stage.cast(item, target);
    let film = stage.film_ticks(25);
    let drawn = film.drawn(effect);
    let heard = stage.heard(event);
    let loud = stage.peak() > 0.05;
    if drawn > 0 && heard == 1 && loud {
        None
    } else {
        Some(format!(
            "{item}: {drawn} particles, heard {heard} times, loud {loud}"
        ))
    }
}

#[test]
fn each_item_that_restores_is_seen_and_heard_as_it_is_used() {
    let mut stage = Stage::against(HeroId::DAZZLE, HeroId::AXE, [900, 0]);
    let items = [
        (
            "item_faerie_fire",
            "DOTA_Item.FaerieSpark.Activate",
            "fish_bones_active",
        ),
        ("item_famango", "DOTA_Item.Mango.Activate", "mango_active"),
        (
            "item_refresher",
            "DOTA_Item.Refresher.Activate",
            "items2_fx/refresher",
        ),
        (
            "item_soul_ring",
            "DOTA_Item.SoulRing.Activate",
            "items2_fx/soul_ring",
        ),
        (
            "item_satanic",
            "DOTA_Item.Satanic.Activate",
            "items2_fx/satanic_buff",
        ),
    ];
    let wrong: Vec<String> = items
        .into_iter()
        .filter_map(|(item, event, fx)| {
            use_restoring_item(&mut stage, item, event, fx, Target::None)
        })
        .collect();
    expect(
        wrong,
        Expected::contract(
            "every restoring item draws its effect and sounds once aloud",
            Vec::<String>::new(),
        ),
    );
}

fn use_charged_item(item: &str, event: &str, effect: &str, on_self: bool) -> (u32, usize) {
    let mut stage = Stage::against(HeroId::DAZZLE, HeroId::AXE, [600, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.set_pools(40, 60);
    stage.give(item);
    stage.cast_by(foe, "axe_berserkers_call", Target::None);
    stage.ticks(45);
    stage.forget();
    let target = if on_self {
        Target::Unit(own)
    } else {
        Target::None
    };
    stage.cast(item, target);
    let film = stage.film_ticks(25);
    stage.expect_aloud(0.05);
    (film.drawn(effect), stage.heard(event))
}

#[test]
#[ignore = "red: GD-G05-012a: Magic Wand effect receives no charge fraction on CP1 and draws nothing"]
fn a_magic_wand_is_seen_and_heard_as_it_is_used() {
    let (drawn, heard) = use_charged_item(
        "item_magic_wand",
        "DOTA_Item.MagicWand.Activate",
        "items2_fx/magic_wand",
        false,
    );
    expect(
        heard,
        Expected::contract("Magic Wand activate sound plays once", 1),
    );
    expect(
        (drawn > 0 && drawn < 300, drawn),
        Expected::contract(
            "Magic Wand draws a bounded burst of particles proportional to its charges",
            (true, drawn),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-012b: Magic Stick effect receives no charge fraction on CP1 and draws nothing"]
fn a_magic_stick_is_seen_and_heard_as_it_is_used() {
    let (drawn, heard) = use_charged_item(
        "item_magic_stick",
        "DOTA_Item.MagicStick.Activate",
        "items2_fx/magic_stick",
        false,
    );
    expect(
        heard,
        Expected::contract("Magic Stick activate sound plays once", 1),
    );
    expect(
        (drawn > 0 && drawn < 300, drawn),
        Expected::contract(
            "Magic Stick draws a bounded burst of particles proportional to its charges",
            (true, drawn),
        ),
    );
}

#[test]
fn a_holy_locket_is_seen_and_heard_as_it_is_used() {
    let (drawn, heard) = use_charged_item(
        "item_holy_locket",
        "DOTA_Item.MagicWand.Activate",
        "items2_fx/holy_locket_cast",
        true,
    );
    expect(
        (drawn > 0, heard),
        Expected::contract("Holy Locket draws its heal burst and plays once", (true, 1)),
    );
}

#[test]
fn an_aeon_disk_is_seen_and_heard_as_a_foe_sets_it_off() {
    let mut stage = Stage::against(HeroId::DAZZLE, HeroId::AXE, [600, 0]);
    stage.give("item_aeon_disk");
    stage.ticks(10);
    stage.forget();
    stage.hit_by_foe(1_400, DamageKind::Pure);
    let film = stage.film_ticks(15);
    stage.expect_heard(&[("DOTA_Item.ComboBreaker", 1)]);
    expect(
        film.saw("items4_fx/combo_breaker"),
        Expected::contract("Aeon Disk draws combo_breaker when triggered", true),
    );
}

#[test]
#[ignore = "red: GD-G05-036: Great and Greater Healing Lotus draw no mango_active effect"]
fn every_kind_of_mango_is_seen_and_heard() {
    let mut stage = Stage::against(HeroId::DAZZLE, HeroId::AXE, [900, 0]);
    let wrong: Vec<String> = ["item_famango", "item_great_famango", "item_greater_famango"]
        .into_iter()
        .filter_map(|item| {
            use_restoring_item(
                &mut stage,
                item,
                "DOTA_Item.Mango.Activate",
                "mango_active",
                Target::None,
            )
        })
        .collect();
    expect(
        wrong,
        Expected::contract(
            "every lotus tier draws mango_active and sounds once",
            Vec::<String>::new(),
        ),
    );
}

#[test]
fn items_that_guard_and_disable_are_seen_heard_and_over_in_time() {
    #[derive(Clone, Copy)]
    enum On {
        Nobody,
        Own,
        Foe,
        Ground,
    }
    let uses = [
        (
            "item_black_king_bar",
            On::Nobody,
            "black_king_bar_avatar",
            "DOTA_Item.BlackKingBar.Activate",
        ),
        (
            "item_lotus_orb",
            On::Own,
            "lotus_orb_shield",
            "Item.LotusOrb.Target",
        ),
        (
            "item_cyclone",
            On::Foe,
            "cyclone",
            "DOTA_Item.Cyclone.Activate",
        ),
        (
            "item_wind_waker",
            On::Own,
            "cyclone",
            "DOTA_Item.Cyclone.Activate",
        ),
        (
            "item_sheepstick",
            On::Foe,
            "item_sheepstick",
            "DOTA_Item.Sheepstick.Activate",
        ),
        (
            "item_orchid",
            On::Foe,
            "orchid",
            "DOTA_Item.Orchid.Activate",
        ),
        (
            "item_bloodthorn",
            On::Foe,
            "bloodthorn",
            "DOTA_Item.Bloodthorn.Activate",
        ),
        (
            "item_nullifier",
            On::Foe,
            "nullifier_mute",
            "DOTA_Item.Nullifier.Target",
        ),
        (
            "item_rod_of_atos",
            On::Foe,
            "rod_of_atos",
            "DOTA_Item.RodOfAtos.Target",
        ),
        (
            "item_gungir",
            On::Ground,
            "gleipnir_root",
            "Item.Gleipnir.Target",
        ),
        (
            "item_heavens_halberd",
            On::Foe,
            "heavens_halberd",
            "DOTA_Item.HeavensHalberd.Activate",
        ),
    ];
    let mut stage = Stage::against(HeroId::DROW_RANGER, HeroId::AXE, [450, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Hold);
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    let foe_pos = stage.foe().pos;
    for (item, on, system, sound) in uses {
        stage.give(item);
        stage.ticks(4);
        stage.forget();
        let target = match on {
            On::Nobody => Target::None,
            On::Own => Target::Unit(own),
            On::Foe => Target::Unit(foe),
            On::Ground => Target::Pos(foe_pos),
        };
        stage.cast(item, target);
        let film = stage.film_ticks(45);
        stage.ticks(285);
        let over = stage.screen.drawn(system);
        expect(
            (
                item,
                film.saw(system),
                over,
                stage.heard(sound),
                stage.peak() > 0.05,
            ),
            Expected::contract(
                "item effect draws, expires by 11 seconds, and sounds once aloud",
                (item, true, 0, 1, true),
            ),
        );
        stage.drop_item(item);
    }
}

fn against_lion_with(item: &str) -> (Stage, EntityId) {
    let mut stage = Stage::against(HeroId::DROW_RANGER, HeroId::LION, [450, 0]);
    let own = stage.own().id;
    let lion = stage.foe().id;
    stage.order(Action::Hold);
    stage.select(lion);
    stage.order(Action::Hold);
    stage.select(own);
    stage.give(item);
    stage.ticks(10);
    stage.forget();
    (stage, lion)
}

#[test]
#[ignore = "red: GD-G06-030: Linken's Sphere blocks a spell without its flash or sound"]
fn a_sphere_is_seen_and_heard_to_take_a_spell() {
    let (mut stage, lion) = against_lion_with("item_sphere");
    let own = stage.own().id;
    stage.cast_by(lion, "lion_voodoo", Target::Unit(own));
    let film = stage.film_ticks(30);
    let is_hexed = stage.wears(own, "modifier_lion_voodoo");
    expect(
        (
            is_hexed,
            film.saw("immunity_sphere"),
            stage.heard("DOTA_Item.LinkensSphere.Activate"),
        ),
        Expected::contract(
            "Linken's Sphere blocks Hex with immunity_sphere flash and activate sound",
            (false, true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-031: Lotus Orb reflects a spell without Item.LotusOrb.Activate"]
fn a_lotus_is_seen_to_send_a_spell_back() {
    let (mut stage, lion) = against_lion_with("item_lotus_orb");
    let own = stage.own().id;
    stage.cast("item_lotus_orb", Target::Unit(own));
    stage.ticks(20);
    stage.forget();
    stage.cast_by(lion, "lion_voodoo", Target::Unit(own));
    let film = stage.film_ticks(30);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.wears(lion, "modifier_lion_voodoo"),
            film.saw("lotus_orb_reflect"),
            stage.heard("Hero_Lion.Voodoo") > 0,
            stage.heard("Item.LotusOrb.Activate"),
        ),
        Expected::contract(
            "Lotus Orb reflects Hex onto Lion with lotus_orb_reflect and Item.LotusOrb.Activate",
            (true, true, true, 1),
        ),
    );
}

#[test]
fn missiles_of_items_are_seen_to_fly() {
    let throws = [
        (
            "item_nullifier",
            "nullifier_proj",
            ["DOTA_Item.Nullifier.Cast", "DOTA_Item.Nullifier.Target"],
        ),
        (
            "item_rod_of_atos",
            "rod_of_atos_attack",
            ["DOTA_Item.RodOfAtos.Cast", "DOTA_Item.RodOfAtos.Target"],
        ),
        (
            "item_gungir",
            "gleipnir_projectile",
            ["Item.Gleipnir.Cast", "Item.Gleipnir.Target"],
        ),
    ];
    for (item, missile, sounds) in throws {
        let mut stage = Stage::against(HeroId::DROW_RANGER, HeroId::AXE, [450, 0]);
        let own = stage.own().id;
        let foe = stage.foe().id;
        stage.order(Action::Hold);
        stage.select(foe);
        stage.order(Action::Hold);
        stage.select(own);
        stage.give(item);
        stage.forget();
        let target = if item == "item_gungir" {
            Target::Pos(stage.foe().pos)
        } else {
            Target::Unit(foe)
        };
        stage.cast(item, target);
        let film = stage.film_ticks(30);
        stage.expect_aloud(0.05);
        expect(
            (
                item,
                film.saw(missile),
                sounds.map(|sound| stage.heard(sound)),
            ),
            Expected::contract(
                "item projectile draws in flight and plays cast and target sounds",
                (item, true, [1, 1]),
            ),
        );
    }
}

#[test]
fn an_item_draws_a_line_to_whom_it_is_used_on() {
    let uses = [
        ("item_orchid", "DOTA_Item.Orchid.Activate"),
        ("item_sheepstick", "DOTA_Item.Sheepstick.Activate"),
        ("item_cyclone", "DOTA_Item.Cyclone.Activate"),
        ("item_heavens_halberd", "DOTA_Item.HeavensHalberd.Activate"),
        ("item_diffusal_blade", "DOTA_Item.DiffusalBlade.Activate"),
    ];
    let seen = uses.map(|(item, sound)| {
        let mut stage = Stage::against(HeroId::DROW_RANGER, HeroId::AXE, [450, 0]);
        let own = stage.own().id;
        let foe = stage.foe().id;
        stage.order(Action::Hold);
        stage.select(foe);
        stage.order(Action::Hold);
        stage.select(own);
        stage.give(item);
        stage.forget();
        let own_pos = stage.own().pos;
        let foe_pos = stage.foe().pos;
        stage.cast(item, Target::Unit(foe));
        let film = stage.film_ticks(12);
        stage.expect_aloud(0.05);
        let linked = film.saw("generic_item_spell_caster")
            && film
                .points_of("generic_item_spell_caster")
                .iter()
                .any(|pts| dist_xy(pts[0], own_pos) < 80.0 && dist_xy(pts[1], foe_pos) < 80.0);
        (item, linked, stage.heard(sound))
    });
    expect(
        seen,
        Expected::contract(
            "each targeted item draws generic_item_spell_caster from user to target and sounds once",
            uses.map(|(item, _)| (item, true, 1)),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-036: Nullifier dispel burst draws on the user instead of the target"]
fn a_nullifier_strips_whom_it_strikes() {
    let mut stage = Stage::against(HeroId::DROW_RANGER, HeroId::AXE, [450, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Hold);
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.give("item_nullifier");
    stage.forget();
    stage.cast("item_nullifier", Target::Unit(foe));
    let film = stage.film_ticks(24);
    let struck = stage.foe().pos;
    let burst = film
        .points_of("generic_purge")
        .first()
        .copied()
        .expect("a dispel burst runs");
    let gap = dist_xy(burst[0], struck);
    expect(
        (gap < 100.0, stage.heard("DOTA_Item.Nullifier.Target"), gap),
        Expected::contract(
            "Nullifier dispel burst appears on its target and plays Target once",
            (true, 1, gap),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-033: Seeds of Serenity play their sound without drawing seeds_of_serenity.vpcf"]
fn seeds_of_serenity_bloom_with_their_sound() {
    let mut stage = Stage::alone(HeroId::SVEN);
    stage.equip_neutral("item_seeds_of_serenity", None);
    stage.forget();
    let aim = stage.spot([250, 0]);
    stage.cast("item_seeds_of_serenity", Target::Pos(aim));
    let film = stage.film_ticks(36);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Item.SeedsOfSerenity") > 0,
        Expected::contract("Seeds of Serenity sound is heard", true),
    );
    expect(
        film.saw("seeds_of_serenity.vpcf"),
        Expected::contract("seeds_of_serenity blooms on the ground", true),
    );
}

#[test]
fn a_brick_flies_and_strikes_with_its_sounds() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [400, 0]);
    stage.equip_neutral("item_brick", None);
    stage.forget();
    let foe = stage.foe().id;
    stage.cast("item_brick", Target::Unit(foe));
    let film = stage.film_ticks(45);
    stage.expect_heard(&[("item_brick.cast", 1), ("item_brick.target", 1)]);
    expect(
        film.saw("brick.vpcf"),
        Expected::contract("Brick projectile draws in flight", true),
    );
}

#[test]
#[ignore = "red: GD-G07-013: Polliwog Charm sounds without drawing item_polliwog_charmlvl3"]
fn a_polliwog_charm_is_seen_on_whom_it_blesses() {
    let mut stage = Stage::alone(HeroId::SVEN);
    stage.equip_neutral("item_polliwog_charm", None);
    stage.forget();
    let own = stage.own().id;
    stage.cast("item_polliwog_charm", Target::Unit(own));
    let film = stage.film_ticks(35);
    stage.expect_heard(&[("item_polliwog_charm.activate", 1)]);
    expect(
        film.saw("item_polliwog_charmlvl3"),
        Expected::contract("Polliwog Charm draws water around its bearer", true),
    );
}

#[test]
#[ignore = "red: GD-G07-014: Mana Draught sounds without drawing mana_draught.vpcf"]
fn a_mana_draught_swirls_round_who_drinks_it() {
    let mut stage = Stage::alone(HeroId::SVEN);
    stage.equip_neutral("item_mana_draught", None);
    stage.forget();
    stage.cast("item_mana_draught", Target::None);
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("item_mana_draught.cast", 1)]);
    expect(
        film.saw("mana_draught.vpcf"),
        Expected::contract("Mana Draught draws its swirling blue light", true),
    );
}

#[test]
#[ignore = "red: GD-G07-015: Psychic Headband shoves without drawing force_staff.vpcf"]
fn a_psychic_headband_shoves_with_the_trail_of_a_force_staff() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [300, 0]);
    stage.equip_neutral("item_psychic_headband", None);
    stage.forget();
    let foe = stage.foe().id;
    let stood_x = stage.foe().pos.x.to_int();
    stage.cast("item_psychic_headband", Target::Unit(foe));
    let film = stage.film_ticks(30);
    let shoved = stage.foe().pos.x.to_int() > stood_x + 60;
    stage.expect_heard(&[("DOTA_Item.ForceStaff.Activate", 1)]);
    expect(
        shoved,
        Expected::contract("Psychic Headband shoves Axe back", true),
    );
    expect(
        film.saw("force_staff.vpcf"),
        Expected::contract("Psychic Headband leaves a force_staff trail", true),
    );
}

#[test]
#[ignore = "red: GD-G07-037: Gunpowder Gauntlet proc is neither seen nor heard on impact"]
fn a_gunpowder_gauntlet_goes_off_where_it_strikes() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [250, 0]);
    stage.equip_neutral("item_gunpowder_gauntlets", None);
    stage.forget();
    let foe = stage.foe().id;
    stage.order(Action::Attack(Target::Unit(foe)));
    let mut film = Film::default();
    let mut struck = false;
    for _ in 0..90 {
        stage.record_ticks(1, &mut film);
        if stage.heard("Hero_Sven.Attack.Impact") > 0 {
            stage.record_ticks(4, &mut film);
            struck = true;
            break;
        }
    }
    stage.expect_aloud(0.05);
    expect(
        struck,
        Expected::contract("Sven lands the charged attack", true),
    );
    expect(
        (
            film.saw("gunpowder_gauntlets.vpcf"),
            stage.heard("item_gunpowder_gauntlet") > 0,
        ),
        Expected::contract(
            "Gunpowder Gauntlets burst draws and plays item_gunpowder_gauntlet",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-038: Forager's Kit offers no tree glow and plays no harvest sound"]
fn a_tree_to_forage_glows_and_is_heard_to_be_searched() {
    let mut stage = Stage::alone(HeroId::SVEN);
    stage.give("item_branches");
    let spot = stage.spot([150, 0]);
    stage.cast("item_branches", Target::Pos(spot));
    stage.ticks(20);
    stage.forget();
    stage.equip_neutral("item_foragers_kit", None);
    let mut film = stage.film_ticks(10);
    let glows = film.saw("foragers_kit_tree_aura");
    let food_ids: Vec<ItemId> = [
        "item_foragers_health",
        "item_foragers_mana",
        "item_foragers_stats",
    ]
    .into_iter()
    .map(|key| ItemId::from_key(key).expect("forager food"))
    .collect();
    let mut found = false;
    for _ in 0..600 {
        stage.record_ticks(1, &mut film);
        if stage
            .own()
            .items
            .iter()
            .flatten()
            .any(|held| food_ids.contains(&held.id))
        {
            found = true;
            break;
        }
    }
    expect(
        found,
        Expected::contract("Forager's Kit harvests food under the tree", true),
    );
    expect(
        (glows, stage.heard("item_foragers_kit.harvest") > 0),
        Expected::contract(
            "the forageable tree glows with foragers_kit_tree_aura and plays harvest sound",
            (true, true),
        ),
    );
}

#[test]
fn late_neutral_items_are_seen_and_heard_in_use() {
    let deeds = [
        (
            "item_idol_of_screeauk",
            3u8,
            None,
            "idol_of_screeauk",
            "idol_of_screeauk",
        ),
        (
            "item_heavy_blade",
            4u8,
            Some(300),
            "Brewmaster_Storm.DispelMagic",
            "brewmaster_dispel_magic",
        ),
        (
            "item_demonicon",
            4u8,
            None,
            "DOTA_Item.Necronomicon.Activate",
            "necronomicon_spawn",
        ),
        (
            "item_riftshadow_prism",
            4u8,
            None,
            "riftshadow_prism",
            "riftshadow_prism_end",
        ),
        (
            "item_fallen_sky",
            4u8,
            Some(250),
            "DOTA_Item.MeteorHammer.Cast",
            "fallen_sky",
        ),
    ];
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [400, 0]);
    let mut lacking = Vec::new();
    for (item, tier, ahead, sound, system) in deeds {
        stage.equip_neutral(item, Some(tier));
        stage.forget();
        let target = ahead.map_or(Target::None, |dx| Target::Pos(stage.spot([dx, 0])));
        stage.cast(item, target);
        let film = stage.film_ticks(30);
        stage.expect_aloud(0.05);
        if stage.heard(sound) == 0 || !film.saw(system) {
            lacking.push(format!(
                "{item}: heard={}, drawn={}",
                stage.heard(sound),
                film.drawn(system)
            ));
        }
        stage.ticks(40);
    }
    expect(
        lacking,
        Expected::contract(
            "all five active tier-3/4 neutral items draw and sound when used",
            Vec::<String>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-022: Flicker plays Blink sound without drawing start or end sparks"]
fn flicker_is_seen_where_it_leaves_and_lands() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [400, 0]);
    stage.equip_neutral("item_flicker", Some(4));
    stage.forget();
    stage.cast("item_flicker", Target::None);
    let film = stage.film_ticks(20);
    stage.expect_heard(&[("DOTA_Item.BlinkDagger.Activate", 1)]);
    expect(
        (film.saw("blink_dagger_start"), film.saw("blink_dagger_end")),
        Expected::contract(
            "Flicker draws blink sparks where the hero leaves and lands",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-023: Minotaur Horn sounds without drawing minotaur_horn.vpcf"]
fn minotaur_horn_wraps_its_bearer_in_wind() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [400, 0]);
    stage.equip_neutral("item_minotaur_horn", Some(4));
    stage.forget();
    stage.cast("item_minotaur_horn", Target::None);
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("DOTA_Item.MinotaurHorn.Cast", 1)]);
    expect(
        film.saw("items5_fx/minotaur_horn"),
        Expected::contract("Minotaur Horn wraps its bearer in minotaur_horn wind", true),
    );
}

#[test]
#[ignore = "red: GD-G08-024b: Fallen Sky applies no meteor_hammer_spell_debuff burn effect"]
fn fallen_sky_sets_those_on_fire_whom_it_hits() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [300, 0]);
    stage.equip_neutral("item_fallen_sky", Some(4));
    stage.forget();
    let aim = stage.spot([280, 0]);
    stage.cast("item_fallen_sky", Target::Pos(aim));
    let film = stage.film_ticks(75);
    stage.expect_heard(&[("DOTA_Item.MeteorHammer.Cast", 1)]);
    expect(
        film.saw("meteor_hammer_spell_debuff"),
        Expected::contract(
            "Fallen Sky ignites victims with meteor_hammer_spell_debuff",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-025: Serrated Shiv procs without playing item_serrated_shiv"]
fn serrated_shiv_shows_its_cut() {
    let shiv = ItemId::from_key("item_serrated_shiv").expect("stock item_serrated_shiv");
    let mut direct = DirectStage::new(
        dotaoss_core::DEMO_ID,
        RulePreset::HeroDemo,
        true,
        &[HeroId::SVEN],
    );
    direct.cheat(0, None, Cheat::CreepSpawning { on: false });
    direct.step_ticks(4, None);
    let sven = direct.stage.own();
    let (sven_id, sven_pos) = (sven.id, sven.pos);
    direct.cheat(0, Some(sven_id), Cheat::Levels { count: 29 });
    direct.cheat(0, Some(sven_id), Cheat::MaxAbilities);
    let foe_at = Vec2::from_ints(sven_pos.x.to_int() + 150, sven_pos.y.to_int());
    direct.cheat(
        0,
        None,
        Cheat::CreateHero {
            hero: HeroId::AXE,
            enemy: true,
            at: foe_at,
        },
    );
    direct.step_ticks(6, None);
    direct.cheat(0, None, Cheat::LevelBots { count: 29 });
    let tier_num = dotaoss_core::neutral_artifact_tier(shiv).expect("Serrated Shiv tier");
    let tier = CheatNeutralTier::new(tier_num);
    let hyperstone = ItemId::from_key("item_hyperstone").expect("stock item_hyperstone");
    direct.cheat(0, Some(sven_id), Cheat::Item { item: hyperstone });
    direct.cheat(0, Some(sven_id), Cheat::Item { item: hyperstone });
    direct.cheat(
        0,
        Some(sven_id),
        Cheat::EquipNeutral {
            tier,
            artifact: Some(shiv),
            enchantment: None,
            curio_boost: false,
        },
    );
    direct.step_ticks(12, None);
    let held_neutral = direct.stage.unit(sven_id).neutral.and_then(|n| n.artifact);
    expect(
        held_neutral,
        Expected::contract("Sven has item_serrated_shiv equipped", Some(shiv)),
    );
    let foe_id = direct
        .stage
        .units()
        .into_iter()
        .find(|u| u.hero == Some(HeroId::AXE) && u.team == Team::Dire)
        .expect("spawned Axe near Sven")
        .id;
    direct.stage.focus(sven_pos);
    direct.stage.forget();
    direct.events.clear();
    direct.order(
        0,
        Some(sven_id),
        Order::Attack {
            target: AttackTarget::Unit(foe_id),
        },
    );
    let mut film = Film::default();
    let mut seen_cuts = BTreeSet::new();
    for step in 0..300 {
        if step % 60 == 30 {
            direct.cheat(0, None, Cheat::Refresh);
        }
        direct.step_ticks(1, Some(&mut film));
        if direct.stage.screen.drawn_whole("serrated_shiv_hit") > 0 {
            for fx in direct.stage.effects("serrated_shiv_hit") {
                if fx.draws.iter().any(|draw| draw.count > 0) {
                    seen_cuts.insert(fx.started_micros);
                }
            }
        }
    }
    direct.stage.expect_aloud(0.05);
    let blows = direct.stage.heard("Hero_Sven.Attack.Impact");
    let cuts = direct
        .events
        .iter()
        .filter(|ev| {
            matches!(
                ev,
                EventKind::Proc {
                    inflictor: Inflictor::Item(id),
                    ..
                } if *id == shiv
            )
        })
        .count();
    expect(
        (blows >= 8, cuts > 0, blows, cuts),
        Expected::contract(
            "Sven lands at least eight blows and triggers Serrated Shiv procs in the match",
            (true, true, blows, cuts),
        ),
    );
    expect(
        (
            seen_cuts.len(),
            film.drawn_whole("serrated_shiv_hit") > 0,
            direct.stage.heard("item_serrated_shiv"),
        ),
        Expected::contract(
            "every match-reported Serrated Shiv cut draws serrated_shiv_hit whole and plays item_serrated_shiv",
            (cuts, true, cuts),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-011a: item_dust shares a name with an ability so its systems are dropped"]
fn dust_is_seen_where_it_is_heard() {
    let mut stage = Stage::against(HeroId::AXE, HeroId::RIKI, [300, 0]);
    stage.give("item_dust");
    stage.forget();
    stage.cast("item_dust", Target::None);
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("DOTA_Item.DustOfAppearance.Activate", 1)]);
    expect(
        (
            film.saw("dust_of_appearance.vpcf"),
            film.saw("true_sight_debuff"),
        ),
        Expected::contract(
            "Dust of Appearance draws its dust cloud and true sight mark over Riki",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-011b: item_gem shares a name with an ability so its seer_stone system is dropped"]
fn gem_is_seen_where_it_looks() {
    let mut stage = Stage::alone(HeroId::AXE);
    stage.give("item_gem");
    stage.forget();
    let spot = stage.spot([200, 0]);
    stage.cast("item_gem", Target::Pos(spot));
    let film = stage.film_ticks(40);
    stage.expect_heard(&[("Item.SeerStone", 1)]);
    expect(
        film.saw("seer_stone"),
        Expected::contract(
            "Gem of True Sight active lights the aimed ground with seer_stone",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-007: Refresher Shard activates without drawing refresher.vpcf"]
fn a_refresher_shard_is_seen_and_heard_to_go_off() {
    let mut stage = Stage::alone(HeroId::MAGNATAUR);
    for item in ["item_refresher", "item_refresher_shard"] {
        stage.give(item);
        stage.forget();
        stage.cast(item, Target::None);
        let film = stage.film_ticks(24);
        stage.expect_aloud(0.05);
        expect(
            (
                item,
                stage.heard("DOTA_Item.Refresher.Activate") > 0,
                film.drawn_whole("particles/items2_fx/refresher.vpcf") > 0,
            ),
            Expected::contract(
                "both Refresher Orb and Refresher Shard draw refresher.vpcf whole and sound",
                (item, true, true),
            ),
        );
        stage.ticks(30);
    }
}

#[test]
#[ignore = "red: GD-G16-005: Meteor Hammer misses its channel, meteor, or impact sound"]
fn meteor_hammer_brings_down_a_meteor() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [700, 0]);
    stage.order(Action::Hold);
    stage.give("item_meteor_hammer");
    stage.ticks(10);
    stage.forget();
    let foe = stage.foe().id;
    let ground = Target::Pos(stage.foe().pos);
    stage.cast("item_meteor_hammer", ground);
    let channel_film = stage.film_ticks(40);
    expect(
        stage.heard("DOTA_Item.MeteorHammer.Channel"),
        Expected::contract("Meteor Hammer channel sound plays once", 1),
    );
    let impact_film = stage.film_ticks(50);
    let burned = stage.wears(foe, "modifier_item_meteor_hammer_burn");
    stage.expect_aloud(0.05);
    expect(
        burned,
        Expected::contract(
            "Meteor Hammer lands and applies modifier_item_meteor_hammer_burn",
            true,
        ),
    );
    expect(
        (
            channel_film.saw("meteor_hammer_aoe.vpcf"),
            channel_film.saw("meteor_hammer_cast.vpcf"),
            impact_film.saw("meteor_hammer_spell.vpcf"),
            stage.heard("DOTA_Item.MeteorHammer.Impact"),
        ),
        Expected::contract(
            "Meteor Hammer draws aoe, cast, and meteor systems and plays its impact sound",
            (true, true, true, 1),
        ),
    );
}

#[test]
fn capes_shields_and_blades_are_seen_and_heard() {
    let mut stage = Stage::against(HeroId::SVEN, HeroId::AXE, [900, 0]);
    let own = stage.own().id;
    let uses = [
        (
            "item_pavise",
            Target::Unit(own),
            "Item.Pavise.Target",
            "pavise_friend.vpcf",
        ),
        (
            "item_glimmer_cape",
            Target::Unit(own),
            "Item.GlimmerCape.Activate",
            "glimmer_cape_initial.vpcf",
        ),
        (
            "item_invis_sword",
            Target::None,
            "DOTA_Item.InvisibilitySword.Activate",
            "status_invisibility_start.vpcf",
        ),
    ];
    for (item, target, event, system) in uses {
        stage.give(item);
        stage.ticks(10);
        stage.forget();
        stage.cast(item, target);
        let film = stage.film_ticks(30);
        stage.expect_heard(&[(event, 1)]);
        expect(
            (item, film.saw(system)),
            Expected::contract("item draws its active effect", (item, true)),
        );
    }
    let hero_key = {
        let seen = stage
            .screen
            .presenter
            .match_snapshot(super::screen::at(stage.screen.now));
        let frame = seen.frame.expect("a match is on");
        frame
            .hero(dotaoss_proto::SlotId::of::<0>())
            .expect("player hero")
            .key()
    };
    expect(
        stage.screen.presenter.client().unit_is_invisible(hero_key),
        Expected::contract("Shadow Blade renders its bearer invisible", true),
    );
}

#[test]
#[ignore = "red: GD-G16-038: Parasma splash ignores its colour gradient and draws pink on the victim"]
fn parasma_splashes_in_green() {
    // Start Axe outside Phoenix's auto-attack range so setup never spends the Parasma proc.
    let mut stage = Stage::against(hero("npc_dota_hero_phoenix"), HeroId::AXE, [1000, 0]);
    stage.cheat(Cheat::Wtf { on: false });
    stage.order(Action::Hold);
    stage.give("item_devastator");
    stage.ticks(30);
    let foe = stage.foe().id;
    let stands = stage.foe().pos;
    stage.focus(stands);
    stage.ticks(2);
    stage.forget();
    expect(
        stage.wears(foe, "modifier_item_witch_blade_slow"),
        Expected::contract(
            "Axe is not poisoned before Phoenix is ordered to attack",
            false,
        ),
    );
    let pink = |[red, green, blue]: [u8; 3]| {
        red > 190 && blue > 150 && red > green.saturating_add(20) && blue > green.saturating_add(5)
    };
    let green_splash = |[red, green, blue]: [u8; 3]| {
        green > 140 && green > red.saturating_add(30) && green > blue.saturating_add(30)
    };
    let before_pink = stage.colored_above(stands, 90, 60, pink);
    let before_green = stage.colored_above(stands, 90, 60, green_splash);
    stage.order(Action::Attack(Target::Unit(foe)));
    let mut film = Film::default();
    let mut poisoned = false;
    for _ in 0..180 {
        stage.record_ticks(1, &mut film);
        if stage.wears(foe, "modifier_item_witch_blade_slow") {
            poisoned = true;
            break;
        }
    }
    // Count green only from tick +9 onward once the green projectile head and trail clear Axe's
    // capture box, so the incoming shot itself cannot satisfy the splash colour check.
    let mut most_pink = 0;
    let mut most_green = 0;
    for tick in 1..=18 {
        stage.record_ticks(1, &mut film);
        let pos = stage.unit(foe).pos;
        most_pink = most_pink.max(stage.colored_above(pos, 90, 60, pink));
        if tick >= 9 {
            most_green = most_green.max(stage.colored_above(pos, 90, 60, green_splash));
        }
    }
    // Let Phoenix finish a follow-up attack so Hero_Phoenix.ProjectileImpact is verified too.
    for _ in 0..70 {
        if stage.heard("Hero_Phoenix.ProjectileImpact") > 0 {
            break;
        }
        stage.record_ticks(1, &mut film);
    }
    stage.order(Action::Hold);
    stage.expect_aloud(0.05);
    expect(
        (
            poisoned,
            film.saw("parasma_base.vpcf"),
            stage.heard("Hero_Phoenix.ProjectileImpact") > 0,
        ),
        Expected::contract(
            "Parasma hits Axe with its projectile, plays Hero_Phoenix.ProjectileImpact, and applies modifier_item_witch_blade_slow",
            (true, true, true),
        ),
    );
    expect(
        (
            most_green > before_green + 60,
            most_pink < before_pink + 60,
            most_green,
            before_green,
            most_pink,
            before_pink,
        ),
        Expected::contract(
            "Parasma splash actually draws green drops from its gradient rather than flashing pink or drawing nothing",
            (true, true, most_green, before_green, most_pink, before_pink),
        ),
    );
}

#[test]
fn spells_that_are_whole_are_drawn_and_heard() {
    #[derive(Clone, Copy)]
    enum CastAim {
        Foe,
        Nobody,
    }
    let spells = [
        (
            "npc_dota_hero_shadow_demon",
            "shadow_demon_disruption",
            CastAim::Foe,
            "shadow_demon_disruption",
            "Hero_ShadowDemon.Disruption",
        ),
        (
            "npc_dota_hero_shadow_demon",
            "shadow_demon_demonic_purge",
            CastAim::Foe,
            "shadow_demon_demonic_purge",
            "Hero_ShadowDemon.DemonicPurge.Impact",
        ),
        (
            "npc_dota_hero_nevermore",
            "nevermore_shadowraze2",
            CastAim::Nobody,
            "nevermore_shadowraze",
            "Hero_Nevermore.Shadowraze",
        ),
        (
            "npc_dota_hero_shadow_shaman",
            "shadow_shaman_ether_shock",
            CastAim::Foe,
            "shadowshaman_ether_shock",
            "Hero_ShadowShaman.EtherShock",
        ),
        (
            "npc_dota_hero_silencer",
            "silencer_global_silence",
            CastAim::Nobody,
            "silencer_global_silence",
            "Hero_Silencer.GlobalSilence.Cast",
        ),
        (
            "npc_dota_hero_shredder",
            "shredder_whirling_death",
            CastAim::Nobody,
            "shredder_whirling_death",
            "Hero_Shredder.WhirlingDeath.Cast",
        ),
    ];
    for (hero_key, ability, aim, system, sound) in spells {
        let mut stage = Stage::against(hero(hero_key), hero("npc_dota_hero_pudge"), [400, 0]);
        let target = match aim {
            CastAim::Foe => Target::Unit(stage.foe().id),
            CastAim::Nobody => Target::None,
        };
        stage.cast(ability, target);
        let film = stage.film_ticks(60);
        stage.expect_heard(&[(sound, 1)]);
        expect(
            (ability, film.saw(system)),
            Expected::contract(
                "each spell draws its system and sounds once",
                (ability, true),
            ),
        );
    }
}

#[test]
#[ignore = "red: GD-G20-011: a spat-out ally flies without snapfire_flaming_creep or its sound"]
fn a_spat_out_ally_burns_and_sounds_on_its_way() {
    let mut stage = Stage::against(hero("npc_dota_hero_snapfire"), HeroId::AXE, [600, 0]);
    stage.upgrade(true);
    let ally = stage.summon(HeroId::LION, false, [-200, 100]);
    stage.ticks(10);
    stage.cast("snapfire_gobble_up", Target::Unit(ally));
    let mut eaten = false;
    for _ in 0..90 {
        let film = stage.film_ticks(1);
        if film.saw("life_stealer_infested_unit") {
            eaten = true;
            break;
        }
    }
    expect(
        eaten,
        Expected::contract("Snapfire gobbles up the ally", true),
    );
    stage.ticks(10);
    stage.forget();
    let dest = stage.spot([900, 0]);
    stage.cast("snapfire_spit_creep", Target::Pos(dest));
    let mut film = Film::default();
    let mut spat = false;
    for _ in 0..40 {
        stage.record_ticks(1, &mut film);
        if stage.heard("Hero_Snapfire.MortimerBlob.Launch") > 0 {
            stage.record_ticks(8, &mut film);
            spat = true;
            break;
        }
    }
    stage.expect_aloud(0.05);
    expect(
        spat,
        Expected::contract("Snapfire spits the ally out", true),
    );
    expect(
        (
            film.saw("snapfire_flaming_creep"),
            stage.heard("Hero_Snapfire.SpitOut.Projectile") > 0,
        ),
        Expected::contract(
            "the spat-out ally burns with snapfire_flaming_creep and plays SpitOut.Projectile",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-015: Gobble Up draws no doom_bringer_devour pull effect on the ally"]
fn gobble_up_is_seen_to_draw_the_ally_in() {
    let mut stage = Stage::against(hero("npc_dota_hero_snapfire"), HeroId::AXE, [900, 0]);
    stage.upgrade(true);
    let ally = stage.summon(HeroId::LION, false, [250, 0]);
    stage.ticks(10);
    stage.forget();
    stage.cast("snapfire_gobble_up", Target::Unit(ally));
    let mut film = Film::default();
    let mut heard = false;
    for _ in 0..90 {
        stage.record_ticks(1, &mut film);
        if stage.heard("Hero_Snapfire.GobbleUp.Cast") > 0 {
            stage.record_ticks(5, &mut film);
            heard = true;
            break;
        }
    }
    stage.expect_aloud(0.05);
    expect(
        heard,
        Expected::contract("Gobble Up cast sound plays", true),
    );
    expect(
        film.saw("doom_bringer_devour"),
        Expected::contract(
            "Gobble Up draws doom_bringer_devour pulling the ally in",
            true,
        ),
    );
}

#[derive(Clone, Copy, Debug)]
enum SpellEnd {
    ToggleOff,
    StopChannel,
    Death,
}

fn channel_bar_visible(stage: &Stage) -> bool {
    stage
        .screen
        .presenter
        .client()
        .match_hud()
        .and_then(|hud| hud.ui().panel(hud.hud().channel_bar_panel()).ok())
        .is_some_and(|panel| panel.geometry.visible)
}

fn drawn_roots(stage: &Stage) -> BTreeSet<String> {
    stage
        .screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|fx| fx.draws.iter().any(|draw| draw.count > 0))
        .map(|fx| fx.root)
        .collect()
}

fn verify_ends_cleanly(hero_key: &str, ability: &str, end: SpellEnd) {
    let mut stage = Stage::against(hero(hero_key), HeroId::AXE, [300, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Stop);
    stage.cheat(Cheat::Control {
        target: Target::None,
        control: dotaoss_proto::ControlKind::Disarm,
        ticks: dotaoss_proto::ModifierTicks::new(3_000).expect("disarm duration"),
    });
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.ticks(10);
    let before = drawn_roots(&stage);
    stage.forget();
    let named =
        |ab: &&AbilityView| dotaoss_core::ability_def(ab.id).is_some_and(|d| d.key == ability);
    let target = match stage.own().abilities.iter().find(named).map(|ab| ab.aim) {
        Some(Aim::Point) => Target::Pos(stage.foe().pos),
        Some(Aim::Unit) => Target::Unit(foe),
        _ => Target::None,
    };
    stage.cast(ability, target);
    let expects_bar = matches!(end, SpellEnd::StopChannel);
    stage.ticks(45);
    expect(
        (ability, channel_bar_visible(&stage)),
        Expected::contract(
            "channel bar matches spell type while active",
            (ability, expects_bar),
        ),
    );
    let active: BTreeSet<String> = drawn_roots(&stage).difference(&before).cloned().collect();
    expect(
        (
            ability,
            !active.is_empty(),
            !stage.heard_events().is_empty(),
        ),
        Expected::contract("spell draws and sounds while active", (ability, true, true)),
    );
    match end {
        SpellEnd::ToggleOff => stage.cast(ability, target),
        SpellEnd::StopChannel => stage.order(Action::Stop),
        SpellEnd::Death => stage.cheat(Cheat::Suicide),
    }
    // Check 60 ticks (2 seconds) after ending the channel or toggle.
    stage.ticks(60);
    expect(
        (ability, channel_bar_visible(&stage)),
        Expected::contract("no channel bar remains after ending", (ability, false)),
    );
    let leftover: Vec<String> = drawn_roots(&stage).intersection(&active).cloned().collect();
    expect(
        (ability, leftover),
        Expected::contract(
            "no active particles remain drawing two seconds after stopping or dying",
            (ability, Vec::<String>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-039: Black Hole keeps drawing particles two seconds after channelling is cancelled"]
fn channels_leave_nothing_behind_when_they_are_broken_off() {
    verify_ends_cleanly(
        "npc_dota_hero_enigma",
        "enigma_black_hole",
        SpellEnd::StopChannel,
    );
    verify_ends_cleanly(
        "npc_dota_hero_witch_doctor",
        "witch_doctor_death_ward",
        SpellEnd::StopChannel,
    );
    verify_ends_cleanly(
        "npc_dota_hero_lion",
        "lion_mana_drain",
        SpellEnd::StopChannel,
    );
}

#[test]
fn toggles_leave_nothing_behind_at_a_death() {
    verify_ends_cleanly("npc_dota_hero_pudge", "pudge_rot", SpellEnd::Death);
    verify_ends_cleanly(
        "npc_dota_hero_leshrac",
        "leshrac_pulse_nova",
        SpellEnd::Death,
    );
    verify_ends_cleanly(
        "npc_dota_hero_witch_doctor",
        "witch_doctor_voodoo_restoration",
        SpellEnd::Death,
    );
}

#[test]
fn toggles_leave_nothing_behind_when_they_are_off() {
    verify_ends_cleanly("npc_dota_hero_pudge", "pudge_rot", SpellEnd::ToggleOff);
    verify_ends_cleanly(
        "npc_dota_hero_leshrac",
        "leshrac_pulse_nova",
        SpellEnd::ToggleOff,
    );
    verify_ends_cleanly(
        "npc_dota_hero_witch_doctor",
        "witch_doctor_voodoo_restoration",
        SpellEnd::ToggleOff,
    );
}

#[test]
fn a_radiance_burns_on_its_bearer_and_is_heard_on_its_victims() {
    let mut stage = Stage::against(hero("npc_dota_hero_windrunner"), HeroId::AXE, [350, 0]);
    stage.forget();
    stage.give("item_radiance");
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("radiance_owner"),
            film.saw("radiance"),
            stage.heard("DOTA_Item.Radiance.Target.Loop") > 0,
        ),
        Expected::contract(
            "Radiance burns on its bearer with radiance_owner and hums on nearby foes",
            (true, true, true),
        ),
    );
}
