//! What the rows of the table of effects tell their systems while a match goes on: where they are,
//! which way they face, the numbers they show and how long they last.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    fx_mechanisms::{
        RecordSetup, Recorded, VICTIM, VIEWPORT, record_custom, spec_before, spec_for,
    },
    gpu_permit,
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
use dotaoss_proto::{Inflictor, Target};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_testkit::{
    Client, Expected,
    capture::{
        CapturePerspective, FrameSpec, NativeHarness, save_png, spells::STAGE, world_actors::on_map,
    },
    expect, resolve_dota_dir,
    stage::{ability_slot_of as slot_of, order, unit_by_key},
};
use std::{path::PathBuf, sync::OnceLock};

const HEROES: &[&str] = &["npc_dota_hero_abaddon", VICTIM];

fn pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = HEROES.iter().map(|hero| (*hero).to_owned()).collect();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

struct Shot {
    pixels: Vec<u8>,
    /// Whose the missiles of the match are, and where.
    missiles: Vec<(Option<&'static str>, [f32; 2])>,
}

impl Shot {
    /// Where the missiles of an ability are.
    fn missiles_of(&self, ability: &str) -> Vec<[f32; 2]> {
        let own = |(key, _): &&(Option<&str>, _)| *key == Some(ability);
        self.missiles
            .iter()
            .filter(own)
            .map(|(_, at)| *at)
            .collect()
    }
}

/// From the middle of the stage.
fn on_stage([x, y, _]: [f32; 3]) -> [f32; 2] {
    let middle = on_map(STAGE).map(|axis| axis as f32);
    [x - middle[0], y - middle[1]]
}

fn shot_of(viewer: &Viewer, pixels: Vec<u8>) -> Shot {
    let place = |at: dotaoss_proto::Vec2| on_stage([at.x.to_f32(), at.y.to_f32(), 0.0]);
    let frame = viewer.frame();
    let missiles = frame.projectiles().iter().map(|missile| {
        let key = match missile.inflictor {
            Some(Inflictor::Ability(ability)) => ability.key(),
            _ => None,
        };
        (key, place(missile.pos))
    });
    Shot {
        pixels,
        missiles: missiles.collect(),
    }
}

/// The match before the order, and so many milliseconds after it.
fn film(id: &str, rec: &Recorded, moments: &[u32]) -> (Shot, Vec<Shot>) {
    let native = native_harness();
    let pack = pack_dir(native);
    let before = spec_before(id, rec, pack);
    let mut viewer = Viewer::with_screen(native, &before, STAGE, VIEWPORT);
    viewer.seek(before.play_from_tick.expect("a tick before the order"));
    let mut take = |spec: &FrameSpec, name: String| {
        viewer.film_to(spec, |_| {});
        let pixels = viewer.pixels(native);
        if let Some(out) = capture_out_dir() {
            let path = out.join("fx_rows").join(id).join(name);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("make a folder");
            save_png(&path, VIEWPORT[0], VIEWPORT[1], &pixels).expect("write a picture");
        }
        shot_of(&viewer, pixels)
    };
    let bare = take(&before, "before.png".to_owned());
    let shots = moments.iter().map(|&after| {
        let spec = spec_for(id, rec, pack, after, CapturePerspective::Spectator);
        take(&spec, format!("{after:05}.png"))
    });
    let shots = shots.collect();
    (bare, shots)
}

/// Who acts, where they and the other one stand, and for how many ticks.
fn setup_of<'a>(
    id: &'a str,
    caster_key: &'a str,
    [caster_pos, victim_pos]: [[i32; 2]; 2],
    recorded_ticks: u32,
) -> RecordSetup<'a> {
    RecordSetup {
        id,
        caster_key,
        caster_pos,
        victim_pos: Some(victim_pos),
        all_vision: true,
        recorded_ticks,
    }
}

fn cast(caster: &mut Client, hero: &str, ability: &str, target: Target) {
    let slot = slot_of(unit_by_key(caster, hero), ability);
    order(caster, Action::Cast(slot, target));
}

/// The pixels about a place on the screen that are nearly white and were not before, and how far
/// right of it they are in the middle.
fn glare_at(bare: &Shot, shot: &Shot, [x, y]: [i32; 2], [aside, above]: [i32; 2]) -> (i32, i32) {
    let (mut count, mut sum) = (0, 0);
    for row in y - above..y + above {
        for column in x - aside..x + aside {
            let first = (row * VIEWPORT[0] as i32 + column) as usize * 4;
            let [now, before] = [shot, bare].map(|shot| &shot.pixels[first..first + 3]);
            let off = now
                .iter()
                .zip(before)
                .map(|(now, before)| now.abs_diff(*before));
            if now.iter().all(|channel| *channel >= 200) && off.map(u32::from).sum::<u32>() > 90 {
                count += 1;
                sum += column - x;
            }
        }
    }
    (count, sum / count.max(1))
}

/// Nothing but its greatest speed keeps it from being where it strikes at once. Its head glares, and
/// has to be where the match has the missile.
#[test]
fn a_coil_is_seen_on_its_way_where_the_match_has_it() {
    const ABADDON: &str = "npc_dota_hero_abaddon";
    /// On the screen, as high as it flies.
    const ROW: i32 = 472;
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("mist_coil", ABADDON, [[-250, 0], [250, 0]], 45),
        |_, _| {},
        |c, _| {
            let foe = unit_by_key(c, VICTIM).id;
            cast(c, ABADDON, "abaddon_death_coil", Target::Unit(foe));
        },
        |_, _, _| {},
    );
    let (bare, shots) = film("mist_coil", &rec, &[450, 500, 550]);
    let heads = shots.iter().filter_map(|shot| {
        let missile = shot.missiles_of("abaddon_death_coil").first().copied()?;
        // One unit is as wide as a pixel in the middle of the stage.
        let place = [960 + missile[0] as i32, ROW];
        Some(glare_at(&bare, shot, place, [70, 27]))
    });
    let heads: Vec<_> = heads.collect();
    let is_there = |&(count, aside): &(i32, i32)| count > 150 && aside.abs() < 50;
    expect(
        (heads.len(), heads.iter().all(is_there)),
        Expected::contract(
            "the head of the coil flies along with its missile",
            (3, true),
        ),
    );
}
