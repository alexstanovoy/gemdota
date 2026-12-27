//! Gold rings for the player it is paid to, whatever it is paid for and however full the purse.
use super::super::sounds::places::Stage;
use dotaoss_proto::{
    EntityId, EventKind, GoldAward, GoldAwardKind, HeroId, RuneKind, SlotId, Team, UnitKind,
};
use gemdota2_assets::dota_7029_constants::LAST_HIT_COINS_PARTICLE;
use gemdota2_client::Client;
use gemdota2_testkit::{Expected, expect};

const COINS: &str = "General.Coins";
const PLAYER: SlotId = SlotId::of::<0>();

fn award(kind: GoldAwardKind, amount: i32, gross: i32) -> GoldAward {
    GoldAward {
        recipient: PLAYER,
        team: Team::Radiant,
        kind,
        amount,
        gross,
    }
}

/// A fall that was worth `bounty` to whoever dealt the last blow, or paid out as `awards` say.
fn fall(
    unit: EntityId,
    killer: Option<EntityId>,
    bounty: Option<u16>,
    awards: Vec<GoldAward>,
) -> EventKind {
    EventKind::Died {
        unit,
        killer,
        denied: false,
        gold: 0,
        bounty: bounty.map(i32::from),
        assists: 0,
        awards: (!awards.is_empty()).then(|| Box::new(awards)),
        credited_hero: None,
        bounty_gross: bounty,
    }
}

/// What a quiet seat hears as the last unit on its stage falls.
fn heard(kind: UnitKind, event: impl Fn(&Stage, EntityId) -> EventKind) -> Vec<String> {
    let mut stage = Stage::open();
    let body = stage.stand(0, stage.enemy.clone(), kind);
    stage.raised([], 3);
    let event = event(&stage, body);
    stage.view().units.pop();
    stage.raised([event], 20)
}

fn rings(kind: UnitKind, event: impl Fn(&Stage, EntityId) -> EventKind) -> usize {
    let heard = heard(kind, event);
    heard.iter().filter(|name| *name == COINS).count()
}

/// Where the heroes of two other players stand, one of each side.
const ALLY: u32 = 1;
const ENEMY: u32 = 2;

/// How many times coins fly up as the last unit on a quiet stage falls.
fn throws(kind: UnitKind, event: impl Fn(&Stage, EntityId) -> EventKind) -> usize {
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
    let event = event(&stage, body);
    let fallen = stage.view().units.pop().expect("who falls");
    let lies = EventKind::UnitDeathPose {
        unit: body,
        at: fallen.pos,
        facing: fallen.facing,
        audience: None,
    };
    stage.tell([lies, event]);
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
    let last_hit = |stage: &Stage, body| fall(body, Some(stage.hero.id), Some(41), vec![]);
    let thrown = CREEPS.map(|kind| throws(kind, last_hit));
    expect(
        thrown,
        Expected::contract("coins once for each creep", [1; CREEPS.len()]),
    );
}

#[test]
fn no_coins_fly_up_from_a_deny_a_hero_a_building_or_what_others_kill() {
    let last_hit = |stage: &Stage, body| fall(body, Some(stage.hero.id), Some(41), vec![]);
    let deny = |stage: &Stage, body| {
        let mut denied = last_hit(stage, body);
        if let EventKind::Died { denied, .. } = &mut denied {
            *denied = true;
        }
        denied
    };
    let hero_kill = |stage: &Stage, body| {
        let own = award(GoldAwardKind::KillBounty, 240, 240);
        fall(body, Some(stage.hero.id), Some(240), vec![own])
    };
    let by_a_tower = |stage: &Stage, body| fall(body, Some(stage.tower), Some(41), vec![]);
    let by_another = |index: u32| {
        let killer = Some(EntityId::side(1000 + index));
        move |_: &Stage, body| fall(body, killer, Some(41), vec![])
    };
    let by_itself = |_: &Stage, body| fall(body, None, Some(41), vec![]);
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
    let last_hit = |stage: &Stage, body| fall(body, Some(stage.hero.id), Some(41), vec![]);
    let kill = |stage: &Stage, body| {
        let own = award(GoldAwardKind::KillBounty, 240, 240);
        fall(body, Some(stage.hero.id), Some(240), vec![own])
    };
    let assist = |_: &Stage, body| {
        let share = award(GoldAwardKind::AssistGold, 90, 90);
        fall(body, None, None, vec![share])
    };
    let full_purse = |stage: &Stage, body| {
        let own = award(GoldAwardKind::KillBounty, 0, 240);
        let fall = fall(body, Some(stage.hero.id), Some(240), vec![own]);
        let EventKind::Died {
            unit,
            killer,
            awards,
            bounty_gross,
            ..
        } = fall
        else {
            unreachable!("a fall")
        };
        EventKind::Died {
            unit,
            killer,
            denied: false,
            gold: 0,
            bounty: Some(0),
            assists: 0,
            awards,
            credited_hero: None,
            bounty_gross,
        }
    };
    let bounty_rune = |stage: &Stage, _| EventKind::RuneActivated {
        unit: stage.hero.id,
        kind: RuneKind::Bounty,
        bottled: false,
        gold: Some(40),
    };
    let midas = |stage: &Stage, body| EventKind::ItemUsed {
        caster: Some(stage.hero.id),
        item: dotaoss_core::item_by_key("item_hand_of_midas").expect("a stock item"),
        at: None,
        target: Some(body),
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
    let others = |stage: &Stage, body| fall(body, Some(stage.tower), Some(41), vec![]);
    let free = |stage: &Stage, body| fall(body, Some(stage.hero.id), Some(0), vec![]);
    let teammate = |stage: &Stage, body| {
        let own = GoldAward {
            recipient: SlotId::of::<3>(),
            ..award(GoldAwardKind::KillBounty, 240, 240)
        };
        fall(body, Some(stage.hero.id), None, vec![own])
    };
    let enemy_rune = |_: &Stage, body| EventKind::RuneActivated {
        unit: body,
        kind: RuneKind::Bounty,
        bottled: false,
        gold: Some(40),
    };
    let silent = [
        rings(UnitKind::CreepMelee, others),
        rings(UnitKind::CreepMelee, free),
        rings(UnitKind::Hero, teammate),
        rings(UnitKind::Hero, enemy_rune),
    ];
    let deny = heard(UnitKind::CreepMelee, |stage, body| {
        let mut denied = fall(body, Some(stage.hero.id), None, vec![]);
        if let EventKind::Died { denied, .. } = &mut denied {
            *denied = true;
        }
        denied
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
        stage.raised([fall(body, Some(stage.hero.id), Some(41), vec![])], 20);
        loud.push(stage.ear.peak > quiet * 1.2 && stage.ear.peak > 1e-2);
    }
    let missed = stage.ear.client.take_unheard();
    expect(
        (loud, missed.len()),
        Expected::owner("heard every time, and never dropped", (vec![true; 3], 0)),
    );
}
