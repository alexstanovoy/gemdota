//! Gold rings for the player it is paid to, whatever it is paid for and however full the purse.
use super::super::sounds::places::Stage;
use dotaoss_proto::{
    DeathPose, EntityId, EventKind, GoldWhy, HeroId, Payment, RuneKind, SlotId, Team, UnitKind,
};
use gemdota_assets::constants::LAST_HIT_COINS_PARTICLE;
use gemdota_client::Client;
use gemdota_testkit::{Expected, expect};

const COINS: &str = "General.Coins";
const PLAYER: SlotId = SlotId::of::<0>();

fn paid(to: SlotId, from: Option<EntityId>, why: GoldWhy, amount: i32, gross: i32) -> EventKind {
    EventKind::Paid {
        to,
        team: Team::Radiant,
        from,
        payment: Payment::Gold { amount, gross, why },
    }
}

/// A fall (optionally accompanied by payment events).
fn fall(
    unit: EntityId,
    killer: Option<EntityId>,
    denied: bool,
    pose: Option<DeathPose>,
    payments: Vec<EventKind>,
) -> Vec<EventKind> {
    let mut out = Vec::with_capacity(1 + payments.len());
    out.push(EventKind::Died {
        unit,
        killer,
        denied,
        assists: 0,
        credited_hero: None,
        pose,
        audience: None,
    });
    out.extend(payments);
    out
}

/// What a quiet seat hears as the last unit on its stage falls.
fn heard(kind: UnitKind, events: impl Fn(&Stage, EntityId) -> Vec<EventKind>) -> Vec<String> {
    let mut stage = Stage::open();
    let body = stage.stand(0, stage.enemy.clone(), kind);
    stage.raised([], 3);
    let events = events(&stage, body);
    stage.view().units.pop();
    stage.raised(events, 20)
}

fn rings(kind: UnitKind, events: impl Fn(&Stage, EntityId) -> Vec<EventKind>) -> usize {
    let heard = heard(kind, events);
    heard.iter().filter(|name| *name == COINS).count()
}

/// Where the heroes of two other players stand, one of each side.
const ALLY: u32 = 1;
const ENEMY: u32 = 2;

/// How many times coins fly up as the last unit on a quiet stage falls.
fn throws(kind: UnitKind, events: impl Fn(&Stage, EntityId, DeathPose) -> Vec<EventKind>) -> usize {
    let mut stage = Stage::open();
    // The match has one player of each side.
    let mut ally = stage.view().players[0].clone();
    ally.slot = SlotId::of::<2>();
    stage.view().players.push(ally);
    let others = [
        (ALLY, stage.hero.clone(), SlotId::of::<2>()),
        (ENEMY, stage.enemy.clone(), SlotId::of::<1>()),
    ];
    for (index, like, owner) in others {
        stage.stand(index, like, UnitKind::Hero);
        let hero = stage.view().units.last_mut();
        hero.expect("who has just come").owner = Some(owner);
    }
    let body = stage.stand(3, stage.enemy.clone(), kind);
    stage.raised([], 3);
    let fallen = stage.view().units.pop().expect("who falls");
    let pose = DeathPose {
        at: fallen.pos,
        facing: fallen.facing,
    };
    let events = events(&stage, body, pose);
    stage.tell(events);
    coins_in_the_air(&stage.ear.client)
}

/// The last hits whose coins fly now.
pub fn coins_in_the_air(client: &Client) -> usize {
    let effects = client.live_effects();
    let coins = effects.filter(|effect| *effect.tree.definition.path == *LAST_HIT_COINS_PARTICLE);
    coins.count()
}

const CREEPS: [UnitKind; 5] = [
    UnitKind::CreepMelee,
    UnitKind::CreepFlagbearer,
    UnitKind::CreepRanged,
    UnitKind::CreepSiege,
    UnitKind::CreepNeutral,
];

/// Build 7029 throws them for these alone, on a fall that the player themself brought about.
#[test]
fn coins_fly_up_once_from_every_kind_of_creep_the_player_hits_last() {
    let last_hit = |stage: &Stage, body, pose| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            Some(pose),
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 41, 41)],
        )
    };
    let thrown = CREEPS.map(|kind| throws(kind, last_hit));
    expect(
        thrown,
        Expected::contract("coins once for each creep", [1; CREEPS.len()]),
    );
}

