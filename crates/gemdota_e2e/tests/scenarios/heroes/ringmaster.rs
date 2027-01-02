//! What Ringmaster shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeSet;

const SOUVENIRS: [(&str, Aim, &str); 3] = [
    (
        "ringmaster_strongman_tonic",
        Aim::Own,
        "Hero_Ringmaster.StrongmanTonic.Impact",
    ),
    (
        "ringmaster_whoopee_cushion",
        Aim::Nobody,
        "Hero_Ringmaster.WhoopeeCushion.Landed",
    ),
    (
        "ringmaster_summon_unicycle",
        Aim::Nobody,
        "Hero_Ringmaster.Unicycle.Dismount",
    ),
];

fn against_axe() -> Duel {
    Duel::against(HeroId::RINGMASTER, HeroId::AXE, [300, 0])
}

fn changed(before: &[u8], after: &[u8]) -> usize {
    let [before, after] = [before, after].map(|picture| picture.as_chunks::<4>().0);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 48))
        .count()
}

fn cut(picture: &[u8], size: [u32; 2], [x, y, width, height]: [usize; 4]) -> Vec<u8> {
    let across = size[0] as usize;
    (y..y + height)
        .flat_map(|row| {
            let start = (row * across + x) * 4;
            picture[start..start + width * 4].iter()
        })
        .copied()
        .collect()
}

fn bears(duel: &Duel, unit: dotaoss_proto::EntityId, effect: &str) -> bool {
    duel.read(unit, |seen| {
        seen.effects
            .iter()
            .any(|worn| worn.id.key() == Some(effect))
    })
}

fn fell_another(duel: &mut Duel) {
    let fallen = duel.summon(HeroId::AXE, true, [-250, 0]);
    duel.cheat(Cheat::Destroy {
        target: Target::Unit(fallen),
    });
    duel.ticks(4);
}

fn souvenir_stage() -> Duel {
    let mut duel = Duel::alone(HeroId::RINGMASTER);
    duel.ticks(150);
    duel.screen.forget();
    fell_another(&mut duel);
    duel.ticks(10);
    let empty = duel.read(duel.own(), |own| {
        own.abilities
            .iter()
            .any(|held| held.id.key() == Some("ringmaster_empty_souvenir"))
    });
    expect(empty, Expected::contract("a souvenir is on the bar", false));
    duel
}

