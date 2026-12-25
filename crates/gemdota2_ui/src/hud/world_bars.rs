//! Native Dota 7029 world-space overhead healthbar pool (`CDotaHealthBarsLayerRenderer`
//! measured 1080p geometry & palette + stock creep SVGs + `healthbar_sheet.vtex` ticks)
//! and the green box of a drag that selects units, which the game draws itself as well.
//!
//! Mounted on its own dedicated underlay `Ui` document so `MatchHud` remains strictly incremental.
use super::floaters::{self, Floater, Floaters};
use crate::{
    Document, Error, HealthPips, HealthTicks, Image, LayoutUnit, Panel, PanelId, PanelPlacement,
    PlayerText, Ratio, Stock, Ui, UiText, UiTime, Viewport, Work, menu::markup::parse_layout_xml,
    stock::root, text::TextGrid,
};
use heatel::panorama::{Attribute, Panel as Xml, StyleInclude};

/// Maximum simultaneously displayed world-space unit overhead healthbars.
pub const MAX_WORLD_PLATES: usize = 64;

const WORLD_BARS_XML: &str = include_str!("../../assets/hud/world_bars.xml");
const WORLD_BARS_CSS: &str = include_str!("../../assets/hud/world_bars.css");
const WORLD_BARS_CSS_PATH: &str = "panorama/styles/gemdota/world_bars.vcss_c";
const FLOATERS_CSS: &str = include_str!("../../assets/hud/floaters.css");
const FLOATERS_CSS_INCLUDE: &str = "s2r://panorama/styles/gemdota/floaters.css";
const FLOATERS_CSS_PATH: &str = "panorama/styles/gemdota/floaters.vcss_c";
/// The parts of the box around what is selected, from the outside: the line, and a softer one on
/// either side of it.
const SELECTION_BOX: [&str; 3] = [
    "DragSelectionBox",
    "DragSelectionLine",
    "DragSelectionInside",
];
/// How far its outermost part reaches beyond the corners of the drag.
const SELECTION_BOX_REACH: LayoutUnit = LayoutUnit::px(2);

/// The bars the game has, of either side: which rules of `world_bars.css` one follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateKind {
    OwnHero = 0,
    AllyHero = 1,
    EnemyHero = 2,
    CreepAlly = 3,
    CreepEnemy = 4,
    CreepNeutral = 5,
    TowerAlly = 6,
    TowerEnemy = 7,
    /// Roshan and a Tormentor.
    Boss = 8,
    /// Units whose health is counted in hits: couriers, wards and many summons.
    PipsAlly = 9,
    PipsEnemy = 10,
    /// Units the game treats as heroes without a face of their own, as a familiar.
    HeroUnitAlly = 11,
    HeroUnitEnemy = 12,
    BarracksAlly = 13,
    BarracksEnemy = 14,
    AncientAlly = 15,
    AncientEnemy = 16,
}

impl PlateKind {
    pub const ALL: [Self; 17] = [
        Self::OwnHero,
        Self::AllyHero,
        Self::EnemyHero,
        Self::CreepAlly,
        Self::CreepEnemy,
        Self::CreepNeutral,
        Self::TowerAlly,
        Self::TowerEnemy,
        Self::Boss,
        Self::PipsAlly,
        Self::PipsEnemy,
        Self::HeroUnitAlly,
        Self::HeroUnitEnemy,
        Self::BarracksAlly,
        Self::BarracksEnemy,
        Self::AncientAlly,
        Self::AncientEnemy,
    ];

