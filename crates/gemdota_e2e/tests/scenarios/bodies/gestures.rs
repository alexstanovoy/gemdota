//! The gestures that the code of the game starts on top of what a body does.
use super::*;
use dotaoss_proto::ActionPhase;

/// Around whoever stands in the middle of the picture.
const BODY: [u32; 4] = [440, 120, 840, 560];

/// Centaur stomps where he stands, stomps as he walks, and leads a stampede.
fn centaur() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| {
        let heroes = [HeroId::CENTAUR, HeroId::AXE];
        Played::record(heroes, 300, |played| {
            played.mark("still");
            played.cast("centaur_hoof_stomp", Target::None);
            let is_winding_up = |unit: &_| wears(unit, "modifier_centaur_hoof_stomp_windup");
            played.until("a stomp", is_winding_up);
            played.step(8);
            played.mark("rears");
            played.step(60);
            played.cast("centaur_stampede", Target::None);
            played.until("a stampede", |unit| {
                wears(unit, "modifier_centaur_stampede")
            });
            played.step(12);
            played.mark("stampedes");
            played.step(30);
        })
    })
}

#[test]
fn centaur_rears_as_he_winds_up_for_a_stomp_and_raises_his_arms_for_a_stampede() {
    let recording = centaur();
    let frames = shoot(
        recording,
        &[
            recording.shot("centaur_still", "still", Some(4)),
            recording.shot("centaur_rears", "rears", Some(16)),
            recording.shot("centaur_stampedes", "stampedes", Some(20)),
        ],
    );
    let gesture = |name| {
        let own = unit(&frames[name], "npc_dota_hero_centaur");
        own.gesture.as_deref()
    };
    expect(
        ["centaur_still", "centaur_rears", "centaur_stampedes"].map(gesture),
        Expected::contract(
            "his code starts ACT_DOTA_CAST_ABILITY_1 and ACT_DOTA_CENTAUR_STAMPEDE",
            [None, Some("cast_hoofstomp_blend"), Some("ulti")],
        ),
    );
    for name in ["centaur_rears", "centaur_stampedes"] {
        let moved = changed(&frames["centaur_still"], &frames[name], BODY);
        hold("he moves", moved > 4_000, (name, moved));
    }
}

/// A recording that jumps into a gesture shows it as far along as one that is watched up to there.
#[test]
fn a_jump_into_a_gesture_shows_what_watching_it_does() {
    let recording = centaur();
    let frames = shoot(
        recording,
        &[
            recording.shot("rears_watched", "rears", Some(20)),
            recording.shot("rears_after_jump", "rears", None),
        ],
    );
    let [watched, jumped] = ["rears_watched", "rears_after_jump"].map(|name| &frames[name]);
    let gesture = |frame| unit(frame, "npc_dota_hero_centaur").gesture.clone();
    hold("he makes one", gesture(watched).is_some(), "no gesture");
    expect(
        gesture(jumped),
        Expected::self_check("a jump shows what watching does", gesture(watched)),
    );
    let moved = changed(watched, jumped, BODY);
    hold("as far along", moved < 400, moved);
}

/// Chemical Rage takes a third of a second, in which Alchemist draws his blades.
#[test]
fn alchemist_draws_his_blades_as_he_changes() {
    let recording = Played::record([HeroId::ALCHEMIST, HeroId::AXE], 300, |played| {
        played.mark("still");
        played.cast("alchemist_chemical_rage", Target::None);
        let is_held =
            |unit: &UnitView| unit.statuses.bits & dotaoss_proto::StatusFlags::STUNNED != 0;
        played.until("the change", is_held);
        played.step(5);
        played.mark("draws");
        played.step(60);
    });
    let shots = [
        recording.shot("alchemist_still", "still", Some(12)),
        recording.shot("alchemist_draws", "draws", Some(12)),
    ];
    let frames = shoot(&recording, &shots);
    let own = unit(&frames["alchemist_draws"], "npc_dota_hero_alchemist");
    expect(
        own.gesture.as_deref(),
        Expected::contract(
            "his code starts ACT_DOTA_ALCHEMIST_CHEMICAL_RAGE_START",
            Some("ability_4_pullout_anim"),
        ),
    );
    let moved = changed(&frames["alchemist_still"], &frames["alchemist_draws"], BODY);
    hold("he moves", moved > 4_000, moved);
}

/// The blow of an attack falls where the unit's own attack point does, whatever its speed.
#[test]
fn a_swing_goes_as_fast_as_its_hero_attacks() {
    /// `AttackAnimationPoint` of Centaur, in milliseconds.
    const AUTHORED: u32 = 300;
    let mut points = BTreeMap::new();
    let recording = Played::record([HeroId::CENTAUR, HeroId::AXE], 70, |played| {
        for (name, gloves) in [("slow", 0), ("fast", 3)] {
            let item = dotaoss_proto::ItemId::from_key("item_hyperstone").expect("an item");
            for _ in 0..gloves {
                setup(&mut played.first, Cheat::Item { item });
            }
            played.step(10);
            let target = played.first.frame();
            let target = target.hero(SlotId::of::<1>()).expect("the other hero");
            let target = Target::Unit(target.observation().id);
            order(&mut played.first, Action::Attack(target));
            played.until("a swing", |unit| {
                let phase = unit.action.map(|action| action.phase);
                phase == Some(ActionPhase::AttackWindup)
            });
            played.step(2);
            played.mark(name);
            points.insert(name, played.first_hero().attack_point.millis());
            played.step(60);
        }
    });
    let shots = [
        recording.shot("centaur_swings", "slow", Some(8)),
        recording.shot("centaur_swings_fast", "fast", Some(8)),
    ];
    let frames = shoot(&recording, &shots);
    let rates =
        [("centaur_swings", "slow"), ("centaur_swings_fast", "fast")].map(|(shot, tick)| {
            let own = unit(&frames[shot], "npc_dota_hero_centaur");
            let rate = own.sequence_rate_bp.expect("he swings");
            let wanted = AUTHORED * 10_000 / points[tick];
            let is_right = rate.abs_diff(wanted) <= wanted / 25;
            hold("as his attack point", is_right, (shot, rate, wanted));
            rate
        });
    hold("faster with gloves", rates[1] > rates[0] * 5 / 4, rates);
}
