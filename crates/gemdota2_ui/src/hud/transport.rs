//! Capability-driven Panorama Spectator / Replay Transport Bar (`DOTASpectatorOptions` +
//! `DOTAHUDReplayScrubber`). Shown strictly when `Authority` grants local pause, seek, or
//! multi-perspective switching — zero mode checks, 100% stock Panorama layouts and CSS.
use crate::{
    ActionId, DialogVar, Document, Error, Image, LayoutUnit, PanelId, Ratio, Stock, Ui, UiText,
    style::decimal,
};

/// Supported speed step multipliers in quarters (`1 = 0.25x`, `2 = 0.5x`, `4 = 1x`, `8 = 2x`, `16 = 4x`).
pub const TRANSPORT_SPEED_QUARTERS: [u8; 5] = [1, 2, 4, 8, 16];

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
    /// True when following a player's camera perspective; false for Free Camera.
    pub player_perspective: bool,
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
    pub speed_less: Option<ActionId>,
    pub speed_more: Option<ActionId>,
    pub speed_steps: [Option<ActionId>; 5],
    pub persp_radiant: Option<ActionId>,
    pub persp_dire: Option<ActionId>,
    pub persp_spectator: Option<ActionId>,
    pub scrubber: Option<ActionId>,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let Ok(options) = stock.layout("DOTASpectatorOptions") else {
        return Ok(());
    };
    if let Ok(scrubber) = stock.layout("DOTAHUDReplayScrubber") {
        doc.register(scrubber)?;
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
    speed_less: Option<PanelId>,
    speed_more: Option<PanelId>,
    speed_dropdown: Option<PanelId>,
    speed_options: [Option<PanelId>; 5],
    fog_dropdown: Option<PanelId>,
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
        let speed_less = ui
            .resolve(playback, "SpeedLess")
            .ok()
            .and_then(|icon| ui.panel(icon).ok()?.parent);
        let speed_more = ui
            .resolve(playback, "SpeedMore")
            .ok()
            .and_then(|icon| ui.panel(icon).ok()?.parent);
        let speed_dropdown = ui.resolve(playback, "SpeedDropdown").ok();

        let mut speed_options = [None; 5];
        if let Some(dd) = speed_dropdown
            && let Ok(opts) = ui.dropdown_options(dd).map(|s| s.to_vec())
        {
            for opt in opts {
                let quarters = ui
                    .panel(opt)
                    .ok()
                    .and_then(|p| p.attr("speed"))
                    .and_then(parse_speed_quarters);
                if let Some(q) = quarters
                    && let Some(idx) = TRANSPORT_SPEED_QUARTERS.iter().position(|&v| v == q)
                {
                    speed_options[idx] = Some(opt);
                } else {
                    ui.set_visible(opt, false)?;
                }
            }
        }

        let fog_dropdown = ui.resolve(host, "FogDropDown").ok();
        let fog_menu = fog_dropdown.and_then(|dd| ui.dropdown_menu(dd).ok());
        let fog_radiant = fog_menu.and_then(|m| ui.resolve(m, "FogRadiant").ok());
        let fog_dire = fog_menu.and_then(|m| ui.resolve(m, "FogDire").ok());
        let fog_both = fog_menu.and_then(|m| ui.resolve(m, "FogBoth").ok());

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
                speed_less,
                speed_more,
                speed_dropdown,
                speed_options,
                fog_dropdown,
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

        // Status header: perspective color tint, camera mode, and focused hero icon & name.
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
            let key = if view.player_perspective {
                "dota_spectatormode_playerview"
            } else {
                "dota_spectatormode_freecam"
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

        // Stock <DropDown id="FogDropDown"> options filtered strictly by Authority::perspectives.
        for (opt, allowed, action) in [
            (p.fog_radiant, view.allow_radiant, view.persp_radiant),
            (p.fog_dire, view.allow_dire, view.persp_dire),
            (p.fog_both, view.allow_spectator, view.persp_spectator),
        ] {
            if let Some(id) = opt {
                ui.set_visible(id, allowed)?;
                ui.bind_action(id, allowed.then_some(action).flatten())?;
            }
        }
        if let Some(dd) = p.fog_dropdown {
            let active = match view.perspective {
                TransportPerspective::Radiant => p.fog_radiant,
                TransportPerspective::Dire => p.fog_dire,
                TransportPerspective::Spectator => p.fog_both,
            };
            if let Some(opt) = active {
                ui.set_dropdown_selected(dd, opt)?;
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

        // Stock SpeedLessButton + SpeedDropdown + SpeedMoreButton.
        if let Some(btn) = p.speed_less {
            let can_step = view.can_rate && view.speed_quarters > TRANSPORT_SPEED_QUARTERS[0];
            ui.set_visible(btn, view.can_rate)?;
            ui.set_enabled(btn, can_step)?;
            ui.bind_action(btn, can_step.then_some(view.speed_less).flatten())?;
        }
        if let Some(btn) = p.speed_more {
            let max_q = TRANSPORT_SPEED_QUARTERS[TRANSPORT_SPEED_QUARTERS.len() - 1];
            let can_step = view.can_rate && view.speed_quarters < max_q;
            ui.set_visible(btn, view.can_rate)?;
            ui.set_enabled(btn, can_step)?;
            ui.bind_action(btn, can_step.then_some(view.speed_more).flatten())?;
        }
        if let Some(dd) = p.speed_dropdown {
            ui.set_visible(dd, view.can_rate)?;
            let mut active_opt = None;
            for (idx, (&opt, &quarters)) in p
                .speed_options
                .iter()
                .zip(&TRANSPORT_SPEED_QUARTERS)
                .enumerate()
            {
                if let Some(id) = opt {
                    ui.set_visible(id, view.can_rate)?;
                    ui.bind_action(id, view.can_rate.then_some(view.speed_steps[idx]).flatten())?;
                    if view.speed_quarters == quarters {
                        active_opt = Some(id);
                    }
                }
            }
            if let Some(opt) = active_opt {
                ui.set_dropdown_selected(dd, opt)?;
            }
        }

        self.last = Some(view.clone());
        Ok(())
    }
}

fn parse_speed_quarters(raw: &str) -> Option<u8> {
    let hundredths = decimal(raw.trim(), 100, 1)?;
    if hundredths <= 0 || (hundredths * 4) % 100 != 0 {
        return None;
    }
    u8::try_from((hundredths * 4) / 100).ok()
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(other) => Err(other),
    }
}
