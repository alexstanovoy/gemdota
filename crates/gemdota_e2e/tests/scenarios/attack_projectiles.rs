//! Auto-attacks as a player sees them: windup, flight and impact of towers and ranged heroes,
//! drawn from stock build 7029 assets on native Vulkan and in headless Chromium WebGPU.
use super::deterministic_capture::{capture_out_dir, native_harness};
use dotaoss_proto::Team;
use gemdota_cooker::{HeroSelection, ReplaySummary, inspect_replay, options_from_replay};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Expected,
    capture::{
        CaptureBackend, EffectSnapshot, FrameCapture, FrameSpec, NativeHarness, ParityPolicy,
        WebHarness,
        attacks::{
            ATTACK_STAGES, AttackMoment, AttackStage, Fighter, Interruption, MEASURED_STAGES,
            staged_heroes,
        },
        buildings, compare_captures, save_comparison_artifacts, spells, world_actors,
    },
    expect,
};
use std::{collections::BTreeSet, env, fs, path::PathBuf, sync::OnceLock};

const TICK_RATE: f32 = 30.0;

/// Every stage, those the game has pictures of first.
fn stages() -> impl Iterator<Item = &'static AttackStage> {
    ATTACK_STAGES.iter().chain(&MEASURED_STAGES)
}

/// One pack for every stage, those of buildings, the world and spells as well, since each pack of a map
/// stays in memory until all tests are done: the staged heroes, and all that is in sight on the
/// stages.
pub(super) fn attack_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        // Every tower is in sight on each stage, creeps only where they are fought.
        let attack = summary("attack", &stage("on_creep").recording().replay);
        let mut options = options_from_replay(gemdota_testkit::resolve_dota_dir(), &attack);
        let buildings = summary("buildings", buildings::replay());
        options.extra_templates.extend(buildings.templates);
        let world = summary("world_actors", world_actors::replay());
        options.extra_templates.extend(world.templates);
        for stage in &spells::SPELL_STAGES {
            let spell = summary(stage.id, &stage.recording().replay);
            options.extra_templates.extend(spell.templates);
            options.extra_items.extend(spell.items);
        }
        let heroes = staged_heroes().into_iter();
        let heroes = heroes.chain(world_actors::staged_heroes());
        let heroes: BTreeSet<_> = heroes.chain(spells::staged_heroes()).collect();
        options.heroes = HeroSelection::List(heroes.into_iter().collect());
        options.include_audio = false;
        options.tier = native.asset_tier();
        super::pack_cache::ensure_dual_pack(&options)
    })
}

pub(super) fn summary(name: &str, replay: &[u8]) -> ReplaySummary {
    let scratch = Scratch::new(name);
    let path = scratch.join("match.drp");
    fs::write(&path, replay).expect("write the stage replay");
    inspect_replay(&path).expect("inspect the stage replay")
}

pub(super) fn stage(id: &str) -> &'static AttackStage {
    stages()
        .find(|stage| stage.id == id)
        .expect("a known stage")
}

/// Every stage at windup, flight and impact, in that order.
fn moments() -> impl Iterator<Item = (&'static AttackStage, AttackMoment)> {
    stages().flat_map(|stage| AttackMoment::ALL.map(|moment| (stage, moment)))
}

fn specs(native: &NativeHarness) -> Vec<FrameSpec> {
    let pack = attack_pack_dir(native);
    moments()
        .map(|(stage, moment)| stage.spec(moment, pack))
        .collect()
}

/// The frames of [`moments`] on native Vulkan, drawn once for every test that looks at them.
fn frames() -> &'static [FrameCapture] {
    static FRAMES: OnceLock<Vec<FrameCapture>> = OnceLock::new();
    FRAMES.get_or_init(|| {
        let native = native_harness();
        let specs = specs(native);
        let _gpu = super::gpu_permit();
        native
            .capture_batch(&specs)
            .expect("capture the attack stages")
    })
}

fn frame(id: &str, wanted: AttackMoment) -> &'static FrameCapture {
    let at = moments().position(|(stage, moment)| stage.id == id && moment == wanted);
    &frames()[at.expect("a known stage")]
}

/// The stock missile of a stage.
fn missile_of(id: &str) -> &'static str {
    match id {
        "radiant_tower" | "turned_tower" => "particles/base_attacks/ranged_tower_good.vpcf",
        "dire_tower" => "particles/base_attacks/ranged_tower_bad.vpcf",
        "shadow_fiend" | "on_tower" | "on_creep" => {
            "particles/units/heroes/hero_nevermore/nevermore_base_attack.vpcf"
        }
        "lina" => "particles/units/heroes/hero_lina/lina_base_attack.vpcf",
        "drow_ranger" => "particles/units/heroes/hero_drow/drow_base_attack.vpcf",
        "muerta" => "particles/units/heroes/hero_muerta/muerta_base_attack.vpcf",
        "lone_druid" => "particles/units/heroes/hero_lone_druid/lone_druid_base_attack.vpcf",
        "bex" => "particles/units/heroes/hero_bex/bex_attack.vpcf",
        "razor" => "particles/units/heroes/hero_razor/razor_base_attack.vpcf",
        "huskar" => "particles/units/heroes/hero_huskar/huskar_base_attack.vpcf",
        _ => unreachable!("{id} is no stage"),
    }
}

fn missiles<'a>(id: &str, frame: &'a FrameCapture) -> Vec<&'a EffectSnapshot> {
    let effects = frame.effects.iter();
    effects
        .filter(|effect| effect.root == missile_of(id))
        .collect()
}

#[track_caller]
fn missile<'a>(id: &str, frame: &'a FrameCapture) -> &'a EffectSnapshot {
    match missiles(id, frame)[..] {
        [missile] => missile,
        ref several => panic!("{id} draws {several:#?}"),
    }
}

/// The effects of a frame that belong to a windup, by the names stock data gives them.
fn windups(frame: &FrameCapture) -> Vec<&EffectSnapshot> {
    let names = [
        "_anticipation_",
        "_atk_blur",
        "_attack_start",
        "_attack_animation",
    ];
    let effects = frame.effects.iter();
    effects
        .filter(|effect| names.iter().any(|name| effect.root.contains(name)))
        .collect()
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let squares = a.iter().zip(b).map(|(a, b)| (a - b).powi(2));
    squares.sum::<f32>().sqrt()
}

/// How far apart two points are over the ground.
fn distance_level([ax, ay, _]: [f32; 3], [bx, by, _]: [f32; 3]) -> f32 {
    distance([ax, ay, 0.0], [bx, by, 0.0])
}

/// Every stage keeps to what `source` says. `fault` tells how one does not.
#[track_caller]
fn expect_of_every_stage(source: &'static str, fault: impl Fn(&'static str) -> Option<String>) {
    let faults = stages().filter_map(|stage| Some(format!("{}: {}", stage.id, fault(stage.id)?)));
    expect(
        faults.collect::<Vec<_>>(),
        Expected::contract(source, Vec::new()),
    );
}

