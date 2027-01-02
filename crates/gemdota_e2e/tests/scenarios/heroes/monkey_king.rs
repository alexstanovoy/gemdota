//! What Monkey King shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId, Vec2};
use gemdota_testkit::{Expected, expect};

#[test]
fn monkey_king_is_heard_and_seen_to_leap_to_a_tree_and_to_spring_from_it() {
    const TREE: [i32; 2] = [450, 0];
    let mut duel = Duel::alone(HeroId::MONKEY_KING);
    let own = duel.own();
    let tree_spot = duel.read(own, |unit| unit.pos) + Vec2::from_ints(TREE[0], TREE[1]);
    duel.cheat(Cheat::PlantTree { at: tree_spot });
    duel.ticks(20);
    duel.screen.forget();

    duel.cast("monkey_king_tree_dance", Aim::Ground(TREE));
    let mut jump_trail = 0;
    for _ in 0..70 {
        duel.ticks(1);
        jump_trail = jump_trail.max(duel.screen.drawn_whole("/monkey_king_jump_trail.vpcf"));
    }
    duel.expect_heard(&[
        ("Hero_MonkeyKing.TreeJump.Cast", 1),
        ("Hero_MonkeyKing.TreeJump.Tree", 1),
    ]);
    expect(
        jump_trail > 0,
        Expected::contract("Tree Dance leaves a whole jump trail", true),
    );

    duel.screen.forget();
    duel.cast("monkey_king_primal_spring", Aim::Ground([350, 0]));
    let mut spring_channel = 0;
    for _ in 0..90 {
        duel.ticks(1);
        spring_channel =
            spring_channel.max(duel.screen.drawn_whole("/monkey_king_spring_channel.vpcf"));
    }
    duel.expect_heard(&[("Hero_MonkeyKing.Spring.Channel", 1)]);
    expect(
        spring_channel > 0,
        Expected::contract("Primal Spring channel effect renders whole", true),
    );
}

#[test]
#[ignore = "red: GD-G13-016b: Primal Spring landing burst and impact sound are missing"]
fn monkey_king_primal_spring_is_heard_to_land_where_he_is_seen_to() {
    const TREE: [i32; 2] = [400, 0];
    let mut duel = Duel::alone(HeroId::MONKEY_KING);
    let own = duel.own();
    let tree_spot = duel.read(own, |unit| unit.pos) + Vec2::from_ints(TREE[0], TREE[1]);
    duel.cheat(Cheat::PlantTree { at: tree_spot });
    duel.ticks(20);
    duel.cast("monkey_king_tree_dance", Aim::Ground(TREE));
    duel.ticks(70);
    duel.screen.forget();

    let from = duel.read(own, |unit| unit.pos);
    duel.cast("monkey_king_primal_spring", Aim::Ground([400, 0]));
    let mut burst_whole = 0;
    for _ in 0..100 {
        duel.ticks(1);
        burst_whole = burst_whole.max(duel.screen.drawn_whole("/monkey_king_spring.vpcf"));
    }
    let far = (duel.read(own, |unit| unit.pos).x - from.x).to_f32();

    duel.expect_heard(&[("Hero_MonkeyKing.Spring.Channel", 1)]);
    expect(
        far > 300.0,
        Expected::contract("Monkey King lands far from the tree", true),
    );
    expect(
        (
            burst_whole > 0,
            duel.screen.heard("Hero_MonkeyKing.Spring.Impact"),
        ),
        Expected::contract(
            "Primal Spring landing burst renders whole and its impact sound is heard",
            (true, 1),
        ),
    );
}

#[test]
fn monkey_king_wukongs_command_is_heard_to_end_when_its_ring_goes() {
    let mut duel = Duel::alone(HeroId::MONKEY_KING);
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("monkey_king_wukongs_command", Aim::Ground([0, 0]));
    let mut ring_whole = 0;
    let mut positions_whole = 0;
    for _ in 0..90 {
        duel.ticks(1);
        ring_whole = ring_whole.max(duel.screen.drawn_whole("/monkey_king_furarmy_ring.vpcf"));
        positions_whole = positions_whole.max(
            duel.screen
                .drawn_whole("/monkey_king_fur_army_positions.vpcf"),
        );
    }
    let mut is_gone = false;
    for _ in 0..600 {
        if duel
            .screen
            .effects("/monkey_king_furarmy_ring.vpcf")
            .is_empty()
        {
            is_gone = true;
            break;
        }
        duel.ticks(1);
    }
    duel.ticks(10);

    expect(
        (ring_whole > 0, positions_whole > 0),
        Expected::contract(
            "Wukong's Command ring and soldier position effects render whole",
            (true, true),
        ),
    );
    expect(is_gone, Expected::contract("the ring ends", true));
    duel.expect_heard(&[("Hero_MonkeyKing.FurArmy.End", 1)]);
}

#[test]
#[ignore = "red: GD-G13-007: Wukong's Command does not project its ring soldiers so none are drawn"]
fn monkey_king_wukongs_command_is_heard_and_fills_its_rings_with_soldiers() {
    let mut duel = Duel::alone(HeroId::MONKEY_KING);
    duel.ticks(20);
    duel.screen.forget();
    let alone = duel.screen.presenter.actor_pose_count();
    duel.cast("monkey_king_wukongs_command", Aim::Ground([0, 0]));
    let mut ring_whole = 0;
    let mut together = alone;
    for _ in 0..100 {
        duel.ticks(1);
        ring_whole = ring_whole.max(duel.screen.drawn_whole("/monkey_king_furarmy_ring.vpcf"));
        together = together.max(duel.screen.presenter.actor_pose_count());
    }
    let soldiers = together.saturating_sub(alone);

    duel.expect_heard(&[("Hero_MonkeyKing.FurArmy", 1)]);
    expect(
        ring_whole > 0,
        Expected::contract("Wukong's Command ring renders whole", true),
    );
    expect(
        (soldiers, soldiers >= 5),
        Expected::contract(
            "at least five soldiers are drawn inside the ring",
            (soldiers, true),
        ),
    );
}
