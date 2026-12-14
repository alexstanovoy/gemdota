//! Capability-driven Panorama Spectator / Replay Transport Bar (`DOTASpectatorOptions` +
//! `DOTAHUDReplayScrubber`). Shown strictly when `Authority` grants local pause, seek, or
//! multi-perspective switching — zero mode checks, 100% stock Panorama layouts and CSS.
use crate::{
    ActionId, DialogVar, Document, Error, Image, LayoutUnit, PanelId, Ratio, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::Attribute;

/// Supported speed step multipliers in quarters (`1 = 0.25x`, `2 = 0.5x`, `4 = 1x`, `8 = 2x`, `16 = 4x`).
pub const TRANSPORT_SPEED_QUARTERS: [u8; 5] = [1, 2, 4, 8, 16];
const SPEED_LABELS: [&str; 5] = ["0.25x", "0.5x", "1x", "2x", "4x"];

/// Displayed perspective state on the Panorama Transport Bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransportPerspective {
    Radiant,
    Dire,
    #[default]
    Spectator,
}

/// Complete capability-driven view model for `DOTASpectatorOptions` / `DOTAHUDReplayScrubber`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransportView {
    /// True iff `authority.pause == Local || authority.seek.is_some() || authority.perspectives.count() > 1`.
    pub visible: bool,
    /// User-collapsed state controlled by `#SpectatorOptionsVisibilityButton`.
    pub collapsed: bool,
    pub toggle_collapsed: Option<ActionId>,
    pub can_pause: bool,
    pub can_seek: bool,
    pub can_rate: bool,
    pub paused: bool,
    pub speed_quarters: u8,
    /// Normalized scrubber position `[0..=1]` across `[first_tick..=end_tick]`.
    pub progress: Option<Ratio>,
    pub perspective: TransportPerspective,
    pub allow_radiant: bool,
    pub allow_dire: bool,
    pub allow_spectator: bool,
    pub focus_name: Option<UiText>,
    pub focus_portrait: Option<Image>,
    pub play_pause: Option<ActionId>,
    pub skip_back_60: Option<ActionId>,
    pub skip_back_10: Option<ActionId>,
    pub skip_fwd_10: Option<ActionId>,
    pub skip_fwd_60: Option<ActionId>,
    pub speed_steps: [Option<ActionId>; 5],
    pub persp_radiant: Option<ActionId>,
    pub persp_dire: Option<ActionId>,
    pub persp_spectator: Option<ActionId>,
    pub scrubber: Option<ActionId>,
}

fn attr(name: &str, value: &str) -> Attribute {
    Attribute {
        name: name.into(),
        value: value.into(),
    }
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let Ok(mut options) = stock.layout("DOTASpectatorOptions") else {
        return Ok(());
    };
    if let Ok(scrubber) = stock.layout("DOTAHUDReplayScrubber") {
        doc.register(scrubber)?;
    }
    let tree = root(&mut options)?;
    if let Ok(fog_row) = element(tree, "FogRow") {
        fog_row
            .children
            .retain(|c| c.id.as_deref() != Some("FogDropDown"));
        let mut group = widget("Panel", "FogDropDown".into());
        group.attributes.push(attr(
            "style",
            "flow-children: right; width: fill-parent-flow( 1.0 );",
        ));
        for (id, token) in [
            ("FogRadiant", "#DOTA_SpectatorFOW_Radiant"),
            ("FogDire", "#DOTA_SpectatorFOW_Dire"),
            ("FogBoth", "#DOTA_SpectatorFOW_BothTeams"),
        ] {
            let mut btn = widget("Button", id.into());
            btn.classes.push("JumpAheadButton".into());
            btn.attributes.push(attr(
                "style",
                "width: fill-parent-flow( 1.0 ); height: 24px; margin-right: 4px; padding: 2px 4px;",
            ));
            let mut lbl = widget("Label", format!("{id}Label"));
            lbl.attributes.push(attr("text", token));
            btn.children.push(lbl);
            group.children.push(btn);
        }
        fog_row.children.push(group);
    }
    if let Ok(speed_center) = element(tree, "SpeedControlsCenter") {
        speed_center.children.clear();
        for (idx, label) in SPEED_LABELS.iter().enumerate() {
            let mut btn = widget("Button", format!("SpeedStep{idx}"));
            btn.classes.push("JumpAheadButton".into());
            btn.attributes.push(attr(
                "style",
                "width: 44px; height: 22px; margin-left: 2px; margin-right: 2px; padding: 2px 2px;",
            ));
            let mut lbl = widget("Label", format!("SpeedStep{idx}Label"));
            lbl.attributes.push(attr("text", label));
            btn.children.push(lbl);
            speed_center.children.push(btn);
        }
    }
    doc.register(options)
}

