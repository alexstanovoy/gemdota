//! Menu, Settings, and Hero-Selection UI stage (Phase B3 Dashboard/Settings + SelectionScreen).
use crate::{
    ClientError,
    audio::AudioStage,
    hud::{DetectedOffscreen, OffscreenAvailability, UiSurface},
};
use dotaoss_proto::{Fixed, Role};
use gemdota2_assets::{Link, Texture};
use gemdota2_draw::{OverlayFrame, ResidencyKey, overlay::Publication};
use gemdota2_engine::api::{
    CameraRig, Chord, Gesture, Input, Instant, Keys, LobbyView, PaintRegion, Perspective, Phase,
    SelectionAction, SelectionScreen, action_hotkey,
};
use gemdota2_ui::{
    Locale, PanelId, PlayerText, Pointer, PointerEvent, Ui, UiTime, Viewport,
    menu::{
        Amount, Dashboard, FieldKind, LobbyRow, MenuAction, Page, Queue, SettingAction,
        SettingValue, Settings,
    },
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Target-neutral presentation mode choice mapped to `wgpu::PresentMode` inside `present`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentModeSetting {
    Fifo,
    FifoRelaxed,
    Mailbox,
    Immediate,
}

impl PresentModeSetting {
    #[must_use]
    pub const fn is_vsync(self) -> bool {
        matches!(self, Self::Fifo | Self::FifoRelaxed)
    }
}

/// Host capabilities exposed to Dashboard and Settings (e.g. Native vs Web).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuCapabilities {
    pub can_quit: bool,
    pub supported_present_modes: Vec<PresentModeSetting>,
}

impl Default for MenuCapabilities {
    fn default() -> Self {
        Self {
            can_quit: true,
            supported_present_modes: vec![PresentModeSetting::Fifo, PresentModeSetting::Immediate],
        }
    }
}

impl MenuCapabilities {
    /// Web host capabilities: quitting a browser tab and choosing swapchain PresentMode are hidden.
    #[must_use]
    pub fn web() -> Self {
        Self {
            can_quit: false,
            supported_present_modes: Vec::new(),
        }
    }

    #[must_use]
    pub fn can_toggle_vsync(&self) -> bool {
        self.vsync_on_mode().is_some() && self.vsync_off_mode().is_some()
    }

    #[must_use]
    pub fn vsync_on_mode(&self) -> Option<PresentModeSetting> {
        [PresentModeSetting::Fifo, PresentModeSetting::FifoRelaxed]
            .into_iter()
            .find(|m| self.supported_present_modes.contains(m))
    }

    #[must_use]
    pub fn vsync_off_mode(&self) -> Option<PresentModeSetting> {
        [PresentModeSetting::Immediate, PresentModeSetting::Mailbox]
            .into_iter()
            .find(|m| self.supported_present_modes.contains(m))
    }
}

/// Local recording entry shown in the Dashboard's Local Replays browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRecording {
    pub label: String,
    pub path: String,
    pub players: u16,
    pub capacity: u16,
}

