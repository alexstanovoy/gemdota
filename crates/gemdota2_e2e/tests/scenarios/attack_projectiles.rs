//! Auto-attacks as a player sees them: windup, flight and impact of towers and ranged heroes,
//! drawn from stock build 7029 assets on native Vulkan and in headless Chromium WebGPU.
use super::deterministic_capture::{capture_out_dir, native_harness};
use gemdota2_cooker::{HeroSelection, inspect_replay, options_from_replay};
use gemdota2_testkit::{
    Expected,
    capture::{
        CaptureBackend, EffectPrimitive, EffectSnapshot, FrameCapture, FrameSpec, NativeHarness,
        ParityPolicy, WebHarness,
        attacks::{
            ATTACK_STAGES, AttackMoment, AttackStage, Attacker, Interruption, staged_heroes,
        },
        compare_captures, save_comparison_artifacts,
    },
    expect,
};
use std::{collections::BTreeSet, env, fs, path::PathBuf, sync::OnceLock};

const TICK_RATE: f32 = 30.0;

/// One pack for every stage: the staged heroes and both sides' mid towers.
pub(super) fn attack_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let replay =
            env::temp_dir().join(format!("gemdota2_attack_pack_{}.drp", std::process::id()));
        fs::write(&replay, ATTACK_STAGES[0].recording().replay).expect("write the stage replay");
        let summary = inspect_replay(&replay).expect("inspect the stage replay");
        super::remove_if_exists(&replay);
        let mut options = options_from_replay(gemdota2_testkit::resolve_dota_dir(), &summary);
        options.heroes = HeroSelection::List(staged_heroes());
        options.include_audio = false;
        options.tier = native.asset_tier();
        super::pack_cache::ensure_dual_pack(&options)
    })
}

pub(super) fn stage(id: &str) -> &'static AttackStage {
    let stage = ATTACK_STAGES.iter().find(|stage| stage.id == id);
    stage.expect("a known stage")
}

/// Every stage at windup, flight and impact, in that order.
fn moments() -> impl Iterator<Item = (&'static AttackStage, AttackMoment)> {
    ATTACK_STAGES
        .iter()
        .flat_map(|stage| AttackMoment::ALL.map(|moment| (stage, moment)))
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
        "radiant_tower" => "particles/base_attacks/ranged_tower_good.vpcf",
        "dire_tower" => "particles/base_attacks/ranged_tower_bad.vpcf",
        "shadow_fiend" => "particles/units/heroes/hero_nevermore/nevermore_base_attack.vpcf",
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
    let faults = ATTACK_STAGES
        .iter()
        .filter_map(|stage| Some(format!("{}: {}", stage.id, fault(stage.id)?)));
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
    let stages = ATTACK_STAGES.iter();
    expect(
        stages
            .map(|stage| (stage.id, shown(stage.id)))
            .collect::<Vec<_>>(),
        Expected::contract(
            "build 7029: the tower class starts an anticipation with every windup. The attacks of \
             shadow_fiend.vmdl, lone_druid.vmdl and bex.vmdl start a particle system by an \
             animation event, those of the others start none",
            [
                ("radiant_tower", "ranged_tower_anticipation_good.vpcf"),
                ("dire_tower", "ranged_tower_anticipation_bad.vpcf"),
                ("shadow_fiend", "nvm_atk_blur.vpcf"),
                ("lina", ""),
                ("drow_ranger", ""),
                ("muerta", ""),
                ("lone_druid", "lone_druid_attack_start.vpcf"),
                ("bex", "bex_attack_animation.vpcf"),
                ("razor", ""),
                ("huskar", ""),
            ]
            .map(|(id, file)| (id, file.split_terminator(' ').map(str::to_owned).collect()))
            .to_vec(),
        ),
    );
}

