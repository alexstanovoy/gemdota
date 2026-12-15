//! Stock Panorama world-space overhead healthbar pool (`dota_hud_hero_healthbars.vxml_c`
//! `HeroHealthBarRoot` snippet) and RTS drag-selection marquee (`selection_box.vcss_c`
//! `#DragSelectionBox`). Mounted on its own underlay `Ui` document so `MatchHud` remains
//! strictly incremental.
use crate::{
    Document, Error, HealthTicks, LayoutUnit, PanelId, PanelPlacement, Ratio, Stock, Ui, UiText,
    UiTime, Viewport, Work, stock::root,
};
use heatel::panorama::{Attribute, Panel as Xml, StyleInclude};

/// Maximum simultaneously displayed world-space unit overhead healthbars.
pub const MAX_WORLD_PLATES: usize = 64;

const HEALTHBARS_LAYOUT: &str = "panorama/layout/hud/dota_hud_hero_healthbars.vxml_c";
const HEALTHBARS_SNIPPET: &str = "HeroHealthBarRoot";
const SELECTION_BOX_CSS: &str = "s2r://panorama/styles/selection_box.css";
const SELECTION_BOX_CSS_COMPILED: &str = "panorama/styles/selection_box.vcss_c";

/// Team/ownership styling class mapped directly onto stock `dota_hud_hero_healthbars.vcss_c`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateAffiliation {
    LocalPlayer,
    Friendly,
    Enemy,
}

/// One projected world-space unit plate bound into a pooled `HeroHealthBarRoot` instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldPlate {
    /// Projected anchor point in physical Q26.6 screen coordinates (`[x_q6, y_q6]`).
    pub anchor_q6: [i32; 2],
    pub affiliation: PlateAffiliation,
    pub highlighted: bool,
    pub show_name: bool,
    pub name: Option<UiText>,
    pub hp_ratio: Ratio,
    pub mana_ratio: Option<Ratio>,
    pub status: Option<(UiText, Ratio)>,
    pub ticks: Option<HealthTicks>,
}

/// World-space underlay state for one frame: back-to-front sorted plates + optional marquee box.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldOverlayView<'a> {
    pub plates: &'a [WorldPlate],
    /// Marquee drag rectangle `[min_x_q6, min_y_q6, max_x_q6, max_y_q6]` in physical Q26.6 pixels.
    pub marquee_q6: Option<[i32; 4]>,
}

struct PlateSlot {
    root: PanelId,
    name_label: Option<PanelId>,
    status_label: Option<PanelId>,
    status_progress: Option<PanelId>,
    hp_damage_bar: Option<PanelId>,
    hp_bar: Option<PanelId>,
    ticks: Option<PanelId>,
    mana_bar: Option<PanelId>,
}

/// Retained stock Panorama document hosting world-space unit healthbars and the drag-selection box.
pub struct WorldBars {
    ui: Ui,
    plates: Vec<PlateSlot>,
    marquee: PanelId,
    plate_half_w: LayoutUnit,
    bar_bottom_local: LayoutUnit,
    bar_bottom_default: LayoutUnit,
}

impl WorldBars {
    /// Mount Dota 7029's stock `dota_hud_hero_healthbars.vxml_c` + `selection_box.vcss_c`
    /// into a dedicated underlay `Ui`. Returns `Err(Error::MissingLayout)` on packs cooked
    /// without HUD layouts.
    pub fn mount(mut stock: Stock<'_>) -> Result<Self, Error> {
        let mut layout = stock.layout_path(HEALTHBARS_LAYOUT)?;
        let snippet = layout
            .snippets
            .iter()
            .find(|s| s.name == HEALTHBARS_SNIPPET)
            .ok_or_else(|| Error::MissingSnippet(HEALTHBARS_SNIPPET.into()))?
            .panel
            .clone();
        if stock.has_asset(SELECTION_BOX_CSS_COMPILED) {
            layout.styles.push(StyleInclude {
                path: SELECTION_BOX_CSS.into(),
            });
        }
        let tree = root(&mut layout)?;
        for idx in 0..MAX_WORLD_PLATES {
            let mut plate = snippet.clone();
            plate.id = Some(format!("WorldPlate{idx}"));
            set_no_hit(&mut plate);
            tree.children.push(plate);
        }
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
        let mut ui = stock.mount(doc)?;

        let mut plates = Vec::with_capacity(MAX_WORLD_PLATES);
        for idx in 0..MAX_WORLD_PLATES {
            let root_id = ui.named(&format!("WorldPlate{idx}"))?;
            let name_label = ui.resolve(root_id, "NameLabel").ok();
            let status_label = ui.resolve(root_id, "StatusLabel").ok();
            let status_progress = ui.resolve(root_id, "StatusProgress").ok();
            let hp_damage_bar = ui.resolve(root_id, "HPDamageBar").ok();
            let hp_bar = ui.resolve(root_id, "HPBar").ok();
            let mana_bar = ui.resolve(root_id, "ManaBar").ok();
            let ticks = ui
                .descendants(root_id)?
                .iter()
                .find(|p| p.kind == "DOTAHeroHealthBarTicks")
                .map(|p| p.id);
            if let Some(dmg) = hp_damage_bar {
                ui.set_progress(dmg, Some(Ratio::ZERO))?;
            }
            if let Some(lbl) = name_label {
                ui.set_synth_native_text(lbl, None)?;
            }
            if let Some(lbl) = status_label {
                ui.set_synth_native_text(lbl, None)?;
            }
            plates.push(PlateSlot {
                root: root_id,
                name_label,
                status_label,
                status_progress,
                hp_damage_bar,
                hp_bar,
                ticks,
                mana_bar,
            });
        }
        let marquee = ui.named("DragSelectionBox")?;

        // Measure stock CSS anchor geometry from slot 0 (default and `.LocalPlayer` states)
        // so placement centering has zero hardcoded pixel offsets.
        ui.set_visible(marquee, false)?;
        for slot in plates.iter().skip(1) {
            ui.set_visible(slot.root, false)?;
        }
        let probe = plates[0].root;
        let probe_fg = ui.resolve(probe, "HealthBarFG").ok();
        ui.set_visible(probe, true)?;
        ui.toggle(probe, "LocalPlayer", false)?;
        ui.toggle(probe, "FriendlyTeam", true)?;
        ui.flush();
        let probe_rect = ui.panel(probe)?.geometry.rect;
        let plate_half_w = probe_rect.size[0].scaled(1, 2);
        let bar_bottom_default = probe_fg
            .and_then(|fg| ui.panel(fg).ok())
            .map_or(probe_rect.size[1], |p| {
                p.geometry.rect.end(1) - probe_rect.origin[1]
            });

        ui.toggle(probe, "LocalPlayer", true)?;
        ui.flush();
        let probe_rect_local = ui.panel(probe)?.geometry.rect;
        let bar_bottom_local = probe_fg
            .and_then(|fg| ui.panel(fg).ok())
            .map_or(probe_rect_local.size[1], |p| {
                p.geometry.rect.end(1) - probe_rect_local.origin[1]
            });

        ui.toggle(probe, "LocalPlayer", false)?;
        ui.toggle(probe, "FriendlyTeam", false)?;
        ui.set_visible(probe, false)?;
        ui.flush();

        Ok(Self {
            ui,
            plates,
            marquee,
            plate_half_w,
            bar_bottom_local,
            bar_bottom_default,
        })
    }