#[test]
fn an_attack_winds_up_with_the_effect_the_stock_game_gives_it() {
    let shown = |id| -> Vec<String> {
        let windups = windups(frame(id, AttackMoment::Windup)).into_iter();
        let files = windups.map(|effect| effect.root.rsplit('/').next().unwrap_or_default());
        // Either hand may strike, each with a blur of its own.
        files
            .map(|file| file.replace("_blur_b.", "_blur."))
            .collect()
    };
    expect(
        ATTACK_STAGES.map(|stage| (stage.id, shown(stage.id).join(" "))),
        Expected::contract(
            "build 7029: the tower class starts an anticipation with every windup. The attacks of \
             shadow_fiend.vmdl, lone_druid.vmdl and bex.vmdl start a particle system by an \
             animation event, twice. Those of the others start none",
            [
                ("radiant_tower", "ranged_tower_anticipation_good.vpcf"),
                ("dire_tower", "ranged_tower_anticipation_bad.vpcf"),
                ("shadow_fiend", "nvm_atk_blur.vpcf nvm_atk_blur.vpcf"),
                ("lina", ""),
                ("drow_ranger", ""),
                ("muerta", ""),
                (
                    "lone_druid",
                    "lone_druid_attack_start.vpcf lone_druid_attack_start.vpcf",
                ),
                ("bex", "bex_attack_animation.vpcf bex_attack_animation.vpcf"),
                ("razor", ""),
                ("huskar", ""),
            ]
            .map(|(id, files)| (id, files.to_owned())),
        ),
    );
}

#[test]
fn a_swing_starts_the_effect_of_its_animation_twice_a_tick_apart() {
    let apart = ["shadow_fiend", "lone_druid", "bex"].map(|id| {
        let windups = windups(frame(id, AttackMoment::Windup));
        let starts = windups.iter().map(|effect| effect.started_micros);
        let last = starts.clone().max().unwrap_or_default();
        let first = starts.min().unwrap_or_default();
        (id, (last - first + 500) / 1_000)
    });
    expect(
        apart,
        Expected::contract(
            "build 7029 at a tenth of its speed: the effect starts again 30 to 40 ms later. \
             Shadow Fiend swings his second arm here. Its event is in frame 8 of 30 a second and \
             that of the first, which the simulation's own body swings, in frame 12: 107 ms later \
             at his speed, less the tick",
            [("shadow_fiend", 73), ("lone_druid", 33), ("bex", 33)],
        ),
    );
}

const TOWERS: [&str; 3] = ["radiant_tower", "turned_tower", "dire_tower"];

#[test]
fn a_tower_winds_up_where_its_missile_will_leave_from() {
    // A tick before, from where it sways half a unit a tick at most.
    let near = TOWERS.map(|id| {
        let windup = windups(frame(id, AttackMoment::Windup))[0].points[0];
        let launch = missile(id, frame(id, AttackMoment::Flight)).points[0];
        distance(windup, launch) < 0.6
    });
    expect(
        near,
        Expected::contract(
            "build 7029: a tower's anticipation and its missile both start on attach_attack1",
            [true; 3],
        ),
    );
}

#[test]
fn a_tower_lets_go_from_where_the_map_has_it_turned_to() {
    /// How high the ground under each of them is.
    const GROUND: f32 = 128.0;
    /// How far to a side Radiant's sway at most.
    const SWAY: f32 = 1.0;
    let turned = [
        ("radiant_tower", [21.2, 21.2], 252.0..=268.0),
        ("turned_tower", [0.0, 30.0], 252.0..=268.0),
        ("dire_tower", [0.0, 0.0], 269.9..=270.1),
    ];
    let faults = turned
        .into_iter()
        .filter_map(|(id, [ahead_x, ahead_y], heights)| {
            let [x, y, z] = missile(id, frame(id, AttackMoment::Flight)).points[0];
            let [from_x, from_y] = stage(id).recording().from;
            let aside = distance_level([x, y, z], [from_x + ahead_x, from_y + ahead_y, z]);
            let height = z - GROUND;
            (aside > SWAY || !heights.contains(&height))
                .then(|| format!("{id}: {aside} aside, {height} high"))
        });
    expect(
        faults.collect::<Vec<_>>(),
        Expected::contract(
            "the entity lump of maps/dota.vmap of build 7029 turns the towers of the middle lane by \
             45 degrees and Radiant's of the top lane by 90. attach_attack1 of radiant_tower002.vmdl \
             is 30 ahead of its axis and sways between 252 and 268 high by ACT_DOTA_CONSTANT_LAYER, \
             also while it attacks. That of dire_tower002.vmdl stays on the axis, 270 high",
            Vec::<String>::new(),
        ),
    );
}

#[test]
fn a_missile_leaves_the_hand_where_it_was_as_the_swing_let_go() {
    // His arm is the fastest of all: it comes 45 units further on every tick. A sixth of one is
    // what the moment he lets go at may be off by.
    let [x, ..] = missile("huskar", frame("huskar", AttackMoment::Flight)).points[0];
    let behind = stage("huskar").recording().from[0] - x;
    expect(
        (!(100.5..=115.5).contains(&behind)).then(|| format!("{behind} behind")),
        Expected::contract(
            "build 7029: three spears of three leave from 108 behind Huskar, whom it draws 1.12 \
             times as large as his file says. The hand of attack_anim is there a tick before his \
             AttackAnimationPoint",
            None::<String>,
        ),
    );
}

#[test]
fn a_launch_flashes_where_its_missile_leaves_from() {
    let native = native_harness();
    let stage = stage("shadow_fiend");
    let recording = stage.recording();
    let spec = stage.spec_at(&recording, recording.launch_tick, attack_pack_dir(native));
    let shown = {
        let _gpu = super::gpu_permit();
        native.capture_batch(&[spec]).expect("capture the launch")
    };
    let [launch, .., hand] = missile(stage.id, &shown[0]).points;
    expect(
        distance(launch, hand) < 0.1,
        Expected::contract(
            "build 7029: control points 0 and 9 of a homing missile both start on the hand",
            true,
        ),
    );
}

#[test]
fn a_missile_leaves_its_launch_point_behind_and_flies_to_the_hit_point() {
    let source = "build 7029: control point 0 of a homing missile stays where it was launched, \
                  1 is attach_hitloc of its target and 3 is the missile on its straight way there";
    expect_of_every_stage(source, |id| {
        let [launch, landing, _, body, _] = missile(id, frame(id, AttackMoment::Flight)).points;
        let way = distance(launch, landing);
        let [flown, left] = [distance(launch, body), distance(body, landing)];
        let under_way = flown > 0.25 * way && left > 0.25 * way && flown + left < way * 1.001;
        let after = missile(id, frame(id, AttackMoment::Impact)).points[0];
        (!under_way || after != launch).then(|| {
            format!("{flown} flown and {left} left of {way}, launched {launch:?}, {after:?}")
        })
    });
}

