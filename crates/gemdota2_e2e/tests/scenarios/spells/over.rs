//! What is over is gone from the screen and stays gone, and what flies is seen where it is, wherever
//! the viewer looked in the meantime.
use super::super::{
    attack_projectiles::{attack_pack_dir, stage as attack_stage},
    deterministic_capture::native_harness,
    gpu_permit,
    viewer::{Running, Viewer},
};
use gemdota2_testkit::{
    Expected,
    capture::{
        NativeHarness,
        spells::{LET_GO, PLACES, STAGE, SWITCHED_OFF, SpellStage},
    },
    expect,
};
use std::collections::BTreeSet;

/// Part of a screen: how far its left upper and its right lower corner are from the middle.
struct Patch([[i32; 2]; 2]);

impl Patch {
    /// All that shows the map, with no part of the interface over it.
    const OPEN: Self = Self([[-300, -110], [200, 90]]);
    const MIDDLE: Self = Self([[-60, -45], [60, 45]]);
    /// The way of a missile and where it lands, clear of who let it go.
    const AHEAD: Self = Self([[-30, -110], [200, 90]]);

    /// Which of its pixels are further apart than `least` on two screens.
    fn apart(&self, native: &NativeHarness, viewers: [&Viewer; 2], least: u8) -> Vec<[i32; 2]> {
        let [ours, theirs] = viewers.map(|viewer| viewer.pixels(native));
        let Self([[left, top], [right, bottom]]) = *self;
        let pixels = (top..bottom).flat_map(|y| (left..right).map(move |x| [x, y]));
        let differs = |place: &[i32; 2]| {
            let at = Viewer::byte_of(*place);
            (at..at + 3).any(|byte| ours[byte].abs_diff(theirs[byte]) > least)
        };
        pixels.filter(differs).collect()
    }

    /// How many of its pixels are not the same to the eye on two screens.
    fn unlike(&self, native: &NativeHarness, viewers: [&Viewer; 2]) -> usize {
        const SEEN: u8 = 12;
        self.apart(native, viewers, SEEN).len()
    }

    /// How far to the right what flies there has come, by what is much brighter or darker for it.
    fn head(&self, native: &NativeHarness, viewers: [&Viewer; 2]) -> Option<i32> {
        const PLAIN: u8 = 48;
        let apart = self.apart(native, viewers, PLAIN).into_iter();
        apart.map(|[x, _]| x).max()
    }
}

/// Whether something flies for both, and no further ahead for one than its trail is thick.
fn is_same_place(seen: Option<i32>, found: Option<i32>) -> bool {
    let heads = seen.zip(found);
    heads.is_some_and(|(seen, found)| seen.abs_diff(found) <= 3)
}

/// Somebody who watches a match of a stage, from just before the order on.
fn watch(native: &NativeHarness, stage: &SpellStage, looks_at: [i32; 2]) -> (Viewer, u32) {
    let recording = stage.recording();
    let spec = stage.spec_at(&recording, recording.ordered, attack_pack_dir(native));
    let mut viewer = Viewer::of(native, &spec, looks_at);
    viewer.seek(recording.ordered - 2);
    (viewer, recording.ordered)
}

fn from_stage([x, y]: [i32; 2]) -> [i32; 2] {
    [STAGE[0] + x, STAGE[1] + y]
}

/// A place nothing of a stage can be seen from.
fn elsewhere() -> [i32; 2] {
    let far = PLACES.iter().find(|(id, _)| *id == "grass_dire");
    far.expect("a place of the other side").1
}

/// What runs for one and not for the other.
fn only_for(ours: &Viewer, theirs: &Viewer, part: &str) -> Vec<Running> {
    let theirs: BTreeSet<_> = theirs.runs(part).into_iter().collect();
    let mut ours = ours.runs(part);
    ours.retain(|running| !theirs.contains(running));
    ours
}

#[test]
fn a_spell_that_is_switched_off_leaves_the_ground_as_if_it_had_never_been() {
    let native = native_harness();
    let stage = SpellStage::named("pudge_rot_switched_off");
    // The caster and the ground on the side its victim is not on.
    let ground = Patch([[-60, -40], [5, 60]]);
    let _gpu = gpu_permit();
    let (mut rots, began) = watch(native, stage, STAGE);
    let (mut idle, idle_began) = watch(native, &stage.untouched(), STAGE);
    let mut unlike = |after: u32| {
        rots.play_to(began + after, false);
        idle.play_to(idle_began + after, false);
        let runs = rots.runs("pudge_rot").len();
        (ground.unlike(native, [&rots, &idle]), runs)
    };
    let (reeks, runs) = unlike(SWITCHED_OFF);
    expect(
        (reeks > 2000, runs),
        Expected::contract(
            "the ground reeks around the caster and on the victim",
            (true, 2),
        ),
    );
    expect(
        unlike(SWITCHED_OFF + 60),
        Expected::contract(
            "two seconds after it is switched off every pixel is as where nobody cast anything",
            (0, 0),
        ),
    );
}

