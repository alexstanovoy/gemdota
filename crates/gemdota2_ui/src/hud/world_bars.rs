//! Native Dota 7029 world-space overhead healthbar pool (`CDotaHealthBarsLayerRenderer`
//! measured 1080p geometry & palette + stock creep SVGs + `healthbar_sheet.vtex` ticks)
//! and RTS drag-selection marquee (`selection_box.vcss_c` `#DragSelectionBox`).
//!
//! Mounted on its own dedicated underlay `Ui` document so `MatchHud` remains strictly incremental.
use super::floaters::{self, Floater, Floaters};
use crate::{
    Document, Error, HealthTicks, Image, LayoutUnit, Panel, PanelId, PanelPlacement, PlayerText,
    Ratio, Stock, Ui, UiText, UiTime, Viewport, Work, menu::markup::parse_layout_xml, stock::root,
    text::TextGrid,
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
const SELECTION_BOX_CSS: &str = "s2r://panorama/styles/selection_box.css";
const SELECTION_BOX_CSS_COMPILED: &str = "panorama/styles/selection_box.vcss_c";

/// Native Dota 7029 overhead healthbar plate variant matching `CDotaHealthBarsLayerRenderer`.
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
    Roshan = 8,
    CourierAlly = 9,
    CourierEnemy = 10,
}

impl PlateKind {
    pub const ALL: [Self; 11] = [
        Self::OwnHero,
        Self::AllyHero,
        Self::EnemyHero,
        Self::CreepAlly,
        Self::CreepEnemy,
        Self::CreepNeutral,
        Self::TowerAlly,
        Self::TowerEnemy,
        Self::Roshan,
        Self::CourierAlly,
        Self::CourierEnemy,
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
            Self::Roshan => "PlateRoshan",
            Self::CourierAlly => "PlateCourierAlly",
            Self::CourierEnemy => "PlateCourierEnemy",
        }
    }

    #[must_use]
    pub const fn is_hero(self) -> bool {
        matches!(self, Self::OwnHero | Self::AllyHero | Self::EnemyHero)
    }

    #[must_use]
    pub const fn is_tower(self) -> bool {
        matches!(self, Self::TowerAlly | Self::TowerEnemy)
    }

    #[must_use]
    pub const fn is_enemy(self) -> bool {
        matches!(
            self,
            Self::EnemyHero
                | Self::CreepEnemy
                | Self::CreepNeutral
                | Self::TowerEnemy
                | Self::Roshan
                | Self::CourierEnemy
        )
    }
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
}

/// Stock `healthbar_sheet.vtex` sprite regions for notched Dota 7029 tower/fort healthbars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerBarSprites {
    /// Outer notched frame (`hbuv_healthbar_fort_bg`).
    pub frame: Image,
    /// Empty notched track (`tintable_large_empty`).
    pub empty: Image,
    /// Tintable notched HP fill (`tintable_large_full`).
    pub fill: Image,
}

/// World-space underlay state for one frame: back-to-front sorted plates + optional marquee box.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldOverlayView<'a> {
    pub plates: &'a [WorldPlate],
    /// Marquee drag rectangle `[min_x_q6, min_y_q6, max_x_q6, max_y_q6]` in physical Q26.6 pixels.
    pub marquee_q6: Option<[i32; 4]>,
    /// Stock `healthbar_sheet.vtex` tower/fort sprites (`hbuv_healthbar_fort_bg` / `tintable_large_*`).
    pub tower_sprites: Option<&'a TowerBarSprites>,
}

#[derive(Clone, Copy, Default)]
struct PlateMetrics {
    anchor_x: LayoutUnit,
    bar_bottom_plain: LayoutUnit,
    bar_bottom_named: LayoutUnit,
    status_extra_y: LayoutUnit,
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
    tower_frame: PanelId,
    mana_bar: PanelId,
    level_label: PanelId,
    active_kind: Option<PlateKind>,
}

/// A healthbar as it is on screen now.
#[derive(Clone, Copy, Debug)]
pub struct ShownPlate<'a> {
    pub kind: PlateKind,
    pub name: Option<&'a str>,
    pub hp_bar: &'a Panel,
}

/// Retained Panorama document hosting native Dota 7029 world-space unit healthbars and
/// the stock `#DragSelectionBox` marquee.
pub struct WorldBars {
    ui: Ui,
    plates: Vec<PlateSlot>,
    marquee: PanelId,
    metrics: [PlateMetrics; 11],
    floaters: Floaters,
}