#[test]
#[ignore = "red: GD-G18-005: the whip is seen to crack while it is still being swung"]
fn ringmaster_whip_cracks_when_it_frightens_and_not_before() {
    let mut duel = against_axe();
    let foe = duel.foe.expect("a foe");
    let before = duel.screen.picture();
    duel.cast("ringmaster_tame_the_beasts", Aim::Ground([250, 0]));
    let mut cracked = None;
    for tick in 1..=90 {
        duel.ticks(1);
        if duel.screen.drawn("ringmaster_whip_crack_impact") > 0 {
            cracked = Some(tick);
            break;
        }
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Ringmaster.Whip.Channel") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("the whip channel is seen and heard", (true, true, true)),
    );
    let cracked = cracked.expect("the crack is drawn");
    let fear = "modifier_ringmaster_tame_the_beasts_fear";
    let more = if bears(&duel, foe, fear) {
        0
    } else {
        (1..=90)
            .find(|_| {
                duel.ticks(1);
                bears(&duel, foe, fear)
            })
            .expect("the foe is frightened")
    };
    expect(
        (cracked, more, more <= 3),
        Expected::contract(
            "the whip cracks when it frightens and not earlier",
            (cracked, more, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-007: the wheel neither rolls, lands, nor stands in sight"]
fn ringmaster_wheel_is_seen_to_roll_and_to_stand() {
    let mut duel = against_axe();
    let foe = duel.foe.expect("a foe");
    let before = duel.screen.picture();
    duel.cast("ringmaster_wheel", Aim::Ground([700, 0]));
    let (mut rolls, mut lands, mut stands, mut held) = (false, false, false, false);
    for _ in 0..120 {
        duel.ticks(1);
        rolls |= duel.screen.drawn("ringmaster_wheel_projectile") > 0;
        lands |= duel.screen.drawn("ringmaster_ult_trap") > 0;
        stands |= duel.screen.drawn("ringmaster_ult_mesmerize") > 0;
        held |= bears(&duel, foe, "modifier_ringmaster_wheel_debuff");
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_RingMaster.TheWheel.Cast") > 0,
            duel.screen.peak() > 0.05,
            held,
        ),
        Expected::contract(
            "the wheel is cast, heard, and holds the foe",
            (true, true, true, true),
        ),
    );
    expect(
        (rolls, lands, stands),
        Expected::contract(
            "the wheel rolls, lands, and stands in sight",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-009: the dagger of Impalement Arts flies unseen"]
fn ringmaster_dagger_is_seen_to_fly() {
    let mut duel = against_axe();
    let foe = duel.foe.expect("a foe");
    let before = duel.screen.picture();
    duel.cast("ringmaster_impalement", Aim::Ground([300, 0]));
    let (mut flies, mut bleed) = (false, false);
    for _ in 0..45 {
        duel.ticks(1);
        flies |= duel.screen.drawn("ringmaster_wheel_dagger") > 0;
        bleed |= duel.screen.drawn("ringmaster_dagger_target_bleed") > 0
            || bears(&duel, foe, "modifier_ringmaster_impalement_bleed");
    }
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_RingMaster.Impalement.Cast") > 0,
            duel.screen.peak() > 0.05,
            bleed,
        ),
        Expected::contract(
            "the dagger is cast, heard, and bleeds the foe",
            (true, true, true, true),
        ),
    );
    expect(
        flies,
        Expected::contract("the dagger is drawn in flight", true),
    );
}

#[test]
#[ignore = "red: GD-G18-021: a souvenir comes to Ringmaster without its fanfare"]
fn ringmaster_souvenir_is_heard_to_come() {
    let duel = souvenir_stage();
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("the fall of the enemy is heard", true),
    );
    let heard = duel
        .screen
        .heard("Hero_Ringmaster.DarkCarnivalSouvenirs.SouvenirGained");
    expect(
        heard > 0,
        Expected::contract("gaining a souvenir plays its fanfare", true),
    );
}

#[test]
#[ignore = "red: GD-G18-022: a souvenir comes to Ringmaster without its confetti"]
fn ringmaster_souvenir_is_seen_to_come() {
    let duel = souvenir_stage();
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("the fall of the enemy is heard", true),
    );
    let drawn = duel.screen.drawn("ringmaster_innate_trinket_charge");
    expect(
        drawn > 0,
        Expected::contract("gaining a souvenir draws its confetti", true),
    );
}

#[test]
#[ignore = "red: GD-G18-026: the crack of the whip has no radius"]
fn ringmaster_whip_cracks_over_all_it_frightens() {
    let data = dotaoss_core::ability_data("ringmaster_tame_the_beasts").expect("whip script");
    let min_radius = data.value("end_width").at(4).int() as f32;
    let max_radius = data.value("start_width").at(4).int() as f32;
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("ringmaster_tame_the_beasts", Aim::Ground([250, 0]));
    let crack = "ringmaster_whip_crack_impact";
    let mut radius = None;
    for _ in 0..90 {
        duel.ticks(1);
        if duel.screen.drawn(crack) > 0 {
            let effects = duel.screen.effects(crack);
            radius = effects.first().map(|fx| fx.points[1][0]);
            break;
        }
    }
    duel.ticks(4);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Ringmaster.Whip.Channel") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("the whip is seen and heard", (true, true, true)),
    );
    let width = radius.expect("the whip is seen to crack");
    let in_range = width >= min_radius * 0.95 && width <= max_radius * 1.05;
    expect(
        (width, min_radius, max_radius, in_range),
        Expected::contract(
            "the whip crack radius matches the ability script",
            (width, min_radius, max_radius, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-030: Spotlight draws only one lightshaft instead of three"]
fn ringmaster_spotlight_sends_three_lights_about_its_point() {
    let mut duel = against_axe();
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(30);
    duel.screen.forget();
    let before = duel.screen.picture();
    duel.cast("ringmaster_spotlight", Aim::Ground([300, 0]));
    duel.ticks(36);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Ringmaster.SpotLight.Cast") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Spotlight is seen and heard", (true, true, true)),
    );
    let places: Vec<[f32; 3]> = duel
        .screen
        .effects("ringmaster_spotlight_lightshaft")
        .into_iter()
        .filter(|fx| fx.draws.iter().any(|draw| draw.count > 0))
        .map(|fx| fx.points[0])
        .collect();
    expect(
        places.len(),
        Expected::contract("three drawn lightshafts about the point", 3),
    );
}

#[test]
#[ignore = "red: GD-G18-031: the edge of Escape Act draws four bright rings instead of a faint line"]
fn ringmaster_box_has_a_faint_edge() {
    let mut duel = against_axe();
    let before = duel.screen.picture();
    duel.cast("ringmaster_the_box", Aim::Own);
    let mut drawn = false;
    for _ in 0..40 {
        duel.ticks(1);
        if duel.screen.drawn("ringmaster_escape_act_aoe") > 0 {
            drawn = true;
            break;
        }
    }
    expect(drawn, Expected::contract("the edge is drawn", true));
    duel.ticks(45);
    let after = duel.screen.picture();
    let diff = changed(&before, &after);
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_RingMaster.Box.Target") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Escape Act is seen and heard", (true, true, true)),
    );
    // To the left of the hero, where the edge runs over the ground and nothing else happens.
    let size = duel.screen.size;
    let region = [570, 450, 210, 240];
    let bright = changed(&cut(&before, size, region), &cut(&after, size, region));
    let total = region[2] * region[3];
    // Faint edge: visibly present (> 0 pixels), far below the 9% solid-rings threshold.
    let is_faint = bright > 0 && bright * 100 < total * 9;
    expect(
        (bright, total, is_faint),
        Expected::contract(
            "the Escape Act edge is present and faint",
            (bright, total, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-035: Ringmaster's souvenirs end in silence"]
fn ringmaster_souvenirs_are_heard_to_their_end() {
    let mut duel = against_axe();
    let origin = duel.read(duel.own(), |own| own.pos);
    let souvenir_slot = duel
        .read(duel.own(), |own| {
            own.abilities
                .iter()
                .position(|held| held.id.key() == Some("ringmaster_empty_souvenir"))
        })
        .expect("souvenir slot");
    let slot_key = |duel: &Duel| {
        duel.read(duel.own(), |own| {
            own.abilities
                .get(souvenir_slot)
                .and_then(|held| held.id.key())
                .map(str::to_owned)
        })
    };
    let mut tested = BTreeSet::new();
    let mut silent = BTreeSet::new();
    for turn in 0..24 {
        if tested.len() == SOUVENIRS.len() {
            break;
        }
        if slot_key(&duel).as_deref() == Some("ringmaster_empty_souvenir") {
            // Dying with zero souvenir charges grants Ringmaster a fresh deterministic roll.
            duel.cheat(Cheat::Suicide);
            duel.ticks(4);
            duel.screen.order(Action::Cheat(Cheat::Respawn));
            duel.ticks(8 + (turn % 5));
            // Step out of fountain spawn invulnerability so unit-targeted souvenirs can target self.
            let step = duel.read(duel.own(), |own| own.pos) + dotaoss_proto::Vec2::from_ints(80, 0);
            duel.screen.order(Action::Move(step));
            duel.ticks(10);
            duel.screen.order(Action::Stop);
            duel.cheat(Cheat::Teleport { at: origin });
            duel.ticks(4);
            duel.screen
                .presenter
                .client_mut()
                .center_on_hero(at(duel.screen.now));
            duel.ticks(2);
        }
        let Some(key) = slot_key(&duel) else {
            continue;
        };
        if key == "ringmaster_empty_souvenir" {
            continue;
        }
        if let Some((_, aim, end)) = SOUVENIRS
            .into_iter()
            .find(|(name, ..)| *name == key && !tested.contains(*name))
        {
            duel.ticks(30);
            duel.screen.forget();
            let before = duel.screen.picture();
            duel.cast(&key, aim);
            duel.ticks(20);
            // He gets off the unicycle when told to stop.
            duel.screen.order(Action::Stop);
            duel.ticks(200);
            let diff = changed(&before, &duel.screen.picture());
            expect(
                (key.as_str(), diff > 200, duel.screen.peak() > 0.05),
                Expected::contract(
                    "each souvenir is seen and heard",
                    (key.as_str(), true, true),
                ),
            );
            tested.insert(key);
            if duel.screen.heard(end) == 0 {
                silent.insert(end);
            }
        } else {
            // Spend an already-tested souvenir or Funhouse Mirror to rotate to a new roll.
            let aim = if key == "ringmaster_strongman_tonic" {
                Aim::Own
            } else {
                Aim::Nobody
            };
            duel.cast(&key, aim);
            duel.ticks(25);
            duel.screen.order(Action::Stop);
            duel.ticks(10);
        }
    }
    expect(
        tested.len(),
        Expected::contract("all three souvenirs were exercised", SOUVENIRS.len()),
    );
    expect(
        silent,
        Expected::contract("every souvenir end sound was heard", BTreeSet::new()),
    );
}