#[test]
fn no_coins_fly_up_from_a_deny_a_hero_a_building_or_what_others_kill() {
    let last_hit = |stage: &Stage, body, pose| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            Some(pose),
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 41, 41)],
        )
    };
    let deny =
        |stage: &Stage, body, pose| fall(body, Some(stage.hero.id), true, Some(pose), vec![]);
    let hero_kill = |stage: &Stage, body, pose| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            Some(pose),
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 240, 240)],
        )
    };
    let by_a_tower =
        |stage: &Stage, body, pose| fall(body, Some(stage.tower), false, Some(pose), vec![]);
    let by_another = |index: u32| {
        let killer = Some(EntityId::side(1000 + index));
        move |_: &Stage, body, pose| fall(body, killer, false, Some(pose), vec![])
    };
    let by_itself = |_: &Stage, body, pose| fall(body, None, false, Some(pose), vec![]);
    let falls = [
        ("a deny", throws(UnitKind::CreepMelee, deny)),
        (
            "a deny of a ranged creep",
            throws(UnitKind::CreepRanged, deny),
        ),
        ("a hero", throws(UnitKind::Hero, hero_kill)),
        ("a tower", throws(UnitKind::Tower, last_hit)),
        ("a courier", throws(UnitKind::Courier, last_hit)),
        ("hit by a tower", throws(UnitKind::CreepMelee, by_a_tower)),
        (
            "hit by an ally",
            throws(UnitKind::CreepMelee, by_another(ALLY)),
        ),
        (
            "a neutral hit by an ally",
            throws(UnitKind::CreepNeutral, by_another(ALLY)),
        ),
        (
            "hit by an enemy",
            throws(UnitKind::CreepNeutral, by_another(ENEMY)),
        ),
        ("hit by nobody", throws(UnitKind::CreepMelee, by_itself)),
    ];
    expect(
        falls,
        Expected::contract("no coins", falls.map(|(fall, _)| (fall, 0))),
    );
}

#[test]
fn everything_that_pays_the_player_rings_once() {
    let last_hit = |stage: &Stage, body| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            None,
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 41, 41)],
        )
    };
    let kill = |stage: &Stage, body| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            None,
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 240, 240)],
        )
    };
    let assist = |_: &Stage, body| {
        fall(
            body,
            None,
            false,
            None,
            vec![paid(PLAYER, Some(body), GoldWhy::Assist, 90, 90)],
        )
    };
    let full_purse = |stage: &Stage, body| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            None,
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 0, 240)],
        )
    };
    let bounty_rune = |stage: &Stage, _| {
        vec![
            EventKind::RuneActivated {
                unit: stage.hero.id,
                kind: RuneKind::Bounty,
                bottled: false,
                gold: Some(40),
            },
            paid(PLAYER, None, GoldWhy::Rune, 40, 40),
        ]
    };
    let midas = |stage: &Stage, body| {
        let item = dotaoss_core::item_by_key("item_hand_of_midas").expect("a stock item");
        vec![
            EventKind::ItemUsed {
                caster: Some(stage.hero.id),
                item,
                at: None,
                target: Some(body),
            },
            paid(PLAYER, Some(body), GoldWhy::Item(item), 160, 160),
        ]
    };
    let sources = [
        ("midas", rings(UnitKind::CreepMelee, midas)),
        ("lane creep", rings(UnitKind::CreepMelee, last_hit)),
        ("neutral", rings(UnitKind::CreepNeutral, last_hit)),
        ("tower", rings(UnitKind::Tower, last_hit)),
        ("roshan", rings(UnitKind::Roshan, last_hit)),
        ("courier", rings(UnitKind::Courier, last_hit)),
        ("hero", rings(UnitKind::Hero, kill)),
        ("assist", rings(UnitKind::Hero, assist)),
        ("full purse", rings(UnitKind::Hero, full_purse)),
        ("bounty rune", rings(UnitKind::CreepMelee, bounty_rune)),
    ];
    expect(
        sources,
        Expected::owner(
            "one ring of coins for each payment",
            sources.map(|(source, _)| (source, 1)),
        ),
    );
}

