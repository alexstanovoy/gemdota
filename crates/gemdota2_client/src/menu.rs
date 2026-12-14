//! Menu, Settings, and Hero-Selection UI stage (Original-`gemdota` 5-page Panorama Menu,
//! 4-tab Modal Settings, and Hero Pick / Captains Mode SelectionScreen).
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
        ActiveMatchDock, Amount, Dashboard, DashboardState, FieldKind, LadderFilter, LadderRow,
        LobbiesTab, LobbyRow, MenuAction, MenuPage, ProfileTab, QueueCard, RecordingRow,
        SettingAction, SettingValue, Settings,
    },
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

/// Upper bound on host commands buffered between frames so unhandled commands never grow unbounded.
pub const MAX_HOST_COMMANDS: usize = 64;
const MAX_NAV_HISTORY: usize = 32;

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
    pub can_open_local_recordings: bool,
    pub local_server_address: Option<String>,
    pub supported_present_modes: Vec<PresentModeSetting>,
}

impl Default for MenuCapabilities {
    fn default() -> Self {
        Self {
            can_quit: true,
            can_open_local_recordings: true,
            local_server_address: None,
            supported_present_modes: vec![PresentModeSetting::Fifo, PresentModeSetting::Immediate],
        }
    }
}

impl MenuCapabilities {
    /// Web host capabilities: quitting, swapchain PresentMode, and local filesystem recordings are disabled.
    #[must_use]
    pub fn web() -> Self {
        Self {
            can_quit: false,
            can_open_local_recordings: false,
            local_server_address: None,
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

/// Local `.drp` recording entry shown in Profile -> Match History & Local Replays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalRecording {
    pub label: String,
    pub path: String,
    pub players: u16,
    pub capacity: u16,
    pub compatible: bool,
    pub status_note: Option<String>,
}

impl LocalRecording {
    #[must_use]
    pub fn compatible(label: String, path: String, players: u16, capacity: u16) -> Self {
        Self {
            label,
            path,
            players,
            capacity,
            compatible: true,
            status_note: None,
        }
    }
}

/// Host-level command emitted by Dashboard or Settings controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostCommand {
    Connect {
        address: String,
        name: String,
        role: Role,
    },
    Disconnect,
    LaunchPractice,
    RefreshRecordings,
    OpenRecording {
        path: String,
        perspective: Perspective,
    },
    SetPresentMode(PresentModeSetting),
    Quit,
}

/// Session-lifecycle outcome requested by a Dashboard pointer activation.
#[derive(Debug)]
pub enum DashboardOutcome {
    None,
    ResetOffline,
    ResetAndConnect { name: String, role: Role },
    LeaveAndDisconnect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsPointer {
    pub source: Pointer,
    pub gesture: Gesture,
    pub cursor: [u32; 2],
}

/// Active custom Panorama Dashboard page/view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DashboardView {
    Home,
    Heroes,
    Lobbies(LobbiesTab),
    Profile(ProfileTab),
    Ladder,
    Room,
}

impl DashboardView {
    #[must_use]
    pub const fn page(self) -> MenuPage {
        match self {
            Self::Home => MenuPage::Home,
            Self::Heroes => MenuPage::Heroes,
            Self::Lobbies(_) | Self::Room => MenuPage::Lobbies,
            Self::Profile(_) => MenuPage::Profile,
            Self::Ladder => MenuPage::Ladder,
        }
    }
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
    history: Vec<DashboardView>,
    history_cursor: usize,
    dashboard_revision: u64,
    connect_address: String,
    player_name: String,
    searching: Option<(QueueCard, Instant)>,
    options_popover: Option<QueueCard>,
    allow_bots: bool,
    status_message: Option<String>,
    status_is_error: bool,
    local_mode_all_pick: bool,
    ladder_mode_all_pick: bool,
    ladder_filter: LadderFilter,
    ladder_page: u32,
    ladder_rows: Vec<LadderRow>,
    hero_count: usize,
    selected_hero: Option<usize>,
    hero_search: String,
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
            history: vec![DashboardView::Home],
            history_cursor: 0,
            dashboard_revision: 1,
            connect_address: "127.0.0.1:7420".to_owned(),
            player_name: "Player".to_owned(),
            searching: None,
            options_popover: None,
            allow_bots: true,
            status_message: None,
            status_is_error: false,
            local_mode_all_pick: false,
            ladder_mode_all_pick: false,
            ladder_filter: LadderFilter::Players,
            ladder_page: 1,
            ladder_rows: Vec::new(),
            hero_count: 0,
            selected_hero: None,
            hero_search: String::new(),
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