struct Panels {
    host: PanelId,
    visibility_button: Option<PanelId>,
    container: Option<PanelId>,
    status: PanelId,
    status_hero_icon: Option<PanelId>,
    camera_type: Option<DialogVar<UiText>>,
    camera_name: Option<DialogVar<UiText>>,
    playback: PanelId,
    play_button: PanelId,
    skip_back_60: Option<PanelId>,
    skip_back_10: Option<PanelId>,
    skip_fwd_10: Option<PanelId>,
    skip_fwd_60: Option<PanelId>,
    scrubber: Option<PanelId>,
    speed_buttons: [Option<PanelId>; 5],
    fog_radiant: Option<PanelId>,
    fog_dire: Option<PanelId>,
    fog_both: Option<PanelId>,
}

pub(super) struct Transport {
    panels: Option<Panels>,
    last: Option<TransportView>,
}

impl Transport {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let Ok(host) = ui.named("spectator_options") else {
            return Ok(Self {
                panels: None,
                last: None,
            });
        };
        let (Ok(status), Ok(playback), Ok(play_button)) = (
            ui.resolve(host, "SpectatorStatus"),
            ui.resolve(host, "PlaybackControls"),
            ui.resolve(host, "PlayButton"),
        ) else {
            return Ok(Self {
                panels: None,
                last: None,
            });
        };

        // Collapse non-transport stock clutter buttons so only wired controls render.
        for hidden_id in [
            "SpectatorCloseButton",
            "CameraRow",
            "SpectatorCount",
            "LiveSpectatorLabel",
            "SpectatorChatToggleButton",
            "MarkerNavigation",
            "OverwatchAutoPlayToggle",
            "GoLiveButton",
            "JumpAheadButton",
            "JumpAheadButtonDraftPhase",
            "ShowClipEditorButton",
            "PinOpenButton",
        ] {
            if let Ok(panel) = ui.resolve(host, hidden_id) {
                ui.set_visible(panel, false)?;
            }
        }
        let hidden_by_class: Vec<PanelId> = ui
            .descendants(host)?
            .iter()
            .filter(|desc| {
                desc.classes
                    .iter()
                    .any(|c| c == "OverwatchControls" || c == "BufferingIndicator")
            })
            .map(|desc| desc.id)
            .collect();
        for id in hidden_by_class {
            ui.set_visible(id, false)?;
        }

        let visibility_button = ui.resolve(host, "SpectatorOptionsVisibilityButton").ok();
        let container = ui.resolve(host, "SpectatorOptionsContainer").ok();
        let status_hero_icon = ui.resolve(status, "SpectatorStatusHeroIcon").ok();
        let camera_type = ui.text_var(status, "camera_type").ok();
        let camera_name = ui.text_var(status, "camera_name").ok();
        let skip_back_60 = ui.resolve(playback, "SkipBackward2Button").ok();
        let skip_back_10 = ui.resolve(playback, "SkipBackward1Button").ok();
        let skip_fwd_10 = ui.resolve(playback, "SkipForward1Button").ok();
        let skip_fwd_60 = ui.resolve(playback, "SkipForward2Button").ok();
        let scrubber = ui.resolve(playback, "TimeScrubSlider").ok();
        let speed_buttons =
            std::array::from_fn(|i| ui.resolve(playback, &format!("SpeedStep{i}")).ok());
        let fog_radiant = ui.resolve(host, "FogRadiant").ok();
        let fog_dire = ui.resolve(host, "FogDire").ok();
        let fog_both = ui.resolve(host, "FogBoth").ok();

