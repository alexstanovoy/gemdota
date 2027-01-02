//! What Meepo shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{HeroId, Vec2};
use gemdota_testkit::{Expected, expect};

const CLEARLY: u8 = 40;

fn changed_around(duel: &Duel, before: &[u8], place: Vec2, reach: u32) -> usize {
    let client = duel.screen.presenter.client();
    let [x, y] = client
        .pixel_of(at(duel.screen.now), place, 0)
        .expect("the target spot is on screen");
    let now = duel.screen.picture();
    let [width, height] = duel.screen.size;
    let mut changed = 0;
    for row in y.saturating_sub(reach)..(y + reach).min(height) {
        for column in x.saturating_sub(reach)..(x + reach).min(width) {
            let first = ((row * width + column) * 4) as usize;
            if (0..3).any(|ch| now[first + ch].abs_diff(before[first + ch]) > CLEARLY) {
                changed += 1;
            }
        }
    }
    changed
}

#[test]
#[ignore = "red: GD-G13-010: Earthbind net does not fly across its full travel and open where it lands"]
fn meepo_earthbind_opens_its_net_all_the_way_to_where_it_lands() {
    const FLIGHT_TICKS: usize = 15;
    const AIM: [i32; 2] = [600, 0];

    let mut duel = Duel::alone(HeroId::MEEPO);
    let own = duel.own();
    let start = duel.read(own, |unit| unit.pos);
    let middle = start + Vec2::from_ints(AIM[0] / 2, AIM[1] / 2);
    let aim_spot = start + Vec2::from_ints(AIM[0], AIM[1]);
    duel.screen
        .presenter
        .focus_point(at(duel.screen.now), middle);
    duel.ticks(20);
    duel.screen.forget();

    let before = duel.screen.picture();
    duel.cast("meepo_earthbind", Aim::Ground(AIM));
    let mut flown = 0;
    let mut net_whole = 0;
    let mut landed = 0;
    for _ in 0..40 {
        duel.ticks(1);
        let nets = duel
            .screen
            .presenter
            .drawn_particle_model_positions("meepo_earthbind_projectile_fx.vpcf");
        flown += usize::from(!nets.is_empty());
        net_whole = net_whole.max(
            duel.screen
                .drawn_whole("/meepo_earthbind_projectile_fx.vpcf"),
        );
        landed = landed.max(changed_around(&duel, &before, aim_spot, 80));
    }

    duel.expect_heard(&[("Hero_Meepo.Earthbind.Cast", 1)]);
    expect(
        (flown > 0, net_whole > 0),
        Expected::contract("the net renders whole in flight", (true, true)),
    );
    expect(
        (flown, landed, flown + 2 > FLIGHT_TICKS && landed > 300),
        Expected::contract(
            "the net flies for its travel duration and visibly opens where it lands",
            (flown, landed, true),
        ),
    );
}