/// The match goes on behind a window that is covered, and nobody draws it. What ended there fades from
/// when it did, and not from when it is seen again.
#[test]
fn what_ended_behind_a_covered_window_has_faded_when_it_is_seen_again() {
    let native = native_harness();
    let stage = SpellStage::named("pudge_rot_switched_off");
    // Clear of the flies about the caster, which begin anew once somebody looks.
    let ground = Patch([[-60, -40], [-25, 60]]);
    let _gpu = gpu_permit();
    let (mut rots, began) = watch(native, stage, STAGE);
    let (mut idle, idle_began) = watch(native, &stage.untouched(), STAGE);
    rots.play_to(began + SWITCHED_OFF - 5, false);
    idle.play_to(idle_began + SWITCHED_OFF - 5, false);
    let runs = rots.runs("pudge_rot").len();
    let reeks = ground.unlike(native, [&rots, &idle]) > 1000;
    rots.play_to(began + SWITCHED_OFF + 59, true);
    rots.play_to(began + SWITCHED_OFF + 60, false);
    idle.play_to(idle_began + SWITCHED_OFF + 60, false);
    expect(
        (runs, reeks, ground.unlike(native, [&rots, &idle])),
        Expected::contract(
            "two seconds after it is switched off nothing is left of it on the very first frame",
            (2, true, 0),
        ),
    );
}

/// It rises a second after the cast, and nothing but the values of its ability tells for how long it
/// stays: told of no time at all it would be gone in the same moment.
#[test]
fn a_wall_stands_for_as_long_as_its_ability_says() {
    let native = native_harness();
    let _gpu = gpu_permit();
    let (mut viewer, began) = watch(native, SpellStage::named("disruptor_kinetic_field"), STAGE);
    let mut draws = |after: u32| {
        viewer.play_to(began + after, false);
        let effects = viewer.presenter.effect_snapshots().into_iter();
        let mut walls =
            effects.filter(|effect| effect.root.ends_with("/disruptor_kineticfield.vpcf"));
        walls.any(|wall| wall.draws.iter().any(|draw| draw.count > 0))
    };
    expect(
        [30, 40, 90, 150].map(&mut draws),
        Expected::contract(
            "no wall before it has formed, and then one for more than four seconds",
            [false, true, true, true],
        ),
    );
}

#[test]
fn an_orb_flies_on_and_none_stays_where_it_was_aimed() {
    let native = native_harness();
    let stage = SpellStage::named("puck_illusory_orb");
    let aimed_at = from_stage([500, 0]);
    let _gpu = gpu_permit();
    let (mut orb, began) = watch(native, stage, aimed_at);
    let (mut idle, idle_began) = watch(native, &stage.untouched(), aimed_at);
    let mut shown = |after: u32| {
        orb.play_to(began + after, false);
        idle.play_to(idle_began + after, false);
        let unlike = Patch::MIDDLE.unlike(native, [&orb, &idle]);
        (unlike, orb.runs("puck_illusory_orb").len())
    };
    // It flies 651 units a second, and is aimed 1000 units ahead.
    let (passing, runs) = shown(48);
    expect(
        (passing > 2000, runs),
        Expected::contract("one orb passes the place it was aimed at", (true, 1)),
    );
    expect(
        shown(75),
        Expected::contract("the place is as before with the orb far behind it", (0, 1)),
    );
    expect(
        shown(150),
        Expected::contract("nothing of the orb is left once it is over", (0, 0)),
    );
}

/// Looks away for two ticks from `tick` on, and then on until a second later.
fn glance_away(viewer: &mut Viewer, tick: u32) {
    viewer.play_to(tick, false);
    viewer.look_at(elsewhere());
    viewer.play_to(tick + 2, false);
    viewer.look_at(STAGE);
    viewer.play_to(tick + 30, false);
}

/// Somebody looks away for two ticks while something fades, and sees no more of it afterwards than
/// where nobody cast anything. What lives on the map begins anew for either of them alike.
#[test]
fn what_fades_while_nobody_looks_does_not_start_again() {
    let native = native_harness();
    let _gpu = gpu_permit();
    // Where no hero stands that moved: the way of the arrow, and the ground by the caster.
    let fading = [
        (
            "windrunner_powershot",
            "windrunner_spell_powershot",
            86,
            Patch([[-60, -110], [200, 90]]),
        ),
        (
            "pudge_rot_switched_off",
            "pudge_rot",
            SWITCHED_OFF + 30,
            Patch([[-60, -40], [5, 60]]),
        ),
    ];
    for (id, part, fades, ground) in fading {
        let stage = SpellStage::named(id);
        let (mut cast, began) = watch(native, stage, STAGE);
        let (mut idle, idle_began) = watch(native, &stage.untouched(), STAGE);
        cast.play_to(began + fades, false);
        expect(
            cast.runs(part).len(),
            Expected::contract("one effect that is told to end still fades", 1),
        );
        glance_away(&mut cast, began + fades);
        glance_away(&mut idle, idle_began + fades);
        expect(
            (id, cast.runs(part)),
            Expected::contract("it is over", (id, Vec::new())),
        );
        expect(
            (id, ground.unlike(native, [&cast, &idle])),
            Expected::contract("the ground is as if nothing had been", (id, 0)),
        );
    }
}

