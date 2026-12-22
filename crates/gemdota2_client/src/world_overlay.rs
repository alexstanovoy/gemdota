//! Native Dota 7029 world-space overhead healthbars (`CDotaHealthBarsLayerRenderer`
//! 1080p geometry & palette + stock creep SVGs + `healthbar_sheet.vtex` ticks),
//! RTS marquee selection box (`selection_box.vcss_c`), and unit ring/anchor queries.
//!
//! Mounted on its OWN dedicated Panorama underlay surface (`WorldOverlayStage`) composited
//! underneath `MatchHud` so `MatchHud` stays strictly incremental every frame.
use crate::{ClientError, hud};
use dotaoss_proto::{EntityId, Fixed, HeroId, SlotId, StatusFlags, Team, UnitKind, UnitView, Vec2};
use gemdota2_assets::{
    Link, Texture, UnitCombatMeta,
    dota_7029_constants::{HEALTH_MAJOR_VERTICAL_MARKER, HEALTH_PER_VERTICAL_MARKER},
};
use gemdota2_draw::{OverlayFrame, ResidencyKey};
use gemdota2_engine::api::{Camera, Instant, PaintRegion, TerrainGrid, UnitSample, WorldFrame};
use gemdota2_ui::{
    HealthTickSheet, HealthTicks, Image as UiImage, Locale, Ratio, UiText, UiTime, Viewport,
    hud::{MAX_WORLD_PLATES, PlateKind, TowerBarSprites, WorldBars, WorldOverlayView, WorldPlate},
};
use std::collections::BTreeMap;

/// Resident stock art bound into `WorldOverlayStage` (hero mini-icons, HP ticks, tower sheet).
#[derive(Default)]
pub struct WorldOverlayArt {
    pub hero_icons: BTreeMap<HeroId, UiImage>,
    pub tick_sheet: Option<HealthTickSheet>,
    pub tower_sprites: Option<TowerBarSprites>,
}

/// Dedicated Panorama underlay stage for world-space overhead healthbars & RTS marquee.
#[derive(Default)]
pub struct WorldOverlayStage {
    surface: Option<(WorldBars, hud::UiSurface)>,
    art: WorldOverlayArt,
}

/// Frame inputs for updating the world-space Panorama underlay.
pub struct WorldOverlayContext<'a> {
    pub frame: &'a WorldFrame<'a>,
    pub camera: &'a Camera,
    pub terrain: &'a TerrainGrid,
    pub viewport: [u32; 2],
    pub viewer_team: Option<Team>,
    pub seat: Option<SlotId>,
    pub hovered_unit: Option<EntityId>,
    pub active_unit: Option<EntityId>,
    pub marquee: Option<[[u32; 2]; 2]>,
    pub combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
}

impl WorldOverlayStage {
    pub fn mount(
        &mut self,
        bars: WorldBars,
        art: WorldOverlayArt,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let mut surface = hud::UiSurface::new(bars.ui(), Vec::new(), regions)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.art = art;
        self.surface = Some((bars, surface));
        Ok(())
    }

    pub fn clear(&mut self) {
        self.surface = None;
        self.art = WorldOverlayArt::default();
    }

    #[must_use]
    pub fn tower_sprites(&self) -> Option<&TowerBarSprites> {
        self.art.tower_sprites.as_ref()
    }

    #[must_use]
    pub fn is_mounted(&self) -> bool {
        self.surface.is_some()
    }

    #[must_use]
    pub fn glyph_atlas_side(&self) -> Option<u32> {
        self.surface.as_ref().map(|(_, s)| s.glyph_atlas_side())
    }

    #[must_use]
    pub fn bars(&self) -> Option<&WorldBars> {
        self.surface.as_ref().map(|(b, _)| b)
    }