        Ok(Self {
            panels: Some(Panels {
                host,
                visibility_button,
                container,
                status,
                status_hero_icon,
                camera_type,
                camera_name,
                playback,
                play_button,
                skip_back_60,
                skip_back_10,
                skip_fwd_10,
                skip_fwd_60,
                scrubber,
                speed_buttons,
                fog_radiant,
                fog_dire,
                fog_both,
            }),
            last: None,
        })
    }

    pub fn visible(&self) -> bool {
        self.last.as_ref().is_some_and(|v| v.visible)
    }

    pub fn panel(&self) -> Option<PanelId> {
        self.panels.as_ref().map(|p| p.host)
    }

    pub fn scrubber_panel(&self) -> Option<PanelId> {
        self.panels.as_ref().and_then(|p| p.scrubber)
    }

    /// Map a HUD layout point to a clamped `[0..=1]` seek ratio during an active scrub drag.
    pub fn scrubber_fraction(&self, ui: &Ui, point: [LayoutUnit; 2]) -> Option<Ratio> {
        let scrubber = self.scrubber_panel()?;
        let rect = ui.panel(scrubber).ok()?.geometry.rect;
        if rect.size[0] <= LayoutUnit::ZERO {
            return None;
        }
        let rel = (point[0] - rect.origin[0]).clamp(LayoutUnit::ZERO, rect.size[0]);
        Ratio::fraction(rel.raw() as u32, rect.size[0].raw() as u32)
    }

    /// Map a HUD layout point to a `[0..=1]` seek ratio only when the scrubber is visible
    /// and topmost under `ui.hit_test` (occluding overlays such as open Shop or modals block it).
    pub fn scrubber_hit_fraction(&self, ui: &Ui, point: [LayoutUnit; 2]) -> Option<Ratio> {
        if !self.visible() || self.last.as_ref().is_some_and(|v| v.collapsed) {
            return None;
        }
        let scrubber = self.scrubber_panel()?;
        let mut cursor = ui.hit_test(point);
        let mut hit_scrubber = false;
        while let Some(id) = cursor {
            if id == scrubber {
                hit_scrubber = true;
                break;
            }
            cursor = ui.panel(id).ok().and_then(|p| p.parent);
        }
        if !hit_scrubber {
            return None;
        }
        let rect = ui.panel(scrubber).ok()?.geometry.rect;
        if rect.size[0] <= LayoutUnit::ZERO || rect.size[1] <= LayoutUnit::ZERO {
            return None;
        }
        let rel = (point[0] - rect.origin[0]).clamp(LayoutUnit::ZERO, rect.size[0]);
        Ratio::fraction(rel.raw() as u32, rect.size[0].raw() as u32)
    }

    pub fn bind(
        &mut self,
        ui: &mut Ui,
        hud_root: PanelId,
        view: &TransportView,
    ) -> Result<(), Error> {
        let Some(p) = &self.panels else {
            return Ok(());
        };
        if self.last.as_ref() == Some(view) {
            return Ok(());
        }
        set_optional_class(ui.toggle(p.host, "Hidden", !view.visible))?;
        let persp_count = u8::from(view.allow_radiant)
            + u8::from(view.allow_dire)
            + u8::from(view.allow_spectator);
        set_optional_class(ui.toggle(
            hud_root,
            "IsLocalPlayerSpectatingAllTeams",
            view.visible && persp_count > 1,
        ))?;
        if !view.visible {
            self.last = Some(view.clone());
            return Ok(());
        }
        if let Some(btn) = p.visibility_button {
            set_optional_class(ui.toggle(btn, "Hidden", view.collapsed))?;
            ui.bind_action(btn, view.toggle_collapsed)?;
        }
        if let Some(container) = p.container {
            ui.set_visible(container, !view.collapsed)?;
        }
        if view.collapsed {
            self.last = Some(view.clone());
            return Ok(());
        }

        set_optional_class(ui.toggle(p.host, "ExpandBroadcastControls", persp_count > 1))?;
        let has_playback = view.can_pause || view.can_seek || view.can_rate;
        ui.set_visible(p.playback, has_playback)?;
        let show_expanded = view.can_seek || view.can_rate;
        set_optional_class(ui.toggle(p.host, "PinnedOpen", show_expanded))?;
        set_optional_class(ui.toggle(p.playback, "ShowExpandedPlaybackControls", show_expanded))?;
        set_optional_class(ui.toggle(p.host, "HideSpeedControls", !view.can_rate))?;

        // Status header: perspective color tint + focused hero icon & name.
        set_optional_class(ui.toggle(
            p.status,
            "FogBoth",
            view.perspective == TransportPerspective::Spectator,
        ))?;
        set_optional_class(ui.toggle(
            p.status,
            "FogRadiant",
            view.perspective == TransportPerspective::Radiant,
        ))?;
        set_optional_class(ui.toggle(
            p.status,
            "FogDire",
            view.perspective == TransportPerspective::Dire,
        ))?;
        set_optional_class(ui.toggle(
            p.status,
            "ShowStatusHeroIcon",
            view.focus_portrait.is_some(),
        ))?;
        set_optional_class(ui.toggle(p.status, "ShowStatusName", view.focus_name.is_some()))?;
        if let Some(icon) = p.status_hero_icon {
            ui.bind_image(icon, view.focus_portrait.clone())?;
        }
        if let Some(var) = &p.camera_type {
            let key = match view.perspective {
                TransportPerspective::Spectator => "DOTA_SpectatorFOW_BothTeams",
                TransportPerspective::Radiant => "DOTA_SpectatorFOW_Radiant",
                TransportPerspective::Dire => "DOTA_SpectatorFOW_Dire",
            };
            if let Ok(tok) = ui.token(key) {
                ui.set_text(var, UiText::Token(tok))?;
            }
        }
        if let Some(var) = &p.camera_name
            && let Some(name) = view.focus_name.clone()
        {
            ui.set_text(var, name)?;
        }

        // Perspective selector buttons filtered strictly by Authority::perspectives.
        for (btn, allowed, selected, action) in [
            (
                p.fog_radiant,
                view.allow_radiant,
                view.perspective == TransportPerspective::Radiant,
                view.persp_radiant,
            ),
            (
                p.fog_dire,
                view.allow_dire,
                view.perspective == TransportPerspective::Dire,
                view.persp_dire,
            ),
            (
                p.fog_both,
                view.allow_spectator,
                view.perspective == TransportPerspective::Spectator,
                view.persp_spectator,
            ),
        ] {
            if let Some(id) = btn {
                ui.set_visible(id, allowed)?;
                ui.set_selected(id, selected)?;
                ui.bind_action(id, allowed.then_some(action).flatten())?;
            }
        }

        // Play / Pause + Skip controls.
        ui.set_visible(p.play_button, view.can_pause)?;
        set_optional_class(ui.toggle(p.play_button, "Play", view.paused))?;
        set_optional_class(ui.toggle(p.play_button, "Pause", !view.paused))?;
        ui.bind_action(
            p.play_button,
            view.can_pause.then_some(view.play_pause).flatten(),
        )?;

        for (btn, action) in [
            (p.skip_back_60, view.skip_back_60),
            (p.skip_back_10, view.skip_back_10),
            (p.skip_fwd_10, view.skip_fwd_10),
            (p.skip_fwd_60, view.skip_fwd_60),
        ] {
            if let Some(id) = btn {
                ui.set_visible(id, view.can_seek)?;
                ui.bind_action(id, view.can_seek.then_some(action).flatten())?;
            }
        }

        // Timeline scrubber slider.
        if let Some(slider) = p.scrubber {
            ui.set_visible(slider, view.can_seek)?;
            ui.set_progress(slider, view.progress)?;
            ui.bind_action(slider, view.can_seek.then_some(view.scrubber).flatten())?;
        }

        // Speed step buttons (0.25x, 0.5x, 1x, 2x, 4x).
        for (idx, (&btn, &quarters)) in p
            .speed_buttons
            .iter()
            .zip(&TRANSPORT_SPEED_QUARTERS)
            .enumerate()
        {
            if let Some(id) = btn {
                ui.set_visible(id, view.can_rate)?;
                ui.set_selected(id, view.speed_quarters == quarters)?;
                ui.bind_action(id, view.can_rate.then_some(view.speed_steps[idx]).flatten())?;
            }
        }

        self.last = Some(view.clone());
        Ok(())
    }
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(other) => Err(other),
    }
}