#[test]
fn a_missile_draws_nearer_on_every_tick_until_it_hits() {
    let native = native_harness();
    let stage = stage("shadow_fiend");
    let recording = stage.recording();
    let pack = attack_pack_dir(native);
    let specs: Vec<_> = (recording.launch_tick..recording.impact_tick + 3)
        .map(|tick| stage.spec_at(&recording, tick, pack))
        .collect();
    let frames = {
        let _gpu = super::gpu_permit();
        native
            .capture_batch(&specs)
            .expect("capture the whole flight")
    };
    let shown: Vec<_> = frames
        .iter()
        .map(|frame| missile(stage.id, frame))
        .collect();
    let left = |effect: &EffectSnapshot| distance_level(effect.points[1], effect.points[3]);
    let share_of_its_speed = |pair: &[&EffectSnapshot]| {
        let nearer = left(pair[0]) - left(pair[1]);
        (nearer * TICK_RATE / pair[1].points[2][0] * 10.0).round() / 10.0
    };
    let mut steps: Vec<f32> = shown.windows(2).map(share_of_its_speed).collect();
    let flight = (recording.impact_tick - recording.launch_tick) as usize;
    let last_step = steps.remove(flight - 1);
    let starts: BTreeSet<_> = shown.iter().map(|effect| effect.started_micros).collect();
    expect(
        (steps, (0.0..=1.0).contains(&last_step), starts.len()),
        Expected::contract(
            "build 7029: one effect follows a missile from its launch at its speed, goes the rest \
             of the way as it hits and stays there",
            ([vec![1.0; flight - 1], vec![0.0; 2]].concat(), true, 1),
        ),
    );
}

#[test]
fn a_hand_moves_on_while_the_missile_it_threw_flies() {
    let source = "build 7029: control point 9 of a homing missile stays on the attachment it left";
    expect_of_every_stage(source, |id| {
        let [launch, .., hand] = missile(id, frame(id, AttackMoment::Flight)).points;
        let moved = distance(launch, hand);
        let follows = match stage(id).attacker {
            Fighter::Hero(_) => (1.0..300.0).contains(&moved),
            // One side's towers sway, the other's stand still.
            Fighter::Tower(Team::Radiant, _) => (0.1..16.0).contains(&moved),
            _ => moved < 0.01,
        };
        (!follows).then(|| format!("{moved} from {launch:?} to {hand:?}"))
    });
}

#[test]
fn an_effect_keeps_its_hold_on_its_units_after_the_hit() {
    let native = native_harness();
    let stage = stage("shadow_fiend");
    let recording = stage.recording();
    let later = recording.tick_of(AttackMoment::Impact) + 4;
    let spec = stage.spec_at(&recording, later, attack_pack_dir(native));
    let later = {
        let _gpu = super::gpu_permit();
        native
            .capture_batch(&[spec])
            .expect("capture the aftermath")
    };
    let at_the_hit = frame(stage.id, AttackMoment::Impact);
    let [hit, later] = [at_the_hit, &later[0]].map(|frame| missile(stage.id, frame).points[4]);
    let moved = distance(hit, later);
    expect(
        (1.0..200.0).contains(&moved),
        Expected::contract(
            "build 7029: a point tied to an attachment follows it until the effect is over, which \
             outlives the missile",
            true,
        ),
    );
}

#[test]
fn a_launch_flashes_in_the_hand_and_a_bolt_leaves_it() {
    let shown = |id, wanted: &[&str]| -> Vec<bool> {
        let draws = &missile(id, frame(id, AttackMoment::Flight)).draws;
        let drawn = |file: &&str| {
            let mut own = draws.iter().filter(|draw| draw.system.ends_with(file));
            own.any(|draw| draw.count > 0)
        };
        wanted.iter().map(drawn).collect()
    };
    expect(
        [
            shown("shadow_fiend", &["_attack_g.vpcf", "_attack_h.vpcf"]),
            shown("razor", &["/razor_base_attack.vpcf", "_attack_b.vpcf"]),
        ],
        Expected::contract(
            "build 7029: C_INIT_CreateWithinSphere of Shadow Fiend's smoke and glow is at control \
             point 9, and C_OP_SetSingleControlPointPosition starts Razor's bolt there",
            [vec![true; 2], vec![true; 2]],
        ),
    );
}

#[test]
fn a_bolt_covers_its_target_in_sparks() {
    let sparks = |moment| -> u32 {
        let draws = missile("razor", frame("razor", moment)).draws.iter();
        let own = draws.filter(|draw| draw.system.contains("_attack_impact"));
        own.map(|draw| draw.count).sum()
    };
    expect(
        sparks(AttackMoment::Flight) > 0,
        Expected::contract(
            "razor_base_attack_impact.vpcf of build 7029 has C_INIT_CreateOnModel, which places \
             its particles in the hitboxes of the target",
            true,
        ),
    );
}

/// A recording may be opened anywhere. What an attack shows there must not depend on how the
/// player came to it.
#[test]
fn an_attack_shows_the_same_arm_and_effects_from_wherever_a_recording_is_joined() {
    let native = native_harness();
    let pack = attack_pack_dir(native);
    // Heroes with an attack for either arm, and one whose windup starts an effect.
    let joined = ["shadow_fiend", "lina", "muerta", "bex"].map(|id| {
        let recording = stage(id).recording();
        let [windup, flight] =
            [AttackMoment::Windup, AttackMoment::Flight].map(|moment| recording.tick_of(moment));
        let winding_up = u32::midpoint(recording.windup_tick, windup);
        let spec = |from, tick| FrameSpec {
            play_from_tick: Some(from),
            ..stage(id).spec_at(&recording, tick, pack)
        };
        let before = recording.windup_tick - 2;
        [
            [spec(before, windup), spec(winding_up, windup)].to_vec(),
            [before, winding_up, recording.launch_tick - 1, flight - 1]
                .map(|from| spec(from, flight))
                .to_vec(),
        ]
    });
    let views: Vec<_> = joined.iter().flatten().collect();
    let specs: Vec<_> = views.iter().copied().flatten().cloned().collect();
    let frames = {
        let _gpu = super::gpu_permit();
        native.capture_batch(&specs).expect("capture every way in")
    };
    let mut frames = frames.iter();
    let faults = views.iter().filter_map(|view| {
        let shown: Vec<_> = frames.by_ref().take(view.len()).map(shown_on).collect();
        let same = shown.iter().all(|other| look_alike(other, &shown[0]));
        (!same).then(|| format!("{}: {shown:#?}", view[0].id))
    });
    expect(
        faults.collect::<Vec<_>>(),
        Expected::contract(
            "the arm of an attack and what it starts are drawn from its unit and the tick it began on",
            Vec::<String>::new(),
        ),
    );
}

/// An effect of an attack as it shows on a frame. The hand that holds a missile's is that of the arm
/// which threw it, as it is posed by now.
#[derive(Debug)]
struct Shown<'a> {
    root: &'a str,
    started: i64,
    particles: u32,
    hand: [f32; 3],
}

fn shown_on(frame: &FrameCapture) -> Vec<Shown<'_>> {
    // What goes on with a modifier, a building or the map is not of an attack, and nothing tells
    // whoever joins since when it does.
    let own = frame.effects.iter().filter(|effect| !effect.lasts);
    let effects = own.map(|effect| Shown {
        root: &effect.root,
        started: effect.started_micros,
        particles: effect.draws.iter().map(|draw| draw.count).sum(),
        hand: effect.points[4],
    });
    effects.collect()
}

