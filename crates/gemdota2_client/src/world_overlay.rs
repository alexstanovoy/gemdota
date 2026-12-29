//! Native Dota 7029 world-space overhead healthbars (`CDotaHealthBarsLayerRenderer`
//! 1080p geometry & palette + stock creep SVGs + `healthbar_sheet.vtex` ticks),
//! the box of a drag that selects units, and unit ring/anchor queries.
//!
//! Mounted on its OWN dedicated Panorama underlay surface (`WorldOverlayStage`) composited
//! underneath `MatchHud` so `MatchHud` stays strictly incremental every frame.
use crate::{ClientError, hud};
use dotaoss_core::disclosure::shown_illusion;
use dotaoss_proto::{BarrierKind, EntityId, HeroId, SlotId, StatusFlags, Team, UnitKind, UnitView};
use gemdota2_assets::{
    Link, Texture, UnitCombatMeta,
    constants::{HEALTH_MAJOR_VERTICAL_MARKER, HEALTH_PER_VERTICAL_MARKER},
};
use gemdota2_draw::{OverlayFrame, ResidencyKey};
use gemdota2_engine::api::{Camera, Instant, PaintRegion, TerrainGrid, WorldFrame};
use gemdota2_ui::{
    HealthPips, HealthTickSheet, HealthTicks, Image as UiImage, Locale, Ratio, UiText, UiTime,
    Viewport,
    hud::{
        BarArt, Floater, MAX_WORLD_PLATES, PlateBarriers, PlateKind, WorldBars, WorldOverlayView,
        WorldPlate,
    },
};
use std::{collections::BTreeMap, slice};

/// Resident stock art bound into `WorldOverlayStage`.
#[derive(Default)]
pub struct WorldOverlayArt {
    pub hero_icons: BTreeMap<HeroId, UiImage>,
    /// The faces of units shown as heroes, by the name of the unit.
    pub unit_icons: BTreeMap<String, UiImage>,
    pub tick_sheet: Option<HealthTickSheet>,
    pub bars: BarArt,
    /// A hit that is left, and one that was taken.
    pub pips: Option<(UiImage, UiImage)>,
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
    pub fn bar_art(&self) -> &BarArt {
        &self.art.bars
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

    pub fn set_colorblind(&mut self, is_on: bool) -> Result<(), ClientError> {
        if let Some((bars, _)) = &mut self.surface {
            bars.set_colorblind(is_on)?;
        }
        Ok(())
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

    /// Put these numbers over the plates from the next refresh on.
    pub fn show_floaters(&mut self, floaters: &[Floater]) -> Result<(), ClientError> {
        if let Some((bars, _)) = &mut self.surface {
            bars.show_floaters(floaters)?;
        }
        Ok(())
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

        let plates = build_world_plates(ctx, bars.ui().locale(), &self.art);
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
            art: Some(&self.art.bars),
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

/// What a selection box takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Boxed {
    /// Units the player commands.
    Own(Vec<EntityId>),
    /// The one unit of others to look at, as there is none of the player's own.
    Other(EntityId),
    Nothing,
}

/// What the box from `start` to `end` takes: all units of the player in it or, without any, the one
/// nearest to where the box began, a hero before anything else.
#[must_use]
pub fn collect_marquee_units(
    frame: &WorldFrame<'_>,
    camera: &Camera,
    terrain: &TerrainGrid,
    combat_meta: &BTreeMap<String, UnitCombatMeta>,
    seat: impl Into<Option<SlotId>>,
    start: [u32; 2],
    end: [u32; 2],
) -> Boxed {
    let seat = seat.into();
    let from = start.map(|at| i64::from(at) * 64);
    let min_x = i64::from(start[0].min(end[0])) * 64;
    let max_x = i64::from(start[0].max(end[0])) * 64;
    let min_y = i64::from(start[1].min(end[1])) * 64;
    let max_y = i64::from(start[1].max(end[1])) * 64;
    let mut own = Vec::new();
    let mut other = None;
    for unit in frame.units() {
        let obs = unit.observation();
        let xy = unit.position();
        let z = unit.elevation(terrain);
        let torso_z = obs
            .template
            .and_then(|t| t.key())
            .and_then(|k| combat_meta.get(k))
            .and_then(|m| m.hitloc_z.or_else(|| m.bounds_height.map(|h| h / 2)))
            .map_or(0_i32, |h| i32::from(h) << 16);
        let mut inside = None;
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
                    inside = Some([x - from[0], y - from[1]]);
                    break;
                }
            }
        }
        let Some([across, down]) = inside else {
            continue;
        };
        if seat.is_some_and(|seat| frame.unit_controllable_by(obs, seat)) {
            own.push(obs.id);
        } else if has_living_body(obs) {
            let rank = (obs.hero.is_none(), across * across + down * down, obs.id);
            other = Some(other.map_or(rank, |best: (bool, i64, EntityId)| best.min(rank)));
        }
    }
    match (own.is_empty(), other) {
        (false, _) => Boxed::Own(own),
        (true, Some((.., id))) => Boxed::Other(id),
        (true, None) => Boxed::Nothing,
    }
}