    #[must_use]
    pub const fn class(self) -> &'static str {
        match self {
            Self::OwnHero => "PlateOwnHero",
            Self::AllyHero => "PlateAllyHero",
            Self::EnemyHero => "PlateEnemyHero",
            Self::CreepAlly => "PlateCreepAlly",
            Self::CreepEnemy => "PlateCreepEnemy",
            Self::CreepNeutral => "PlateCreepNeutral",
            Self::TowerAlly => "PlateTowerAlly",
            Self::TowerEnemy => "PlateTowerEnemy",
            Self::Boss => "PlateBoss",
            Self::PipsAlly => "PlatePipsAlly",
            Self::PipsEnemy => "PlatePipsEnemy",
            Self::HeroUnitAlly => "PlateHeroUnitAlly",
            Self::HeroUnitEnemy => "PlateHeroUnitEnemy",
            Self::BarracksAlly => "PlateBarracksAlly",
            Self::BarracksEnemy => "PlateBarracksEnemy",
            Self::AncientAlly => "PlateAncientAlly",
            Self::AncientEnemy => "PlateAncientEnemy",
        }
    }

    #[must_use]
    pub const fn is_hero(self) -> bool {
        matches!(self, Self::OwnHero | Self::AllyHero | Self::EnemyHero)
    }

    /// Whether its bar can have the name of the unit over it.
    #[must_use]
    pub const fn is_named(self) -> bool {
        matches!(
            self,
            Self::OwnHero
                | Self::AllyHero
                | Self::EnemyHero
                | Self::HeroUnitAlly
                | Self::HeroUnitEnemy
        )
    }

    #[must_use]
    pub const fn is_enemy(self) -> bool {
        matches!(
            self,
            Self::EnemyHero
                | Self::CreepEnemy
                | Self::CreepNeutral
                | Self::TowerEnemy
                | Self::Boss
                | Self::PipsEnemy
                | Self::HeroUnitEnemy
                | Self::BarracksEnemy
                | Self::AncientEnemy
        )
    }

    /// The pictures its bar is made of, if it is of the stock sheet.
    fn sprites(self, art: &BarArt) -> Option<&BarSprites> {
        match self {
            Self::TowerAlly | Self::TowerEnemy | Self::BarracksAlly | Self::BarracksEnemy => {
                art.tower.as_ref()
            }
            Self::Boss => art.boss.as_ref(),
            Self::AncientAlly | Self::AncientEnemy => art.ancient.as_ref(),
            _ => None,
        }
    }
}

/// Active damage barriers on an overhead unit plate, drawn left-to-right as All | Physical | Magical
/// over total combined capacity, matching Dota 7029.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlateBarriers {
    pub all: Ratio,
    pub physical: Ratio,
    pub magical: Ratio,
    pub ticks: HealthTicks,
}

/// One projected world-space unit plate bound into a pooled native Dota 7029 healthbar slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldPlate {
    /// Projected anchor point in physical Q26.6 screen coordinates (`[x_q6, y_q6]`).
    pub anchor_q6: [i32; 2],
    pub kind: PlateKind,
    pub highlighted: bool,
    pub hero_icon: Option<Image>,
    pub level: Option<u16>,
    pub show_name: bool,
    pub name: Option<UiText>,
    pub hp_ratio: Ratio,
    pub mana_ratio: Option<Ratio>,
    pub status: Option<(UiText, Ratio)>,
    pub ticks: Option<HealthTicks>,
    /// The parts that are lost, and what is left over them.
    pub pips: Option<[HealthPips; 2]>,
    /// Active All, Physical, and Magical damage barriers and their tick dividers.
    pub barrier: Option<PlateBarriers>,
    /// How much is over of the time it has, on the dial beside the bar.
    pub spent: Option<Ratio>,
}

/// The pictures of one notched bar, parts of the stock `healthbar_sheet.vtex`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarSprites {
    /// What lies behind the bar and frames it.
    pub frame: Image,
    pub empty: Image,
    /// Takes the colour of the side.
    pub fill: Image,
}

/// The stock pictures of all notched bars.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarArt {
    /// Of towers and barracks.
    pub tower: Option<BarSprites>,
    /// Of Roshan and a Tormentor.
    pub boss: Option<BarSprites>,
    pub ancient: Option<BarSprites>,
}

/// How far apart hits lie in a bar, in pixels at 1080p, and how long a row of them may be: from
/// eight on they get narrower.
const PIP_PITCH: i32 = 14;
const PIP_ROW: i32 = 88;

/// World-space underlay state for one frame: back-to-front sorted plates + optional marquee box.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldOverlayView<'a> {
    pub plates: &'a [WorldPlate],
    /// Marquee drag rectangle `[min_x_q6, min_y_q6, max_x_q6, max_y_q6]` in physical Q26.6 pixels.
    pub marquee_q6: Option<[i32; 4]>,
    pub art: Option<&'a BarArt>,
}

#[derive(Clone, Copy, Default)]
struct PlateMetrics {
    /// How large the bar is, and how far it starts from the left edge of all of the plate.
    bar: [LayoutUnit; 2],
    bar_left: LayoutUnit,
    bar_bottom_plain: LayoutUnit,
    bar_bottom_named: LayoutUnit,
    status_extra_y: LayoutUnit,
    barrier_extra_y: LayoutUnit,
    barrier_width: LayoutUnit,
    /// How far the dial moves the bar.
    dial_extra: [LayoutUnit; 2],
}

