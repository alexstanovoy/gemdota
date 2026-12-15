//! Ground-conforming 3D selection/hover rings, Dota 7029 world-space overhead HP/MP bars,
//! and RTS marquee box projection. Zero per-hero/unit hardcoding; all offsets come from cooked
//! Dota 7029 `HealthBarOffset` KV metadata and authoritative `UnitView` bounds/stats.
use dotaoss_proto::{
    BarrierKind, EntityId, Fixed, SlotId, StatusFlags, Team, UnitKind, UnitView, Vec2,
};
use gemdota2_draw::{GroundRingVertex, MAX_GROUND_RING_VERTICES};
use gemdota2_engine::api::{Camera, TerrainGrid, WorldFrame};
use gemdota2_ui::{
    DocumentId, Ui,
    draw::{DrawList, OverlayBuilder},
};
use std::collections::BTreeMap;

const RING_SEGMENTS: usize = 32;
const RING_Z_BIAS: f32 = 4.0;
const WORLD_OVERLAY_DOC_ID: u32 = 9001;

/// World-space selection/hover ring colors in linear HDR RGB + alpha.
fn ring_color(
    frame: &WorldFrame<'_>,
    unit: &UnitView,
    seat: Option<SlotId>,
    viewer_team: Option<Team>,
    active: bool,
    hover_only: bool,
) -> [f32; 4] {
    let controllable = seat.is_some_and(|s| frame.unit_controllable_by(unit, s));
    let alpha = if hover_only {
        0.52
    } else if active {
        0.92
    } else {
        0.72
    };
    if controllable {
        if active {
            [0.10, 0.96, 0.22, alpha]
        } else {
            [0.08, 0.76, 0.18, alpha]
        }
    } else if unit.team == Team::Neutral {
        [0.95, 0.78, 0.14, alpha]
    } else {
        let friendly = match viewer_team {
            Some(vt) => unit.team == vt,
            None => unit.team == Team::Radiant,
        };
        if friendly {
            [0.10, 0.76, 0.96, alpha]
        } else {
            [0.96, 0.14, 0.10, alpha]
        }
    }
}

fn push_ground_ring(
    out: &mut Vec<GroundRingVertex>,
    terrain: &TerrainGrid,
    center: Vec2,
    inner_r: f32,
    outer_r: f32,
    color: [f32; 4],
) {
    if out.len() + RING_SEGMENTS * 6 > MAX_GROUND_RING_VERTICES {
        return;
    }
    let cx = center.x.raw as f32 / 65536.0;
    let cy = center.y.raw as f32 / 65536.0;
    let sample = |r: f32, angle: f32| -> [f32; 3] {
        let wx = cx + r * libm::cosf(angle);
        let wy = cy + r * libm::sinf(angle);
        let pos = Vec2 {
            x: Fixed {
                raw: libm::roundf(wx * 65536.0) as i32,
            },
            y: Fixed {
                raw: libm::roundf(wy * 65536.0) as i32,
            },
        };
        let wz = terrain.height_at(pos).raw as f32 / 65536.0 + RING_Z_BIAS;
        [wx, wy, wz]
    };
    let tau = core::f32::consts::TAU;
    for seg in 0..RING_SEGMENTS {
        let a0 = tau * (seg as f32 / RING_SEGMENTS as f32);
        let a1 = tau * (((seg + 1) % RING_SEGMENTS) as f32 / RING_SEGMENTS as f32);
        let i0 = GroundRingVertex {
            pos: sample(inner_r, a0),
            color,
        };
        let o0 = GroundRingVertex {
            pos: sample(outer_r, a0),
            color,
        };
        let i1 = GroundRingVertex {
            pos: sample(inner_r, a1),
            color,
        };
        let o1 = GroundRingVertex {
            pos: sample(outer_r, a1),
            color,
        };
        out.extend_from_slice(&[i0, o0, o1, i0, o1, i1]);
    }
}