impl WorldBars {
    /// Mount the native Dota 7029 world-space overhead healthbar overlay + stock
    /// `selection_box.vcss_c` into a dedicated underlay `Ui`. Returns `Err(Error::MissingLayout)`
    /// on minimal non-HUD packs that omit `selection_box.vcss_c`.
    pub fn mount(mut stock: Stock<'_>) -> Result<Self, Error> {
        if !stock.has_asset(SELECTION_BOX_CSS_COMPILED) {
            return Err(Error::MissingLayout(SELECTION_BOX_CSS_COMPILED.into()));
        }
        let mut layout = parse_layout_xml(WORLD_BARS_XML)?;
        layout.styles.push(StyleInclude {
            path: SELECTION_BOX_CSS.into(),
        });
        layout.styles.push(StyleInclude {
            path: FLOATERS_CSS_INCLUDE.into(),
        });
        let tree = root(&mut layout)?;
        for idx in 0..MAX_WORLD_PLATES {
            tree.children.push(plate_xml(idx));
        }
        floaters::compose(tree);
        tree.children.push(Xml {
            kind: "Panel".into(),
            id: Some("DragSelectionBox".into()),
            attributes: vec![Attribute {
                name: "hittest".into(),
                value: "false".into(),
            }],
            ..Xml::default()
        });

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
            let tower_frame = ui.resolve(root_id, "TowerFrame")?;
            let mana_bar = ui.resolve(root_id, "ManaBar")?;
            let level_label = ui.resolve(root_id, "LevelLabel")?;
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
                tower_frame,
                mana_bar,
                level_label,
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
        let probe_fg = ui.resolve(probe.root, "HealthBarFG")?;
        let dummy_text = PlayerText::new("X").ok().map(UiText::Player);
        let mut metrics = [PlateMetrics::default(); 11];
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
            let anchor_x = (fg_rect.origin[0] - root_rect.origin[0]) + fg_rect.size[0].scaled(1, 2);
            let bar_bottom_plain = fg_rect.end(1) - root_rect.origin[1];

            let bar_bottom_named = if kind.is_hero() {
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

            metrics[kind as usize] = PlateMetrics {
                anchor_x,
                bar_bottom_plain,
                bar_bottom_named,
                status_extra_y,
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
                hp_bar: shown(slot.hp_bar)?,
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
            let [ax, ay] = viewport.point_q6(plate.anchor_q6[0], plate.anchor_q6[1]);
            let base_y = if show_name {
                m.bar_bottom_named
            } else {
                m.bar_bottom_plain
            };
            let bottom = if has_status {
                base_y + m.status_extra_y
            } else {
                base_y
            };
            self.ui.set_panel_placement(
                slot.root,
                PanelPlacement {
                    margin_left: Some(ax - m.anchor_x),
                    margin_top: Some(ay - bottom),
                    ..PanelPlacement::default()
                },
            )?;

            if plate.kind.is_hero() {
                self.ui
                    .bind_image(slot.hero_icon, plate.hero_icon.clone())?;
                self.ui.set_synth_native_text(
                    slot.level_label,
                    plate.level.map(|lvl| UiText::Unsigned(u32::from(lvl))),
                )?;
            } else {
                self.ui.bind_image(slot.hero_icon, None)?;
                self.ui.set_synth_native_text(slot.level_label, None)?;
            }

            self.ui.set_progress(slot.hp_bar, Some(plate.hp_ratio))?;
            self.ui.set_health_ticks(slot.ticks, plate.ticks)?;

            let tower_sheet = plate
                .kind
                .is_tower()
                .then_some(view.tower_sprites)
                .flatten();
            self.ui
                .toggle(slot.root, "HasTowerSheet", tower_sheet.is_some())?;
            if let Some(sprites) = tower_sheet {
                self.ui
                    .bind_image(slot.tower_empty, Some(sprites.empty.clone()))?;
                self.ui
                    .bind_image(slot.tower_frame, Some(sprites.frame.clone()))?;
                self.ui.bind_image(
                    slot.hp_bar_left,
                    sprites.fill.with_cropped_width(plate.hp_ratio),
                )?;
            } else {
                self.ui.bind_image(slot.tower_empty, None)?;
                self.ui.bind_image(slot.tower_frame, None)?;
                self.ui.bind_image(slot.hp_bar_left, None)?;
            }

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
                    margin_left: Some(lx0),
                    margin_top: Some(ly0),
                    width: Some((lx1 - lx0).max(LayoutUnit::px(1))),
                    height: Some((ly1 - ly0).max(LayoutUnit::px(1))),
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
            tower_empty,
            node("ProgressBar", "HPBar", &[], Vec::new()),
            node("DOTAHeroHealthBarTicks", "HPTicks", &[], Vec::new()),
            tower_frame,
        ],
    );
    let fg = node(
        "Panel",
        "HealthBarFG",
        &[],
        vec![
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
    let row = node("Panel", "PlateRow", &[], vec![icon, body]);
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