#[test]
fn a_missile_that_landed_unseen_does_not_hang_in_the_air() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    let _gpu = gpu_permit();
    for (id, missile) in [
        ("shadow_fiend", "nevermore_base_attack"),
        ("lina", "lina_base_attack"),
        ("radiant_tower", "ranged_tower_good"),
    ] {
        let recording = attack_stage(id).recording();
        let spec = attack_stage(id).spec_at(&recording, recording.launch_tick, pack);
        let place = recording.focus().map(|axis| axis - 9216);
        let mut viewers = [0, 1].map(|_| Viewer::of(native, &spec, place));
        for viewer in &mut viewers {
            viewer.seek(recording.windup_tick.saturating_sub(2));
            viewer.play_to(recording.impact_tick + 1, false);
        }
        let [stays, leaves] = &mut viewers;
        expect(
            leaves.runs(missile).len(),
            Expected::contract("the missile that landed is still there and fades", 1),
        );
        leaves.look_at(elsewhere());
        leaves.play_to(recording.impact_tick + 3, false);
        leaves.look_at(place);
        for viewer in [&mut *stays, &mut *leaves] {
            viewer.play_to(recording.impact_tick + 28, false);
        }
        expect(
            (id, only_for(leaves, stays, missile)),
            Expected::contract("no missile but those all others see", (id, Vec::new())),
        );
        // What a hero wears begins anew, and a few sparks of it get as far. A missile covers hundreds
        // of pixels.
        let differs = Patch::AHEAD.unlike(native, [&*leaves, &*stays]);
        expect(
            (id, differs < 40),
            Expected::contract("both see the same", (id, true)),
        );
    }
}

#[test]
fn an_arrow_is_seen_where_it_is_however_far_it_has_flown() {
    let native = native_harness();
    let stage = SpellStage::named("mirana_arrow");
    // As far from whom shot it as an arrow gets, and then some.
    let ahead = from_stage([3000, 0]);
    let _gpu = gpu_permit();
    let (mut waits, began) = watch(native, stage, ahead);
    let (mut follows, _) = watch(native, stage, STAGE);
    let (mut idle, idle_began) = watch(native, &stage.untouched(), ahead);
    follows.play_to(began + 60, false);
    follows.look_at(ahead);
    for viewer in [&mut waits, &mut follows] {
        viewer.play_to(began + 105, false);
    }
    idle.play_to(idle_began + 105, false);
    let shows = Patch::OPEN.unlike(native, [&waits, &idle]);
    expect(
        (shows > 300, waits.runs("mirana_spell_arrow.vpcf").len()),
        Expected::contract("the arrow flies into a view that waited for it", (true, 1)),
    );
    // It has rolled further for who saw it all along, and its trail is another.
    // It is some 850 short of what they look at by now, and further on a pond is full of life.
    let way = Patch([[-300, -60], [-120, 40]]);
    let [seen, found] = [&follows, &waits].map(|viewer| way.head(native, [viewer, &idle]));
    println!("the arrow is at {seen:?}, and at {found:?} for who waited");
    expect(
        is_same_place(seen, found),
        Expected::contract("it is where one sees it who went along with it", true),
    );
}

#[test]
fn an_arrow_nobody_looked_at_for_a_while_has_flown_on() {
    let native = native_harness();
    let stage = SpellStage::named("mirana_arrow");
    let _gpu = gpu_permit();
    let (mut stays, began) = watch(native, stage, STAGE);
    let (mut leaves, _) = watch(native, stage, STAGE);
    let (mut idle, idle_began) = watch(native, &stage.untouched(), STAGE);
    leaves.play_to(began + 22, false);
    leaves.look_at(elsewhere());
    leaves.play_to(began + 40, false);
    leaves.look_at(STAGE);
    for viewer in [&mut stays, &mut leaves] {
        viewer.play_to(began + 50, false);
    }
    idle.play_to(idle_began + 50, false);
    // From where the caster is on.
    let way = Patch([[-90, -60], [200, 60]]);
    let [seen, found] = [&stays, &leaves].map(|viewer| way.head(native, [viewer, &idle]));
    println!("the arrow is at {seen:?}, and at {found:?} for who looked away");
    expect(
        is_same_place(seen, found),
        Expected::contract("both see the arrow, and in the same place", true),
    );
}

#[test]
fn a_channel_that_is_let_go_takes_what_it_shows_along() {
    let native = native_harness();
    let draws = "powershot_channel";
    let _gpu = gpu_permit();
    let mut runs = |id: &str| {
        let (mut viewer, began) = watch(native, SpellStage::named(id), STAGE);
        // The arrow leaves within a second when nothing breaks the channel off.
        [LET_GO, 25].map(|after| {
            viewer.play_to(began + after, false);
            viewer.runs(draws).len()
        })
    };
    let shown = ["windrunner_powershot", "windrunner_powershot_let_go"].map(&mut runs);
    expect(
        shown,
        Expected::contract(
            "the drawn bow glows for as long as it is drawn",
            [[1, 1], [1, 0]],
        ),
    );
}