    #[must_use]
    pub fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    #[must_use]
    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    #[must_use]
    pub fn status_is_error(&self) -> bool {
        self.status_is_error
    }

    #[must_use]
    pub fn pending_command_count(&self) -> usize {
        self.commands.len()
    }

    /// Surface a connection or host error (including `BuildMismatch`) into the menu status UI,
    /// immediately exiting any in-progress search state instead of staying stuck in "Searching".
    pub fn report_connection_error(&mut self, reason: impl Into<String>) {
        self.searching = None;
        let text = reason.into();
        let formatted = if text.starts_with("Disconnected:") {
            text
        } else {
            format!("Disconnected: {text}")
        };
        self.status_message = Some(formatted);
        self.status_is_error = true;
        self.bump_dashboard_revision();
    }

    pub fn set_notice(&mut self, notice: impl Into<String>, is_error: bool) {
        self.status_message = Some(notice.into());
        self.status_is_error = is_error;
        self.bump_dashboard_revision();
    }

    fn push_command(&mut self, cmd: HostCommand) {
        if self.commands.len() >= MAX_HOST_COMMANDS {
            self.commands.pop_front();
        }
        self.commands.push_back(cmd);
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
        self.bump_dashboard_revision();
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
        self.bump_dashboard_revision();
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
            self.history.truncate(self.history_cursor + 1);
            if self.history.last().copied() != Some(view) {
                self.history.push(view);
                if self.history.len() > MAX_NAV_HISTORY {
                    self.history.remove(0);
                }
                self.history_cursor = self.history.len().saturating_sub(1);
            }
            self.options_popover = None;
            self.bump_dashboard_revision();
        }
    }

    fn navigate_back(&mut self) {
        if self.history_cursor > 0 {
            self.history_cursor -= 1;
            self.view = self.history[self.history_cursor];
            self.options_popover = None;
            self.bump_dashboard_revision();
        }
    }