/// Host-level command emitted by Dashboard or Settings controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCommand {
    Connect {
        address: String,
        name: String,
        role: Role,
    },
    LaunchPractice,
    OpenRecording {
        path: String,
        perspective: Perspective,
    },
    SetPresentMode(PresentModeSetting),
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsPointer {
    pub source: Pointer,
    pub gesture: Gesture,
    pub cursor: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DashboardView {
    Home,
    Play(Queue),
    Searching { started_at: Instant },
    Lobbies,
    Recordings,
    Room,
}

pub struct MenuStage {
    dashboard: Option<(Dashboard, UiSurface)>,
    settings: Option<(Settings, UiSurface)>,
    selection: Option<(SelectionScreen, UiSurface)>,
    locale: Option<Arc<Locale>>,
    capabilities: MenuCapabilities,
    present_mode: PresentModeSetting,
    settings_open: bool,
    popup_blur: bool,
    settings_needs_remount: bool,
    listening_key: Option<(PanelId, String)>,
    minimap_right: bool,
    view: DashboardView,
    dashboard_revision: u64,
    connect_address: String,
    player_name: String,
    recording_perspective: Perspective,
    recordings: Vec<LocalRecording>,
    commands: VecDeque<HostCommand>,
    rebind_errors: u64,
}

impl Default for MenuStage {
    fn default() -> Self {
        Self {
            dashboard: None,
            settings: None,
            selection: None,
            locale: None,
            capabilities: MenuCapabilities::default(),
            present_mode: PresentModeSetting::Fifo,
            settings_open: false,
            popup_blur: false,
            settings_needs_remount: false,
            listening_key: None,
            minimap_right: false,
            view: DashboardView::Home,
            dashboard_revision: 1,
            connect_address: "127.0.0.1:7420".to_owned(),
            player_name: "Player".to_owned(),
            recording_perspective: Perspective::Spectator,
            recordings: Vec::new(),
            commands: VecDeque::new(),
            rebind_errors: 0,
        }
    }
}

/// Filter predicate deciding which stock `PopupSettingsReborn` convars/binds are mounted.
#[must_use]
pub fn accept_setting_key(key: &str, caps: &MenuCapabilities) -> bool {
    match key {
        "VSyncToggle" => caps.can_toggle_vsync(),
        "volume"
        | "snd_gamevolume"
        | "snd_musicvolume"
        | "snd_voipvolume"
        | "snd_gamevoicevolume"
        | "dota_camera_edgemove"
        | "dota_camera_speed"
        | "dota_camera_disable_zoom"
        | "dota_camera_hold_select_to_follow"
        | "dota_minimap_position_option" => true,
        other => action_hotkey(other).is_some(),
    }
}

impl MenuStage {
    #[must_use]
    pub fn has_any(&self) -> bool {
        self.dashboard.is_some() || self.settings.is_some() || self.selection.is_some()
    }

    #[must_use]
    pub fn has_dashboard(&self) -> bool {
        self.dashboard.is_some()
    }

    #[must_use]
    pub fn has_settings(&self) -> bool {
        self.settings.is_some()
    }

    #[must_use]
    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    #[must_use]
    pub fn settings_open(&self) -> bool {
        self.settings_open && self.settings.is_some()
    }

    #[must_use]
    pub fn settings_needs_remount(&self) -> bool {
        self.settings_needs_remount
    }

    #[must_use]
    pub fn capabilities(&self) -> &MenuCapabilities {
        &self.capabilities
    }

    #[must_use]
    pub fn present_mode(&self) -> PresentModeSetting {
        self.present_mode
    }

    #[must_use]
    pub fn dashboard_view(&self) -> DashboardView {
        self.view
    }

    #[must_use]
    pub fn is_listening_for_key(&self) -> bool {
        self.listening_key.is_some()
    }

    pub fn set_capabilities(&mut self, caps: MenuCapabilities) {
        let vsync_changed = caps.can_toggle_vsync() != self.capabilities.can_toggle_vsync();
        self.capabilities = caps;
        if let Some(mode) = self
            .capabilities
            .vsync_on_mode()
            .or_else(|| self.capabilities.supported_present_modes.first().copied())
            && !self
                .capabilities
                .supported_present_modes
                .contains(&self.present_mode)
        {
            self.present_mode = mode;
        }
        if let Some((dash, _)) = &mut self.dashboard
            && dash.set_can_quit(self.capabilities.can_quit).is_ok()
        {
            dash.ui.flush();
        }
        if vsync_changed && self.settings.is_some() {
            self.settings_needs_remount = true;
        }
    }

    pub fn set_present_mode(&mut self, mode: PresentModeSetting) -> bool {
        if !self.capabilities.supported_present_modes.contains(&mode) {
            return false;
        }
        self.present_mode = mode;
        if let Some((settings, _)) = &mut self.settings
            && let Some(field) = settings.field_by_name("VSyncToggle").cloned()
            && settings
                .set(field.panel, SettingValue::Check(mode.is_vsync()))
                .is_ok()
        {
            settings.ui.flush();
        }
        true
    }

    pub fn set_connect_target(&mut self, address: String, name: String) {
        self.connect_address = address;
        self.player_name = name;
    }

    pub fn set_local_recordings(&mut self, items: Vec<LocalRecording>) {
        self.recordings = items;
        self.bump_dashboard_revision();
    }

    pub fn set_recording_perspective(&mut self, perspective: Perspective) {
        self.recording_perspective = perspective;
    }

    pub fn set_dashboard_view(&mut self, view: DashboardView) {
        if self.view != view {
            self.view = view;
            self.bump_dashboard_revision();
        }
    }

    pub fn set_dashboard_popup_blur(&mut self, blurred: bool) -> Result<(), ClientError> {
        self.popup_blur = blurred;
        if let Some((dash, _)) = &mut self.dashboard {
            dash.set_popup_blur(self.popup_blur || self.settings_open)
                .map_err(|e| ClientError::Ui(format!("dashboard blur: {e:?}")))?;
            dash.ui.flush();
        }
        Ok(())
    }

    pub fn open_settings(&mut self, open: bool) {
        let next = open && self.settings.is_some();
        if self.settings_open != next {
            self.settings_open = next;
            if !next {
                self.listening_key = None;
                if let Some((settings, _)) = &mut self.settings
                    && settings.set_listening(None).is_ok()
                {
                    settings.ui.flush();
                }
            }
            if let Some((dash, _)) = &mut self.dashboard
                && dash.set_popup_blur(self.popup_blur || next).is_ok()
            {
                dash.ui.flush();
            }
        }
    }

    pub fn select_settings_section(&mut self, section_id: &str) -> Result<bool, ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(false);
        };
        let Some(panel) = settings.section_by_name(section_id) else {
            return Ok(false);
        };
        settings
            .select(panel)
            .map_err(|e| ClientError::Ui(format!("settings section: {e:?}")))?;
        settings.ui.flush();
        Ok(true)
    }

    pub fn drain_commands(&mut self) -> Vec<HostCommand> {
        self.commands.drain(..).collect()
    }

    pub fn clear(&mut self) {
        self.dashboard = None;
        self.settings = None;
        self.selection = None;
        self.locale = None;
        self.settings_open = false;
        self.popup_blur = false;
        self.settings_needs_remount = false;
        self.listening_key = None;
    }

    pub fn mount_dashboard(
        &mut self,
        mut dash: Dashboard,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        dash.set_can_quit(self.capabilities.can_quit)
            .map_err(|e| ClientError::Ui(format!("dashboard quit cap: {e:?}")))?;
        dash.set_popup_blur(self.popup_blur || self.settings_open)
            .map_err(|e| ClientError::Ui(format!("dashboard blur: {e:?}")))?;
        dash.ui.flush();
        let mut surface = UiSurface::new(&dash.ui, Vec::new(), regions).map_err(ClientError::Ui)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.dashboard = Some((dash, surface));
        Ok(())
    }

    pub fn mount_settings(
        &mut self,
        settings: Settings,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let mut surface =
            UiSurface::new(&settings.ui, Vec::new(), regions).map_err(ClientError::Ui)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.settings = Some((settings, surface));
        self.settings_needs_remount = false;
        Ok(())
    }

    pub fn mount_selection(
        &mut self,
        screen: SelectionScreen,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let surface = UiSurface::new(screen.ui(), Vec::new(), regions).map_err(ClientError::Ui)?;
        self.selection = Some((screen, surface));
        Ok(())
    }

    pub fn mount_selection_with_textures(
        &mut self,
        screen: SelectionScreen,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let mut surface =
            UiSurface::new(screen.ui(), Vec::new(), regions).map_err(ClientError::Ui)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.selection = Some((screen, surface));
        Ok(())
    }

    pub fn set_locale(&mut self, locale: Arc<Locale>) {
        self.locale = Some(locale);
    }

    pub fn set_regions(
        &mut self,
        texture_regions: &[Option<PaintRegion>],
        regions: &BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.texture_regions = texture_regions.to_vec();
            surface.regions.extend(regions.clone());
            surface.invalidate(&dash.ui).map_err(ClientError::Ui)?;
        }
        if let Some((settings, surface)) = &mut self.settings {
            surface.texture_regions = texture_regions.to_vec();
            surface.regions.extend(regions.clone());
            surface.invalidate(&settings.ui).map_err(ClientError::Ui)?;
        }
        if let Some((selection, surface)) = &mut self.selection {
            surface.texture_regions = texture_regions.to_vec();
            surface.regions.extend(regions.clone());
            surface
                .invalidate(selection.ui())
                .map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    /// Synchronize every mounted Settings widget from live engine/audio/camera/key/GPU state.
    pub fn sync_settings_values(
        &mut self,
        camera: &CameraRig,
        audio: &AudioStage,
        keys: &Keys,
    ) -> Result<(), ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(());
        };
        let gains = audio.gains();
        let fields = settings.fields().to_vec();
        for field in fields {
            let val = match field.name.as_str() {
                "VSyncToggle" => Some(SettingValue::Check(self.present_mode.is_vsync())),
                "volume" => Some(SettingValue::Slider(Amount::from_millis(
                    gains.master as i32,
                ))),
                "snd_gamevolume" => {
                    Some(SettingValue::Slider(Amount::from_millis(gains.game as i32)))
                }
                "snd_musicvolume" => Some(SettingValue::Slider(Amount::from_millis(
                    gains.music as i32,
                ))),
                "snd_voipvolume" | "snd_gamevoicevolume" => Some(SettingValue::Slider(
                    Amount::from_millis(gains.voice as i32),
                )),
                "dota_camera_edgemove" => Some(SettingValue::Check(camera.edge_pan_enabled())),
                "dota_camera_disable_zoom" => Some(SettingValue::Check(!camera.zoom_enabled())),
                "dota_camera_hold_select_to_follow" => {
                    Some(SettingValue::Check(camera.hold_select_to_follow()))
                }
                "dota_camera_speed" => {
                    let speed = ((i64::from(camera.pan_speed().raw) * 1000) >> 16)
                        .clamp(2_000_000, 8_000_000) as i32;
                    Some(SettingValue::Slider(Amount::from_millis(speed)))
                }
                "dota_minimap_position_option" => {
                    Some(SettingValue::Choice(if self.minimap_right {
                        "1"
                    } else {
                        "0"
                    }))
                }
                other if field.kind == FieldKind::Key => {
                    let text = keys
                        .chord_for_action(other)
                        .and_then(|c| PlayerText::new(&c.display()).ok());
                    Some(SettingValue::Key(text))
                }
                _ => None,
            };
            if let Some(value) = val
                && settings.set(field.panel, value).is_err()
            {
                // Ignore values outside an authored slider range; caller stays authoritative.
                continue;
            }
        }
        settings.ui.flush();
        Ok(())
    }

    pub fn resize(&mut self, viewport: Viewport) {
        if let Some((dash, _)) = &mut self.dashboard {
            dash.resize(viewport);
        }
        if let Some((settings, _)) = &mut self.settings {
            settings.resize(viewport);
        }
        if let Some((screen, _)) = &mut self.selection {
            screen.resize(viewport);
        }
    }

    pub fn invalidate(&mut self) -> Result<(), ClientError> {
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.invalidate(&dash.ui).map_err(ClientError::Ui)?;
        }
        if let Some((settings, surface)) = &mut self.settings {
            surface.invalidate(&settings.ui).map_err(ClientError::Ui)?;
        }
        if let Some((screen, surface)) = &mut self.selection {
            surface.invalidate(screen.ui()).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    pub fn invalidate_dashboard(&mut self) -> Result<(), ClientError> {
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.invalidate(&dash.ui).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    pub fn invalidate_settings(&mut self) -> Result<(), ClientError> {
        if let Some((settings, surface)) = &mut self.settings {
            surface.invalidate(&settings.ui).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    pub fn invalidate_selection(&mut self) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.selection {
            surface.invalidate(screen.ui()).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn dashboard_ui(&self) -> Option<&Ui> {
        self.dashboard.as_ref().map(|(d, _)| &d.ui)
    }

    #[must_use]
    pub fn settings_ui(&self) -> Option<&Ui> {
        self.settings.as_ref().map(|(s, _)| &s.ui)
    }

    #[must_use]
    pub fn selection_ui(&self) -> Option<&Ui> {
        self.selection.as_ref().map(|(s, _)| s.ui())
    }

    pub fn selection_mut(&mut self) -> Option<&mut SelectionScreen> {
        self.selection.as_mut().map(|(s, _)| s)
    }

    #[must_use]
    pub fn active_ui(&self, phase: Phase) -> Option<&Ui> {
        if self.settings_open() {
            return self.settings_ui();
        }
        self.base_ui(phase)
    }

    /// Underlying menu UI behind an open modal (Dashboard or SelectionScreen), or `None` for match HUD.
    #[must_use]
    pub fn base_ui(&self, phase: Phase) -> Option<&Ui> {
        match phase {
            Phase::Selecting => self.selection_ui(),
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected => {
                self.dashboard_ui()
            }
            Phase::Starting | Phase::Playing | Phase::Ended(_) => None,
        }
    }

    pub fn present_settings(&mut self, at: Instant) -> Result<Option<&Ui>, ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(None);
        };
        settings
            .ui
            .present(UiTime::from_micros(at.nanos() / 1000))
            .map_err(|e| ClientError::Ui(format!("settings present: {e:?}")))?;
        Ok(Some(&settings.ui))
    }

    pub fn bind_selection_for_frame(
        &mut self,
        at: Instant,
        lobby: LobbyView<'_>,
    ) -> Result<Option<(&Ui, &UiSurface)>, ClientError> {
        let Some((screen, surface)) = &mut self.selection else {
            return Ok(None);
        };
        screen
            .bind(at, lobby)
            .map_err(|e| ClientError::Ui(format!("selection bind: {e:?}")))?;
        Ok(Some((screen.ui(), surface)))
    }

    pub fn bind_dashboard_for_frame(
        &mut self,
        at: Instant,
        phase: Phase,
        lobby: LobbyView<'_>,
    ) -> Result<Option<(&Ui, &UiSurface)>, ClientError> {
        let Some((dash, surface)) = &mut self.dashboard else {
            return Ok(None);
        };
        let ui_time = UiTime::from_micros(at.nanos() / 1000);
        let mode_tok = self
            .locale
            .as_ref()
            .and_then(|l| l.token("DotaOSS_Local_Replays").ok())
            .or_else(|| dash.ui.token("DotaOSS_Local_Replays").ok());
        let region_tok = self
            .locale
            .as_ref()
            .and_then(|l| l.token("DOTA_GoodGuys").ok())
            .or_else(|| dash.ui.token("DOTA_GoodGuys").ok());

        if phase == Phase::Lobby && !lobby.seats.is_empty() {
            let title = PlayerText::new(&self.connect_address)
                .unwrap_or_else(|_| PlayerText::new("Lobby").expect("valid lobby title"));
            let host = PlayerText::new(&self.player_name)
                .unwrap_or_else(|_| PlayerText::new("Host").expect("valid host name"));
            let room = lobby
                .local_room(title, host)
                .map_err(|e| ClientError::Ui(format!("lobby room: {e:?}")))?;
            dash.bind(ui_time, Page::Room(&room), self.dashboard_revision)
                .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
        } else {
            match self.view {
                DashboardView::Home => {
                    dash.bind(ui_time, Page::Home, self.dashboard_revision)
                        .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                }
                DashboardView::Play(q) => {
                    dash.bind(ui_time, Page::Play(q), self.dashboard_revision)
                        .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                }
                DashboardView::Searching { started_at } => {
                    let secs = at
                        .since(started_at)
                        .map_or(0, |d| (d.nanos() / 1_000_000_000) as i32);
                    dash.bind(
                        ui_time,
                        Page::Searching {
                            elapsed_seconds: secs,
                        },
                        self.dashboard_revision,
                    )
                    .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                }
                DashboardView::Lobbies => {
                    dash.bind(ui_time, Page::Lobbies, self.dashboard_revision)
                        .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                }
                DashboardView::Recordings => {
                    let rows: Vec<LobbyRow> =
                        if let (Some(mode), Some(region)) = (mode_tok, region_tok) {
                            self.recordings
                                .iter()
                                .take(16)
                                .filter_map(|rec| {
                                    let name = PlayerText::new(&rec.label).ok()?;
                                    Some(LobbyRow {
                                        name,
                                        players: rec.players,
                                        capacity: rec.capacity,
                                        mode: mode.clone(),
                                        region: region.clone(),
                                        locked: false,
                                    })
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                    dash.bind(ui_time, Page::Browser(&rows), self.dashboard_revision)
                        .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                }
                DashboardView::Room => {
                    let title = PlayerText::new(&self.connect_address)
                        .unwrap_or_else(|_| PlayerText::new("Lobby").expect("valid title"));
                    let host = PlayerText::new(&self.player_name)
                        .unwrap_or_else(|_| PlayerText::new("Host").expect("valid host"));
                    let room = lobby
                        .local_room(title, host)
                        .map_err(|e| ClientError::Ui(format!("lobby room: {e:?}")))?;
                    dash.bind(ui_time, Page::Room(&room), self.dashboard_revision)
                        .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                }
            }
        }
        Ok(Some((&dash.ui, surface)))
    }

    #[must_use]
    pub fn settings_regions(&self) -> Option<&BTreeMap<String, PaintRegion>> {
        self.settings.as_ref().map(|(_, s)| &s.regions)
    }

    #[must_use]
    pub fn active_texture_links(&self, phase: Phase) -> &[Link<Texture>] {
        if self.settings_open() {
            return self
                .settings
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links);
        }
        match phase {
            Phase::Selecting => self
                .selection
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links),
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected => self
                .dashboard
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links),
            Phase::Starting | Phase::Playing | Phase::Ended(_) => &[],
        }
    }

    #[must_use]
    pub fn publication(&self, phase: Phase) -> Option<&Publication> {
        if self.settings_open() {
            return self.settings.as_ref().map(|(_, s)| &s.publication);
        }
        match phase {
            Phase::Selecting => self.selection.as_ref().map(|(_, s)| &s.publication),
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected => {
                self.dashboard.as_ref().map(|(_, s)| &s.publication)
            }
            Phase::Starting | Phase::Playing | Phase::Ended(_) => None,
        }
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.dashboard.as_ref().map_or(0, |(_, s)| s.clamped_frames)
            + self.settings.as_ref().map_or(0, |(_, s)| s.clamped_frames)
            + self.selection.as_ref().map_or(0, |(_, s)| s.clamped_frames)
    }

    fn bump_dashboard_revision(&mut self) {
        self.dashboard_revision = self.dashboard_revision.wrapping_add(1).max(1);
    }

    /// Handle keyboard input when Settings modal (or keybind listener) is active.
    /// Returns `true` when the key edge was consumed by Settings.
    pub fn on_settings_key(
        &mut self,
        code: &str,
        modifiers: crate::Modifiers,
        down: bool,
        keys: &mut Keys,
        camera: &CameraRig,
        audio: &AudioStage,
    ) -> Result<bool, ClientError> {
        if !self.settings_open() {
            return Ok(false);
        }
        if !down {
            return Ok(true);
        }
        if code == "Escape" {
            if self.listening_key.take().is_some() {
                if let Some((settings, _)) = &mut self.settings {
                    settings
                        .set_listening(None)
                        .map_err(|e| ClientError::Ui(format!("settings unlisten: {e:?}")))?;
                    settings.ui.flush();
                }
            } else {
                self.open_settings(false);
            }
            return Ok(true);
        }
        if self.listening_key.is_some() {
            let Some(chord) =
                Chord::from_w3c_code(code, modifiers.alt, modifiers.ctrl, modifiers.shift)
            else {
                // Bare modifier keydowns (AltLeft, ControlLeft, ShiftLeft, etc.) keep
                // listening until an actual non-modifier key arrives.
                return Ok(true);
            };
            if let Some((_, name)) = self.listening_key.take()
                && keys.rebind_action(&name, chord).is_err()
            {
                self.rebind_errors = self.rebind_errors.saturating_add(1);
            }
            if let Some((settings, _)) = &mut self.settings {
                settings
                    .set_listening(None)
                    .map_err(|e| ClientError::Ui(format!("settings unlisten: {e:?}")))?;
            }
            self.sync_settings_values(camera, audio, keys)?;
            return Ok(true);
        }
        Ok(true)
    }

    /// Handle pointer input on the Settings modal.
    pub fn on_settings_pointer(
        &mut self,
        at: Instant,
        pointer: SettingsPointer,
        camera: &mut CameraRig,
        audio: &mut AudioStage,
        keys: &Keys,
    ) -> Result<(), ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(());
        };
        let pt = settings
            .ui
            .viewport()
            .point(pointer.cursor[0] as i32, pointer.cursor[1] as i32);
        let event = match pointer.gesture {
            Gesture::Down => PointerEvent::Down(pt),
            Gesture::Up => PointerEvent::Up(pt),
            Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
        };
        let result = settings
            .ui
            .pointer(
                UiTime::from_micros(at.nanos() / 1000),
                pointer.source,
                event,
            )
            .map_err(|e| ClientError::Ui(format!("settings pointer: {e:?}")))?;
        let Some(action) = result.activate.and_then(|t| settings.action(t)) else {
            return Ok(());
        };
        match action {
            SettingAction::Close => {
                self.open_settings(false);
            }
            SettingAction::Section(section) => {
                settings
                    .select(section)
                    .map_err(|e| ClientError::Ui(format!("settings select: {e:?}")))?;
                settings.ui.flush();
            }
            SettingAction::ClearSearch => {}
            SettingAction::Choose { field, option } => {
                let chosen = settings
                    .fields()
                    .iter()
                    .find(|f| f.panel == field)
                    .and_then(|f| {
                        if let FieldKind::Choice(opts) = &f.kind {
                            opts.iter()
                                .find(|(id, _)| *id == option)
                                .map(|(_, val)| (f.name.clone(), val.clone()))
                        } else {
                            None
                        }
                    });
                if let Some((name, val)) = chosen {
                    if name == "dota_minimap_position_option" {
                        self.minimap_right = val == "1";
                    }
                    self.sync_settings_values(camera, audio, keys)?;
                }
            }
            SettingAction::Change(panel) => {
                let field = settings.fields().iter().find(|f| f.panel == panel).cloned();
                let Some(field) = field else {
                    return Ok(());
                };
                match field.kind {
                    FieldKind::Key => {
                        self.listening_key = Some((panel, field.name.clone()));
                        settings
                            .set_listening(Some(panel))
                            .map_err(|e| ClientError::Ui(format!("settings listen: {e:?}")))?;
                        settings.ui.flush();
                    }
                    FieldKind::Check => match field.name.as_str() {
                        "VSyncToggle" => {
                            let target = if self.present_mode.is_vsync() {
                                self.capabilities.vsync_off_mode()
                            } else {
                                self.capabilities.vsync_on_mode()
                            };
                            if let Some(mode) = target {
                                self.present_mode = mode;
                                self.commands.push_back(HostCommand::SetPresentMode(mode));
                            }
                            self.sync_settings_values(camera, audio, keys)?;
                        }
                        "dota_camera_edgemove" => {
                            let next = !camera.edge_pan_enabled();
                            camera.set_edge_pan_enabled(at, next);
                            self.sync_settings_values(camera, audio, keys)?;
                        }
                        "dota_camera_disable_zoom" => {
                            let next_zoom_enabled = !camera.zoom_enabled();
                            camera.set_zoom_enabled(next_zoom_enabled);
                            self.sync_settings_values(camera, audio, keys)?;
                        }
                        "dota_camera_hold_select_to_follow" => {
                            let next = !camera.hold_select_to_follow();
                            camera.set_hold_select_to_follow(next);
                            self.sync_settings_values(camera, audio, keys)?;
                        }
                        _ => {}
                    },
                    FieldKind::Slider { .. } => {
                        if let Some(amount) = settings.slider_value_at(panel, pt) {
                            let millis = amount.millis().max(0) as u32;
                            match field.name.as_str() {
                                "volume" => {
                                    let mut g = audio.gains();
                                    g.master = millis.min(1000);
                                    audio.set_gains(g);
                                }
                                "snd_gamevolume" => {
                                    let mut g = audio.gains();
                                    g.game = millis.min(1000);
                                    audio.set_gains(g);
                                }
                                "snd_musicvolume" => {
                                    let mut g = audio.gains();
                                    g.music = millis.min(1000);
                                    audio.set_gains(g);
                                }
                                "snd_voipvolume" | "snd_gamevoicevolume" => {
                                    let mut g = audio.gains();
                                    g.voice = millis.min(1000);
                                    audio.set_gains(g);
                                }
                                "dota_camera_speed" => {
                                    let speed_int = (millis / 1000).clamp(2000, 8000) as i32;
                                    camera.set_pan_speed(at, Fixed::from_int(speed_int));
                                }
                                _ => {}
                            }
                            self.sync_settings_values(camera, audio, keys)?;
                        }
                    }
                    FieldKind::Choice(_) | FieldKind::DropDown => {}
                }
            }
        }
        Ok(())
    }

    /// Handle pointer input on the Dashboard (`Phase::Offline | Phase::Lobby`).
    pub fn on_dashboard_pointer(
        &mut self,
        at: Instant,
        phase: Phase,
        source: Pointer,
        gesture: Gesture,
        cursor: [u32; 2],
    ) -> Result<Option<Input>, ClientError> {
        let Some((dash, _)) = &mut self.dashboard else {
            return Ok(None);
        };
        let pt = dash.ui.viewport().point(cursor[0] as i32, cursor[1] as i32);
        let event = match gesture {
            Gesture::Down => PointerEvent::Down(pt),
            Gesture::Up => PointerEvent::Up(pt),
            Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
        };
        let result = dash
            .ui
            .pointer(UiTime::from_micros(at.nanos() / 1000), source, event)
            .map_err(|e| ClientError::Ui(format!("dashboard pointer: {e:?}")))?;
        let Some(action) = result.activate.and_then(|t| dash.action(t)) else {
            return Ok(None);
        };
        match action {
            MenuAction::Home => self.set_dashboard_view(DashboardView::Home),
            MenuAction::Settings => self.open_settings(true),
            MenuAction::Quit => {
                if self.capabilities.can_quit {
                    self.commands.push_back(HostCommand::Quit);
                }
            }
            MenuAction::ShowPlay => self.set_dashboard_view(DashboardView::Play(Queue::Online)),
            MenuAction::Select(queue) => self.set_dashboard_view(DashboardView::Play(queue)),
            MenuAction::Find(Queue::Online) => {
                self.set_dashboard_view(DashboardView::Searching { started_at: at });
                self.commands.push_back(HostCommand::Connect {
                    address: self.connect_address.clone(),
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
                if phase == Phase::Offline {
                    return Ok(Some(Input::Connect {
                        name: self.player_name.clone(),
                        role: Role::Player,
                    }));
                }
            }
            MenuAction::Find(Queue::Practice) => {
                self.commands.push_back(HostCommand::LaunchPractice);
            }
            MenuAction::CancelSearch => self.set_dashboard_view(DashboardView::Play(Queue::Online)),
            MenuAction::ShowLobbies => self.set_dashboard_view(DashboardView::Lobbies),
            MenuAction::Browse | MenuAction::Refresh => {
                self.set_dashboard_view(DashboardView::Recordings);
            }
            MenuAction::CreateLobby => {
                if phase == Phase::Lobby {
                    self.set_dashboard_view(DashboardView::Room);
                } else {
                    self.commands.push_back(HostCommand::LaunchPractice);
                }
            }
            MenuAction::JoinRow(idx) => {
                if let Some(rec) = self.recordings.get(usize::from(idx)) {
                    self.commands.push_back(HostCommand::OpenRecording {
                        path: rec.path.clone(),
                        perspective: self.recording_perspective,
                    });
                }
            }
            MenuAction::Leave => {
                self.set_dashboard_view(DashboardView::Home);
                if phase == Phase::Lobby {
                    return Ok(Some(Input::Leave));
                }
            }
            MenuAction::Seat(_) | MenuAction::Edit | MenuAction::Start => {}
        }
        Ok(None)
    }

    pub fn pointer_selection(
        &mut self,
        at: Instant,
        lobby: LobbyView<'_>,
        source: Pointer,
        gesture: Gesture,
        cursor: [u32; 2],
    ) -> Result<Option<Input>, ClientError> {
        let Some((screen, _)) = self.selection.as_mut() else {
            return Ok(None);
        };
        let pt = screen
            .ui()
            .viewport()
            .point(cursor[0] as i32, cursor[1] as i32);
        let event = match gesture {
            Gesture::Down => PointerEvent::Down(pt),
            Gesture::Up => PointerEvent::Up(pt),
            Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
        };
        match screen
            .pointer(at, lobby, source, event)
            .map_err(|e| ClientError::Ui(format!("selection pointer: {e:?}")))?
        {
            Some(SelectionAction::Submit(input)) => Ok(Some(input)),
            Some(SelectionAction::Settings) => {
                self.open_settings(true);
                Ok(None)
            }
            Some(SelectionAction::Dashboard) => {
                self.set_dashboard_view(DashboardView::Home);
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Refresh the currently active menu surface (`Settings` modal, `SelectionScreen`, or `Dashboard`).
    pub fn bind_and_refresh_active(
        &mut self,
        at: Instant,
        phase: Phase,
        lobby: LobbyView<'_>,
        page_keys: &[ResidencyKey],
        available: OffscreenAvailability,
    ) -> Result<Option<(OverlayFrame, DetectedOffscreen)>, ClientError> {
        if self.settings_open() {
            let Some((settings, surface)) = &mut self.settings else {
                return Ok(None);
            };
            settings
                .ui
                .present(UiTime::from_micros(at.nanos() / 1000))
                .map_err(|e| ClientError::Ui(format!("settings present: {e:?}")))?;
            let detected = surface
                .refresh_with_offscreen(&settings.ui, available)
                .map_err(ClientError::Ui)?;
            return Ok(Some((surface.overlay_frame(page_keys), detected)));
        }
        match phase {
            Phase::Selecting => {
                let Some((screen, surface)) = &mut self.selection else {
                    return Ok(None);
                };
                screen
                    .bind(at, lobby)
                    .map_err(|e| ClientError::Ui(format!("selection bind: {e:?}")))?;
                let detected = surface
                    .refresh_with_offscreen(screen.ui(), available)
                    .map_err(ClientError::Ui)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected => {
                let Some((dash, surface)) = &mut self.dashboard else {
                    return Ok(None);
                };
                let ui_time = UiTime::from_micros(at.nanos() / 1000);
                let mode_tok = self
                    .locale
                    .as_ref()
                    .and_then(|l| l.token("DotaOSS_Local_Replays").ok())
                    .or_else(|| dash.ui.token("DotaOSS_Local_Replays").ok());
                let region_tok = self
                    .locale
                    .as_ref()
                    .and_then(|l| l.token("DOTA_GoodGuys").ok())
                    .or_else(|| dash.ui.token("DOTA_GoodGuys").ok());

                if phase == Phase::Lobby && !lobby.seats.is_empty() {
                    let title = PlayerText::new(&self.connect_address)
                        .unwrap_or_else(|_| PlayerText::new("Lobby").expect("valid lobby title"));
                    let host = PlayerText::new(&self.player_name)
                        .unwrap_or_else(|_| PlayerText::new("Host").expect("valid host name"));
                    let room = lobby
                        .local_room(title, host)
                        .map_err(|e| ClientError::Ui(format!("lobby room: {e:?}")))?;
                    dash.bind(ui_time, Page::Room(&room), self.dashboard_revision)
                        .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                } else {
                    match self.view {
                        DashboardView::Home => {
                            dash.bind(ui_time, Page::Home, self.dashboard_revision)
                                .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                        }
                        DashboardView::Play(q) => {
                            dash.bind(ui_time, Page::Play(q), self.dashboard_revision)
                                .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                        }
                        DashboardView::Searching { started_at } => {
                            let secs = at
                                .since(started_at)
                                .map_or(0, |d| (d.nanos() / 1_000_000_000) as i32);
                            dash.bind(
                                ui_time,
                                Page::Searching {
                                    elapsed_seconds: secs,
                                },
                                self.dashboard_revision,
                            )
                            .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                        }
                        DashboardView::Lobbies => {
                            dash.bind(ui_time, Page::Lobbies, self.dashboard_revision)
                                .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                        }
                        DashboardView::Recordings => {
                            let rows: Vec<LobbyRow> =
                                if let (Some(mode), Some(region)) = (mode_tok, region_tok) {
                                    self.recordings
                                        .iter()
                                        .take(16)
                                        .filter_map(|rec| {
                                            let name = PlayerText::new(&rec.label).ok()?;
                                            Some(LobbyRow {
                                                name,
                                                players: rec.players,
                                                capacity: rec.capacity,
                                                mode: mode.clone(),
                                                region: region.clone(),
                                                locked: false,
                                            })
                                        })
                                        .collect()
                                } else {
                                    Vec::new()
                                };
                            dash.bind(ui_time, Page::Browser(&rows), self.dashboard_revision)
                                .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                        }
                        DashboardView::Room => {
                            let title = PlayerText::new(&self.connect_address)
                                .unwrap_or_else(|_| PlayerText::new("Lobby").expect("valid title"));
                            let host = PlayerText::new(&self.player_name)
                                .unwrap_or_else(|_| PlayerText::new("Host").expect("valid host"));
                            let room = lobby
                                .local_room(title, host)
                                .map_err(|e| ClientError::Ui(format!("lobby room: {e:?}")))?;
                            dash.bind(ui_time, Page::Room(&room), self.dashboard_revision)
                                .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
                        }
                    }
                }
                let detected = surface
                    .refresh_with_offscreen(&dash.ui, available)
                    .map_err(ClientError::Ui)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            Phase::Starting | Phase::Playing | Phase::Ended(_) => Ok(None),
        }
    }
}