#[test]
fn a_tower_winds_up_where_its_missile_will_leave_from() {
    let apart = ["radiant_tower", "dire_tower"].map(|id| {
        let windup = windups(frame(id, AttackMoment::Windup))[0].points[0];
        let launch = missile(id, frame(id, AttackMoment::Flight)).points[0];
        distance(windup, launch).round()
    });
    expect(
        apart,
        Expected::contract(
            "build 7029: a tower's anticipation and its missile both start on attach_attack1",
            [0.0; 2],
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
            Attacker::Hero(_) => (1.0..200.0).contains(&moved),
            Attacker::MidTower(_) => moved < 0.01,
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

/// The radius of a hero's hull. Stock takes a homing missile to have hit once it is as near as this
/// to the hit point over the ground.
const HERO_HULL: f32 = 24.0;

#[test]
fn a_missile_is_given_the_speed_it_flies_at() {
    let source = "build 7029: control point 2 of a homing missile holds its speed, which its \
                  particles fly at by themselves";
    expect_of_every_stage(source, |id| {
        let [launch, landing, speed, ..] = missile(id, frame(id, AttackMoment::Flight)).points;
        let recording = stage(id).recording();
        let ticks = (recording.impact_tick - recording.launch_tick) as f32;
        let needed = (distance(launch, landing) - HERO_HULL) / (ticks / TICK_RATE);
        let share = speed[0] / needed;
        (!(0.8..1.25).contains(&share)).then(|| format!("{} where it takes {needed}", speed[0]))
    });
}

#[test]
fn attacks_draw_every_renderer_and_blend_of_their_stock_trees() {
    let effects = || frames().iter().flat_map(|frame| &frame.effects);
    let draws = || effects().flat_map(|effect| &effect.draws);
    let primitives: BTreeSet<_> = draws().map(|draw| draw.primitive).collect();
    let blends: BTreeSet<_> = draws().filter_map(|draw| draw.blend.as_deref()).collect();
    expect(
        (primitives, blends),
        Expected::contract(
            "the staged attacks' .vpcf of build 7029: C_OP_RenderSprites, C_OP_RenderTrails, \
             C_OP_RenderRopes and C_OP_RenderModels, with m_nOutputBlendMode ADD, ALPHA, BLEND_ADD, \
             HALF_BLEND_ADD and MOD2X",
            (
                BTreeSet::from([
                    EffectPrimitive::Sprites,
                    EffectPrimitive::Trails,
                    EffectPrimitive::Ropes,
                    EffectPrimitive::Models,
                ]),
                BTreeSet::from(["Additive", "Alpha", "BlendAdd", "HalfBlendAdd", "Mod2x"]),
            ),
        ),
    );
}

#[test]
fn a_system_draws_with_each_of_its_renderers() {
    let anticipation = windups(frame("dire_tower", AttackMoment::Windup))[0];
    let noise = "particles/base_attacks/ranged_tower_anticipation_bad_noise.vpcf";
    let draws = anticipation.draws.iter();
    expect(
        draws.filter(|draw| draw.system == noise).count(),
        Expected::contract(
            "ranged_tower_anticipation_bad_noise.vpcf of build 7029 declares two C_OP_RenderSprites",
            2,
        ),
    );
}

#[test]
fn a_tower_gathers_wisps_that_glow_before_it_fires() {
    let glows = ["good", "bad"].map(|side| {
        let tower = if side == "good" { "radiant" } else { "dire" };
        let frame = frame(&format!("{tower}_tower"), AttackMoment::Windup);
        let draws = windups(frame)[0].draws.iter();
        let glows = draws.filter(|draw| draw.bloom_only);
        glows
            .map(|draw| (draw.system.as_str(), draw.primitive))
            .collect::<Vec<_>>()
    });
    expect(
        glows,
        Expected::contract(
            "build 7029: each side's anticipation has one C_OP_RenderTrails of two with \
             m_bOnlyRenderInEffectsBloomPass",
            [
                "particles/base_attacks/ranged_tower_anticipation_good.vpcf",
                "particles/base_attacks/ranged_tower_anticipation_bad.vpcf",
            ]
            .map(|system| vec![(system, EffectPrimitive::Trails)]),
        ),
    );
}

#[test]
fn a_missile_shows_the_parts_that_name_no_texture() {
    let missile = missile("bex", frame("bex", AttackMoment::Flight));
    let shown = |file: &str| {
        let mut draws = missile.draws.iter();
        let draw = draws.find(|draw| draw.system.ends_with(file));
        draw.map(|draw| (draw.primitive, draw.count > 0))
    };
    expect(
        ["/bex_attack_head_core.vpcf", "/bex_attack_mainglow.vpcf"].map(shown),
        Expected::contract(
            "build 7029 draws materials/particle/base_sprite.vtex where a renderer names no \
             texture, as the C_OP_RenderTrails of the first and the C_OP_RenderSprites of the second",
            [
                Some((EffectPrimitive::Trails, true)),
                Some((EffectPrimitive::Sprites, true)),
            ],
        ),
    );
}

#[test]
fn a_boulder_an_arrow_a_bullet_and_thrown_weapons_fly_as_models() {
    let models = [
        "dire_tower",
        "drow_ranger",
        "muerta",
        "lone_druid",
        "huskar",
    ]
    .map(|id| {
        let missile = missile(id, frame(id, AttackMoment::Flight));
        let draws = missile.draws.iter();
        let model = draws
            .filter(|draw| draw.primitive == EffectPrimitive::Models)
            .find(|draw| draw.count == 1);
        model.map(|draw| draw.system.as_str())
    });
    expect(
        models,
        Expected::contract(
            "build 7029: these systems draw the missile itself with C_OP_RenderModels, the last \
             with the default of its thrower's weapon slot",
            [
                Some("particles/base_attacks/ranged_tower_bad_model.vpcf"),
                Some("particles/units/heroes/hero_drow/drow_base_attack.vpcf"),
                Some("particles/units/heroes/hero_muerta/muerta_base_attack_bullet_model.vpcf"),
                Some("particles/units/heroes/hero_lone_druid/lone_druid_base_attack.vpcf"),
                Some("particles/units/heroes/hero_huskar/huskar_base_attack.vpcf"),
            ],
        ),
    );
}

#[test]
fn a_missile_ends_at_the_hull_of_its_target_where_its_effect_outlives_it() {
    let source = "build 7029: a homing missile is done within its target's hull of the hit point, \
                  over the ground. Its effect stays there and runs out";
    expect_of_every_stage(source, |id| {
        let impact = frame(id, AttackMoment::Impact);
        let flying = impact.world.auto_attack_projectile_sources.len();
        let [_, landing, _, body, _] = missile(id, impact).points;
        let short = distance_level(landing, body);
        (flying > 0 || (short - HERO_HULL).abs() > 1.0)
            .then(|| format!("{flying} missiles fly, the last ended {short} short"))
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
fn pixel_of([x, y, z]: [f32; 3], frame: &FrameCapture) -> [i32; 2] {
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
    let source = "sheet of build 7029: a missile shows on its way and its burst on the target";
    expect_of_every_stage(source, |id| {
        let windup = frame(id, AttackMoment::Windup);
        let changes = [AttackMoment::Flight, AttackMoment::Impact].map(|moment| {
            let shown = frame(id, moment);
            let [x, y, z] = missile(id, shown).points[3];
            let along = ARC.map(|over| change_near([x, y, z + over], windup, shown));
            along.into_iter().max().flatten()
        });
        let seen = |change: Option<u32>| change.is_some_and(|change| change > 8);
        (!changes.into_iter().all(seen)).then(|| format!("changes of {changes:?}"))
    });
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
fn attacks_look_alike_on_native_vulkan_and_chromium_webgpu() {
    let frames = frames();
    let specs = specs(native_harness());
    let (_gpu, _web) = super::gpu_and_web_permit();
    let web = WebHarness::discover().expect("Chromium WebGPU harness");
    let web = web
        .capture_batch(&specs)
        .expect("capture the attack stages in the browser");
    let policy = ParityPolicy::native_vs_web();
    let mut failures = Vec::new();
    for ((spec, native), web) in specs.iter().zip(frames).zip(&web) {
        let compared = compare_captures(native, web, &policy);
        if let Some(out) = capture_out_dir() {
            save_comparison_artifacts(&out, &spec.id, native, web, &compared)
                .expect("write the comparison");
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