/// Whether two views of a moment show the same.
fn look_alike(one: &[Shown<'_>], other: &[Shown<'_>]) -> bool {
    /// A rate of emission that changes over time adds up a little differently over other frames: by
    /// two particles, or by one of fifty.
    const FEW: u32 = 2;
    const ONE_OF: u32 = 50;
    /// How far a hand gets as its arm swings on for the part of a tick between the release and the
    /// first frame after it. Only who saw the windup sees that.
    const PART_OF_A_TICK: f32 = 4.0;
    let has_all = |view: &[Shown<'_>], other: &[Shown<'_>]| {
        other.iter().all(|effect| {
            let same = view.iter().find(|same| {
                same.root == effect.root && same.started.abs_diff(effect.started) < 100
            });
            let particles = same.map_or(0, |same| same.particles);
            particles.abs_diff(effect.particles) <= FEW.max(effect.particles / ONE_OF)
                && same.is_none_or(|same| distance(same.hand, effect.hand) < PART_OF_A_TICK)
        })
    };
    has_all(one, other) && has_all(other, one)
}

/// What a system draws with on a frame: each renderer that has particles, how it blends and
/// whether it only feeds the bloom.
fn renderers_of(system: &str, frame: &FrameCapture) -> String {
    let draws = frame.effects.iter().flat_map(|effect| &effect.draws);
    let own = draws.filter(|draw| draw.system.ends_with(system) && draw.count > 0);
    let told = own.map(|draw| {
        let blend = draw.blend.as_deref().unwrap_or("its own");
        let bloom = if draw.bloom_only { ", bloom" } else { "" };
        format!("{:?} {blend}{bloom}", draw.primitive)
    });
    told.collect::<Vec<_>>().join(" + ")
}

#[test]
fn a_system_draws_with_each_of_its_renderers_as_it_is_told_to_blend() {
    use AttackMoment::{Flight, Impact, Windup};
    let rows = [
        // Two trails each, one of which is seen by its glow alone.
        (
            "radiant_tower",
            Windup,
            "/ranged_tower_anticipation_good.vpcf",
            "Trails Alpha, bloom + Trails Alpha",
        ),
        (
            "dire_tower",
            Windup,
            "/ranged_tower_anticipation_bad.vpcf",
            "Trails Additive + Trails Additive, bloom",
        ),
        (
            "dire_tower",
            Windup,
            "/ranged_tower_anticipation_bad_noise.vpcf",
            "Sprites Additive + Sprites Additive",
        ),
        (
            "dire_tower",
            Windup,
            "/ranged_tower_anticipation_bad_glow.vpcf",
            "Sprites Mod2x + Sprites Mod2x",
        ),
        (
            "radiant_tower",
            Flight,
            "/ranged_tower_good_trail_b.vpcf",
            "Ropes Additive",
        ),
        (
            "muerta",
            Flight,
            "/muerta_base_attack_trail_core.vpcf",
            "Ropes BlendAdd",
        ),
        (
            "muerta",
            Impact,
            "/muerta_deadshot_tracking_proj_impact_burst.vpcf",
            "Sprites HalfBlendAdd",
        ),
        // A renderer that names no texture has materials/particle/base_sprite.vtex.
        ("bex", Flight, "/bex_attack_head_core.vpcf", "Trails Alpha"),
        (
            "bex",
            Flight,
            "/bex_attack_mainglow.vpcf",
            "Sprites Additive",
        ),
        // A boulder, an arrow, a bullet, a charm and the weapon in its thrower's slot.
        (
            "dire_tower",
            Flight,
            "/ranged_tower_bad_model.vpcf",
            "Models its own",
        ),
        (
            "drow_ranger",
            Flight,
            "/drow_base_attack.vpcf",
            "Models its own",
        ),
        (
            "muerta",
            Flight,
            "/muerta_base_attack_bullet_model.vpcf",
            "Models its own",
        ),
        (
            "lone_druid",
            Flight,
            "/lone_druid_base_attack.vpcf",
            "Models its own",
        ),
        (
            "huskar",
            Flight,
            "/huskar_base_attack.vpcf",
            "Models its own",
        ),
    ];
    expect(
        rows.map(|(id, moment, system, _)| (system, renderers_of(system, frame(id, moment)))),
        Expected::contract(
            "m_Renderers of these .vpcf of build 7029, with m_nOutputBlendMode and \
             m_bOnlyRenderInEffectsBloomPass of each",
            rows.map(|(_, _, system, renderers)| (system, renderers.to_owned())),
        ),
    );
}

/// How near to the hit point, over the ground, a missile at the target of a stage is done.
fn reach_of(id: &str) -> f32 {
    match stage(id).target {
        Fighter::Hero(_) => 24.0,
        Fighter::Tower(..) => 50.0,
        Fighter::Creep(_) => 16.0,
    }
}

/// How fast the attacks of a stage are given to fly.
fn authored_speed(id: &str) -> f32 {
    match id {
        "radiant_tower" | "turned_tower" | "dire_tower" => 750.0,
        "shadow_fiend" | "on_tower" | "on_creep" => 1200.0,
        "lina" => 1000.0,
        "drow_ranger" => 1250.0,
        "muerta" => 3000.0,
        "lone_druid" => 1125.0,
        "bex" => 900.0,
        "razor" => 2000.0,
        "huskar" => 1400.0,
        _ => unreachable!("{id} is no stage"),
    }
}

/// The simulated missile goes from the middle of one unit to that of the other at the speed of the
/// asset, the visible one from the hand to where the target reaches. They land together, so what is
/// left of the speed is the share the visible way is of the simulated.
#[test]
fn a_missile_flies_at_its_authored_speed_for_the_way_it_is_seen_to_go() {
    let source = "npc_heroes.txt and npc_units.txt of build 7029: ProjectileSpeed. Control point 2 \
                  of a homing missile holds the speed its particles fly at by themselves";
    expect_of_every_stage(source, |id| {
        let [launch, landing, speed, ..] = missile(id, frame(id, AttackMoment::Flight)).points;
        let recording = stage(id).recording();
        let level = distance_level(launch, landing);
        let seen = distance(launch, landing) * (level - reach_of(id)) / level;
        let [[from_x, from_y], [to_x, to_y]] = [recording.from, recording.to];
        let simulated = distance_level([from_x, from_y, 0.0], [to_x, to_y, 0.0]);
        let share = speed[0] / (authored_speed(id) * seen / simulated);
        (!(0.99..1.01).contains(&share)).then(|| {
            format!(
                "{} over {seen} of {simulated}, {share} times as fast",
                speed[0]
            )
        })
    });
}

#[test]
fn a_missile_ends_where_its_target_reaches_and_its_effect_outlives_it() {
    let source = "npc_units.txt of build 7029 gives towers a ProjectileCollisionSize of 50. Units \
                  without one end a homing missile at their hull: 24 for a hero, 16 for a melee \
                  creep. Its effect stays there and runs out";
    expect_of_every_stage(source, |id| {
        let [_, landing, _, body, _] = missile(id, frame(id, AttackMoment::Impact)).points;
        let short = distance_level(landing, body);
        // A target that breathes has moved since by up to a unit of its file.
        let sway = match stage(id).target {
            Fighter::Hero(_) => 1.12,
            Fighter::Tower(..) | Fighter::Creep(_) => 1.0,
        };
        ((short - reach_of(id)).abs() > sway).then(|| format!("the missile ended {short} short"))
    });
}