    fn navigate_forward(&mut self) {
        if self.history_cursor + 1 < self.history.len() {
            self.history_cursor += 1;
            self.view = self.history[self.history_cursor];
            self.options_popover = None;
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
        self.searching = None;
        self.commands.clear();
        self.hero_count = 0;
    }

    pub fn on_transport_closed(&mut self, reason: Option<String>) {
        self.searching = None;
        if let Some(msg) = reason {
            self.status_message = Some(msg);
            self.status_is_error = true;
        }
        self.bump_dashboard_revision();
    }

    pub fn clear_searching(&mut self) {
        if self.searching.take().is_some() {
            self.bump_dashboard_revision();
        }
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
        let hero_count = dash
            .ui
            .panels()
            .iter()
            .filter(|p| p.name.as_deref().is_some_and(|n| n.starts_with("Card")))
            .count();
        self.hero_count = hero_count;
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

    pub fn dashboard_ui_mut(&mut self) -> Option<&mut Ui> {
        self.dashboard.as_mut().map(|(d, _)| &mut d.ui)
    }

    #[must_use]
    pub fn settings_ui(&self) -> Option<&Ui> {
        self.settings.as_ref().map(|(s, _)| &s.ui)
    }

    pub fn settings_ui_mut(&mut self) -> Option<&mut Ui> {
        self.settings.as_mut().map(|(s, _)| &mut s.ui)
    }

    #[must_use]
    pub fn selection_ui(&self) -> Option<&Ui> {
        self.selection.as_ref().map(|(s, _)| s.ui())
    }

    pub fn selection_ui_mut(&mut self) -> Option<&mut Ui> {
        self.selection.as_mut().map(|(s, _)| s.ui_mut())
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

    pub fn active_ui_mut(&mut self, phase: Phase) -> Option<&mut Ui> {
        if self.settings_open() {
            return self.settings_ui_mut();
        }
        self.base_ui_mut(phase)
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

    pub fn base_ui_mut(&mut self, phase: Phase) -> Option<&mut Ui> {
        match phase {
            Phase::Selecting => self.selection_ui_mut(),
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected => {
                self.dashboard_ui_mut()
            }
            Phase::Starting | Phase::Playing | Phase::Ended(_) => None,
        }
    }

    /// Propagate newly resident pack image display dimensions into every mounted menu `Ui`,
    /// invalidating any screen whose dimensions changed.
    pub fn sync_stock_image_sizes(
        &mut self,
        pack: &gemdota2_assets::Pack,
        assets: &gemdota2_assets::Assets,
        shared: Option<&crate::hydrate::PanoramaShared>,
    ) -> Result<bool, ClientError> {
        let mut changed = false;
        if let Some((dash, surface)) = &mut self.dashboard
            && crate::hydrate::register_ui_stock_image_sizes(pack, assets, &mut dash.ui, shared)
        {
            surface.invalidate(&dash.ui).map_err(ClientError::Ui)?;
            changed = true;
        }
        if let Some((settings, surface)) = &mut self.settings
            && crate::hydrate::register_ui_stock_image_sizes(pack, assets, &mut settings.ui, shared)
        {
            surface.invalidate(&settings.ui).map_err(ClientError::Ui)?;
            changed = true;
        }
        if let Some((selection, surface)) = &mut self.selection
            && crate::hydrate::register_ui_stock_image_sizes(
                pack,
                assets,
                selection.ui_mut(),
                shared,
            )
        {
            surface
                .invalidate(selection.ui())
                .map_err(ClientError::Ui)?;
            changed = true;
        }
        Ok(changed)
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
        let recording_rows: Vec<RecordingRow> = if let Some(mode) = mode_tok {
            self.recordings
                .iter()
                .take(16)
                .filter_map(|rec| {
                    let label = PlayerText::new(&rec.label).ok()?;
                    let note = rec
                        .status_note
                        .as_deref()
                        .and_then(|s| PlayerText::new(s).ok());
                    Some(RecordingRow {
                        label,
                        mode: mode.clone(),
                        players: rec.players,
                        capacity: rec.capacity,
                        compatible: rec.compatible,
                        note,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        let room = if phase == Phase::Lobby && !lobby.seats.is_empty() {
            let title = PlayerText::new(&self.connect_address)
                .unwrap_or_else(|_| PlayerText::new("Lobby").expect("valid lobby title"));
            let host = PlayerText::new(&self.player_name)
                .unwrap_or_else(|_| PlayerText::new("Host").expect("valid host name"));
            Some(
                lobby
                    .local_room(title, host)
                    .map_err(|e| ClientError::Ui(format!("lobby room: {e:?}")))?,
            )
        } else if self.view == DashboardView::Room {
            let title = PlayerText::new(&self.connect_address)
                .unwrap_or_else(|_| PlayerText::new("Lobby").expect("valid title"));
            let host = PlayerText::new(&self.player_name)
                .unwrap_or_else(|_| PlayerText::new("Host").expect("valid host"));
            Some(
                lobby
                    .local_room(title, host)
                    .map_err(|e| ClientError::Ui(format!("lobby room: {e:?}")))?,
            )
        } else {
            None
        };

        let active_match = match phase {
            Phase::Disconnected => ActiveMatchDock::Disconnected,
            _ => ActiveMatchDock::Idle,
        };
        let searching = self.searching.map(|(card, started_at)| {
            let secs = at
                .since(started_at)
                .map_or(0, |d| (d.nanos() / 1_000_000_000) as i32);
            (card, secs)
        });
        let player_name = PlayerText::new(&self.player_name)
            .unwrap_or_else(|_| PlayerText::new("Player").expect("valid default name"));
        let connect_address = PlayerText::new(&self.connect_address)
            .unwrap_or_else(|_| PlayerText::new("127.0.0.1:7420").expect("valid address"));
        let local_server = self
            .capabilities
            .local_server_address
            .as_deref()
            .and_then(|s| PlayerText::new(s).ok());
        let status_message = self
            .status_message
            .as_deref()
            .and_then(|s| PlayerText::new(s).ok());

        let (page, lobbies_tab, profile_tab) = match self.view {
            DashboardView::Home => (MenuPage::Home, LobbiesTab::Service, ProfileTab::History),
            DashboardView::Heroes => (MenuPage::Heroes, LobbiesTab::Service, ProfileTab::History),
            DashboardView::Lobbies(tab) => (MenuPage::Lobbies, tab, ProfileTab::History),
            DashboardView::Room => (MenuPage::Lobbies, LobbiesTab::Service, ProfileTab::History),
            DashboardView::Profile(tab) => (MenuPage::Profile, LobbiesTab::Service, tab),
            DashboardView::Ladder => (MenuPage::Ladder, LobbiesTab::Service, ProfileTab::History),
        };
        let effective_page = if room.is_some() && phase == Phase::Lobby {
            MenuPage::Lobbies
        } else {
            page
        };
        let empty_lobbies: &[LobbyRow] = &[];
        let state = DashboardState {
            page: effective_page,
            can_back: self.history_cursor > 0,
            can_forward: self.history_cursor + 1 < self.history.len(),
            player_name,
            connect_address,
            local_server,
            searching,
            options_popover: self.options_popover,
            allow_bots: self.allow_bots,
            status_message,
            status_is_error: self.status_is_error,
            active_match,
            lobbies_tab,
            local_mode_all_pick: self.local_mode_all_pick,
            lobbies: empty_lobbies,
            room: room.as_ref(),
            profile_tab,
            recordings: &recording_rows,
            ladder_mode_all_pick: self.ladder_mode_all_pick,
            ladder_filter: self.ladder_filter,
            ladder_rows: &self.ladder_rows,
            ladder_page: self.ladder_page,
            selected_hero: self.selected_hero,
            hero_search: &self.hero_search,
        };
        let effective_revision =
            dashboard_effective_revision(self.dashboard_revision, phase, searching, lobby);
        dash.bind(ui_time, &state, effective_revision)
            .map_err(|e| ClientError::Ui(format!("dashboard bind: {e:?}")))?;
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

    #[must_use]
    pub fn complex_clip_fallbacks(&self) -> u64 {
        self.dashboard
            .as_ref()
            .map_or(0, |(_, s)| s.complex_clip_fallbacks)
            + self
                .settings
                .as_ref()
                .map_or(0, |(_, s)| s.complex_clip_fallbacks)
            + self
                .selection
                .as_ref()
                .map_or(0, |(_, s)| s.complex_clip_fallbacks)
    }

    fn bump_dashboard_revision(&mut self) {
        self.dashboard_revision = self.dashboard_revision.wrapping_add(1).max(1);
    }

    /// Handle keyboard input when Settings modal (or keybind listener) is active.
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
                                self.push_command(HostCommand::SetPresentMode(mode));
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

    /// Handle keyboard input on focused Dashboard text entries (`#ServerAddress`, `#HeroSearch`).
    pub fn on_dashboard_key(
        &mut self,
        phase: Phase,
        code: &str,
        modifiers: crate::Modifiers,
        down: bool,
    ) -> bool {
        if !matches!(
            phase,
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
        ) {
            return false;
        }
        let Some((dash, _)) = &mut self.dashboard else {
            return false;
        };
        let Some(focused) = dash.ui.focused() else {
            return false;
        };
        let focused_name = dash
            .ui
            .panel(focused)
            .ok()
            .and_then(|p| p.name.as_deref())
            .unwrap_or("");
        let target: Option<(&mut String, usize)> = match focused_name {
            "ServerAddress" => Some((&mut self.connect_address, 128)),
            "HeroSearch" => Some((&mut self.hero_search, 64)),
            _ => None,
        };
        let Some((buf, limit)) = target else {
            return false;
        };
        if !down {
            return true;
        }
        match code {
            "Escape" | "Enter" | "NumpadEnter" => {
                let _ = dash.ui.set_focus(None);
                dash.ui.flush();
                self.bump_dashboard_revision();
            }
            "Backspace" => {
                buf.pop();
                self.bump_dashboard_revision();
            }
            _ => {
                if let Some(ch) = crate::w3c_printable_char(code, modifiers)
                    && buf.chars().count() < limit
                {
                    buf.push(ch);
                    self.bump_dashboard_revision();
                }
            }
        }
        true
    }

    /// Handle pointer input on the 5-page custom Panorama Dashboard.
    pub fn on_dashboard_pointer(
        &mut self,
        at: Instant,
        phase: Phase,
        source: Pointer,
        gesture: Gesture,
        cursor: [u32; 2],
    ) -> Result<DashboardOutcome, ClientError> {
        let Some((dash, _)) = &mut self.dashboard else {
            return Ok(DashboardOutcome::None);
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
            return Ok(DashboardOutcome::None);
        };
        match action {
            MenuAction::OpenPage(MenuPage::Home) => self.set_dashboard_view(DashboardView::Home),
            MenuAction::OpenPage(MenuPage::Heroes) => {
                self.set_dashboard_view(DashboardView::Heroes);
            }
            MenuAction::OpenPage(MenuPage::Lobbies) => {
                self.set_dashboard_view(DashboardView::Lobbies(LobbiesTab::Service));
            }
            MenuAction::OpenPage(MenuPage::Profile) => {
                self.set_dashboard_view(DashboardView::Profile(ProfileTab::History));
            }
            MenuAction::OpenPage(MenuPage::Ladder) => {
                self.set_dashboard_view(DashboardView::Ladder);
            }
            MenuAction::Back => self.navigate_back(),
            MenuAction::Forward => self.navigate_forward(),
            MenuAction::Settings => self.open_settings(true),
            MenuAction::Quit => {
                if self.capabilities.can_quit {
                    self.push_command(HostCommand::Quit);
                }
            }
            MenuAction::FindOrCancel(card) => {
                if self.searching.is_some_and(|(q, _)| q == card) {
                    self.searching = None;
                    self.status_message = None;
                    self.status_is_error = false;
                    self.bump_dashboard_revision();
                    self.push_command(HostCommand::Disconnect);
                    return Ok(DashboardOutcome::ResetOffline);
                }
                self.searching = Some((card, at));
                self.options_popover = None;
                self.status_message = None;
                self.status_is_error = false;
                self.bump_dashboard_revision();
                self.push_command(HostCommand::Connect {
                    address: self.connect_address.clone(),
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
                return Ok(DashboardOutcome::ResetAndConnect {
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
            }
            MenuAction::ToggleQueueOptions(card) => {
                self.options_popover = if self.options_popover == Some(card) {
                    None
                } else {
                    Some(card)
                };
                self.bump_dashboard_revision();
            }
            MenuAction::CloseQueueOptions => {
                self.options_popover = None;
                self.bump_dashboard_revision();
            }
            MenuAction::ToggleAllowBots => {
                self.allow_bots = !self.allow_bots;
                self.bump_dashboard_revision();
            }
            MenuAction::SelectHero(idx) => {
                self.selected_hero = Some(usize::from(idx));
                self.bump_dashboard_revision();
            }
            MenuAction::HeroShowcaseBack => {
                self.selected_hero = None;
                self.bump_dashboard_revision();
            }
            MenuAction::HeroShowcasePrev => {
                if let Some(idx) = self.selected_hero
                    && self.hero_count > 0
                {
                    self.selected_hero = Some(if idx == 0 {
                        self.hero_count - 1
                    } else {
                        idx - 1
                    });
                    self.bump_dashboard_revision();
                }
            }
            MenuAction::HeroShowcaseNext => {
                if let Some(idx) = self.selected_hero
                    && self.hero_count > 0
                {
                    self.selected_hero = Some((idx + 1) % self.hero_count);
                    self.bump_dashboard_revision();
                }
            }
            MenuAction::DemoHero | MenuAction::LaunchLocal => {
                if let Some(addr) = self.capabilities.local_server_address.clone() {
                    self.status_message = None;
                    self.status_is_error = false;
                    self.push_command(HostCommand::Connect {
                        address: addr,
                        name: self.player_name.clone(),
                        role: Role::Player,
                    });
                    return Ok(DashboardOutcome::ResetAndConnect {
                        name: self.player_name.clone(),
                        role: Role::Player,
                    });
                } else {
                    self.set_notice(
                        "Local server unavailable: start dotaoss_server and pass --local-server ADDR",
                        true,
                    );
                }
            }
            MenuAction::LobbiesTab(tab) => {
                self.set_dashboard_view(DashboardView::Lobbies(tab));
            }
            MenuAction::SelectLocalMode(all_pick) => {
                self.local_mode_all_pick = all_pick;
                self.bump_dashboard_revision();
            }
            MenuAction::DirectJoin => {
                self.status_message = None;
                self.status_is_error = false;
                self.bump_dashboard_revision();
                self.push_command(HostCommand::Connect {
                    address: self.connect_address.clone(),
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
                return Ok(DashboardOutcome::ResetAndConnect {
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
            }
            MenuAction::CreateLobby => {
                if phase == Phase::Lobby {
                    self.set_dashboard_view(DashboardView::Room);
                } else if self.capabilities.local_server_address.is_some() {
                    self.push_command(HostCommand::LaunchPractice);
                } else {
                    self.set_notice(
                        "Local server unavailable: start dotaoss_server and pass --local-server ADDR",
                        true,
                    );
                }
            }
            MenuAction::RefreshLobbies => {
                self.bump_dashboard_revision();
            }
            MenuAction::RefreshRecordings => {
                self.bump_dashboard_revision();
                self.push_command(HostCommand::RefreshRecordings);
            }
            MenuAction::ProfileTab(tab) => {
                self.set_dashboard_view(DashboardView::Profile(tab));
            }
            MenuAction::WatchRecording(idx) => {
                if let Some(rec) = self.recordings.get(usize::from(idx)).cloned() {
                    if !rec.compatible {
                        self.set_notice(
                            rec.status_note
                                .unwrap_or_else(|| "Recorded with a different build".to_owned()),
                            true,
                        );
                    } else if !self.capabilities.can_open_local_recordings {
                        self.set_notice(
                            "Local recordings require the native desktop host or in-browser file upload.",
                            true,
                        );
                    } else {
                        self.status_message = None;
                        self.status_is_error = false;
                        self.bump_dashboard_revision();
                        self.push_command(HostCommand::OpenRecording {
                            path: rec.path,
                            perspective: self.recording_perspective,
                        });
                    }
                }
            }
            MenuAction::LadderMode(all_pick) => {
                self.ladder_mode_all_pick = all_pick;
                self.bump_dashboard_revision();
            }
            MenuAction::LadderFilter(filter) => {
                self.ladder_filter = filter;
                self.bump_dashboard_revision();
            }
            MenuAction::LadderPrev => {
                self.ladder_page = self.ladder_page.saturating_sub(1).max(1);
                self.bump_dashboard_revision();
            }
            MenuAction::LadderNext => {
                self.ladder_page = self.ladder_page.saturating_add(1);
                self.bump_dashboard_revision();
            }
            MenuAction::Leave | MenuAction::DisconnectMatch | MenuAction::AbandonMatch => {
                self.searching = None;
                self.status_message = None;
                self.status_is_error = false;
                self.set_dashboard_view(DashboardView::Home);
                self.push_command(HostCommand::Disconnect);
                if matches!(phase, Phase::Lobby | Phase::Playing) {
                    return Ok(DashboardOutcome::LeaveAndDisconnect);
                }
                return Ok(DashboardOutcome::ResetOffline);
            }
            MenuAction::ReconnectMatch => {
                self.status_message = None;
                self.status_is_error = false;
                self.bump_dashboard_revision();
                self.push_command(HostCommand::Connect {
                    address: self.connect_address.clone(),
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
                return Ok(DashboardOutcome::ResetAndConnect {
                    name: self.player_name.clone(),
                    role: Role::Player,
                });
            }
            MenuAction::JoinLobbyRow(_)
            | MenuAction::Seat(_)
            | MenuAction::Edit
            | MenuAction::Start
            | MenuAction::ReturnToGame => {}
        }
        Ok(DashboardOutcome::None)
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

    /// Refresh the currently active menu surface (`Settings`, `SelectionScreen`, or `Dashboard`).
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
                if self.bind_selection_for_frame(at, lobby)?.is_none() {
                    return Ok(None);
                }
                let Some((screen, surface)) = &mut self.selection else {
                    return Ok(None);
                };
                let detected = surface
                    .refresh_with_offscreen(screen.ui(), available)
                    .map_err(ClientError::Ui)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected => {
                if self.bind_dashboard_for_frame(at, phase, lobby)?.is_none() {
                    return Ok(None);
                }
                let Some((dash, surface)) = &mut self.dashboard else {
                    return Ok(None);
                };
                let detected = surface
                    .refresh_with_offscreen(&dash.ui, available)
                    .map_err(ClientError::Ui)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            Phase::Starting | Phase::Playing | Phase::Ended(_) => Ok(None),
        }
    }
}

fn dashboard_effective_revision(
    base: u64,
    phase: Phase,
    searching: Option<(QueueCard, i32)>,
    lobby: LobbyView<'_>,
) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    mix(&base.to_le_bytes());
    let phase_tag: u8 = match phase {
        Phase::Offline => 1,
        Phase::Connecting => 2,
        Phase::Lobby => 3,
        Phase::Selecting => 4,
        Phase::Starting => 5,
        Phase::Playing => 6,
        Phase::Ended(_) => 7,
        Phase::Disconnected => 8,
    };
    mix(&[phase_tag]);
    if let Some((card, secs)) = searching {
        mix(&[1, card.index() as u8]);
        mix(&secs.to_le_bytes());
    } else {
        mix(&[0]);
    }
    mix(&[u8::from(lobby.same_heroes)]);
    mix(&[lobby.slot.map_or(u8::MAX, |s| s.0)]);
    mix(&(lobby.seats.len() as u32).to_le_bytes());
    for seat in lobby.seats {
        mix(&[
            seat.slot.0,
            match seat.team {
                dotaoss_proto::Team::Radiant => 1,
                dotaoss_proto::Team::Dire => 2,
                _ => 0,
            },
            match seat.role {
                Some(Role::Player) => 1,
                Some(Role::Bot) => 2,
                Some(Role::Spectator) => 3,
                Some(Role::Referee) => 4,
                None => 0,
            },
            u8::from(seat.ready),
        ]);
        mix(&seat.hero.map_or(u16::MAX, |h| h.0).to_le_bytes());
        mix(&(seat.name.len() as u32).to_le_bytes());
        mix(seat.name.as_bytes());
    }
    let pick_tag: u8 = match lobby.pick {
        dotaoss_proto::PickPhase::Waiting => 0,
        dotaoss_proto::PickPhase::Selecting { .. } => 1,
        dotaoss_proto::PickPhase::CaptainsMode(_) => 2,
        dotaoss_proto::PickPhase::Tactical { .. } => 3,
        dotaoss_proto::PickPhase::Late { .. } => 4,
    };
    mix(&[pick_tag]);
    hash.max(1)
}