#[test]
fn what_pays_the_player_nothing_does_not_ring_and_a_deny_has_its_own_cue() {
    let others = |stage: &Stage, body| fall(body, Some(stage.tower), false, None, vec![]);
    let free = |stage: &Stage, body| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            None,
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 0, 0)],
        )
    };
    let teammate = |stage: &Stage, body| {
        fall(
            body,
            Some(stage.hero.id),
            false,
            None,
            vec![paid(
                SlotId::of::<3>(),
                Some(body),
                GoldWhy::KillBounty,
                240,
                240,
            )],
        )
    };
    let enemy_rune = |_: &Stage, body| {
        vec![EventKind::RuneActivated {
            unit: body,
            kind: RuneKind::Bounty,
            bottled: false,
            gold: Some(40),
        }]
    };
    let silent = [
        rings(UnitKind::CreepMelee, others),
        rings(UnitKind::CreepMelee, free),
        rings(UnitKind::Hero, teammate),
        rings(UnitKind::Hero, enemy_rune),
    ];
    let deny = heard(UnitKind::CreepMelee, |stage, body| {
        fall(body, Some(stage.hero.id), true, None, vec![])
    });
    expect(
        (silent, deny.contains(&"UI.Deny.Melee".to_owned())),
        Expected::contract("no coins, and the stock cue of a deny", ([0; 4], true)),
    );
}

#[test]
fn coins_rise_over_the_map_around_them() {
    let mut stage = Stage::open();
    expect(
        stage.enemy.hero,
        Expected::self_check("the enemy on the stage", Some(HeroId::LINA)),
    );
    let mut loud = Vec::new();
    for unseen in 0..3 {
        let quiet = stage.settle();
        // Something that falls out of sight makes no sound of its own.
        let body = EntityId::side(4000 + unseen);
        let events = fall(
            body,
            Some(stage.hero.id),
            false,
            None,
            vec![paid(PLAYER, Some(body), GoldWhy::KillBounty, 41, 41)],
        );
        stage.raised(events, 20);
        loud.push(stage.ear.peak > quiet * 1.2 && stage.ear.peak > 1e-2);
    }
    let missed = stage.ear.client.take_unheard();
    expect(
        (loud, missed.len()),
        Expected::owner("heard every time, and never dropped", (vec![true; 3], 0)),
    );
}