#[test]
fn a_hit_bursts_as_the_end_cap_of_its_missile_says() {
    let systems = |id, moment| -> BTreeSet<&str> {
        let draws = missile(id, frame(id, moment)).draws.iter();
        draws.map(|draw| draw.system.as_str()).collect()
    };
    let bursts = ATTACK_STAGES.map(|stage| {
        let [flight, end] =
            [AttackMoment::Flight, AttackMoment::Impact].map(|moment| systems(stage.id, moment));
        (stage.id, end.difference(&flight).next().is_some())
    });
    expect(
        bursts,
        Expected::contract(
            "the missiles' .vpcf of build 7029 have children with m_bEndCap, which start as it \
             ends. Lone Druid's and Razor's have none and spend theirs at the launch",
            [
                ("radiant_tower", true),
                ("dire_tower", true),
                ("shadow_fiend", true),
                ("lina", true),
                ("drow_ranger", true),
                ("muerta", true),
                ("lone_druid", false),
                ("bex", true),
                ("razor", false),
                ("huskar", true),
            ],
        ),
    );
}

/// The pixel a point of the world is drawn at.
pub(super) fn pixel_of([x, y, z]: [f32; 3], frame: &FrameCapture) -> [i32; 2] {
    let columns = &frame.camera.view_projection;
    let clip = |row: usize| {
        columns[0][row] * x + columns[1][row] * y + columns[2][row] * z + columns[3][row]
    };
    let across = (clip(0) / clip(3) * 0.5 + 0.5) * frame.image.width as f32;
    let down = (0.5 - clip(1) / clip(3) * 0.5) * frame.image.height as f32;
    [across as i32, down as i32]
}

/// What each channel of the pixels near a point of the world gains from one frame to another. None
/// off the screen.
fn gains_near(
    point: [f32; 3],
    from: &FrameCapture,
    to: &FrameCapture,
) -> impl Iterator<Item = [i32; 3]> {
    const REACH: i32 = 12;
    let [x, y] = pixel_of(point, from);
    let [width, height] = [from.image.width as i32, from.image.height as i32];
    let rows = (y - REACH).max(0)..(y + REACH).min(height);
    rows.flat_map(move |row| {
        let columns = (x - REACH).max(0)..(x + REACH).min(width);
        columns.map(move |column| {
            let first = ((row * width + column) * 4) as usize;
            [0, 1, 2].map(|channel| {
                let at = first + channel;
                i32::from(to.rgba8[at]) - i32::from(from.rgba8[at])
            })
        })
    })
}

/// The mean change of a pixel's channels between two frames, near a point of the world. None off
/// the screen.
fn change_near(point: [f32; 3], from: &FrameCapture, to: &FrameCapture) -> Option<u32> {
    let changes = gains_near(point, from, to).flatten().map(i32::unsigned_abs);
    let (sum, count) = changes.fold((0, 0_u32), |(sum, count), change| (sum + change, count + 1));
    sum.checked_div(count)
}

/// What the lists above say is drawn does reach the screen.
#[test]
fn a_missile_and_its_burst_show_where_they_are() {
    /// How high over its straight way C_OP_CPOffsetToPercentageBetweenCPs lets a missile rise.
    const ARC: [f32; 5] = [0.0, 15.0, 30.0, 45.0, 60.0];
    let source = "pictures of build 7029: a missile shows on its way and its burst on the target";
    expect_of_every_stage(source, |id| {
        let windup = frame(id, AttackMoment::Windup);
        let changes = [AttackMoment::Flight, AttackMoment::Impact].map(|moment| {
            let shown = frame(id, moment);
            let [_, landing, _, body, hand] = missile(id, shown).points;
            let [x, y, z] = if id == "razor" && moment == AttackMoment::Flight {
                // A bolt is on all of its way at once.
                std::array::from_fn(|axis| f32::midpoint(hand[axis], landing[axis]))
            } else {
                body
            };
            let along = ARC.map(|over| change_near([x, y, z + over], windup, shown));
            along.into_iter().max().flatten()
        });
        let seen = |change: Option<u32>| change.is_some_and(|change| change > 8);
        (!changes.into_iter().all(seen)).then(|| format!("changes of {changes:?}"))
    });
}

/// A missile's head is a particle that flies by itself. What a burst starts either stays where that
/// has come to or keeps to the missile, so they fall apart when one of them is ahead.
#[test]
fn a_hit_is_drawn_about_the_point_its_missile_ended_at() {
    const DISC: i32 = 6;
    const GLOW: i32 = 28;
    let hit = frame("muerta", AttackMoment::Impact);
    let [x, y] = pixel_of(missile("muerta", hit).points[3], hit);
    let green = |across: i32| {
        let pixel = y * hit.image.width as i32 + x + across;
        hit.rgba8[pixel as usize * 4 + 1]
    };
    let disc = [-DISC, 0, DISC].map(green);
    let glow = [-GLOW, GLOW].map(green);
    expect(
        (disc.iter().all(|v| *v < 10), glow.iter().all(|v| *v > 100)),
        Expected::contract(
            "pictures of build 7029: Muerta's hit is a black disc in the middle of a green glow",
            (true, true),
        ),
    );
}

#[test]
fn a_missile_lights_the_ground_and_the_river_under_it() {
    /// How high over the ground Axe is hit.
    const HIT_HEIGHT: f32 = 106.0;
    const RED: usize = 0;
    const BLUE: usize = 2;
    let shown = [("radiant_tower", BLUE), ("dire_tower", RED), ("lina", RED)].map(|(id, own)| {
        let [windup, flight] =
            [AttackMoment::Windup, AttackMoment::Flight].map(|moment| frame(id, moment));
        let [_, landing, _, [x, y, _], _] = missile(id, flight).points;
        let ground = [x, y, landing[2] - HIT_HEIGHT];
        let gains: Vec<_> = gains_near(ground, windup, flight).collect();
        let gained = |channel: usize| {
            let sum: i32 = gains.iter().map(|gain| gain[channel]).sum();
            sum / (gains.len() as i32).max(1)
        };
        let tinted = gained(own) > 8 && gained(own) > gained(RED + BLUE - own) + 8;
        (id, tinted)
    });
    expect(
        shown,
        Expected::contract(
            "build 7029: ranged_tower_good_glow.vpcf, ranged_tower_bad_projectile_light.vpcf and \
             lina_base_attack.vpcf each have a C_OP_RenderDeferredLight, which lights the land, the \
             water and the units in its reach. Lina is staged on the river",
            [
                ("radiant_tower", true),
                ("dire_tower", true),
                ("lina", true),
            ],
        ),
    );
}