/// Build depth-tested 3D ground-conforming rings for all selected units and the hovered unit.
#[must_use]
pub fn build_ground_rings(
    frame: &WorldFrame<'_>,
    terrain: &TerrainGrid,
    seat: Option<SlotId>,
    viewer_team: Option<Team>,
    selected_units: &[EntityId],
    active_unit: Option<EntityId>,
    hovered_unit: Option<EntityId>,
) -> Vec<GroundRingVertex> {
    let mut out = Vec::new();
    for &id in selected_units {
        let Some(sample) = frame.unit(id) else {
            continue;
        };
        let obs = sample.observation();
        if obs.hp <= 0 {
            continue;
        }
        let active = active_unit == Some(id);
        let base_r = (obs.bound.raw.max(obs.collision.raw) as f32 / 65536.0).max(28.0);
        let outer_r = base_r + if active { 22.0 } else { 18.0 };
        let thickness = if active { 9.5 } else { 6.5 };
        let inner_r = (outer_r - thickness).max(8.0);
        let color = ring_color(frame, obs, seat, viewer_team, active, false);
        push_ground_ring(&mut out, terrain, obs.pos, inner_r, outer_r, color);
        if active {
            // Subtle inner accent ring to emphasize the active sub-selected unit in a group.
            let inner_band_out = (inner_r - 3.0).max(6.0);
            let inner_band_in = (inner_band_out - 3.0).max(3.0);
            let accent = [color[0], color[1], color[2], color[3] * 0.45];
            push_ground_ring(
                &mut out,
                terrain,
                obs.pos,
                inner_band_in,
                inner_band_out,
                accent,
            );
        }
    }
    if let Some(hid) = hovered_unit
        && !selected_units.contains(&hid)
        && let Some(sample) = frame.unit(hid)
    {
        let obs = sample.observation();
        if obs.hp > 0 {
            let base_r = (obs.bound.raw.max(obs.collision.raw) as f32 / 65536.0).max(28.0);
            let outer_r = base_r + 24.0;
            let inner_r = (outer_r - 5.5).max(8.0);
            let color = ring_color(frame, obs, seat, viewer_team, false, true);
            push_ground_ring(&mut out, terrain, obs.pos, inner_r, outer_r, color);
        }
    }
    out
}

/// Collect all visible alive controllable units whose screen projection lies inside the marquee box.
#[must_use]
pub fn collect_marquee_units(
    frame: &WorldFrame<'_>,
    camera: &Camera,
    terrain: &TerrainGrid,
    seat: SlotId,
    start: [u32; 2],
    end: [u32; 2],
) -> Vec<EntityId> {
    let min_x = i64::from(start[0].min(end[0])) * 64;
    let max_x = i64::from(start[0].max(end[0])) * 64;
    let min_y = i64::from(start[1].min(end[1])) * 64;
    let max_y = i64::from(start[1].max(end[1])) * 64;
    let mut selected = Vec::new();
    for unit in frame.units() {
        let obs = unit.observation();
        if !frame.unit_controllable_by(obs, seat) {
            continue;
        }
        let z = terrain.height_at(obs.pos);
        // Project torso center (~56 units above ground) as well as ground origin for reliable drag hits.
        let mut inside = false;
        for z_off in [0_i32, 56 << 16] {
            let pt = [
                i64::from(obs.pos.x.raw),
                i64::from(obs.pos.y.raw),
                i64::from(z.raw).saturating_add(i64::from(z_off)),
            ];
            if let Some(([sx, sy], _)) = camera.project_screen_q6(pt) {
                let x = i64::from(sx);
                let y = i64::from(sy);
                if x >= min_x && x <= max_x && y >= min_y && y <= max_y {
                    inside = true;
                    break;
                }
            }
        }
        if inside {
            selected.push(obs.id);
        }
    }
    selected
}

/// Resolved world-space Z height above ground for a unit's overhead bar from cooked Dota KV.
#[must_use]
pub fn health_bar_z_offset(unit: &UnitView, health_bar_offsets: &BTreeMap<String, i16>) -> i32 {
    if let Some(offset) = unit
        .template
        .and_then(|t| t.key())
        .and_then(|k| health_bar_offsets.get(k).copied())
        && offset > 0
    {
        return i32::from(offset);
    }
    if unit.kind == UnitKind::Roshan {
        360
    } else if dotaoss_core::kind_def(unit.kind).structure {
        320
    } else if unit.kind == UnitKind::Hero {
        200
    } else {
        160
    }
}