#[test]
#[ignore = "red: GD-G01-010: what the greed pays looks like any other gold"]
fn what_greed_pays_has_coins_and_a_number_of_its_own() {
    use super::super::{
        duel::Duel,
        hud_heroes::{expect_that, hero},
        screen::at,
    };
    use dotaoss_proto::{Cheat, CheatHp, CheatVitals, Target, UnitTemplateId, Vec2};
    use gemdota_engine::api::Action;
    use gemdota_particles::CpIndex;

    let own_gold = |duel: &Duel| -> i32 {
        duel.screen
            .presenter
            .match_snapshot(at(duel.screen.now))
            .frame
            .expect("frame")
            .players()
            .iter()
            .find(|p| p.slot == PLAYER)
            .and_then(|p| p.own.as_ref())
            .map_or(0, |o| o.gold)
    };

    // Case 1: Flagbearer creep bonus gold plays alchemist_lasthit_coins and
    // alchemist_lasthit_msg_gold with CP1.y equal to the bonus gold paid.
    const FLAG_BONUS: i32 = 44;
    let mut stage = Stage::open();
    let flag_body = stage.stand(0, stage.enemy.clone(), UnitKind::CreepFlagbearer);
    stage
        .view()
        .units
        .last_mut()
        .expect("flagbearer unit")
        .template = UnitTemplateId::of_key("npc_dota_creep_badguys_flagbearer");
    stage.raised([], 3);
    let fallen = stage.view().units.pop().expect("flagbearer falls");
    let pose = DeathPose {
        at: fallen.pos,
        facing: fallen.facing,
    };
    stage.tell(fall(
        flag_body,
        Some(stage.hero.id),
        false,
        Some(pose),
        vec![
            paid(PLAYER, Some(flag_body), GoldWhy::KillBounty, 37, 37),
            paid(
                PLAYER,
                Some(flag_body),
                GoldWhy::FlagbearerBonus,
                FLAG_BONUS,
                FLAG_BONUS,
            ),
        ],
    ));
    let cp1 = CpIndex::new(1).expect("CP1");
    let mut flag_coins = 0usize;
    let mut flag_numbers = Vec::new();
    for eff in stage.ear.client.live_effects() {
        let path: &str = &eff.tree.definition.path;
        if path.contains("alchemist_lasthit_coins") {
            flag_coins += 1;
        }
        if path.contains("alchemist_lasthit_msg_gold") {
            flag_numbers.push(eff.points[cp1].pos.y.round() as i32);
        }
    }
    expect(
        (flag_coins > 0, flag_numbers.contains(&FLAG_BONUS)),
        Expected::contract(
            "a Flagbearer bonus plays alchemist_lasthit_coins and alchemist_lasthit_msg_gold with CP1.y equal to the bonus gold paid",
            (true, true),
        ),
    );
    drop(stage);

    // Case 2: Alchemist's Greevil's Greed plays the same bonus coins and number equal to the bonus gold paid.
    let mut duel = Duel::against(hero("alchemist"), HeroId::AXE, [900, 0]);
    let at_spot = duel.read(duel.own(), |u| u.pos) + Vec2::from_ints(-250, 0);
    duel.cheat(Cheat::CreateCreeps {
        enemy: true,
        at: at_spot,
    });
    duel.ticks(5);
    let creep = duel
        .units(|u| {
            u.template
                .and_then(|t| t.key())
                .is_some_and(|k| k.contains("creep_badguys_melee"))
                .then_some(u.id)
        })
        .into_iter()
        .next()
        .expect("enemy melee creep");
    duel.cheat(Cheat::SetVitals {
        target: Target::Unit(creep),
        vitals: CheatVitals::Hp(CheatHp::of::<10>()),
    });
    let mut prev_gold = own_gold(&duel);
    duel.screen.forget();
    duel.screen.order(Action::Attack(Target::Unit(creep)));
    let mut plain_coins = 0u32;
    let mut greed_coins = 0u32;
    let mut greed_gold = 0u32;
    let mut greed_numbers = Vec::new();
    let mut base_floater = None;
    let mut kill_gold_gain = 0i32;
    for _ in 0..48 {
        duel.ticks(1);
        let cur_gold = own_gold(&duel);
        let delta = cur_gold - prev_gold;
        if kill_gold_gain == 0 && delta >= 30 {
            kill_gold_gain = delta;
        }
        prev_gold = cur_gold;
        for f in duel.screen.presenter.client().floaters().shown() {
            if f.kind == gemdota_ui::hud::FloaterKind::Gold && base_floater.is_none() {
                base_floater = Some(f.amount as i32);
            }
        }
        plain_coins = plain_coins.max(duel.screen.drawn("generic_gameplay/lasthit_coins"));
        greed_coins = greed_coins.max(duel.screen.drawn("alchemist_lasthit_coins"));
        greed_gold = greed_gold.max(duel.screen.drawn("alchemist_lasthit_msg_gold"));
        for eff in duel.screen.effects("alchemist_lasthit_msg_gold") {
            greed_numbers.push(eff.points[1][1].round() as i32);
        }
    }
    // On the first kill, Greevil's Greed pays its base bonus (2) and advances its stack counter
    // by the same step (to 4), while combat_floaters combines base bounty + bonus into one floater.
    let greed_stacks = duel
        .read(duel.own(), |u| {
            u.effects
                .iter()
                .find(|e| e.id == dotaoss_proto::EffectId::GOBLINS_GREED)
                .and_then(|e| e.stacks)
        })
        .unwrap_or(0) as i32;
    let expected_bonus = greed_stacks / 2;
    expect_that(
        (
            duel.screen.heard("General.Coins"),
            plain_coins,
            duel.screen.peak(),
            kill_gold_gain,
            base_floater,
            greed_stacks,
            expected_bonus,
        ),
        duel.screen.heard("General.Coins") >= 2
            && plain_coins > 0
            && duel.screen.peak() > 0.05
            && kill_gold_gain >= 36
            && expected_bonus > 0,
        "last-hitting a creep pays both base bounty and Greevil's Greed bonus gold",
    );
    expect_that(
        (greed_coins, greed_gold, expected_bonus, &greed_numbers),
        greed_coins > 0 && greed_gold > 0 && greed_numbers.contains(&expected_bonus),
        "Greevil's Greed draws alchemist_lasthit_coins and alchemist_lasthit_msg_gold with CP1.y equal to the bonus gold paid",
    );
}