#[test]
fn a_windup_cut_short_takes_its_effect_with_it() {
    const SHORTLY: u32 = 3;
    /// Longer than the particles of any windup here live, which is a second at most.
    const FADED: u32 = 32;
    let native = native_harness();
    let pack = attack_pack_dir(native);
    // Ticks into the windup it is cut at, and its effect shows at before that has come to pass.
    let cuts = [
        ("shadow_fiend", Interruption::CalledOff, 9, 10),
        ("lone_druid", Interruption::AttackerDies, 2, 2),
        ("dire_tower", Interruption::TargetDies, 1, 1),
    ];
    let specs: Vec<_> = cuts
        .iter()
        .flat_map(|&(id, by, after, shows)| {
            let stage = stage(id);
            let cut = stage.interrupted(by, after);
            let over = cut.launch_tick;
            let frames = [cut.windup_tick + shows, over + SHORTLY, over + FADED];
            let [begun, shortly, late] = frames.map(|tick| stage.spec_at(&cut, tick, pack));
            let whole = stage.spec_at(&stage.recording(), over + SHORTLY, pack);
            [begun, shortly, whole, late]
        })
        .collect();
    let _gpu = super::gpu_permit();
    let frames = native
        .capture_batch(&specs)
        .expect("capture the cut windups");
    let particles = |frame: &FrameCapture| -> u32 {
        let draws = windups(frame).into_iter().flat_map(|effect| &effect.draws);
        draws.map(|draw| draw.count).sum()
    };
    let mut faults = Vec::new();
    for ((id, by, ..), frames) in cuts.iter().zip(frames.chunks(4)) {
        let [begun, shortly, whole, late] = frames else {
            unreachable!("four frames a cut");
        };
        let [wound_up, left, usual, still] = [begun, shortly, whole, late].map(particles);
        let thrown = missiles(id, late).len();
        if wound_up == 0 || left >= usual || still > 0 || thrown > 0 {
            faults.push(format!(
                "{id}, {by:?}: {wound_up} particles, {left} of {usual} shortly after, then {still} \
                 and {thrown} missiles"
            ));
        }
    }
    expect(
        faults,
        Expected::contract(
            "an effect belongs to its windup: one cut short starts nothing new, is soon gone and \
             is followed by no missile",
            Vec::<String>::new(),
        ),
    );
}

#[test]
fn a_capture_of_an_attack_hears_what_it_shows() {
    let native = native_harness();
    let stage = stage("shadow_fiend");
    let recording = stage.recording();
    let pack = super::deterministic_capture::playable_showcase_pack_dir(native);
    let heard = [AttackMoment::Flight, AttackMoment::Impact].map(|moment| {
        let spec = stage.spec_at(&recording, recording.tick_of(moment), pack);
        let frames = {
            let _gpu = super::gpu_permit();
            native.capture_batch(&[spec]).expect("capture the attack")
        };
        let sound = &frames[0].sound;
        let started = |event| {
            sound
                .started
                .iter()
                .filter(|(_, name)| name == event)
                .count()
        };
        let shown = missiles(stage.id, &frames[0]).len();
        let [launched, landed] =
            ["Hero_Nevermore.Attack", "Hero_Nevermore.ProjectileImpact"].map(started);
        (shown, launched, landed, sound.peak_millionths > 0)
    });
    expect(
        heard,
        Expected::contract(
            "build 7029 plays SoundAttackProjectile of a hero as its missile leaves and its impact \
             as that lands",
            [(1, 1, 0, true), (1, 1, 1, true)],
        ),
    );
}

/// Where the pictures of build 7029 are, if they are at hand.
fn game_pictures() -> Option<PathBuf> {
    env::var_os("GEMDOTA_ATTACK_PICTURES").map(PathBuf::from)
}

/// Every moment looked at has a picture of the game to look at beside it. They are never compared
/// by machine: both show particles that fly at random.
#[test]
fn every_staged_moment_has_a_picture_of_the_game() {
    let pictures: Vec<_> = moments()
        .filter(|(stage, _)| stage.pictures.is_some())
        .filter_map(|(stage, moment)| stage.picture(moment))
        .collect();
    let distinct: BTreeSet<_> = pictures.iter().collect();
    let missing: Vec<_> = game_pictures()
        .into_iter()
        .flat_map(|at| pictures.iter().map(move |picture| at.join(picture)))
        .filter(|picture| !picture.is_file() || !picture.with_extension("json").is_file())
        .collect();
    expect(
        (distinct.len(), missing),
        Expected::contract(
            "ten attacks filmed in build 7029, each at windup, in flight and at impact, with a \
             record of when each frame was taken",
            (3 * ATTACK_STAGES.len(), Vec::new()),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn attacks_look_alike_on_native_vulkan_and_chromium_webgpu() {
        let native = native_harness();
        let out = capture_out_dir();
        let filmed = || moments().take(3 * ATTACK_STAGES.len());
        let mut specs = specs(native);
        specs.truncate(filmed().count());
        let mut exported = Vec::new();
        let frames = if out.is_some() {
            let pack = attack_pack_dir(native);
            specs = filmed()
                .map(|(stage, moment)| stage.spec_as_filmed(moment, pack))
                .collect();
            let _gpu = super::super::gpu_permit();
            let drawn = native.capture_batch(&specs);
            exported.extend(drawn.expect("capture the attack stages"));
            &exported
        } else {
            frames()
        };
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web
            .capture_batch(&specs)
            .expect("capture the attack stages in the browser");
        let policy = ParityPolicy::native_vs_web();
        let mut failures = Vec::new();
        let pictures = filmed().map(|(stage, moment)| stage.picture(moment));
        for (((spec, native), web), picture) in specs.iter().zip(frames).zip(&web).zip(pictures) {
            let compared = compare_captures(native, web, &policy);
            if let Some(out) = &out {
                let folder = save_comparison_artifacts(out, &spec.id, native, web, &compared)
                    .expect("write the comparison");
                if let (Some(game), Some(picture)) = (game_pictures(), picture) {
                    fs::copy(game.join(picture), folder.join("game.png"))
                        .expect("put the game's picture beside them");
                }
            }
            let told = compared.failures.iter();
            failures.extend(told.map(|why| format!("{}: {why}", spec.id)));
            if native.effects != web.effects {
                failures.push(format!("{}: other effects", spec.id));
            }
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same effects, points, counts and pixels as the desktop",
                Vec::<String>::new(),
            ),
        );
    }
}

/// Acid, fire, frost and the black one's: a dragon of each level spits something of its own.
#[test]
#[ignore = "red: GD-G06-012: the attacks of higher dragon levels do not draw their own missile"]
fn a_dragon_spits_the_missile_of_its_level() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, Target};
    use gemdota_engine::api::Action;

    const MISSILES: [&str; 4] = [
        "dragon_knight_elder_dragon_corrosive",
        "dragon_knight_elder_dragon_fire",
        "dragon_knight_elder_dragon_frost",
        "dragon_knight_elder_dragon_attack_black",
    ];
    let mut stage = Stage::demo(HeroId::DRAGON_KNIGHT);
    stage.cheat(Cheat::Wtf { on: true });
    let foe = stage.summon(HeroId::AXE, true, [450, 0]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.order(Action::Hold);
    let mut seen = [(false, false, false); 4];
    for (idx, level) in [1_u8, 2, 3, 4].into_iter().enumerate() {
        match level {
            1 => stage.cheat(Cheat::Levels { count: 5 }),
            2 => stage.cheat(Cheat::Levels { count: 6 }),
            3 => stage.cheat(Cheat::Levels { count: 6 }),
            _ => stage.cheat(Cheat::ToggleUpgrade { scepter: true }),
        }
        stage.ticks(4);
        stage.cheat(Cheat::MaxAbilities);
        stage.cheat(Cheat::Refresh);
        stage.ticks(10);
        stage.cast("dragon_knight_elder_dragon_form", Target::None);
        stage.ticks(40);
        let full_hp = stage.unit(foe).max_hp;
        stage.forget();
        stage.order(Action::Attack(Target::Unit(foe)));
        let film = stage.film_ticks(45);
        stage.order(Action::Hold);
        let struck = stage.heard("Hero_DragonKnight.ProjectileImpact") > 0;
        let hurt = stage.unit(foe).hp < full_hp;
        seen[idx] = (film.saw(MISSILES[idx]), struck, hurt);
    }
    expect(
        seen,
        Expected::contract(
            "the missile of each dragon level is drawn, heard to strike, and hurts",
            [(true, true, true); 4],
        ),
    );
}

