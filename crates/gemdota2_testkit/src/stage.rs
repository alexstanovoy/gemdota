//! Shared recording, input, slot lookup, and deterministic capture helpers for E2E scenarios.
use crate::Client;
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, HeroId, ItemSlot, SlotId, UnitView, Vec2};
use gemdota2_engine::api::{Action, Input};

/// Issue a gameplay action on the client's currently presented frame.
pub fn order(client: &mut Client, action: Action) {
    let at = client.frame().presented();
    client.act(Input::Play(at, action));
}

/// Issue a cheat setup action on the client's currently presented frame.
pub fn setup(client: &mut Client, cheat: Cheat) {
    order(client, Action::Setup(cheat));
}

/// Advance two connected clients together for `ticks` server steps.
pub fn settle_ticks(a: &mut Client, b: &mut Client, ticks: usize) {
    for _ in 0..ticks {
        Client::step(a, b);
    }
}

/// Advance two connected clients together for 8 server steps.
pub fn settle(a: &mut Client, b: &mut Client) {
    settle_ticks(a, b, 8);
}

/// Advance two connected clients together for 3 server steps.
pub fn settle_brief(a: &mut Client, b: &mut Client) {
    settle_ticks(a, b, 3);
}

/// Build a `Cheat::Teleport` to integer map coordinates.
#[must_use]
pub const fn teleport([x, y]: [i32; 2]) -> Cheat {
    Cheat::Teleport {
        at: Vec2::from_ints(x, y),
    }
}

/// Resolve a stock hero key to its [`HeroId`].
#[must_use]
pub fn hero_id(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).expect("stock hero")
}

/// Find the first visible unit matching template `key` in `player`'s current snapshot.
#[must_use]
pub fn unit_by_key<'a>(player: &'a mut Client, key: &str) -> &'a UnitView {
    player
        .frame()
        .snapshot()
        .units
        .iter()
        .find(|u| u.template.and_then(|t| t.key()) == Some(key))
        .unwrap_or_else(|| panic!("missing unit {key}"))
}

/// Resolve an ability key to its [`AbilitySlot`] on the hero owned by `seat`.
#[must_use]
pub fn seat_ability_slot(client: &mut Client, seat: SlotId, key: &str) -> AbilitySlot {
    let ab = AbilityId::from_key(key).unwrap_or_else(|| panic!("unknown ability {key}"));
    let frame = client.frame();
    let hero = frame.hero(seat).expect("hero in view");
    let idx = hero
        .observation()
        .abilities
        .iter()
        .position(|s| s.id == ab)
        .unwrap_or_else(|| panic!("{key} not on hero"));
    AbilitySlot::new(u8::try_from(idx).expect("slot fits u8")).expect("valid slot")
}

/// Resolve an ability key to its [`AbilitySlot`] on a [`UnitView`].
#[must_use]
pub fn ability_slot_of(hero: &UnitView, key: &str) -> AbilitySlot {
    let idx = hero
        .abilities
        .iter()
        .position(|ab| dotaoss_core::ability_def(ab.id).is_some_and(|d| d.key == key))
        .unwrap_or_else(|| panic!("missing ability {key}"));
    AbilitySlot::new(u8::try_from(idx).expect("slot fits u8")).expect("valid slot")
}

/// Resolve a stock item key to its [`ItemSlot`] on a [`UnitView`].
#[must_use]
pub fn item_slot_of(hero: &UnitView, key: &str) -> ItemSlot {
    let want = dotaoss_core::item_by_key(key).expect("stock item");
    let idx = hero
        .items
        .iter()
        .position(|it| it.as_ref().map(|it| it.id) == Some(want))
        .unwrap_or_else(|| panic!("missing item {key}"));
    ItemSlot::new(u8::try_from(idx).expect("item slot fits u8")).expect("valid slot")
}

/// Planar Euclidean distance between two 2D points.
#[must_use]
pub fn dist2d(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    (dx * dx + dy * dy).sqrt()
}