/// Whether the unit is alive and there to be seen.
fn has_living_body(unit: &UnitView) -> bool {
    unit.hp > 0 && crate::cast::has_body(unit)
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

/// The kinds of bars the game has over units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlateClass {
    Hero,
    /// A unit the game treats as a hero, with a face of its own (the Spirit Bear).
    HeroWithFace,
    /// Such a unit without one (a familiar, a brewling, a golem).
    HeroUnit,
    Creep,
    /// Health counted in hits: a courier, a ward, a tombstone.
    Pips,
    Tower,
    Barracks,
    Ancient,
    /// Roshan and a Tormentor.
    Boss,
}

/// What a class of bars is drawn as and shows besides health.
struct PlateStyle {
    class: PlateClass,
    ally: PlateKind,
    enemy: PlateKind,
    name: bool,
    level: bool,
    mana: bool,
    /// Marks each `HEALTH_PER_VERTICAL_MARKER` of health.
    marks: bool,
    barrier: bool,
}

const BARE: PlateStyle = PlateStyle {
    class: PlateClass::Creep,
    ally: PlateKind::CreepAlly,
    enemy: PlateKind::CreepEnemy,
    name: false,
    level: false,
    mana: false,
    marks: false,
    barrier: false,
};

/// The bars of the game, one row for each class. Sizes and colours are in `world_bars.css`.
const PLATE_STYLES: [PlateStyle; 9] = [
    PlateStyle {
        class: PlateClass::Hero,
        ally: PlateKind::AllyHero,
        enemy: PlateKind::EnemyHero,
        name: true,
        level: true,
        mana: true,
        marks: true,
        barrier: true,
    },
    PlateStyle {
        class: PlateClass::HeroWithFace,
        ally: PlateKind::AllyHero,
        enemy: PlateKind::EnemyHero,
        name: false,
        level: true,
        mana: true,
        marks: true,
        barrier: true,
    },
    PlateStyle {
        class: PlateClass::HeroUnit,
        ally: PlateKind::HeroUnitAlly,
        enemy: PlateKind::HeroUnitEnemy,
        name: true,
        mana: true,
        marks: true,
        ..BARE
    },
    BARE,
    PlateStyle {
        class: PlateClass::Pips,
        ally: PlateKind::PipsAlly,
        enemy: PlateKind::PipsEnemy,
        ..BARE
    },
    PlateStyle {
        class: PlateClass::Tower,
        ally: PlateKind::TowerAlly,
        enemy: PlateKind::TowerEnemy,
        ..BARE
    },
    PlateStyle {
        class: PlateClass::Barracks,
        ally: PlateKind::BarracksAlly,
        enemy: PlateKind::BarracksEnemy,
        ..BARE
    },
    PlateStyle {
        class: PlateClass::Ancient,
        ally: PlateKind::AncientAlly,
        enemy: PlateKind::AncientEnemy,
        ..BARE
    },
    PlateStyle {
        class: PlateClass::Boss,
        ally: PlateKind::Boss,
        enemy: PlateKind::Boss,
        barrier: true,
        ..BARE
    },
];

