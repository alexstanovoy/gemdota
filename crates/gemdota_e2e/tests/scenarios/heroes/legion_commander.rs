//! What Legion Commander shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHealthPct, CheatManaPct, EffectId, HeroId, Vec2};
use gemdota_engine::api::Action;
use gemdota_particles::CpIndex;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn against_pudge(away: i32) -> Duel {
    Duel::against(HeroId::LEGION_COMMANDER, HeroId::PUDGE, [away, 0])
}

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn drawn_count(duel: &Duel, file: &str) -> usize {
    duel.screen
        .effects(file)
        .into_iter()
        .filter(|effect| drawn(effect) > 0)
        .count()
}

fn places_of(duel: &Duel, file: &str) -> Vec<[f32; 2]> {
    duel.screen
        .effects(file)
        .into_iter()
        .map(|effect| [effect.points[0][0], effect.points[0][1]])
        .collect()
}

fn drawn_places_of(duel: &Duel, file: &str) -> Vec<[f32; 2]> {
    duel.screen
        .effects(file)
        .into_iter()
        .filter(|effect| drawn(effect) > 0)
        .map(|effect| [effect.points[0][0], effect.points[0][1]])
        .collect()
}

fn status_labels(duel: &Duel) -> Vec<String> {
    let bars = duel.screen.presenter.client().world_overlay().bars();
    let ui = bars.expect("overhead unit bars").ui();
    ui.descendants(ui.root())
        .expect("world bar descendants")
        .iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref())
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[test]
#[ignore = "red: GD-G10-001: Duel draws a ring on both duelists instead of one"]
fn a_duel_shows_one_ring_and_sounds_once() {
    let mut duel = against_pudge(350);
    duel.cast("legion_commander_duel", Aim::Foe);
    let mut rings = 0;
    for _ in 0..60 {
        duel.ticks(1);
        rings = rings.max(drawn_count(&duel, "/legion_duel_ring.vpcf"));
    }
    duel.expect_heard(&[
        ("Hero_LegionCommander.Duel", 1),
        ("Hero_LegionCommander.Duel.Cast", 1),
    ]);
    expect(rings, Expected::contract("one ring for one duel", 1));
}