struct PlateSlot {
    root: PanelId,
    name_label: PanelId,
    status_label: PanelId,
    status_progress: PanelId,
    hero_icon: PanelId,
    tower_empty: PanelId,
    hp_bar: PanelId,
    hp_bar_left: PanelId,
    ticks: PanelId,
    pips: [PanelId; 2],
    foreground: PanelId,
    barrier_segments: PanelId,
    barrier_all: PanelId,
    barrier_physical: PanelId,
    barrier_magical: PanelId,
    barrier_ticks: PanelId,
    tower_frame: PanelId,
    mana_bar: PanelId,
    level_label: PanelId,
    dial_spent: PanelId,
    active_kind: Option<PlateKind>,
}

/// A healthbar as it is on screen now.
#[derive(Clone, Copy, Debug)]
pub struct ShownPlate<'a> {
    pub kind: PlateKind,
    pub name: Option<&'a str>,
    pub hp_bar: &'a Panel,
    /// All of the bar, with its frame.
    pub frame: &'a Panel,
}

/// Retained Panorama document hosting native Dota 7029 world-space unit healthbars and
/// the box of a drag.
pub struct WorldBars {
    ui: Ui,
    plates: Vec<PlateSlot>,
    marquee: PanelId,
    metrics: [PlateMetrics; PlateKind::ALL.len()],
    floaters: Floaters,
}