fn bar_hp_color(
    frame: &WorldFrame<'_>,
    unit: &UnitView,
    seat: Option<SlotId>,
    viewer_team: Option<Team>,
) -> [u8; 4] {
    if unit.kind == UnitKind::Roshan {
        return [222, 104, 42, 255];
    }
    if unit.team == Team::Neutral {
        return [216, 168, 56, 255];
    }
    let controllable = seat.is_some_and(|s| frame.unit_controllable_by(unit, s));
    if controllable && unit.kind == UnitKind::Hero {
        return [98, 214, 54, 255];
    }
    let friendly = match viewer_team {
        Some(vt) => unit.team == vt,
        None => unit.team == Team::Radiant,
    };
    if friendly {
        if unit.kind == UnitKind::Hero {
            [74, 206, 118, 255]
        } else {
            [118, 198, 72, 255]
        }
    } else if unit.kind == UnitKind::Hero {
        [226, 62, 46, 255]
    } else {
        [214, 58, 46, 255]
    }
}

/// Context passed to `build_world_overlay` to keep parameters clean and structured.
pub struct WorldOverlayContext<'a> {
    pub frame: &'a WorldFrame<'a>,
    pub camera: &'a Camera,
    pub terrain: &'a TerrainGrid,
    pub viewport: [u32; 2],
    pub viewer_team: Option<Team>,
    pub seat: Option<SlotId>,
    pub marquee: Option<[[u32; 2]; 2]>,
    pub health_bar_offsets: &'a BTreeMap<String, i16>,
    pub hud_ui: &'a Ui,
}

