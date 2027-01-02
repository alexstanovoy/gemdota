//! What Templar Assassin shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn upgraded_against_axe(away: i32) -> Duel {
    let mut duel = Duel::against(HeroId::TEMPLAR_ASSASSIN, HeroId::AXE, [away, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(4);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(4);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.forget();
    duel
}

fn calm(duel: &mut Duel) {
    duel.screen.order(Action::Stop);
    duel.cheat(Cheat::Control {
        target: Target::None,
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3000).expect("within bounds"),
    });
    duel.ticks(4);
}

fn exact_drawn(duel: &Duel, system: &str) -> (u32, [f32; 3]) {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .map(|effect| {
            let count: u32 = effect.draws.iter().map(|draw| draw.count).sum();
            (count, effect.points[0])
        })
        .max_by_key(|(count, _)| *count)
        .unwrap_or_default()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let dx = point[0] - target.x.to_f32();
    let dy = point[1] - target.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

#[test]
fn kit_of_templar_assassin_is_seen_and_heard() {
    let mut duel = upgraded_against_axe(600);
    calm(&mut duel);
    let spells = [
        (
            "templar_assassin_refraction",
            Aim::Nobody,
            "templar_assassin_refraction",
            "Hero_TemplarAssassin.Refraction",
        ),
        (
            "templar_assassin_meld",
            Aim::Nobody,
            "templar_assassin_meld",
            "Hero_TemplarAssassin.Meld",
        ),
        (
            "templar_assassin_psionic_trap",
            Aim::UnderFoe,
            "templar_assassin_trap",
            "Hero_TemplarAssassin.Trap",
        ),
    ];
    for (spell, aim, system, sound) in spells {
        duel.screen.forget();
        duel.cast(spell, aim);
        let mut drawn = 0;
        for _ in 0..56 {
            duel.ticks(1);
            drawn = drawn.max(exact_drawn(&duel, system).0);
        }
        expect(
            (
                spell,
                drawn > 0,
                duel.screen.heard(sound) > 0,
                duel.screen.peak() > 0.05,
            ),
            Expected::contract(
                "each Templar Assassin spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.cheat(Cheat::Refresh);
        duel.ticks(4);
    }
}

#[test]
#[ignore = "red: GD-G22-001: Psionic Trap blasts on Templar Assassin instead of at the trap"]
fn psionic_trap_blasts_where_it_was_laid() {
    let mut duel = upgraded_against_axe(600);
    let foe_pos = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);
    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let spot = foe_pos + Vec2::from_ints(0, 150);
    let offset = [
        spot.x.to_int() - own_pos.x.to_int(),
        spot.y.to_int() - own_pos.y.to_int(),
    ];
    duel.cast("templar_assassin_psionic_trap", Aim::Ground(offset));
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("templar_assassin_trap", Aim::Nobody);
    let mut best = (0u32, [0.0f32; 3]);
    for _ in 0..24 {
        duel.ticks(1);
        let current = exact_drawn(&duel, "templar_assassin_trap_explode");
        if current.0 > best.0 {
            best = current;
        }
    }
    duel.expect_heard(&[("Hero_TemplarAssassin.Trap.Explode", 1)]);
    expect(
        best.0 > 0,
        Expected::contract("the trap blast is drawn", true),
    );
    let off = distance(best.1, spot);
    expect(
        (off, off < 64.0),
        Expected::contract("the blast draws at the trap within 64 units", (off, true)),
    );
}