impl WorldBars {
    /// Mount the native Dota 7029 world-space overhead healthbar overlay into a dedicated underlay
    /// `Ui`. Returns `Err(Error::MissingLayout)` on minimal packs that have no HUD.
    pub fn mount(mut stock: Stock<'_>) -> Result<Self, Error> {
        stock.layout("DOTAHud")?;
        let mut layout = parse_layout_xml(WORLD_BARS_XML)?;
        layout.styles.push(StyleInclude {
            path: FLOATERS_CSS_INCLUDE.into(),
        });
        let tree = root(&mut layout)?;
        for idx in 0..MAX_WORLD_PLATES {
            tree.children.push(plate_xml(idx));
        }
        floaters::compose(tree);
        let part = |inside: Option<Xml>, name: &str| {
            Some(Xml {
                kind: "Panel".into(),
                id: Some(name.into()),
                attributes: no_hit(),
                children: inside.into_iter().collect(),
                ..Xml::default()
            })
        };
        tree.children
            .extend(SELECTION_BOX.into_iter().rev().fold(None, part));

        let doc = Document::from(layout);
        let mut ui = stock.mount_with_styles(doc, |path| match path {
            WORLD_BARS_CSS_PATH => Some(WORLD_BARS_CSS),
            FLOATERS_CSS_PATH => Some(FLOATERS_CSS),
            _ => None,
        })?;
        ui.set_text_grid(TextGrid::Free);
        let floaters = Floaters::new(&mut ui)?;

        let mut plates = Vec::with_capacity(MAX_WORLD_PLATES);
        for idx in 0..MAX_WORLD_PLATES {
            let root_id = ui.named(&format!("WorldPlate{idx}"))?;
            let name_label = ui.resolve(root_id, "NameLabel")?;
            let status_label = ui.resolve(root_id, "StatusLabel")?;
            let status_progress = ui.resolve(root_id, "StatusProgress")?;
            let hero_icon = ui.resolve(root_id, "HeroIcon")?;
            let tower_empty = ui.resolve(root_id, "TowerEmpty")?;
            let hp_bar = ui.resolve(root_id, "HPBar")?;
            let hp_bar_left = ui.resolve(hp_bar, "HPBar_Left")?;
            let ticks = ui.resolve(root_id, "HPTicks")?;
            let pips = ["HPPipsLost", "HPPips"].map(|id| ui.resolve(root_id, id));
            let [lost, left] = pips;
            let pips = [lost?, left?];
            let foreground = ui.resolve(root_id, "HealthBarFG")?;
            let barrier_segments = ui.resolve(root_id, "BarrierSegments")?;
            let barrier_all = ui.resolve(root_id, "BarrierAll")?;
            let barrier_physical = ui.resolve(root_id, "BarrierPhysical")?;
            let barrier_magical = ui.resolve(root_id, "BarrierMagical")?;
            let barrier_ticks = ui.resolve(root_id, "BarrierTicks")?;
            let tower_frame = ui.resolve(root_id, "TowerFrame")?;
            let mana_bar = ui.resolve(root_id, "ManaBar")?;
            let level_label = ui.resolve(root_id, "LevelLabel")?;
            let dial_spent = ui.resolve(root_id, "DialSpent")?;
            ui.set_synth_native_text(name_label, None)?;
            ui.set_synth_native_text(status_label, None)?;
            ui.set_synth_native_text(level_label, None)?;
            plates.push(PlateSlot {
                root: root_id,
                name_label,
                status_label,
                status_progress,
                hero_icon,
                tower_empty,
                hp_bar,
                hp_bar_left,
                ticks,
                pips,
                foreground,
                barrier_segments,
                barrier_all,
                barrier_physical,
                barrier_magical,
                barrier_ticks,
                tower_frame,
                mana_bar,
                level_label,
                dial_spent,
                active_kind: None,
            });
        }
        let marquee = ui.named("DragSelectionBox")?;

        // Measure per-kind anchor geometry once from slot 0 so placement centering has zero
        // hardcoded pixel offsets.
        ui.set_visible(marquee, false)?;
        for slot in plates.iter().skip(1) {
            ui.set_visible(slot.root, false)?;
        }
        let probe = &plates[0];
        let probe_fg = probe.foreground;
        let dummy_text = PlayerText::new("X").ok().map(UiText::Player);
        let mut metrics = [PlateMetrics::default(); PlateKind::ALL.len()];
        ui.set_visible(probe.root, true)?;
        for kind in PlateKind::ALL {
            for other in PlateKind::ALL {
                ui.toggle(probe.root, other.class(), other == kind)?;
            }
            ui.toggle(probe.root, "EnemyTeam", kind.is_enemy())?;
            ui.toggle(probe.root, "ShowName", false)?;
            ui.toggle(probe.root, "StatusShown", false)?;
            ui.set_synth_native_text(probe.name_label, None)?;
            ui.set_synth_native_text(probe.status_label, None)?;
            ui.flush();
            let root_rect = ui.panel(probe.root)?.geometry.rect;
            let fg_rect = ui.panel(probe_fg)?.geometry.rect;
            let bar_left = fg_rect.origin[0] - root_rect.origin[0];
            let bar_bottom_plain = fg_rect.end(1) - root_rect.origin[1];

            let bar_bottom_named = if kind.is_named() {
                ui.toggle(probe.root, "ShowName", true)?;
                ui.set_synth_native_text(probe.name_label, dummy_text.clone())?;
                ui.flush();
                let r_named = ui.panel(probe.root)?.geometry.rect;
                let fg_named = ui.panel(probe_fg)?.geometry.rect;
                let b = fg_named.end(1) - r_named.origin[1];
                ui.toggle(probe.root, "ShowName", false)?;
                ui.set_synth_native_text(probe.name_label, None)?;
                b
            } else {
                bar_bottom_plain
            };

            ui.toggle(probe.root, "StatusShown", true)?;
            ui.set_synth_native_text(probe.status_label, dummy_text.clone())?;
            ui.flush();
            let r_st = ui.panel(probe.root)?.geometry.rect;
            let fg_st = ui.panel(probe_fg)?.geometry.rect;
            let status_extra_y = (fg_st.end(1) - r_st.origin[1]) - bar_bottom_plain;
            ui.toggle(probe.root, "StatusShown", false)?;
            ui.set_synth_native_text(probe.status_label, None)?;

            ui.toggle(probe.root, "HasBarrier", true)?;
            ui.flush();
            let r_ba = ui.panel(probe.root)?.geometry.rect;
            let fg_ba = ui.panel(probe_fg)?.geometry.rect;
            let barrier_extra_y = (fg_ba.end(1) - r_ba.origin[1]) - bar_bottom_plain;
            let barrier_width = ui.panel(probe.barrier_segments)?.geometry.rect.size[0];
            ui.toggle(probe.root, "HasBarrier", false)?;

            ui.toggle(probe.root, "HasDial", true)?;
            ui.flush();
            let r_di = ui.panel(probe.root)?.geometry.rect;
            let fg_di = ui.panel(probe_fg)?.geometry.rect;
            let dial_extra = [
                fg_di.origin[0] - r_di.origin[0] - bar_left,
                fg_di.end(1) - r_di.origin[1] - bar_bottom_plain,
            ];
            ui.toggle(probe.root, "HasDial", false)?;

            metrics[kind as usize] = PlateMetrics {
                bar: fg_rect.size,
                bar_left,
                bar_bottom_plain,
                bar_bottom_named,
                status_extra_y,
                barrier_extra_y,
                barrier_width,
                dial_extra,
            };
        }
        for kind in PlateKind::ALL {
            ui.toggle(probe.root, kind.class(), false)?;
        }
        ui.toggle(probe.root, "EnemyTeam", false)?;
        ui.set_visible(probe.root, false)?;
        ui.flush();

        Ok(Self {
            ui,
            plates,
            marquee,
            metrics,
            floaters,
        })
    }