#[test]
#[ignore = "red: GD-G10-002: the Duel ring stands on a duelist instead of between them"]
fn a_duel_ring_lies_between_the_duelists() {
    let mut duel = against_pudge(350);
    duel.cast("legion_commander_duel", Aim::Foe);
    duel.ticks(20);
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LegionCommander.Duel") > 0,
        ),
        Expected::contract("Duel is heard aloud", (true, true)),
    );
    let own = duel.read(duel.own(), |unit| unit.pos);
    let foe = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);
    let middle = [
        (own.x.to_int() + foe.x.to_int()) as f32 / 2.0,
        (own.y.to_int() + foe.y.to_int()) as f32 / 2.0,
    ];
    let rings = drawn_places_of(&duel, "/legion_duel_ring.vpcf");
    expect(
        !rings.is_empty(),
        Expected::contract("a duel has a ring", true),
    );
    let centered = rings.iter().all(|[x, y]| {
        let (dx, dy) = (x - middle[0], y - middle[1]);
        (dx * dx + dy * dy).sqrt() < 20.0
    });
    expect(
        (&rings, middle, centered),
        Expected::contract(
            "the ring lies between the two duelists",
            (&rings, middle, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-003: Duel bursts into light on the caster alone"]
fn a_duel_bursts_on_both_duelists() {
    let mut duel = against_pudge(150);
    duel.cast("legion_commander_duel", Aim::Foe);
    let mut bursts = 0;
    for _ in 0..30 {
        duel.ticks(1);
        bursts = bursts.max(drawn_count(&duel, "/legion_duel.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LegionCommander.Duel.Cast") > 0,
        ),
        Expected::contract("Duel cast is heard aloud", (true, true)),
    );
    expect(
        bursts,
        Expected::contract("Duel bursts on both duelists", 2),
    );
}

#[test]
fn spells_of_legion_commander_are_seen_and_heard() {
    let mut duel = against_pudge(350);
    duel.cast("legion_commander_overwhelming_odds", Aim::Nobody);
    let (mut odds, mut cast, mut buff) = (0, 0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        odds = odds.max(duel.screen.drawn("/legion_commander_odds.vpcf"));
        cast = cast.max(duel.screen.drawn("/legion_commander_odds_cast.vpcf"));
        buff = buff.max(duel.screen.drawn("/legion_commander_odds_buff.vpcf"));
    }
    expect(
        (odds > 0, cast > 0, buff > 0),
        Expected::contract(
            "Overwhelming Odds ring, cast, and buff are drawn",
            (true, true, true),
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LegionCommander.Overwhelming.Cast") > 0,
            duel.screen
                .heard("Hero_LegionCommander.Overwhelming.Location")
                > 0,
        ),
        Expected::contract(
            "Overwhelming Odds cast and location are heard aloud",
            (true, true, true),
        ),
    );

    duel.ticks(60);
    duel.screen.forget();
    duel.cast("legion_commander_press_the_attack", Aim::Own);
    let (mut press, mut owner) = (0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        press = press.max(duel.screen.drawn("/legion_commander_press.vpcf"));
        owner = owner.max(duel.screen.drawn("/legion_commander_press_owner.vpcf"));
    }
    expect(
        (press > 0, owner > 0),
        Expected::contract("Press the Attack and owner effects are drawn", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LegionCommander.PressTheAttack") > 0,
        ),
        Expected::contract("Press the Attack is heard aloud", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G10-015: a thrown Blood Grenade hangs in the air for twenty seconds without bursting"]
fn a_blood_grenade_bursts_where_it_is_heard_to_and_is_gone() {
    let mut duel = against_pudge(900);
    duel.give("item_blood_grenade");
    duel.ticks(20);
    duel.screen.forget();
    let own = duel.read(duel.own(), |unit| unit.pos);
    let aim = own + Vec2::from_ints(400, -100);
    let [ax, ay] = [aim.x.to_f32(), aim.y.to_f32()];
    duel.cast("item_blood_grenade", Aim::Ground([400, -100]));
    let cp5 = CpIndex::new(5).expect("cp5");
    let (mut thrown, mut burst_at_aim) = (0, false);
    for _ in 0..90 {
        duel.ticks(1);
        let live = duel.screen.effects("/blood_grenade_projectile.vpcf");
        thrown = thrown.max(live.iter().filter(|effect| drawn(effect) > 0).count());
        let burst_spots: Vec<(i64, [f32; 3])> = duel
            .screen
            .presenter
            .client()
            .live_effects()
            .filter(|fx| {
                fx.tree
                    .definition
                    .path
                    .contains("/blood_grenade_projectile.vpcf")
            })
            .map(|fx| (fx.start.at.micros(), fx.points[cp5].pos.to_array()))
            .collect();
        for effect in &live {
            let has_burst = effect
                .draws
                .iter()
                .any(|draw| draw.count > 0 && draw.system.contains("endcap"));
            if has_burst {
                // Endcap burst systems anchor at CP5 (the landing spot), while CP0 is the throw hand.
                burst_at_aim |= burst_spots
                    .iter()
                    .filter(|(started, _)| *started == effect.started_micros)
                    .any(|(_, [x, y, _])| {
                        let (dx, dy) = (x - ax, y - ay);
                        (dx * dx + dy * dy).sqrt() < 150.0
                    });
            }
        }
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Item.BloodGrenade.Cast") > 0,
            duel.screen.heard("Item.BloodGrenade.Location") > 0,
        ),
        Expected::contract(
            "Blood Grenade cast and impact are heard aloud",
            (true, true, true),
        ),
    );
    expect(
        thrown,
        Expected::contract("one Blood Grenade projectile in flight", 1),
    );
    let left = places_of(&duel, "/blood_grenade_projectile.vpcf");
    expect(
        (burst_at_aim, left.is_empty(), &left),
        Expected::contract(
            "Blood Grenade bursts where it lands and is gone after landing",
            (true, true, &left),
        ),
    );
}

#[test]
fn consumables_are_seen_and_heard() {
    let mut duel = Duel::alone(HeroId::LEGION_COMMANDER);
    for (key, aim, file, event) in [
        (
            "item_flask",
            Aim::Own,
            "/healing_flask.vpcf",
            "DOTA_Item.HealingSalve.Activate",
        ),
        (
            "item_clarity",
            Aim::Own,
            "/healing_clarity.vpcf",
            "DOTA_Item.ClarityPotion.Activate",
        ),
        (
            "item_enchanted_mango",
            Aim::Own,
            "/mango_active.vpcf",
            "DOTA_Item.Mango.Activate",
        ),
        (
            "item_faerie_fire",
            Aim::Nobody,
            "/fish_bones_active.vpcf",
            "DOTA_Item.FaerieSpark.Activate",
        ),
        ("item_bottle", Aim::Own, "/bottle.vpcf", "Bottle.Drink"),
        (
            "item_smoke_of_deceit",
            Aim::Nobody,
            "/smoke_of_deceit.vpcf",
            "DOTA_Item.SmokeOfDeceit.Activate",
        ),
    ] {
        duel.give(key);
        duel.cheat(Cheat::SetPools {
            health: CheatHealthPct::new(40).expect("a health share"),
            mana: CheatManaPct::new(40).expect("a mana share"),
        });
        duel.ticks(20);
        duel.screen.forget();
        duel.cast(key, aim);
        let mut drawn = 0;
        for _ in 0..30 {
            duel.ticks(1);
            drawn = drawn.max(duel.screen.drawn(file));
        }
        expect(
            (key, drawn > 0),
            Expected::contract("consumable effect is drawn", (key, true)),
        );
        expect(
            (key, duel.screen.peak() > 0.05, duel.screen.heard(event) > 0),
            Expected::contract("consumable sound is heard aloud", (key, true, true)),
        );
    }
}

#[test]
#[ignore = "red: GD-G10-020: Town Portal Scroll arrival beam stands at the aim spot and lacks TELEPORTING label"]
fn a_town_portal_scroll_opens_at_both_ends() {
    let mut duel = Duel::alone(HeroId::LEGION_COMMANDER);
    duel.give("item_tpscroll");
    duel.ticks(20);
    duel.screen.forget();
    let from = duel.read(duel.own(), |unit| unit.pos);
    duel.cast("item_tpscroll", Aim::Ground([900, 0]));
    let (mut disc, mut ghost, mut teleporting) = (0, false, false);
    for _ in 0..90 {
        duel.ticks(1);
        disc = disc.max(duel.screen.drawn("/teleport_origin.vpcf"));
        ghost |= !duel
            .screen
            .presenter
            .drawn_particle_model_positions("teleport_end.vpcf")
            .is_empty();
        teleporting |= status_labels(&duel)
            .iter()
            .any(|label| label == "teleporting");
    }
    let start = drawn_places_of(&duel, "/teleport_start.vpcf");
    let end = drawn_places_of(&duel, "/teleport_end.vpcf");
    duel.ticks(70);
    let to = duel.read(duel.own(), |unit| unit.pos);
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Portal.Loop_Disappear") > 0,
            duel.screen.heard("Portal.Loop_Appear") > 0,
            duel.screen.heard("Portal.Hero_Disappear") > 0,
            duel.screen.heard("Portal.Hero_Appear") > 0,
        ),
        Expected::contract(
            "all four Town Portal sounds are heard aloud",
            (true, true, true, true, true),
        ),
    );
    let near = |place: [f32; 2], spot: Vec2| {
        let (dx, dy) = (
            place[0] - spot.x.to_int() as f32,
            place[1] - spot.y.to_int() as f32,
        );
        (dx * dx + dy * dy).sqrt() < 250.0
    };
    let at_start = start.iter().any(|place| near(*place, from));
    let at_end = end.iter().any(|place| near(*place, to));
    expect(
        (disc > 0, at_start),
        Expected::contract(
            "origin disc and start beam appear at departure",
            (true, true),
        ),
    );
    expect(
        (at_end, ghost, teleporting, &end, to),
        Expected::contract(
            "arrival beam, hero ghost, and TELEPORTING label appear at the landing spot",
            (true, true, true, &end, to),
        ),
    );
}

#[test]
fn a_tango_is_eaten_from_a_tree_and_heals_in_sight() {
    let mut duel = Duel::alone(HeroId::LEGION_COMMANDER);
    let own = duel.read(duel.own(), |unit| unit.pos);
    let tree = own + Vec2::from_ints(120, 0);
    duel.cheat(Cheat::PlantTree { at: tree });
    duel.give("item_tango");
    duel.cheat(Cheat::SetPools {
        health: CheatHealthPct::new(40).expect("a health share"),
        mana: CheatManaPct::new(40).expect("a mana share"),
    });
    duel.ticks(20);
    duel.screen.forget();
    duel.screen.order(Action::Hold);
    duel.cast("item_tango", Aim::Ground([120, 0]));
    let mut leaves = 0;
    for _ in 0..90 {
        duel.ticks(1);
        leaves = leaves.max(duel.screen.drawn("/healing_tango.vpcf"));
    }
    expect(
        leaves > 0,
        Expected::contract("Tango healing leaves are drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("DOTA_Item.Tango.Activate") > 0,
        ),
        Expected::contract("Tango activation is heard aloud", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G10-022: Moment of Courage counterattack is drawn but Hero_LegionCommander.Courage is silent"]
fn a_moment_of_courage_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::LEGION_COMMANDER, HeroId::AXE, [150, 0]);
    duel.cast("legion_commander_duel", Aim::Foe);
    let (mut roused, mut prev, mut seen) = (false, 0, 0);
    for _ in 0..170 {
        duel.ticks(1);
        let stacks = duel.read(duel.own(), |unit| {
            unit.effects
                .iter()
                .find(|worn| worn.id == EffectId::MOMENT_OF_COURAGE)
                .and_then(|worn| worn.stacks)
                .unwrap_or(0)
        });
        if stacks != prev {
            if prev == 1 && stacks > 1 {
                roused = true;
            }
            prev = stacks;
        }
        seen = seen.max(duel.screen.drawn("/legion_commander_courage_hit.vpcf"));
    }
    expect(
        roused,
        Expected::contract("Moment of Courage procs during the duel", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LegionCommander.Duel") > 0,
        ),
        Expected::contract("Duel is heard aloud", (true, true)),
    );
    let heard = duel.screen.heard("Hero_LegionCommander.Courage");
    expect(
        (seen > 0, heard > 0),
        Expected::contract(
            "Moment of Courage strike is both drawn and heard",
            (true, true),
        ),
    );
}
