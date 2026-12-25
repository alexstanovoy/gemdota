//! What illusions are painted with, on their own side and on the other.
use super::{Area, Group, count, hold};
use gemdota2_testkit::capture::{
    FrameCapture,
    looks::{
        LookMoment, LookStage,
        copies::{COPY_STAGES, SIDES},
    },
};
use std::collections::BTreeMap;

/// All around the caster and what it makes, clear of the bars above them.
const AROUND: Area = [660, 330, 740, 420];

/// Before and after the spell, as a side sees them.
fn seen(stage: &LookStage, side: usize) -> [&'static FrameCapture; 2] {
    let frames = Group::Copies.frames();
    [LookMoment::Before, LookMoment::During].map(|moment| {
        let id = format!("{}_{}", stage.name(moment), SIDES[side].0);
        &frames[&id]
    })
}

/// The paint of a kind of illusion in build 7029.
#[derive(Clone, Copy, Debug)]
enum Paint {
    /// What most of them have.
    Blue,
    Gold,
    DarkRed,
    /// Black with a shine of its own, which both sides see.
    Stone,
}

impl Paint {
    fn of(stage: &LookStage) -> Self {
        match stage.spell.id {
            "naga_siren_mirror_image" => Self::Blue,
            "chaos_knight_phantasm" => Self::DarkRed,
            "phantom_lancer_doppelwalk" => Self::Gold,
            _ => Self::Stone,
        }
    }

    fn is_on(self, [r, g, b]: [i32; 3]) -> bool {
        match self {
            Self::Blue => b > r + 60 && b > g + 25,
            Self::Gold => r > 140 && g > 90 && b < 60 && r > g + 20,
            Self::DarkRed => (31..150).contains(&r) && 10 * r > 22 * g && 10 * r > 22 * b,
            Self::Stone => r.max(g).max(b) < 12,
        }
    }

    /// The pixels its bodies have of it at least. Threads of light cover much of the stone.
    fn least(self) -> i64 {
        match self {
            Self::Blue => 8000,
            Self::Gold => 2000,
            Self::DarkRed => 11_000,
            Self::Stone => 1000,
        }
    }
}

/// How many more pixels have the paint of a stage once its illusions are there.
fn painted(stage: &LookStage, side: usize) -> i64 {
    let paint = Paint::of(stage);
    let [before, during] =
        seen(stage, side).map(|frame| count(frame, AROUND, |pixel| paint.is_on(pixel)) as i64);
    during - before
}

#[test]
fn each_kind_of_illusion_has_the_paint_of_the_game_for_its_own_side() {
    for stage in &COPY_STAGES {
        let painted = painted(stage, 0);
        let least = Paint::of(stage).least();
        hold(
            "bodies of its colour",
            painted > least,
            (stage.spell.id, painted),
        );
    }
}

/// To them an illusion is a hero as any other, but for those that all of build 7029 sees as such.
#[test]
fn no_paint_tells_the_other_side_which_is_the_illusion() {
    for stage in &COPY_STAGES {
        let [own, other] = [0, 1].map(|side| painted(stage, side));
        let seen = (stage.spell.id, own, other);
        match Paint::of(stage) {
            Paint::Stone => hold("both sides see the stone", other * 10 > own * 8, seen),
            _ => hold("no more than plain bodies have", other * 3 < own, seen),
        }
    }
}

/// The bars over the units of a frame, by their kinds.
fn bars(frame: &FrameCapture) -> BTreeMap<&str, usize> {
    let mut kinds = BTreeMap::new();
    for plate in &frame.ui.world_plates {
        *kinds.entry(plate.class.as_str()).or_default() += 1;
    }
    kinds
}

#[test]
fn an_illusion_has_the_bar_of_a_creep_for_its_side_and_that_of_a_hero_for_the_other() {
    for stage in &COPY_STAGES {
        let id = stage.spell.id;
        let [own, other] = [0, 1].map(|side| seen(stage, side).map(bars));
        let more = |[before, during]: &[BTreeMap<&str, usize>; 2], kind: &str| {
            let [before, during] = [before, during].map(|bars| bars.get(kind).copied());
            during.unwrap_or(0) as i64 - before.unwrap_or(0) as i64
        };
        let told = [
            more(&own, "PlateCreepAlly"),
            more(&own, "PlateAllyHero"),
            more(&other, "PlateCreepEnemy"),
            more(&other, "PlateEnemyHero"),
        ];
        let copies = told[0];
        let wanted = match id {
            "terrorblade_reflection" => [0; 4],
            "terrorblade_conjure_image" => [1, 0, 1, 0],
            _ => [copies.max(1), 0, 0, copies.max(1)],
        };
        hold("as in build 7029", told == wanted, (id, told, wanted));
    }
}