/// Which bar a unit has, by what the simulator and the scripts of the game say of it.
fn plate_class(unit: &UnitView, script: Option<&UnitCombatMeta>, has_face: bool) -> PlateClass {
    if unit.hit_health.is_some() {
        return PlateClass::Pips;
    }
    // To whoever is told that it is one, an illusion is worth no more than a creep.
    if unit.is_illusion {
        return PlateClass::Creep;
    }
    match unit.kind {
        UnitKind::Hero => PlateClass::Hero,
        UnitKind::Tower => PlateClass::Tower,
        UnitKind::Barracks => PlateClass::Barracks,
        UnitKind::Ancient => PlateClass::Ancient,
        UnitKind::Roshan | UnitKind::Tormentor => PlateClass::Boss,
        _ if script.is_some_and(|script| script.considered_hero) => {
            if has_face {
                PlateClass::HeroWithFace
            } else {
                PlateClass::HeroUnit
            }
        }
        _ => PlateClass::Creep,
    }
}

/// A building nobody can hurt has no bar.
fn is_protected(unit: &UnitView) -> bool {
    dotaoss_core::kind_def(unit.kind).structure
        && unit.statuses.bits & StatusFlags::INVULNERABLE != 0
}

/// An illusion that can neither be hurt nor stood in the way of, as that of a Reflection, has no bar
/// for anybody either.
fn is_untouchable(unit: &UnitView) -> bool {
    const UNTOUCHABLE: u32 = StatusFlags::INVULNERABLE | StatusFlags::PHASED;
    unit.is_illusion && unit.statuses.bits & UNTOUCHABLE == UNTOUCHABLE
}

/// How much is over of the time an illusion has. Only its own side is told of that.
fn spent(unit: &UnitView) -> Option<Ratio> {
    let mut effects = unit.effects.iter();
    let own = effects.find(|own| shown_illusion(slice::from_ref(own)))?;
    let time = own.time?;
    let total = time.total.count();
    Ratio::fraction(total.saturating_sub(time.left.count()), total)
}

fn marks(max_hp: u32, pip_sheet: Option<HealthTickSheet>) -> HealthTicks {
    HealthTicks {
        max_hp,
        minor_step: HEALTH_PER_VERTICAL_MARKER,
        major_step: HEALTH_MAJOR_VERTICAL_MARKER,
        pip_sheet,
    }
}

/// Active All, Physical, and Magical damage barriers for an overhead plate, matching Dota 7029.
fn barrier(
    unit: &UnitView,
    is_boss: bool,
    sheet: Option<HealthTickSheet>,
) -> Option<PlateBarriers> {
    let mut all_rem = 0u32;
    let mut phys_rem = 0u32;
    let mut mag_rem = 0u32;
    let mut total_max = 0u32;
    for b in &unit.barriers {
        if b.remaining == 0 || b.maximum == 0 {
            continue;
        }
        let rem = b.remaining.min(b.maximum);
        total_max = total_max.saturating_add(b.maximum);
        match b.kind {
            BarrierKind::All => all_rem = all_rem.saturating_add(rem),
            BarrierKind::Physical => phys_rem = phys_rem.saturating_add(rem),
            BarrierKind::Magical => mag_rem = mag_rem.saturating_add(rem),
        }
    }
    let total_rem = all_rem.saturating_add(phys_rem).saturating_add(mag_rem);
    if total_rem == 0 || total_max == 0 {
        return None;
    }
    let most = i32::try_from(total_max).ok()?;
    let ticks = if is_boss {
        marks(total_max, sheet)
    } else {
        // Measured on Dota 7029 hero overhead barrier bars: minor tick per 100, major tick per 400.
        HealthTicks {
            max_hp: total_max,
            minor_step: 100,
            major_step: 400,
            pip_sheet: sheet,
        }
    };
    Some(PlateBarriers {
        all: ratio_from_fraction(i32::try_from(all_rem).ok()?, most),
        physical: ratio_from_fraction(i32::try_from(phys_rem).ok()?, most),
        magical: ratio_from_fraction(i32::try_from(mag_rem).ok()?, most),
        ticks,
    })
}