    pub fn ui(&self) -> &Ui {
        &self.ui
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        &mut self.ui
    }

    pub fn plate_root(&self, index: usize) -> Option<PanelId> {
        self.plates.get(index).map(|p| p.root)
    }

    /// Healthbars on screen, back to front.
    pub fn shown_plates(&self) -> impl Iterator<Item = ShownPlate<'_>> {
        let shown = |id| self.ui.panel(id).ok().filter(|p| p.geometry.visible);
        self.plates.iter().filter_map(move |slot| {
            shown(slot.root)?;
            Some(ShownPlate {
                kind: slot.active_kind?,
                name: shown(slot.name_label).and_then(|label| label.text.as_deref()),
                hp_bar: self.ui.panel(slot.hp_bar).ok()?,
                frame: shown(slot.foreground)?,
            })
        })
    }

    /// Show these numbers over the plates.
    pub fn show_floaters(&mut self, floaters: &[Floater]) -> Result<(), Error> {
        self.floaters.bind(&mut self.ui, floaters)
    }

    /// The labels of the numbers on screen.
    pub fn shown_floaters(&self) -> impl Iterator<Item = &Panel> {
        self.floaters.shown(&self.ui)
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.ui.resize(viewport);
    }

    pub fn set_colorblind(&mut self, is_on: bool) -> Result<(), Error> {
        self.ui
            .toggle(self.ui.root(), super::COLORBLIND_CLASS, is_on)
            .map(drop)
    }

    pub fn present(&mut self, at: UiTime) -> Result<Work, Error> {
        self.ui.present(at)
    }

    /// Bind all visible world-space unit plates and the optional RTS marquee box, then flush.
    pub fn bind(&mut self, view: &WorldOverlayView<'_>) -> Result<Work, Error> {
        let viewport = self.ui.viewport();
        let count = view.plates.len().min(self.plates.len());

        for idx in 0..self.plates.len() {
            let slot = &mut self.plates[idx];
            let Some(plate) = (idx < count).then(|| &view.plates[idx]) else {
                self.ui.set_visible(slot.root, false)?;
                continue;
            };
            self.ui.set_visible(slot.root, true)?;

            if slot.active_kind != Some(plate.kind) {
                if let Some(prev) = slot.active_kind {
                    self.ui.toggle(slot.root, prev.class(), false)?;
                }
                self.ui.toggle(slot.root, plate.kind.class(), true)?;
                self.ui
                    .toggle(slot.root, "EnemyTeam", plate.kind.is_enemy())?;
                slot.active_kind = Some(plate.kind);
            }

            let show_name = plate.show_name && plate.name.is_some();
            self.ui.toggle(slot.root, "ShowName", show_name)?;
            let name_text = if show_name { plate.name.clone() } else { None };
            self.ui.set_synth_native_text(slot.name_label, name_text)?;

            let has_status = plate.status.is_some();
            self.ui.toggle(slot.root, "StatusShown", has_status)?;
            if let Some((ref label_text, progress)) = plate.status {
                self.ui
                    .set_synth_native_text(slot.status_label, Some(label_text.clone()))?;
                self.ui.set_progress(slot.status_progress, Some(progress))?;
            } else {
                self.ui.set_synth_native_text(slot.status_label, None)?;
            }

            let m = self.metrics[plate.kind as usize];
            self.ui
                .toggle(slot.root, "HasBarrier", plate.barrier.is_some())?;
            if let Some(barriers) = plate.barrier {
                let total = m.barrier_width;
                let unit = Ratio::ONE.raw();
                let x1 = total.scaled(barriers.all.raw().clamp(0, unit), unit);
                let x2 = total.scaled(
                    barriers
                        .all
                        .raw()
                        .saturating_add(barriers.physical.raw())
                        .clamp(0, unit),
                    unit,
                );
                let x3 = total.scaled(
                    barriers
                        .all
                        .raw()
                        .saturating_add(barriers.physical.raw())
                        .saturating_add(barriers.magical.raw())
                        .clamp(0, unit),
                    unit,
                );
                for (panel, width) in [
                    (slot.barrier_all, x1),
                    (slot.barrier_physical, (x2 - x1).max(LayoutUnit::ZERO)),
                    (slot.barrier_magical, (x3 - x2).max(LayoutUnit::ZERO)),
                ] {
                    self.ui.set_visible(panel, width > LayoutUnit::ZERO)?;
                    self.ui.set_panel_placement(
                        panel,
                        PanelPlacement {
                            width: Some(width),
                            ..PanelPlacement::default()
                        },
                    )?;
                }
                self.ui
                    .set_health_ticks(slot.barrier_ticks, Some(barriers.ticks))?;
            } else {
                self.ui.set_health_ticks(slot.barrier_ticks, None)?;
            }

            self.ui
                .toggle(slot.root, "HasDial", plate.spent.is_some())?;
            self.ui.set_progress(slot.dial_spent, plate.spent)?;
            let row = plate.pips.as_ref().map(|[pips, _]| {
                let count = i32::from(pips.count.max(1));
                LayoutUnit::px(count * PIP_PITCH.min(PIP_ROW / count).max(1) + 2)
            });
            self.ui.set_panel_placement(
                slot.foreground,
                PanelPlacement {
                    width: row,
                    ..PanelPlacement::default()
                },
            )?;
            let pips = plate.pips.clone();
            let [lost, left] = pips.map_or([None, None], |pips| pips.map(Some));
            self.ui.set_health_pips(slot.pips[0], lost)?;
            self.ui.set_health_pips(slot.pips[1], left)?;

            let [ax, ay] = viewport.point_q6(plate.anchor_q6[0], plate.anchor_q6[1]);
            let mut bottom = if show_name {
                m.bar_bottom_named
            } else {
                m.bar_bottom_plain
            };
            if has_status {
                bottom += m.status_extra_y;
            }
            if plate.barrier.is_some() {
                bottom += m.barrier_extra_y;
            }
            let mut bar_left = m.bar_left;
            if plate.spent.is_some() {
                bar_left += m.dial_extra[0];
                bottom += m.dial_extra[1];
            }
            // The game puts the corner of every bar on a whole pixel, so that its edges are sharp
            // and no part of it shimmers as the unit walks.
            let [width, height] = m.bar;
            let left = viewport.nearest_pixels(ax - row.unwrap_or(width).scaled(1, 2));
            let top = viewport.nearest_pixels(ay - height);
            self.ui.set_panel_placement(
                slot.root,
                PanelPlacement {
                    margin_left: Some(left - bar_left),
                    margin_top: Some(top + height - bottom),
                    ..PanelPlacement::default()
                },
            )?;

            self.ui
                .bind_image(slot.hero_icon, plate.hero_icon.clone())?;
            self.ui.set_synth_native_text(
                slot.level_label,
                plate.level.map(|lvl| UiText::Unsigned(u32::from(lvl))),
            )?;

            self.ui.set_progress(slot.hp_bar, Some(plate.hp_ratio))?;
            self.ui.set_health_ticks(slot.ticks, plate.ticks)?;

            let sprites = view.art.and_then(|art| plate.kind.sprites(art));
            self.ui.toggle(slot.root, "HasSheet", sprites.is_some())?;
            self.ui
                .bind_image(slot.tower_empty, sprites.map(|bar| bar.empty.clone()))?;
            self.ui
                .bind_image(slot.tower_frame, sprites.map(|bar| bar.frame.clone()))?;
            let fill = sprites.and_then(|bar| bar.fill.with_cropped_width(plate.hp_ratio));
            self.ui.bind_image(slot.hp_bar_left, fill)?;

            if let Some(ratio) = plate.mana_ratio {
                self.ui.set_visible(slot.mana_bar, true)?;
                self.ui.set_progress(slot.mana_bar, Some(ratio))?;
            } else {
                self.ui.set_visible(slot.mana_bar, false)?;
            }
        }

        if let Some([x0, y0, x1, y1]) = view.marquee_q6
            && x1 > x0
            && y1 > y0
        {
            let [lx0, ly0] = viewport.point_q6(x0, y0);
            let [lx1, ly1] = viewport.point_q6(x1, y1);
            self.ui.set_visible(self.marquee, true)?;
            self.ui.set_panel_placement(
                self.marquee,
                PanelPlacement {
                    margin_left: Some(lx0 - SELECTION_BOX_REACH),
                    margin_top: Some(ly0 - SELECTION_BOX_REACH),
                    width: Some(lx1 - lx0 + SELECTION_BOX_REACH.scaled(2, 1)),
                    height: Some(ly1 - ly0 + SELECTION_BOX_REACH.scaled(2, 1)),
                    ..PanelPlacement::default()
                },
            )?;
        } else {
            self.ui.set_visible(self.marquee, false)?;
        }

        Ok(self.ui.flush())
    }
}