/// An arrow of Marksmanship is long and bright, and not that of any attack.
#[test]
#[ignore = "red: GD-G06-032: an arrow of Marksmanship looks as any other does"]
fn marksmanship_shoots_an_arrow_of_its_own() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::DROW_RANGER, HeroId::AXE, [550, 0]);
    let foe = stage.foe().id;
    stage.order(Action::Attack(Target::Unit(foe)));
    let mut shots = BTreeSet::new();
    let mut own_frames = 0_usize;
    for tick in 1..=360 {
        stage.ticks(1);
        for effect in stage.effects("drow_base_attack") {
            shots.insert(effect.started_micros);
        }
        if !stage.effects("drow_marksmanship_attack").is_empty() {
            own_frames += 1;
        }
        if tick % 90 == 0 {
            stage.cheat(Cheat::Refresh);
            stage.order(Action::Attack(Target::Unit(foe)));
        }
    }
    expect(
        (
            shots.len() > 5,
            own_frames > 0,
            stage.heard("Hero_DrowRanger.Attack") > 5,
        ),
        Expected::contract(
            "many shots fly, some with drow_marksmanship_attack, all heard",
            (true, true, true),
        ),
    );
}

/// Her glaive goes on from whom she strikes to who stands beside.
#[test]
#[ignore = "red: GD-G12-023: the glaives of Luna go on to others unseen and unheard"]
fn a_glaive_is_seen_and_heard_to_go_on_to_another() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::LUNA, HeroId::AXE, [300, 0]);
    let foe = stage.foe().id;
    let other = stage.summon(HeroId::LION, true, [420, 220]);
    stage.ticks(10);
    stage.forget();
    let whole_hp = stage.unit(other).hp;
    stage.order(Action::Attack(Target::Unit(foe)));
    let film = stage.film_ticks(40);
    let hurt = stage
        .units()
        .into_iter()
        .find(|unit| unit.id == other)
        .is_none_or(|unit| unit.hp < whole_hp);
    stage.expect_aloud(0.05);
    expect(
        (
            hurt,
            stage.heard("Hero_Luna.Attack") > 0,
            film.saw("luna_base_attack.vpcf"),
        ),
        Expected::contract(
            "Luna's base glaive is thrown, heard, and bounces damage to the nearby enemy",
            (true, true, true),
        ),
    );
    expect(
        (
            stage.heard("Hero_Luna.MoonGlaive.Impact") > 0,
            film.saw("luna_moon_glaive_bounce.vpcf"),
        ),
        Expected::contract(
            "the bouncing glaive is seen and heard on impact",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G14-015: Pierce the Veil ultimate flames are refused and do not draw"]
fn pierce_the_veil_is_heard_and_its_bullets_are_seen() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::MUERTA, HeroId::AXE, [350, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.cast("muerta_pierce_the_veil", Target::None);
    let cast_film = stage.film_ticks(20);
    stage.order(Action::Attack(foe));
    let attack_film = stage.film_ticks(40);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Muerta.PierceTheVeil.Attack") > 0,
            attack_film.saw("muerta_ultimate_projectile.vpcf"),
        ),
        Expected::contract(
            "Pierce the Veil shots are heard and draw muerta_ultimate_projectile",
            (true, true),
        ),
    );
    let flames = cast_film.saw("muerta_ultimate_form_flames")
        || attack_film.saw("muerta_ultimate_form_flames");
    let linger = cast_film.saw("muerta_ultimate_form_linger")
        || attack_film.saw("muerta_ultimate_form_linger");
    expect(
        (flames, linger),
        Expected::contract(
            "Pierce the Veil also draws her ultimate form flames and linger",
            (true, true),
        ),
    );
}

/// The bolt of the game is a star with a short tail that fades.
#[test]
#[ignore = "red: GD-G19-030: the tail of Shadow Shaman's bolt is a long slab with hard edges"]
fn the_bolt_of_shadow_shaman_has_a_short_tail() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::SHADOW_SHAMAN, HeroId::PUDGE, [400, 0]);
    let foe = Target::Unit(stage.foe().id);
    let own_px = stage.pixel_of(stage.own().pos, 60);
    let foe_px = stage.pixel_of(stage.foe().pos, 60);
    let x0 = own_px[0].min(foe_px[0]) as usize;
    let x1 = own_px[0].max(foe_px[0]) as usize;
    let y0 = own_px[1].min(foe_px[1]).saturating_sub(60) as usize;
    let y1 = (own_px[1].max(foe_px[1]) + 60).min(stage.screen.size[1]) as usize;
    let width = x1.saturating_sub(x0);
    let height = y1.saturating_sub(y0);
    stage.order(Action::Attack(foe));
    let mut longest = 0_usize;
    for _ in 0..45 {
        stage.ticks(1);
        let patch = stage.screen.colours([x0, y0, width, height]);
        let mut run = 0_usize;
        for col in 0..width {
            let yellow = (0..height)
                .filter(|&row| {
                    let [r, g, b] = patch[row * width + col];
                    r > 150 && g > 130 && b < 90
                })
                .count();
            if yellow >= 3 {
                run += 1;
                longest = longest.max(run);
            } else {
                run = 0;
            }
        }
    }
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("Hero_ShadowShaman.") > 0,
        Expected::contract("Shadow Shaman attack sounds are heard", true),
    );
    expect(
        (longest >= 10, longest <= 68, longest),
        Expected::contract(
            "Shadow Shaman's bolt flies with a short tapered tail rather than a long slab",
            (true, true, longest),
        ),
    );
}

/// The shells fly as two bright streaks, with a flash at the gun and a burst where they strike.
#[test]
fn lil_shredder_fires_shells_of_its_own() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::SNAPFIRE, HeroId::AXE, [500, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.cast("snapfire_lil_shredder", Target::None);
    stage.ticks(8);
    stage.order(Action::Attack(foe));
    let film = stage.film_ticks(75);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Snapfire.ExplosiveShellsBuff.Attack") > 0,
            film.saw("hero_snapfire_shells_projectile"),
        ),
        Expected::contract(
            "Lil' Shredder shells are heard and draw hero_snapfire_shells_projectile",
            (true, true),
        ),
    );
}