/// Health counted in hits, of which each holds a few points.
fn pips(unit: &UnitView, art: &WorldOverlayArt) -> Option<[HealthPips; 2]> {
    let left = unit.hit_health?;
    let (full, empty) = art.pips.clone()?;
    let count = (unit.max_hp.max(1) as u32).div_ceil(dotaoss_core::QUARTERS_A_PIP as u32);
    let whole = i64::from(count) * i64::from(dotaoss_core::QUARTERS_A_PIP);
    let share = i64::from(left.raw.max(0)) / whole;
    let row = |picture, is_lost| HealthPips {
        picture,
        is_lost,
        count: u16::try_from(count).unwrap_or(u16::MAX),
        left: Ratio::ONE.min(Ratio::from_raw(share.min(1 << 16) as i32)),
    };
    Some([row(empty, true), row(full, false)])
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

fn status_for_unit(
    obs: &UnitView,
    now_tick: dotaoss_proto::Tick,
    locale: &Locale,
) -> Option<(UiText, Ratio)> {
    if let Some(act) = obs
        .action
        .filter(|a| a.phase == dotaoss_proto::ActionPhase::Channel)
        && let Some(dotaoss_proto::Inflictor::Ability(ability)) = act.inflictor
    {
        let def = dotaoss_core::ability_def(ability);
        let token_name = if def.is_some_and(|d| d.teleport) {
            "DOTA_HealthBar_Status_Teleporting"
        } else {
            "DOTA_HealthBar_Status_Channeling"
        };
        let key = locale.token(token_name).ok()?;
        let total = def.map_or(0, |d| d.duration);
        let elapsed = (act.phase_zero.until(now_tick) / dotaoss_proto::Beat::PER_TICK) as u32;
        let progress = if total > 0 {
            ratio_from_fraction(total.saturating_sub(elapsed) as i32, total as i32)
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
            if let Some(time) = eff.time
                && !time.total.is_zero()
                && best.is_none_or(|(b_left, _)| time.left.count() > b_left)
            {
                best = Some((time.left.count(), time.total.count()));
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

/// Whether a visible unit shows an overhead health bar.
/// Honors `StatusFlags::NO_HEALTH_BAR` from the server view while keeping the
/// `is_protected` / `is_untouchable` fallback until every barless body sets the flag.
fn shows_health_bar(unit: &UnitView) -> bool {
    has_living_body(unit)
        && unit.max_hp > 0
        && unit.statuses.bits & StatusFlags::NO_HEALTH_BAR == 0
        && !matches!(unit.kind, UnitKind::Fountain)
        && !is_protected(unit)
        && !is_untouchable(unit)
        && !gemdota2_engine::api::is_cycloned(unit)
}

/// Project all visible alive units into back-to-front sorted native Dota 7029 `WorldPlate` entries.
#[must_use]
pub fn build_world_plates(
    ctx: &WorldOverlayContext<'_>,
    locale: &Locale,
    art: &WorldOverlayArt,
) -> Vec<WorldPlate> {
    let WorldOverlayContext {
        frame,
        camera,
        terrain,
        viewport,
        seat,
        combat_meta,
        ..
    } = *ctx;
    let margin = (viewport[1].max(1) as i32 / 6).saturating_mul(64);
    let [max_x, max_y] = viewport.map(|side| (side as i32).saturating_mul(64) + margin);

    let mut projected: Vec<(i64, [i32; 2], &UnitView)> = Vec::new();
    for unit in frame.units() {
        let obs = unit.observation();
        if !shows_health_bar(obs) {
            continue;
        }
        let xy = unit.position();
        let elevation_z = unit.elevation(terrain);
        let z_off = health_bar_z_offset(obs, combat_meta);
        let anchor = [
            i64::from(xy.x.raw),
            i64::from(xy.y.raw),
            i64::from(elevation_z.raw).saturating_add(i64::from(z_off) << 16),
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
    let plates = projected.into_iter();
    plates
        .map(|(_, anchor_q6, unit)| world_plate(ctx, locale, art, unit, anchor_q6, own_hero))
        .collect()
}

/// `own_hero` is the player's assigned hero. Other heroes under the player's control, such as Hero
/// Demo spawns, keep the bar of their team, as in Dota 7029.
fn world_plate(
    ctx: &WorldOverlayContext<'_>,
    locale: &Locale,
    art: &WorldOverlayArt,
    unit: &UnitView,
    anchor_q6: [i32; 2],
    own_hero: Option<EntityId>,
) -> WorldPlate {
    let key = unit.template.and_then(|template| template.key());
    let script = key.and_then(|key| ctx.combat_meta.get(key));
    let hero_icon = match unit.hero {
        Some(hero) => art.hero_icons.get(&hero),
        None => key.and_then(|key| art.unit_icons.get(key)),
    };
    let class = plate_class(unit, script, hero_icon.is_some());
    let style = (PLATE_STYLES.iter()).find(|style| style.class == class);
    let style = style.unwrap_or(&BARE);
    let kind = if own_hero == Some(unit.id) {
        PlateKind::OwnHero
    } else if is_friendly_team(unit, ctx.viewer_team) {
        style.ally
    } else if class == PlateClass::Creep && unit.team == Team::Neutral {
        PlateKind::CreepNeutral
    } else {
        style.enemy
    };
    let show_name = style.name && kind != PlateKind::OwnHero;
    let name = (unit.hero.and_then(dotaoss_core::hero_def))
        .map(|hero| hero.key)
        .or(key)
        .filter(|_| show_name)
        .and_then(|key| locale.token(key).ok())
        .map(UiText::Token);
    let scripted = || script.and_then(|script| u8::try_from(script.level?).ok());
    let level = match unit.level {
        0 => scripted().unwrap_or(1),
        level => level,
    };
    let max_hp = unit.max_hp.max(0) as u32;
    WorldPlate {
        anchor_q6,
        kind,
        highlighted: ctx.hovered_unit == Some(unit.id),
        hero_icon: hero_icon.filter(|_| style.level).cloned(),
        level: style.level.then_some(u16::from(level)),
        show_name,
        name,
        hp_ratio: ratio_from_fraction(unit.hp, unit.max_hp),
        mana_ratio: (style.mana && unit.max_mana > 0)
            .then(|| ratio_from_fraction(unit.mana, unit.max_mana)),
        status: status_for_unit(
            unit,
            dotaoss_proto::Tick::new(ctx.frame.header().tick),
            locale,
        ),
        ticks: (style.marks && max_hp > HEALTH_PER_VERTICAL_MARKER)
            .then(|| marks(max_hp, art.tick_sheet)),
        pips: pips(unit, art),
        barrier: barrier(unit, kind == PlateKind::Boss, art.tick_sheet).filter(|_| style.barrier),
        spent: spent(unit).filter(|_| kind == PlateKind::CreepAlly),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_health_bar_status_flag_hides_overhead_plate() {
        let mut unit = crate::forms::tests::unit(1, Vec::new(), Vec::new());
        assert!(shows_health_bar(&unit));
        unit.statuses.bits |= StatusFlags::NO_HEALTH_BAR;
        assert!(!shows_health_bar(&unit));
    }
}
