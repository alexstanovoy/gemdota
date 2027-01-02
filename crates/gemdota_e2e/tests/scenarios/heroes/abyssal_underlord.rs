//! What Underlord shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Vec2};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

const GATE_AIM: [i32; 2] = [0, -1500];

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn gate() -> (Duel, Vec2, Vec2) {
    let mut duel = Duel::alone(HeroId::ABYSSAL_UNDERLORD);
    duel.ticks(30);
    duel.screen.forget();
    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let far_pos = own_pos + Vec2::from_ints(GATE_AIM[0], GATE_AIM[1]);
    duel.cast("abyssal_underlord_dark_portal", Aim::Ground(GATE_AIM));
    (duel, own_pos, far_pos)
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn timer_digits(duel: &Duel) -> Option<[f32; 3]> {
    duel.screen
        .effects("abyssal_underlord_portal_timer.vpcf")
        .into_iter()
        .find(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.points[1])
}

#[test]
#[ignore = "red: GD-G01-015: the timer over Fiend's Gate stays fixed at 20 instead of counting down"]
fn the_timer_over_a_fiends_gate_counts_down() {
    let (mut duel, _, _) = gate();
    duel.ticks(30);
    let early = timer_digits(&duel).expect("a drawn timer over the gate");
    duel.ticks(90);
    let late = timer_digits(&duel).expect("a drawn timer over the gate three seconds later");

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Underlord.Portal.Spawn") > 0,
        ),
        Expected::contract("the portal spawn is heard aloud", (true, true)),
    );
    let seconds = |digits: [f32; 3]| digits[0] * 10.0 + digits[1];
    let early_secs = seconds(early);
    let late_secs = seconds(late);
    let drop = early_secs - late_secs;
    let valid_countdown = (17.5..=19.8).contains(&early_secs)
        && (14.5..=17.0).contains(&late_secs)
        && (2.0..=4.0).contains(&drop);
    expect(
        (early, late, valid_countdown),
        Expected::contract(
            "the timer digits count down from 20 seconds (about 19s early, 16s three seconds later)",
            (early, late, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-016: Fiend's Gate does not draw its ground buildup and tombstone eruption at both gates"]
fn a_fiends_gate_breaks_out_of_the_ground() {
    let (mut duel, own_pos, far_pos) = gate();
    let mut ambient_drawn = 0;
    let mut buildup_near = false;
    let mut buildup_far = false;
    let mut tombstone_near = false;
    let mut tombstone_far = false;

    for _ in 0..45 {
        duel.ticks(1);
        ambient_drawn =
            ambient_drawn.max(duel.screen.drawn("abbysal_underlord_portal_ambient.vpcf"));
        for effect in duel.screen.effects("abbysal_underlord_portal_buildup.vpcf") {
            if effect_drawn(&effect) > 0 {
                if distance(effect.points[0], own_pos) < 500.0 {
                    buildup_near = true;
                }
                if distance(effect.points[0], far_pos) < 500.0 {
                    buildup_far = true;
                }
            }
        }
        for effect in duel.screen.effects("undying_tombstone.vpcf") {
            if effect_drawn(&effect) > 0 {
                if distance(effect.points[0], own_pos) < 500.0 {
                    tombstone_near = true;
                }
                if distance(effect.points[0], far_pos) < 500.0 {
                    tombstone_far = true;
                }
            }
        }
    }

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Underlord.Portal.Spawn") > 0,
            ambient_drawn > 0,
        ),
        Expected::contract(
            "the portal spawn is heard and its ambient is drawn",
            (true, true, true),
        ),
    );
    expect(
        [buildup_near, buildup_far, tombstone_near, tombstone_far],
        Expected::contract(
            "portal buildup and tombstone eruption draw at both gates",
            [true; 4],
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-017: a Fiend's Gate spawns without facing where it was aimed"]
fn a_fiends_gate_faces_where_it_was_aimed() {
    let (mut duel, own_pos, far_pos) = gate();
    duel.ticks(60);

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Underlord.Portal.Spawn") > 0,
        ),
        Expected::contract("the portal spawn is heard aloud", (true, true)),
    );

    let portals = duel.units(|unit| {
        let is_portal = unit
            .template
            .and_then(|template| template.key())
            .is_some_and(|key| key.ends_with("underlord_portal"));
        is_portal.then_some((unit.pos, unit.facing))
    });
    let (gate_pos, gate_facing) = portals
        .into_iter()
        .min_by(|(a, _), (b, _)| {
            let da = (a.x.to_f32() - own_pos.x.to_f32()).hypot(a.y.to_f32() - own_pos.y.to_f32());
            let db = (b.x.to_f32() - own_pos.x.to_f32()).hypot(b.y.to_f32() - own_pos.y.to_f32());
            da.total_cmp(&db)
        })
        .expect("a Fiend's Gate portal in view");
    let aimed = dotaoss_core::facing_towards(gate_pos, far_pos);
    let diff = gate_facing.brads().wrapping_sub(aimed.brads());
    let off = diff.min(diff.wrapping_neg());
    expect(
        (off, off < (1 << 12)),
        Expected::contract(
            "the gate faces toward where it was aimed (within 22.5 degrees)",
            (off, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-021a: Pit of Malice wind-up aim is not told, so the rim flare does not appear at the aim"]
fn the_rim_of_a_pit_flares_as_it_opens() {
    let mut duel = Duel::against(HeroId::ABYSSAL_UNDERLORD, HeroId::AXE, [400, 0]);
    let aim_offset = [200, 0];
    let aimed =
        duel.read(duel.own(), |unit| unit.pos) + Vec2::from_ints(aim_offset[0], aim_offset[1]);
    duel.cast("abyssal_underlord_pit_of_malice", Aim::Ground(aim_offset));

    let mut pit_drawn = 0;
    let mut flare_spots = Vec::new();
    for _ in 0..24 {
        duel.ticks(1);
        pit_drawn = pit_drawn.max(duel.screen.drawn("underlord_pitofmalice.vpcf"));
        for effect in duel.screen.effects("underlord_pitofmalice_pre.vpcf") {
            if effect_drawn(&effect) > 0 {
                flare_spots.push(effect.points[0]);
            }
        }
    }

    expect(
        (
            pit_drawn > 0,
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_AbyssalUnderlord.PitOfMalice") > 0,
        ),
        Expected::contract("the pit is drawn and heard", (true, true, true)),
    );
    let flared_at_aim = flare_spots.iter().any(|&spot| distance(spot, aimed) < 50.0);
    expect(
        (flare_spots.len(), flared_at_aim),
        Expected::contract(
            "underlord_pitofmalice_pre draws at the aimed pit location",
            (flare_spots.len().max(1), true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-021b: the second Pit of Malice wind-up flares at the first pit's aim"]
fn the_rim_of_a_second_pit_flares_where_that_one_opens() {
    let mut duel = Duel::against(HeroId::ABYSSAL_UNDERLORD, HeroId::AXE, [400, 0]);
    duel.cast("abyssal_underlord_pit_of_malice", Aim::Ground([200, 0]));
    duel.ticks(60);
    duel.screen.forget();

    let second_offset = [0, -450];
    let aimed = duel.read(duel.own(), |unit| unit.pos)
        + Vec2::from_ints(second_offset[0], second_offset[1]);
    duel.cast(
        "abyssal_underlord_pit_of_malice",
        Aim::Ground(second_offset),
    );

    let mut places = Vec::new();
    for _ in 0..24 {
        duel.ticks(1);
        for effect in duel.screen.effects("underlord_pitofmalice_pre.vpcf") {
            if effect_drawn(&effect) > 0 {
                places.push(effect.points[0]);
            }
        }
    }

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_AbyssalUnderlord.PitOfMalice") > 0,
        ),
        Expected::contract("the second pit is heard aloud", (true, true)),
    );
    let last = *places.last().expect("a second pit has a rim flare");
    let off = distance(last, aimed);
    expect(
        (off, off < 50.0),
        Expected::contract(
            "the second pit's rim flares within 50 units of the second aim",
            (off, true),
        ),
    );
}