/// The blow out of Meld flies as its own missile, which is brighter.
#[test]
#[ignore = "red: GD-G22-002: the blow out of Meld flies as a plain attack"]
fn meld_attack_flies_as_its_own_missile() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::TEMPLAR_ASSASSIN, HeroId::AXE, [400, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.cast("templar_assassin_meld", Target::None);
    stage.ticks(20);
    stage.forget();
    stage.order(Action::Attack(foe));
    let film = stage.film_ticks(25);
    stage.expect_heard(&[("Hero_TemplarAssassin.Meld.Attack", 1)]);
    expect(
        (
            film.drawn("templar_assassin_meld_attack") > 0,
            film.drawn("templar_assassin_base_attack"),
            film.drawn("templar_assassin_meld_attack"),
        ),
        Expected::contract(
            "attacking from Meld draws templar_assassin_meld_attack",
            (
                true,
                film.drawn("templar_assassin_base_attack"),
                film.drawn("templar_assassin_meld_attack"),
            ),
        ),
    );
}

/// The demon throws bolts at his foes, and each throw and hit has its own sound.
#[test]
#[ignore = "red: GD-G22-004: Terrorblade's demon form sounds like a sword fight"]
fn demon_form_throws_bolts_that_are_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{Cheat, Target};
    use gemdota_engine::api::Action;

    let tb = dotaoss_core::hero_by_key("npc_dota_hero_terrorblade").expect("Terrorblade");
    let mut stage = Stage::against(tb, dotaoss_proto::HeroId::AXE, [500, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.cast("terrorblade_metamorphosis", Target::None);
    stage.ticks(45);
    stage.cheat(Cheat::Dispel {
        target: Target::None,
        strong: true,
        buffs: false,
    });
    stage.forget();
    stage.order(Action::Attack(foe));
    let film = stage.film_ticks(36);
    stage.expect_aloud(0.05);
    expect(
        film.saw("terrorblade_metamorphosis_base_attack"),
        Expected::contract("Metamorphosis attack bolt draws", true),
    );
    let swords = stage.heard("Hero_Terrorblade.Attack");
    let bolts = stage.heard("Hero_Terrorblade_Morphed.Attack");
    expect(
        (bolts > 0, swords),
        Expected::contract(
            "Metamorphosis plays morphed bolt attack sound rather than melee sword swings",
            (true, 0),
        ),
    );
}

/// Each turret shoots missiles that are seen to fly.
#[test]
#[ignore = "red: GD-G22-026: the missiles of Tinker's turrets are not drawn"]
fn turrets_shoot_missiles_that_are_seen() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let tinker = dotaoss_core::hero_by_key("npc_dota_hero_tinker").expect("Tinker");
    let mut stage = Stage::against(tinker, HeroId::AXE, [550, 0]);
    stage.upgrade(false);
    stage.ticks(10);
    stage.forget();
    let spot = Target::Pos(stage.foe().pos);
    stage.cast("tinker_deploy_turrets", spot);
    let film = stage.film_ticks(105);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Tinker.Turret.Deploy") > 0,
            stage.heard("Hero_TinkerTurret.Target") > 1,
        ),
        Expected::contract("Tinker turrets deploy and hit the foe", (true, true)),
    );
    expect(
        (
            film.saw("turret_missile_explosion"),
            film.saw("tinker_linear_missile"),
        ),
        Expected::contract(
            "turret missiles draw in flight and on explosion",
            (true, true),
        ),
    );
}

/// The blades of a hit go on through the foe into the one behind, and are heard there.
#[test]
fn psi_blades_reach_who_stands_behind() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    let mut stage = Stage::against(HeroId::TEMPLAR_ASSASSIN, HeroId::AXE, [300, 0]);
    let foe = stage.foe().id;
    let _behind = stage.summon(HeroId::SVEN, true, [500, 0]);
    stage.ticks(40);
    stage.forget();
    stage.order(Action::Attack(Target::Unit(foe)));
    let film = stage.film_ticks(44);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_TemplarAssassin.Attack") > 0,
            stage.heard("Hero_TemplarAssassin.PsiBlade") > 0,
            film.saw("templar_assassin_psi_blade"),
        ),
        Expected::contract(
            "Psi Blades spill through the primary target, drawing and sounding",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-017: the bow is silent during Focus Fire, and its arrows are the usual ones"]
fn each_shot_of_a_focus_fire_is_seen_and_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let mut stage = Stage::against(HeroId::WINDRUNNER, HeroId::AXE, [400, 0]);
    let foe = Target::Unit(stage.foe().id);
    stage.cast("windrunner_focusfire", foe);
    let film = stage.film_ticks(50);
    stage.expect_aloud(0.05);
    let cast = stage.heard("Ability.Focusfire") > 0;
    let hits = stage.heard("Hero_Windrunner.ProjectileImpact");
    expect(
        (cast, hits > 2),
        Expected::contract("Focus Fire casts and lands multiple arrows", (true, true)),
    );
    let arrows_heard = stage.heard("Hero_Windrunner.Attack") + 1 >= hits;
    expect(
        (film.saw("windrunner_focusfire_attack"), arrows_heard),
        Expected::contract(
            "Focus Fire arrows draw windrunner_focusfire_attack and sound on every launch",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-018: the shots of a Death Ward are neither seen nor heard"]
fn a_death_ward_is_seen_and_heard_to_shoot() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};

    let mut stage = Stage::against(HeroId::WITCH_DOCTOR, HeroId::AXE, [400, 0]);
    let unhurt = stage.foe().hp;
    let ward_spot = Target::Pos(stage.spot([180, 0]));
    stage.cast("witch_doctor_death_ward", ward_spot);
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        (
            film.saw("witchdoctor_ward_skull"),
            stage.heard("Hero_WitchDoctor.Death_WardBuild") > 0,
            stage.foe().hp < unhurt,
        ),
        Expected::contract(
            "Death Ward builds and damages the enemy",
            (true, true, true),
        ),
    );
    expect(
        (
            film.saw("witchdoctor_ward_attack"),
            stage.heard("Hero_WitchDoctor_Ward.Attack") > 0,
        ),
        Expected::contract(
            "Death Ward shots draw witchdoctor_ward_attack and play Hero_WitchDoctor_Ward.Attack",
            (true, true),
        ),
    );
}

#[test]
fn each_hero_of_the_group_attacks_in_sight_and_in_earshot() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, Target};
    use gemdota_engine::api::Action;

    for (hero, missile, sound) in [
        (
            HeroId::WINDRUNNER,
            "windrunner_base_attack",
            "Hero_Windrunner.Attack",
        ),
        (
            HeroId::WINTER_WYVERN,
            "winter_wyvern_base_attack",
            "hero_winter_wyvern.attack",
        ),
        (HeroId::WISP, "wisp_base_attack", "Hero_Wisp.Attack"),
        (
            HeroId::WITCH_DOCTOR,
            "witchdoctor_base_attack",
            "Hero_WitchDoctor.Attack",
        ),
        (
            HeroId::WRAITH_KING,
            "wraith_king_ambient",
            "Hero_SkeletonKing.Attack",
        ),
        (HeroId::ZEUS, "zuus_base_attack", "Hero_Zuus.Attack"),
    ] {
        let mut stage = Stage::against(hero, HeroId::AXE, [400, 0]);
        let foe = Target::Unit(stage.foe().id);
        stage.order(Action::Attack(foe));
        let film = stage.film_ticks(60);
        stage.expect_aloud(0.05);
        expect(
            (hero, film.saw(missile), stage.heard(sound) > 0),
            Expected::contract(
                "each hero's attack draws its effect and plays its sound",
                (hero, true, true),
            ),
        );
    }
}