#[cfg(feature = "capture")]
mod capture_helpers {
    use crate::capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene,
        EffectSnapshot, FrameCapture, FrameSpec, NativeHarness, save_json, save_png, spells::STAGE,
        world_actors::on_map,
    };
    use dotaoss_proto::Vec2;
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
    };

    /// Offset integer coordinates relative to the shared spell stage center.
    #[must_use]
    pub fn on_stage([x, y]: [i32; 2]) -> [i32; 2] {
        on_map([STAGE[0] + x, STAGE[1] + y])
    }

    /// Stage-relative integer coordinates as a fixed-point [`Vec2`].
    #[must_use]
    pub fn vec2_stage(offset: [i32; 2]) -> Vec2 {
        let [x, y] = on_stage(offset);
        Vec2::from_ints(x, y)
    }

    /// Build a standard single-step spectator playback [`FrameSpec`] focused on `camera_xy`.
    #[must_use]
    pub fn playback_spec(
        id: &str,
        replay: &[u8],
        tick: u32,
        lead: u32,
        camera_xy: [i32; 2],
        viewport: [u32; 2],
        pack: &Path,
    ) -> FrameSpec {
        FrameSpec {
            id: id.to_owned(),
            scene: CaptureScene::Playback { frames_per_tick: 1 },
            replay_path: None,
            replay_bytes: Some(replay.to_vec()),
            pack_dir: pack.to_path_buf(),
            tick,
            play_from_tick: Some(tick.saturating_sub(lead)),
            fraction_q16: 0,
            perspective: CapturePerspective::Spectator,
            viewport,
            camera: CameraTarget::FocusPoint(camera_xy),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: CaptureBatching::Indirect,
        }
    }

    /// Capture `specs` on `native`, index by spec `id`, and optionally dump PNG + JSON artifacts.
    #[must_use]
    pub fn capture_map_with_json(
        native: &NativeHarness,
        specs: Vec<FrameSpec>,
        out_dir: Option<PathBuf>,
        label: &str,
    ) -> BTreeMap<String, FrameCapture> {
        let captured = native
            .capture_batch(&specs)
            .unwrap_or_else(|err| panic!("capture {label}: {err}"));
        let map: BTreeMap<String, FrameCapture> =
            specs.into_iter().map(|s| s.id).zip(captured).collect();
        if let Some(out) = out_dir {
            fs::create_dir_all(&out).expect("mkdir capture output dir");
            for (id, frame) in &map {
                let path = out.join(id).with_extension("png");
                let [w, h] = frame.meta.viewport;
                save_png(&path, w, h, &frame.rgba8).expect("save png");
                save_json(&path.with_extension("json"), frame).expect("save json");
            }
        }
        map
    }

    /// Capture `specs` on `native`, index by spec `id`, and optionally dump `<id>_native.png`.
    #[must_use]
    pub fn capture_native_png_map(
        native: &NativeHarness,
        specs: Vec<FrameSpec>,
        out_dir: Option<PathBuf>,
        label: &str,
    ) -> BTreeMap<String, FrameCapture> {
        let captured = native
            .capture_batch(&specs)
            .unwrap_or_else(|err| panic!("capture {label}: {err}"));
        if let Some(dir) = out_dir {
            fs::create_dir_all(&dir).expect("create capture output dir");
            for (spec, frame) in specs.iter().zip(&captured) {
                let path = dir.join(format!("{}_native.png", spec.id));
                let [w, h] = frame.meta.viewport;
                save_png(&path, w, h, &frame.rgba8).expect("save native png");
            }
        }
        specs
            .into_iter()
            .zip(captured)
            .map(|(spec, frame)| (spec.id, frame))
            .collect()
    }

    /// Filter captured effects whose root path contains `needle`.
    #[must_use]
    pub fn effects_matching<'a>(frame: &'a FrameCapture, needle: &str) -> Vec<&'a EffectSnapshot> {
        frame
            .effects
            .iter()
            .filter(|e| e.root.contains(needle))
            .collect()
    }

    /// Total particle draw count across all subsystems of `effect`.
    #[must_use]
    pub fn total_draws(effect: &EffectSnapshot) -> u32 {
        effect.draws.iter().map(|d| d.count).sum()
    }
}

#[cfg(feature = "capture")]
pub use capture_helpers::{
    capture_map_with_json, capture_native_png_map, effects_matching, on_stage, playback_spec,
    total_draws, vec2_stage,
};