    pub fn ui(&self) -> &Ui {
        &self.ui
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        &mut self.ui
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
            let slot = &self.plates[idx];
            let Some(plate) = (idx < count).then(|| &view.plates[idx]) else {
                self.ui.set_visible(slot.root, false)?;
                continue;
            };
            self.ui.set_visible(slot.root, true)?;

            let is_local = plate.affiliation == PlateAffiliation::LocalPlayer;
            let is_friendly = plate.affiliation == PlateAffiliation::Friendly;
            let is_enemy = plate.affiliation == PlateAffiliation::Enemy;
            self.ui.toggle(slot.root, "LocalPlayer", is_local)?;
            self.ui
                .toggle(slot.root, "FriendlyTeam", is_friendly || is_local)?;
            self.ui.toggle(slot.root, "EnemyTeam", is_enemy)?;
            self.ui
                .toggle(slot.root, "Highlighted", plate.highlighted)?;
            self.ui
                .toggle(slot.root, "HideNameLabel", !plate.show_name || is_local)?;

            let [ax, ay] = viewport.point_q6(plate.anchor_q6[0], plate.anchor_q6[1]);
            let bottom = if is_local {
                self.bar_bottom_local
            } else {
                self.bar_bottom_default
            };
            self.ui.set_panel_placement(
                slot.root,
                PanelPlacement {
                    margin_left: Some(ax - self.plate_half_w),
                    margin_top: Some(ay - bottom),
                    ..PanelPlacement::default()
                },
            )?;

            if let Some(name_panel) = slot.name_label {
                let text = if plate.show_name && !is_local {
                    plate.name.clone()
                } else {
                    None
                };
                self.ui.set_synth_native_text(name_panel, text)?;
            }

            let has_status = plate.status.is_some();
            self.ui.toggle(slot.root, "StatusShown", has_status)?;
            if let Some((ref label_text, progress)) = plate.status {
                if let Some(st_label) = slot.status_label {
                    self.ui
                        .set_synth_native_text(st_label, Some(label_text.clone()))?;
                }
                if let Some(st_bar) = slot.status_progress {
                    self.ui.set_progress(st_bar, Some(progress))?;
                    self.ui.toggle(st_bar, "Hidden", false)?;
                }
            }

            if let Some(hp) = slot.hp_bar {
                self.ui.set_progress(hp, Some(plate.hp_ratio))?;
            }
            if let Some(dmg) = slot.hp_damage_bar {
                self.ui.set_progress(dmg, Some(Ratio::ZERO))?;
            }
            if let Some(ticks_panel) = slot.ticks {
                self.ui.set_health_ticks(ticks_panel, plate.ticks)?;
            }
            if let Some(mp) = slot.mana_bar {
                if let Some(ratio) = plate.mana_ratio
                    && !is_enemy
                {
                    self.ui.set_visible(mp, true)?;
                    self.ui.set_progress(mp, Some(ratio))?;
                } else {
                    self.ui.set_visible(mp, false)?;
                }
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
                    rotate_z: None,
                },
            )?;
        } else {
            self.ui.set_visible(self.marquee, false)?;
        }

        Ok(self.ui.flush())
    }
}

fn set_no_hit(node: &mut Xml) {
    if !node
        .attributes
        .iter()
        .any(|a| a.name.eq_ignore_ascii_case("hittest"))
    {
        node.attributes.push(Attribute {
            name: "hittest".into(),
            value: "false".into(),
        });
    }
    for child in &mut node.children {
        set_no_hit(child);
    }
}