/// Build the world-space overlay `DrawList` (Dota 7029 overhead HP/MP bars + level badges +
/// translucent green RTS marquee box) designed to composite UNDERNEATH Panorama HUD.
#[must_use]
pub fn build_world_overlay(ctx: &WorldOverlayContext<'_>) -> Option<DrawList> {
    let WorldOverlayContext {
        frame,
        camera,
        terrain,
        viewport,
        viewer_team,
        seat,
        marquee,
        health_bar_offsets,
        hud_ui,
    } = *ctx;
    let doc_id = DocumentId::new(WORLD_OVERLAY_DOC_ID)?;
    let mut builder = OverlayBuilder::new(doc_id, hud_ui.viewport(), hud_ui.font_set().clone());
    let scale = (viewport[1] as f32 / 1080.0).clamp(0.65, 1.5);
    let q6 = |px: f32| -> i32 { libm::roundf(px * 64.0) as i32 };

    // Collect projected alive units with positive HP and sort back-to-front by camera depth.
    let mut bars: Vec<(i64, [i32; 2], &UnitView)> = Vec::new();
    for unit in frame.units() {
        let obs = unit.observation();
        if obs.hp <= 0
            || obs.max_hp <= 0
            || matches!(obs.kind, UnitKind::Fountain)
            || (obs.statuses.bits & (StatusFlags::HIDDEN_BODY | StatusFlags::OUT_OF_GAME)) != 0
        {
            continue;
        }
        let ground_z = terrain.height_at(obs.pos);
        let z_off = health_bar_z_offset(obs, health_bar_offsets);
        let anchor = [
            i64::from(obs.pos.x.raw),
            i64::from(obs.pos.y.raw),
            i64::from(ground_z.raw).saturating_add(i64::from(z_off) << 16),
        ];
        if let Some((screen, depth)) = camera.project_screen_q6(anchor) {
            // Cull comfortably outside viewport.
            let margin = q6(160.0 * scale);
            let max_x = (viewport[0] as i32).saturating_mul(64) + margin;
            let max_y = (viewport[1] as i32).saturating_mul(64) + margin;
            if screen[0] >= -margin
                && screen[0] <= max_x
                && screen[1] >= -margin
                && screen[1] <= max_y
            {
                bars.push((depth, screen, obs));
            }
        }
    }
    bars.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.id.cmp(&b.2.id)));

    let border_q6 = q6((1.5 * scale).max(1.0));
    for (_, [cx, cy], obs) in bars {
        let is_hero = obs.kind == UnitKind::Hero;
        let is_roshan = obs.kind == UnitKind::Roshan;
        let is_structure = dotaoss_core::kind_def(obs.kind).structure;

        let (w_px, hp_h_px, mp_h_px, show_ticks) = if is_hero {
            (104.0 * scale, 10.0 * scale, 4.0 * scale, true)
        } else if is_roshan {
            (142.0 * scale, 12.0 * scale, 0.0, true)
        } else if is_structure {
            (96.0 * scale, 8.0 * scale, 0.0, true)
        } else {
            (
                62.0 * scale,
                5.5 * scale,
                if obs.max_mana > 0 { 3.0 * scale } else { 0.0 },
                false,
            )
        };

        let w = q6(w_px);
        let hp_h = q6(hp_h_px).max(192);
        let mp_h = if obs.max_mana > 0 && mp_h_px > 0.0 {
            q6(mp_h_px).max(128)
        } else {
            0
        };
        let gap = if mp_h > 0 { q6(1.0) } else { 0 };
        let total_h = hp_h + gap + mp_h;
        let x0 = cx - w / 2;
        let y0 = cy - total_h;
        let x1 = x0 + w;

        // 1. Outer crisp dark frame around HP (+ MP) bar.
        builder.push_rect(
            [
                x0 - border_q6,
                y0 - border_q6,
                x1 + border_q6,
                y0 + total_h + border_q6,
            ],
            [10, 12, 16, 240],
            0,
            [0; 4],
        );
        // 2. HP track + current fill.
        builder.push_rect([x0, y0, x1, y0 + hp_h], [22, 26, 32, 235], 0, [0; 4]);
        let hp_w = ((i64::from(w) * i64::from(obs.hp.clamp(0, obs.max_hp)))
            / i64::from(obs.max_hp.max(1))) as i32;
        let hp_color = bar_hp_color(frame, obs, seat, viewer_team);
        if hp_w > 0 {
            builder.push_rect([x0, y0, x0 + hp_w, y0 + hp_h], hp_color, 0, [0; 4]);
            // Subtle top highlight stripe for crisp Dota 7029 bevel legibility.
            let hi_h = (hp_h / 4).max(64);
            builder.push_rect(
                [x0, y0, x0 + hp_w, y0 + hi_h],
                [255, 255, 255, 42],
                0,
                [0; 4],
            );
        }

        // 3. Damage barrier overlay (Physical = amber-red, Magical = violet-blue, All = white-cyan).
        if !obs.barriers.is_empty() {
            let mut total_rem = 0u64;
            let mut dom_kind = BarrierKind::All;
            let mut dom_rem = 0u32;
            for b in &obs.barriers {
                total_rem = total_rem.saturating_add(u64::from(b.remaining));
                if b.remaining >= dom_rem {
                    dom_rem = b.remaining;
                    dom_kind = b.kind;
                }
            }
            if total_rem > 0 {
                let b_w = ((i64::from(w) * (total_rem.min(obs.max_hp as u64) as i64))
                    / i64::from(obs.max_hp.max(1))) as i32;
                let b_col = match dom_kind {
                    BarrierKind::Physical => [245, 138, 66, 220],
                    BarrierKind::Magical => [124, 152, 255, 220],
                    BarrierKind::All => [232, 248, 255, 225],
                };
                let bar_h = (hp_h / 3).max(64);
                builder.push_rect([x0, y0, x0 + b_w.min(w), y0 + bar_h], b_col, 0, [0; 4]);
            }
        }

        // 4. Dota 250 HP minor & 1000 HP major tick dividers.
        if show_ticks && obs.max_hp > 250 {
            let step = if is_roshan || obs.max_hp > 8000 {
                1000
            } else {
                250
            };
            let mut mark = step;
            let mut drawn = 0usize;
            while mark < obs.max_hp && drawn < 40 {
                let major = mark % 1000 == 0;
                let tx = x0 + ((i64::from(w) * i64::from(mark)) / i64::from(obs.max_hp)) as i32;
                let tw = if major { q6(1.6) } else { q6(1.0) };
                let th = if major { hp_h } else { (hp_h * 3) / 5 };
                builder.push_rect([tx, y0, tx + tw, y0 + th], [8, 10, 14, 215], 0, [0; 4]);
                mark += step;
                drawn += 1;
            }
        }

        // 5. Mana bar below HP when unit has mana.
        if mp_h > 0 {
            let my0 = y0 + hp_h + gap;
            builder.push_rect([x0, my0, x1, my0 + mp_h], [14, 22, 38, 235], 0, [0; 4]);
            let mp_w = ((i64::from(w) * i64::from(obs.mana.clamp(0, obs.max_mana)))
                / i64::from(obs.max_mana.max(1))) as i32;
            if mp_w > 0 {
                builder.push_rect(
                    [x0, my0, x0 + mp_w, my0 + mp_h],
                    [56, 138, 250, 255],
                    0,
                    [0; 4],
                );
            }
        }

        // 6. Status / Channel bar above HP bar when stunned/silenced/hexed/rooted or channeling.
        let cc_mask =
            StatusFlags::STUNNED | StatusFlags::SILENCED | StatusFlags::HEXED | StatusFlags::ROOTED;
        if obs.channel.is_some() || (obs.statuses.bits & cc_mask) != 0 {
            let sh = q6(3.5 * scale).max(128);
            let sy1 = y0 - border_q6 - q6(2.0 * scale);
            let sy0 = sy1 - sh;
            builder.push_rect(
                [x0 - border_q6, sy0 - 64, x1 + border_q6, sy1 + 64],
                [10, 12, 16, 220],
                0,
                [0; 4],
            );
            let status_col = if obs.channel.is_some() {
                [248, 218, 110, 255]
            } else {
                [245, 248, 255, 255]
            };
            builder.push_rect([x0, sy0, x1, sy1], status_col, 0, [0; 4]);
        }

        // 7. Hero level badge to the left of the HP/MP bar.
        if is_hero && obs.level > 0 {
            let badge_s = (total_h + border_q6 * 2).max(q6(18.0 * scale));
            let bx1 = x0 - border_q6 - q6(2.0 * scale);
            let bx0 = bx1 - badge_s;
            let by1 = y0 + total_h + border_q6;
            let by0 = by1 - badge_s;
            // Badge border + dark interior.
            builder.push_rect([bx0, by0, bx1, by1], [18, 22, 28, 245], q6(2.0), [0; 4]);
            builder.push_rect(
                [bx0 + 64, by0 + 64, bx1 - 64, by1 - 64],
                [30, 36, 44, 245],
                0,
                [0; 4],
            );
            let lvl_text = obs.level.to_string();
            let em_q6 = q6((11.5 * scale).max(8.0));
            builder.push_centered_text(
                (bx0 + bx1) / 2,
                (by0 + by1) / 2,
                em_q6,
                &lvl_text,
                [242, 244, 248, 255],
            );
        }
    }

    // 8. Translucent green RTS marquee selection rectangle.
    if let Some([p0, p1]) = marquee {
        let mx0 = (p0[0].min(p1[0]) as i32).saturating_mul(64);
        let my0 = (p0[1].min(p1[1]) as i32).saturating_mul(64);
        let mx1 = (p0[0].max(p1[0]) as i32).saturating_mul(64);
        let my1 = (p0[1].max(p1[1]) as i32).saturating_mul(64);
        if mx1 > mx0 && my1 > my0 {
            let edge = q6(1.5).max(64);
            builder.push_rect([mx0, my0, mx1, my1], [62, 224, 96, 46], 0, [0; 4]);
            builder.push_rect([mx0, my0, mx1, my0 + edge], [92, 255, 124, 224], 0, [0; 4]);
            builder.push_rect([mx0, my1 - edge, mx1, my1], [92, 255, 124, 224], 0, [0; 4]);
            builder.push_rect([mx0, my0, mx0 + edge, my1], [92, 255, 124, 224], 0, [0; 4]);
            builder.push_rect([mx1 - edge, my0, mx1, my1], [92, 255, 124, 224], 0, [0; 4]);
        }
    }

    (!builder.is_empty()).then(|| builder.finish())
}