    pub fn resize(&mut self, viewport: [u32; 2]) {
        if let Some((bars, _)) = &mut self.surface
            && let Some(vp) = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)
        {
            bars.resize(vp);
        }
    }

    pub fn reset_incremental(&mut self) -> Result<(), ClientError> {
        if let Some((bars, surface)) = &mut self.surface {
            surface.invalidate(bars.ui())?;
        }
        Ok(())
    }

    #[must_use]
    pub fn has_missing_glyphs(&self) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|(bars, _)| bars.ui().has_missing_glyphs())
    }

    pub fn set_fonts(
        &mut self,
        fonts: std::sync::Arc<gemdota2_ui::Fonts>,
    ) -> Result<(), ClientError> {
        if let Some((bars, surface)) = &mut self.surface {
            surface.apply_fonts(bars.ui_mut(), fonts)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn publication(&self) -> Option<&gemdota2_draw::overlay::Publication> {
        self.surface.as_ref().map(|(_, s)| &s.publication)
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.surface.as_ref().map_or(0, |(_, s)| s.clamped_frames)
    }

    /// Bind interpolated world-space unit plates and marquee into the native Panorama underlay,
    /// returning its canonical `OverlayFrame` for `DrawFrame::world_overlay`.
    pub fn refresh(
        &mut self,
        ctx: &WorldOverlayContext<'_>,
        page_keys: &[ResidencyKey],
        at: Instant,
    ) -> Result<OverlayFrame, ClientError> {
        let Some((bars, surface)) = &mut self.surface else {
            return Ok(OverlayFrame::default());
        };
        let ui_time = UiTime::from_micros(at.nanos() / 1000);
        bars.present(ui_time)?;

        let plates = build_world_plates(
            ctx,
            bars.ui().locale(),
            &self.art.hero_icons,
            self.art.tick_sheet,
        );
        let marquee_q6 = ctx.marquee.and_then(|[p0, p1]| {
            let x0 = (p0[0].min(p1[0]) as i32).saturating_mul(64);
            let y0 = (p0[1].min(p1[1]) as i32).saturating_mul(64);
            let x1 = (p0[0].max(p1[0]) as i32).saturating_mul(64);
            let y1 = (p0[1].max(p1[1]) as i32).saturating_mul(64);
            (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
        });
        let view = WorldOverlayView {
            plates: &plates,
            marquee_q6,
            tower_sprites: self.art.tower_sprites.as_ref(),
        };
        bars.bind(&view)?;
        let _ = surface.refresh_with_offscreen(bars.ui(), hud::OffscreenAvailability::default())?;
        if page_keys.is_empty() {
            let fallback_keys = [ResidencyKey::from_bytes(b"world_overlay.glyph_atlas")];
            Ok(surface.overlay_frame(&fallback_keys))
        } else {
            Ok(surface.overlay_frame(page_keys))
        }
    }
}

/// Interpolated Q16.16 ground XY for `unit` at the current presentation fraction.
#[must_use]
pub fn interpolated_unit_xy(unit: &UnitSample<'_>) -> Vec2 {
    let t = unit.transform();
    Vec2 {
        x: Fixed { raw: t.xy[0] },
        y: Fixed { raw: t.xy[1] },
    }
}

/// Resolved world-space Z height above ground for a unit's overhead bar from cooked Dota KV
/// (`HealthBarOffset`) or cooked `.vmdl_c` hitbox height (zero hardcoded fallback constants).
#[must_use]
pub fn health_bar_z_offset(unit: &UnitView, combat_meta: &BTreeMap<String, UnitCombatMeta>) -> i32 {
    if let Some(meta) = unit
        .template
        .and_then(|t| t.key())
        .and_then(|k| combat_meta.get(k))
    {
        if let Some(offset) = meta.health_bar_offset.filter(|&v| v > 0) {
            return i32::from(offset);
        }
        if let Some(h) = meta.bounds_height.filter(|&v| v > 0) {
            return i32::from(h);
        }
    }
    0
}

/// Resolved world-space selection ring radius from cooked Dota KV `RingRadius`, falling back
/// to the authoritative unit hull radius (`bound.max(collision)`).
#[must_use]
pub fn unit_ring_radius(unit: &UnitView, combat_meta: &BTreeMap<String, UnitCombatMeta>) -> f32 {
    if let Some(rr) = unit
        .template
        .and_then(|t| t.key())
        .and_then(|k| combat_meta.get(k))
        .and_then(|m| m.ring_radius)
        .filter(|&v| v > 0)
    {
        return f32::from(rr);
    }
    let hull = unit.bound.raw.max(unit.collision.raw) as f32 / 65536.0;
    hull.max(1.0)
}

/// Collect all visible alive controllable units whose interpolated screen projection lies
/// inside the marquee box.
#[must_use]
pub fn collect_marquee_units(
    frame: &WorldFrame<'_>,
    camera: &Camera,
    terrain: &TerrainGrid,
    combat_meta: &BTreeMap<String, UnitCombatMeta>,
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
        let xy = interpolated_unit_xy(&unit);
        let z = terrain.height_at(xy);
        let torso_z = obs
            .template
            .and_then(|t| t.key())
            .and_then(|k| combat_meta.get(k))
            .and_then(|m| m.hitloc_z.or_else(|| m.bounds_height.map(|h| h / 2)))
            .map_or(0_i32, |h| i32::from(h) << 16);
        let mut inside = false;
        for z_off in [0_i32, torso_z] {
            let pt = [
                i64::from(xy.x.raw),
                i64::from(xy.y.raw),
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

fn ratio_from_fraction(cur: i32, max: i32) -> Ratio {
    if max <= 0 {
        return Ratio::ZERO;
    }
    let clamped = i64::from(cur.clamp(0, max));
    let raw = ((clamped << 16) + i64::from(max) / 2) / i64::from(max);
    Ratio::ONE.min(Ratio::ZERO.max(Ratio::from_raw(raw.clamp(0, 65536) as i32)))
}

fn is_friendly_team(unit: &UnitView, viewer_team: Option<Team>) -> bool {
    if unit.team == Team::Neutral || unit.kind == UnitKind::Roshan {
        return false;
    }
    match viewer_team {
        Some(vt) => unit.team == vt,
        None => unit.team == Team::Radiant,
    }
}

/// `own_hero` is the player's assigned hero. Other heroes under the player's control, such as
/// illusions and Hero Demo spawns, keep the bar of their team, as in Dota 7029.
fn classify_plate_kind(
    unit: &UnitView,
    own_hero: Option<EntityId>,
    viewer_team: Option<Team>,
) -> PlateKind {
    let friendly = is_friendly_team(unit, viewer_team);
    match unit.kind {
        UnitKind::Hero => {
            if own_hero == Some(unit.id) {
                PlateKind::OwnHero
            } else if friendly {
                PlateKind::AllyHero
            } else {
                PlateKind::EnemyHero
            }
        }
        UnitKind::Roshan => PlateKind::Roshan,
        UnitKind::Courier => {
            if friendly {
                PlateKind::CourierAlly
            } else {
                PlateKind::CourierEnemy
            }
        }
        kind if dotaoss_core::kind_def(kind).structure => {
            if friendly {
                PlateKind::TowerAlly
            } else {
                PlateKind::TowerEnemy
            }
        }
        _ => {
            if unit.team == Team::Neutral {
                PlateKind::CreepNeutral
            } else if friendly {
                PlateKind::CreepAlly
            } else {
                PlateKind::CreepEnemy
            }
        }
    }
}

/// Priority-ordered `(StatusFlags bit, Dota 7029 resource/localization/dota_english.txt token)` table.
const STATUS_TOKENS: &[(u32, &str)] = &[
    (StatusFlags::HEXED, "DOTA_HealthBar_Status_Hexed"),
    (StatusFlags::STUNNED, "DOTA_HealthBar_Status_Stunned"),
    (StatusFlags::TAUNTED, "DOTA_HealthBar_Status_Taunted"),
    (StatusFlags::FEARED, "DOTA_HealthBar_Status_Fear"),
    (StatusFlags::ROOTED, "DOTA_HealthBar_Status_Rooted"),
    (StatusFlags::SILENCED, "DOTA_HealthBar_Status_Silenced"),
    (StatusFlags::DISARMED, "DOTA_HealthBar_Status_Disarmed"),
    (StatusFlags::MUTED, "DOTA_HealthBar_Status_Muted"),
    (StatusFlags::BROKEN, "DOTA_HealthBar_Status_Break"),
    (StatusFlags::LEASHED, "DOTA_HealthBar_Status_Tethered"),
    (StatusFlags::ETHEREAL, "DOTA_HealthBar_Status_Ethereal"),
];

fn status_for_unit(obs: &UnitView, locale: &Locale) -> Option<(UiText, Ratio)> {
    if let Some(ch) = obs.channel {
        let def = dotaoss_core::ability_def(ch.ability);
        let token_name = if def.is_some_and(|d| d.teleport) {
            "DOTA_HealthBar_Status_Teleporting"
        } else {
            "DOTA_HealthBar_Status_Channeling"
        };
        let key = locale.token(token_name).ok()?;
        let total = def.map_or(0, |d| d.duration);
        let progress = if total > 0 {
            ratio_from_fraction(
                total.saturating_sub(ch.elapsed.count()) as i32,
                total as i32,
            )
        } else {
            Ratio::ONE
        };
        return Some((UiText::Token(key), progress));
    }

    let mut active_controls = obs.statuses.bits;
    for eff in &obs.effects {
        active_controls |= eff.effective_controls;
    }
    for &(bit, token_name) in STATUS_TOKENS {
        if (active_controls & bit) == 0 {
            continue;
        }
        let key = locale.token(token_name).ok()?;
        let mut best: Option<(u32, u32)> = None;
        for eff in &obs.effects {
            if (eff.effective_controls & bit) == 0 {
                continue;
            }
            if let (Some(left), Some(total)) = (eff.ticks_left, eff.ticks_total)
                && !total.is_zero()
                && best.is_none_or(|(b_left, _)| left.count() > b_left)
            {
                best = Some((left.count(), total.count()));
            }
        }
        let progress = match best {
            Some((left, total)) => ratio_from_fraction(left as i32, total as i32),
            None => Ratio::ONE,
        };
        return Some((UiText::Token(key), progress));
    }
    None
}

/// Project all visible alive units into back-to-front sorted native Dota 7029 `WorldPlate` entries.
#[must_use]
pub fn build_world_plates(
    ctx: &WorldOverlayContext<'_>,
    locale: &Locale,
    hero_icons: &BTreeMap<HeroId, UiImage>,
    tick_sheet: Option<HealthTickSheet>,
) -> Vec<WorldPlate> {
    let WorldOverlayContext {
        frame,
        camera,
        terrain,
        viewport,
        viewer_team,
        seat,
        hovered_unit,
        combat_meta,
        ..
    } = *ctx;
    let margin = (viewport[1].max(1) as i32 / 6).saturating_mul(64);
    let max_x = (viewport[0] as i32)
        .saturating_mul(64)
        .saturating_add(margin);
    let max_y = (viewport[1] as i32)
        .saturating_mul(64)
        .saturating_add(margin);

    let mut projected: Vec<(i64, [i32; 2], &UnitView)> = Vec::new();
    for unit in frame.units() {
        let obs = unit.observation();
        if obs.hp <= 0
            || obs.max_hp <= 0
            || matches!(obs.kind, UnitKind::Fountain)
            || (obs.statuses.bits & (StatusFlags::HIDDEN_BODY | StatusFlags::OUT_OF_GAME)) != 0
        {
            continue;
        }
        let xy = interpolated_unit_xy(&unit);
        let ground_z = terrain.height_at(xy);
        let z_off = health_bar_z_offset(obs, combat_meta);
        let anchor = [
            i64::from(xy.x.raw),
            i64::from(xy.y.raw),
            i64::from(ground_z.raw).saturating_add(i64::from(z_off) << 16),
        ];
        if let Some((screen, depth)) = camera.project_screen_q6(anchor)
            && screen[0] >= -margin
            && screen[0] <= max_x
            && screen[1] >= -margin
            && screen[1] <= max_y
        {
            projected.push((depth, screen, obs));
        }
    }
    projected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.id.cmp(&b.2.id)));
    if projected.len() > MAX_WORLD_PLATES {
        let start = projected.len() - MAX_WORLD_PLATES;
        projected.drain(..start);
    }

    let own_hero = seat.and_then(|slot| frame.own_hero_entity(slot));
    projected
        .into_iter()
        .map(|(_, anchor_q6, obs)| {
            let kind = classify_plate_kind(obs, own_hero, viewer_team);
            let is_hero = kind.is_hero();
            let show_ticks = is_hero || kind == PlateKind::Roshan;
            let ticks = (show_ticks && obs.max_hp as u32 > HEALTH_PER_VERTICAL_MARKER).then_some(
                HealthTicks {
                    max_hp: obs.max_hp as u32,
                    minor_step: HEALTH_PER_VERTICAL_MARKER,
                    major_step: HEALTH_MAJOR_VERTICAL_MARKER,
                    pip_sheet: tick_sheet,
                },
            );
            let mana_ratio =
                (is_hero && obs.max_mana > 0).then(|| ratio_from_fraction(obs.mana, obs.max_mana));
            let status = status_for_unit(obs, locale);
            let show_name = matches!(kind, PlateKind::AllyHero | PlateKind::EnemyHero);
            let name = show_name
                .then(|| {
                    obs.hero
                        .and_then(dotaoss_core::hero_def)
                        .and_then(|d| locale.token(d.key).ok())
                        .map(UiText::Token)
                })
                .flatten();
            let hero_icon = is_hero
                .then(|| obs.hero.and_then(|id| hero_icons.get(&id).cloned()))
                .flatten();
            let level = is_hero.then(|| u16::from(obs.level.max(1)));
            WorldPlate {
                anchor_q6,
                kind,
                highlighted: hovered_unit == Some(obs.id),
                hero_icon,
                level,
                show_name,
                name,
                hp_ratio: ratio_from_fraction(obs.hp, obs.max_hp),
                mana_ratio,
                status,
                ticks,
            }
        })
        .collect()
}