fn no_hit() -> Vec<Attribute> {
    vec![Attribute {
        name: "hittest".into(),
        value: "false".into(),
    }]
}

pub(super) fn node(kind: &str, id: &str, classes: &[&str], children: Vec<Xml>) -> Xml {
    Xml {
        kind: kind.into(),
        id: Some(id.into()),
        classes: classes.iter().map(|&c| c.to_owned()).collect(),
        attributes: no_hit(),
        children,
    }
}

fn plate_xml(idx: usize) -> Xml {
    let mut icon = node("Image", "HeroIcon", &[], Vec::new());
    icon.attributes.push(Attribute {
        name: "scaling".into(),
        value: "stretch-to-fit-preserve-aspect".into(),
    });
    let mut tower_empty = node("Image", "TowerEmpty", &[], Vec::new());
    tower_empty.attributes.push(Attribute {
        name: "scaling".into(),
        value: "stretch".into(),
    });
    let mut tower_frame = node("Image", "TowerFrame", &[], Vec::new());
    tower_frame.attributes.push(Attribute {
        name: "scaling".into(),
        value: "stretch".into(),
    });
    let hp_container = node(
        "Panel",
        "HPBarContainer",
        &[],
        vec![
            tower_frame,
            tower_empty,
            node("ProgressBar", "HPBar", &[], Vec::new()),
            node("DOTAHeroHealthBarTicks", "HPTicks", &[], Vec::new()),
            node("Panel", "HPPipsLost", &[], Vec::new()),
            node("Panel", "HPPips", &[], Vec::new()),
        ],
    );
    let barrier_segments = node(
        "Panel",
        "BarrierSegments",
        &[],
        vec![
            node("Panel", "BarrierAll", &[], Vec::new()),
            node("Panel", "BarrierPhysical", &[], Vec::new()),
            node("Panel", "BarrierMagical", &[], Vec::new()),
        ],
    );
    let barrier = node(
        "Panel",
        "BarrierContainer",
        &[],
        vec![
            barrier_segments,
            node("DOTAHeroHealthBarTicks", "BarrierTicks", &[], Vec::new()),
        ],
    );
    let fg = node(
        "Panel",
        "HealthBarFG",
        &[],
        vec![
            barrier,
            hp_container,
            node("ProgressBar", "ManaBar", &[], Vec::new()),
        ],
    );
    let level_badge = node(
        "Panel",
        "LevelBadge",
        &[],
        vec![node("Label", "LevelLabel", &[], Vec::new())],
    );
    let body = node("Panel", "PlateBody", &[], vec![fg, level_badge]);
    let spent = node("Panel", "DialSpent", &[], Vec::new());
    let dial = node("Panel", "Dial", &[], vec![spent]);
    let row = node("Panel", "PlateRow", &[], vec![icon, dial, body]);
    let status = node(
        "Panel",
        "StatusContainer",
        &[],
        vec![
            node("Label", "StatusLabel", &[], Vec::new()),
            node("ProgressBar", "StatusProgress", &[], Vec::new()),
        ],
    );
    node(
        "Panel",
        &format!("WorldPlate{idx}"),
        &["WorldPlate"],
        vec![node("Label", "NameLabel", &[], Vec::new()), status, row],
    )
}
