//! Menu, Settings, and Hero-Selection UI stage (Original-`gemdota` 5-page Panorama Menu,
//! 4-tab Modal Settings, and Hero Pick / Captains Mode SelectionScreen).
pub mod accounts;
pub mod avatar;
mod ladder;
pub(crate) mod lobby;
pub mod profile;
mod service_lobby;
pub mod sessions;
mod store;

use crate::{
    ClientError,
    audio::AudioStage,
    hud::{DetectedOffscreen, OffscreenAvailability, UiSurface},
};
use dotaoss_proto::{AbilityId, Fixed, HeroId, Role, SeatKey, SlotId};
use gemdota_assets::{CursorKind, Link, Texture};
use gemdota_audio::AudioGains;
use gemdota_coordinator::{
    Assignment, Command, Connector, Desk, DeskEvent, Dial, Errand, Event, FaultKind, GameTransport,
    LinkEnd, LinkId, Me, Mode as CoordinatorMode, NATIVE_TRANSPORTS, Offer, OfferId,
    Queue as CoordinatorQueue, RequestId, Secret, Target, WEB_TRANSPORTS,
};
use gemdota_draw::{OverlayFrame, ResidencyKey, overlay::Publication};
use gemdota_engine::api::{
    CameraRig, ChatLine, Chord, Gesture, Input, Instant, Keys, LobbyView, PaintRegion, Perspective,
    Phase, SelectionAction, SelectionScreen,
};
use gemdota_feed::{HeldSeat, LobbySettings};
use gemdota_ui::{
    Image as UiImage, LocalMoment, Locale, PanelId, PlayerText, Pointer, PointerEvent, Ui, UiTime,
    Viewport,
    menu::{
        ActiveMatchDock, Amount, BootLoading, Dashboard, DashboardState, DemoMap, DemoMenu,
        DirectConnect, FieldKind, HeroFilter, LoadingProgress, MAX_RECORDINGS, MatchOffer,
        MenuAction, MenuPage, ProfileTab, QueueCard, ReadyCheck, ReadyCheckAction, RecordingRow,
        ResetScope, SettingAction, SettingValue, Settings,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration as StdDuration,
};

pub(crate) use store::SettingsStore;
pub use store::has_effect;

/// Upper bound on host commands buffered between frames so unhandled commands never grow unbounded.
pub const MAX_HOST_COMMANDS: usize = 64;
const MAX_NAV_HISTORY: usize = 32;
/// How long after a window has begun to leave the game brings what is behind it back into focus.
const SHARPENS_AFTER_MICROS: u64 = 80_000;
/// Maximum ready-check countdown accepted from a coordinator so a hostile or misconfigured
/// service cannot keep the blocking modal open indefinitely.
const MAX_READY_CHECK_DEADLINE: StdDuration = StdDuration::from_secs(120);
/// Client-side grace past `Offer::answer_within` before expiring a stalled ready-check offer.
const OFFER_CLIENT_GRACE: StdDuration = StdDuration::from_secs(5);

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
    /// Ordered game-server transports this host build can dial directly.
    pub game_transports: &'static [GameTransport],
}

impl Default for MenuCapabilities {
    fn default() -> Self {
        Self {
            can_quit: true,
            can_open_local_recordings: true,
            local_server_address: None,
            supported_present_modes: vec![PresentModeSetting::Fifo, PresentModeSetting::Immediate],
            game_transports: NATIVE_TRANSPORTS,
        }
    }
}

impl MenuCapabilities {
    /// A page can neither quit nor choose how the browser presents it.
    #[must_use]
    pub fn web() -> Self {
        Self {
            can_quit: false,
            can_open_local_recordings: true,
            local_server_address: None,
            supported_present_modes: Vec::new(),
            game_transports: WEB_TRANSPORTS,
        }
    }

    /// Whether the client has a window of its own, and not a page in that of a browser.
    #[must_use]
    pub fn owns_window(&self) -> bool {
        self.can_quit
    }

    /// Preferred game-server transport order supplied by this host for coordinator match handoffs.
    #[must_use]
    pub const fn game_transports(&self) -> &'static [GameTransport] {
        self.game_transports
    }

    #[must_use]
    pub fn can_toggle_vsync(&self) -> bool {
        self.vsync_on_mode().is_some() && self.vsync_off_mode().is_some()
    }

    /// What a fresh client of the game has: frames that do not wait for the display.
    #[must_use]
    fn fresh_present_mode(&self) -> Option<PresentModeSetting> {
        let first = || self.supported_present_modes.first().copied();
        self.vsync_off_mode().or_else(first)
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

/// Local `.drp` recording entry shown in Watch.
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

/// The replays on this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalRecordings {
    /// Those that the menu lists.
    pub newest: Vec<LocalRecording>,
    /// How many there are, listed or not.
    pub on_disk: usize,
}

impl From<Vec<LocalRecording>> for LocalRecordings {
    fn from(all: Vec<LocalRecording>) -> Self {
        Self {
            on_disk: all.len(),
            newest: all,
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
    /// Keep the seat of a match that goes on where another process or page finds it, or keep none.
    KeepSeat(Option<HeldSeat>),
    /// Tell the server that nobody comes back to the seat.
    GiveUpSeat(HeldSeat),
    RefreshRecordings,
    OpenRecording {
        path: String,
        perspective: Perspective,
    },
    /// Let the player choose a recording among their files, and open it.
    ChooseRecording,
    /// Let the player choose a PNG among their files, for [`MenuStage::on_avatar_chosen`].
    ChooseAvatar,
    /// Keep the services and the profiles where another process or page finds them, for
    /// [`MenuStage::restore_accounts`].
    KeepAccounts(String),
    /// Keep private coordinator session tokens (`None` removes any persisted tokens), for
    /// [`MenuStage::restore_sessions`]. Carried as a redacted [`Secret`].
    KeepSessions(Option<Secret>),
    /// Open a binary message socket to a coordinator on behalf of [`Desk`].
    Dial {
        link: LinkId,
        dial: Dial,
    },
    /// Close a coordinator socket previously opened by [`HostCommand::Dial`].
    HangUp(LinkId),
    SetPresentMode(PresentModeSetting),
    SetFullscreen(bool),
    /// Show another cursor. `Client::cursor_image` has its picture.
    SetCursor(CursorKind),
    Quit,
}

/// Session-lifecycle outcome requested by a Dashboard pointer activation.
#[derive(Debug)]
pub enum DashboardOutcome {
    None,
    OpenSettings,
    ResetOffline,
    ResetAndConnect {
        address: String,
        name: String,
        role: Role,
    },
    /// Take back the seat of a match that goes on (or join a coordinator-assigned match seat).
    Rejoin {
        seat: HeldSeat,
        /// `true` when replacing the active seat from a coordinator match assignment.
        replaces_seat: bool,
    },
    LaunchDemo {
        hero: HeroId,
        map: DemoMap,
    },
    HostLobby(LobbySettings),
    ChangeLobby(LobbySettings),
    TakeSeat(SlotId),
    SwapTeams,
    StartLobby,
    ReturnToGame,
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
    /// The page of the hero in this place of the grid.
    Hero(u16),
    /// The page about that hero.
    HeroAbout(u16),
    Lobbies,
    Ladder,
    Watch,
    Profile(ProfileTab),
}

impl DashboardView {
    #[must_use]
    pub const fn page(self) -> MenuPage {
        match self {
            Self::Home => MenuPage::Home,
            Self::Heroes => MenuPage::Heroes,
            Self::Hero(_) => MenuPage::Hero,
            Self::HeroAbout(_) => MenuPage::HeroAbout,
            Self::Lobbies => MenuPage::Lobbies,
            Self::Ladder => MenuPage::Ladder,
            Self::Watch => MenuPage::Watch,
            Self::Profile(_) => MenuPage::Profile,
        }
    }

    /// The place in the grid of the hero whose page it is.
    #[must_use]
    pub const fn hero(self) -> Option<u16> {
        match self {
            Self::Hero(place) | Self::HeroAbout(place) => Some(place),
            _ => None,
        }
    }

    /// The same page of another hero.
    const fn of_hero(self, place: u16) -> Self {
        match self {
            Self::HeroAbout(_) => Self::HeroAbout(place),
            _ => Self::Hero(place),
        }
    }

    /// The page that Escape goes back to.
    const fn above(self) -> Option<Self> {
        match self {
            Self::Hero(_) => Some(Self::Heroes),
            Self::HeroAbout(place) => Some(Self::Hero(place)),
            _ => None,
        }
    }

    const fn shows_forms(self) -> bool {
        matches!(self, Self::Profile(_))
    }
}

/// What a player looks for on a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Search {
    pub card: QueueCard,
    /// Whether bots may play too, as it was when the search began.
    pub allows_bots: bool,
    pub since: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ToldCursor {
    kind: CursorKind,
    has_pictures: bool,
    scale: Option<i32>,
}

impl Default for ToldCursor {
    /// What a host shows before it is told anything.
    fn default() -> Self {
        Self {
            kind: CursorKind::Dashboard,
            has_pictures: false,
            scale: None,
        }
    }
}

#[derive(Clone, Debug)]
struct PendingOffer {
    offer: Offer,
    received_at: Instant,
    answered: bool,
}

pub struct MenuStage {
    boot_loading: Option<(BootLoading, UiSurface)>,
    dashboard: Option<(Dashboard, UiSurface)>,
    ready_check: Option<(ReadyCheck, UiSurface)>,
    settings: Option<(Settings, UiSurface)>,
    selection: Option<(SelectionScreen, UiSurface)>,
    locale: Option<Arc<Locale>>,
    capabilities: MenuCapabilities,
    present_mode: PresentModeSetting,
    settings_open: bool,
    /// Since when the settings are closed and fade over the screen that has the input again.
    settings_closed_at: Option<UiTime>,
    pending_settings_open: bool,
    dashboard_over_match: bool,
    popup_blur: bool,
    settings_needs_remount: bool,
    listening_key: Option<(PanelId, String)>,
    settings_store: SettingsStore,
    view: DashboardView,
    history: Vec<DashboardView>,
    history_cursor: usize,
    dashboard_revision: u64,
    accounts: accounts::Accounts,
    sessions: sessions::Sessions,
    desk: Desk,
    active_target: Option<Target>,
    logged_in_me: Option<Me>,
    pending_offer: Option<PendingOffer>,
    offer_request: Option<RequestId>,
    /// Offer explicitly declined or client-expired so late updates cannot reopen the dialog.
    dismissed_offer: Option<OfferId>,
    /// True while a live network match or lobby connection is active.
    in_network_match: bool,
    /// True after accepting a match offer until the match starts, fails, or is abandoned.
    awaiting_match_start: bool,
    queue_cooldown: Option<(Instant, StdDuration)>,
    showing_cooldown_notice: bool,
    last_answer: Option<(RequestId, Result<(), FaultKind>)>,
    search_request: Option<RequestId>,
    account_requests: BTreeSet<RequestId>,
    session_ending_requests: BTreeSet<RequestId>,
    forms: profile::Forms,
    local_clock: Option<fn() -> LocalMoment>,
    /// Dirty-tracked dynamic avatar sheet compositor.
    avatar_sheet: avatar::AvatarSheet,
    /// Bounded service-scoped LRU cache for decoded and negatively cached remote peer avatars.
    avatar_cache: avatar::AvatarCache,
    /// What is typed in the dialog that asks for a server while it is up.
    direct_address: Option<String>,
    /// The server that was asked last.
    dialed: Option<String>,
    /// The seat of the player in a match that goes on, with them or without.
    held_seat: Option<HeldSeat>,
    searching: Option<Search>,
    /// Server-reported elapsed search wait carried across a coordinator reconnect.
    search_prior_wait: StdDuration,
    /// For each card whether bots may play too.
    allow_bots: [bool; QueueCard::ALL.len()],
    status_message: Option<String>,
    status_is_error: bool,
    lobbies: lobby::Lobbies,
    service_lobbies: service_lobby::ServiceLobbies,
    ladder: ladder::LadderState,
    hero_count: usize,
    demo_menu: DemoMenu,
    hero_search: String,
    dashboard_abilities_populated: bool,
    dashboard_ability_icons: BTreeMap<AbilityId, UiImage>,
    recording_perspective: Perspective,
    recordings: LocalRecordings,
    shader_loading: Option<(u32, u32)>,
    commands: VecDeque<HostCommand>,
    /// The cursor the host was last told to show.
    told_cursor: ToldCursor,
    rebind_errors: u64,
}

impl Default for MenuStage {
    fn default() -> Self {
        Self::new(vec![accounts::plain_server()])
    }
}

impl MenuStage {
    /// Creates a menu stage backed by the host-registered coordinator `connectors`.
    /// Always keeps [`accounts::PLAIN_SERVER`] available so direct match servers work.
    #[must_use]
    pub fn new(mut connectors: Vec<Box<dyn Connector>>) -> Self {
        if !connectors
            .iter()
            .any(|connector| connector.descriptor().id == accounts::PLAIN_SERVER.id)
        {
            connectors.insert(0, accounts::plain_server());
        }
        Self {
            boot_loading: None,
            dashboard: None,
            ready_check: None,
            settings: None,
            selection: None,
            locale: None,
            capabilities: MenuCapabilities::default(),
            present_mode: PresentModeSetting::Immediate,
            settings_open: false,
            settings_closed_at: None,
            pending_settings_open: false,
            dashboard_over_match: false,
            popup_blur: false,
            settings_needs_remount: false,
            listening_key: None,
            settings_store: SettingsStore::default(),
            view: DashboardView::Home,
            history: vec![DashboardView::Home],
            history_cursor: 0,
            dashboard_revision: 1,
            accounts: accounts::Accounts::default(),
            sessions: sessions::Sessions::default(),
            desk: Desk::new(connectors),
            active_target: None,
            logged_in_me: None,
            pending_offer: None,
            offer_request: None,
            dismissed_offer: None,
            in_network_match: false,
            awaiting_match_start: false,
            queue_cooldown: None,
            showing_cooldown_notice: false,
            last_answer: None,
            search_request: None,
            account_requests: BTreeSet::new(),
            session_ending_requests: BTreeSet::new(),
            forms: profile::Forms::default(),
            local_clock: None,
            avatar_sheet: avatar::AvatarSheet::default(),
            avatar_cache: avatar::AvatarCache::default(),
            direct_address: None,
            dialed: None,
            held_seat: None,
            searching: None,
            search_prior_wait: StdDuration::ZERO,
            allow_bots: [true; QueueCard::ALL.len()],
            status_message: None,
            status_is_error: false,
            lobbies: lobby::Lobbies::default(),
            service_lobbies: service_lobby::ServiceLobbies::default(),
            ladder: ladder::LadderState::default(),
            hero_count: 0,
            demo_menu: DemoMenu::default(),
            hero_search: String::new(),
            dashboard_abilities_populated: false,
            dashboard_ability_icons: BTreeMap::new(),
            recording_perspective: Perspective::Spectator,
            recordings: LocalRecordings::default(),
            shader_loading: None,
            commands: VecDeque::new(),
            told_cursor: ToldCursor::default(),
            rebind_errors: 0,
        }
    }

    /// Restores persisted private coordinator session tokens. Returns `false` if damaged.
    pub fn restore_sessions(&mut self, text: &str) -> bool {
        let Some(restored) = sessions::Sessions::from_text(text) else {
            return false;
        };
        self.sessions = restored;
        if let Some(current) = &self.active_target
            && let Some(login) = current.login.as_deref()
            && self
                .sessions
                .get(current.kind.id, &current.address, login)
                .is_some()
        {
            self.active_target = None;
        }
        true
    }

    fn keep_sessions(&mut self) {
        self.push_command(HostCommand::KeepSessions(self.sessions.to_text()));
    }

    /// Prunes persisted session tokens to the live `(kind, address, login)` profile set and
    /// updates host storage if any stale tokens were removed.
    pub(super) fn prune_sessions(&mut self) {
        let services = self.accounts.services();
        let profiles = self.accounts.profiles();
        let pruned = self.sessions.retain(|kind, address, login| {
            profiles.iter().any(|profile| {
                !profile.login.is_empty()
                    && profile.login == login
                    && services
                        .get(profile.service)
                        .is_some_and(|svc| svc.kind.id == kind && svc.address == address)
            })
        });
        if pruned {
            self.keep_sessions();
        }
    }

    /// Returns the currently authenticated coordinator account on the primary target, if any.
    #[must_use]
    pub fn coordinator_me(&self) -> Option<&Me> {
        self.logged_in_me.as_ref()
    }

    /// Returns the active match ready-check offer on the primary target, if any.
    #[must_use]
    pub fn pending_offer(&self) -> Option<Offer> {
        self.pending_offer
            .as_ref()
            .map(|pending| pending.offer.clone())
    }

    /// Returns the most recent request completion `(RequestId, Ok(()) | Err(FaultKind))`.
    #[must_use]
    pub fn last_coordinator_answer(&self) -> Option<(RequestId, Result<(), FaultKind>)> {
        self.last_answer
    }

    pub(crate) fn set_in_network_match(&mut self, active: bool) {
        self.in_network_match = active;
    }

    fn expire_pending_offer(&mut self, at: Instant) {
        if let Some(pending) = &self.pending_offer
            && offer_expired(at, pending)
        {
            self.dismissed_offer = Some(pending.offer.offer);
            self.pending_offer = None;
            self.offer_request = None;
            self.awaiting_match_start = false;
            self.bump_dashboard_revision();
        }
    }

    /// Submits a coordinator command on the active primary target and pumps immediate reactions.
    pub(crate) fn coordinator_ask(
        &mut self,
        at: Instant,
        phase: Phase,
        in_network_match: bool,
        command: Command,
    ) -> (RequestId, DashboardOutcome) {
        self.in_network_match = in_network_match;
        self.expire_pending_offer(at);
        let mut outcome = self.sync_primary_target(at, phase);
        let ends_session = matches!(command, Command::LogOut | Command::DeleteAccount { .. });
        let sets_avatar = matches!(command, Command::SetAvatar(_));
        let removes_avatar = matches!(command, Command::RemoveAvatar);
        match &command {
            Command::Answer { offer, accepts } => {
                self.awaiting_match_start = *accepts;
                if !*accepts {
                    self.dismissed_offer = Some(*offer);
                    if self
                        .pending_offer
                        .as_ref()
                        .is_some_and(|pending| pending.offer.offer == *offer)
                    {
                        self.pending_offer = None;
                        self.offer_request = None;
                        self.bump_dashboard_revision();
                    }
                }
            }
            Command::Search { .. } => {
                self.awaiting_match_start = false;
                self.dismissed_offer = None;
            }
            Command::CancelSearch | Command::LogOut | Command::DeleteAccount { .. } => {
                self.awaiting_match_start = false;
                self.pending_offer = None;
                self.offer_request = None;
            }
            _ => {}
        }
        let request = self.desk.ask(at_duration(at), command);
        if ends_session {
            self.session_ending_requests.insert(request);
        }
        if sets_avatar {
            self.ladder.own_avatar_set_requests.insert(request);
        }
        if removes_avatar {
            self.ladder.own_avatar_remove_requests.insert(request);
        }
        let next = self.pump_coordinator(at);
        if !matches!(next, DashboardOutcome::None) {
            outcome = next;
        }
        (request, outcome)
    }

    /// Advances coordinator reconnect timers and polls active coordinator sessions.
    pub(crate) fn step_coordinator(
        &mut self,
        at: Instant,
        phase: Phase,
        in_network_match: bool,
    ) -> DashboardOutcome {
        self.in_network_match = in_network_match;
        self.expire_pending_offer(at);
        let mut outcome = self.sync_primary_target(at, phase);
        self.flush_ladder_query(at);
        self.step_service_lobbies(at);
        self.flush_avatar_requests(at);
        self.pump_avatar_decodes(at);
        self.desk.step(at_duration(at));
        let next = self.pump_coordinator(at);
        if !matches!(next, DashboardOutcome::None) {
            outcome = next;
        }
        self.expire_pending_offer(at);
        outcome
    }

    /// Delivers one binary frame from a host-managed coordinator socket.
    pub(crate) fn on_coordinator_message(
        &mut self,
        at: Instant,
        link: LinkId,
        bytes: &[u8],
        in_network_match: bool,
    ) -> DashboardOutcome {
        self.in_network_match = in_network_match;
        self.desk.message(at_duration(at), link, bytes);
        let outcome = self.pump_coordinator(at);
        self.expire_pending_offer(at);
        outcome
    }

    /// Reports that a host-managed coordinator socket closed or failed to connect.
    pub(crate) fn on_coordinator_closed(
        &mut self,
        at: Instant,
        link: LinkId,
        why: LinkEnd,
        in_network_match: bool,
    ) -> DashboardOutcome {
        self.in_network_match = in_network_match;
        self.desk.closed(at_duration(at), link, why);
        self.pump_coordinator(at)
    }

    /// Pulls the next outgoing binary frame queued for a host-managed coordinator socket.
    pub(crate) fn next_coordinator_outgoing(&mut self, link: LinkId) -> Option<Vec<u8>> {
        self.desk.outgoing(link)
    }

    pub(super) fn submit_account_command(
        &mut self,
        at: Instant,
        phase: Phase,
        is_active_profile: bool,
        target: Target,
        command: Command,
    ) -> DashboardOutcome {
        let mut outcome = self.sync_primary_target(at, phase);
        let matches_primary = is_active_profile
            && self.active_target.as_ref().is_some_and(|current| {
                current.kind.id == target.kind.id
                    && current.address == target.address
                    && current.login == target.login
            });
        let ends_session = matches!(command, Command::LogOut | Command::DeleteAccount { .. });
        let sets_avatar = matches_primary && matches!(command, Command::SetAvatar(_));
        let removes_avatar = matches_primary && matches!(command, Command::RemoveAvatar);
        let request = if matches_primary {
            self.desk.ask(at_duration(at), command)
        } else {
            self.desk.ask_at(at_duration(at), target, command)
        };
        self.account_requests.insert(request);
        if ends_session {
            self.session_ending_requests.insert(request);
        }
        if sets_avatar {
            self.ladder.own_avatar_set_requests.insert(request);
        }
        if removes_avatar {
            self.ladder.own_avatar_remove_requests.insert(request);
        }
        let next = self.pump_coordinator(at);
        if !matches!(next, DashboardOutcome::None) {
            outcome = next;
        }
        outcome
    }

    /// Whether the active primary target is a plain direct-connect match server.
    pub(crate) fn is_plain_target(&self) -> bool {
        self.active_target
            .as_ref()
            .is_some_and(|target| target.kind.id == accounts::PLAIN_SERVER.id)
    }

    /// Cancels any active matchmaking search on the coordinator and pumps immediate replies.
    pub(super) fn stop_searching(&mut self, at: Instant) -> DashboardOutcome {
        self.awaiting_match_start = false;
        self.pending_offer = None;
        self.offer_request = None;
        self.search_prior_wait = StdDuration::ZERO;
        if self.searching.take().is_none() && self.search_request.is_none() {
            return DashboardOutcome::None;
        }
        self.search_request = None;
        self.bump_dashboard_revision();
        let _ = self.desk.ask(at_duration(at), Command::CancelSearch);
        self.pump_coordinator(at)
    }

    /// Disconnects a non-offline game connection that represented an active search
    /// (e.g. a plain direct-connect server in `Connecting` or `Lobby`), without ever
    /// ending an active match or local Hero Demo.
    pub(super) fn disconnect_search_connection(
        &mut self,
        was_searching: bool,
        phase: Phase,
    ) -> DashboardOutcome {
        if was_searching && matches!(phase, Phase::Connecting | Phase::Lobby) {
            self.push_command(HostCommand::Disconnect);
            return DashboardOutcome::ResetOffline;
        }
        DashboardOutcome::None
    }

    /// Commits a coordinator-assigned seat right before transitioning the session to rejoin it.
    pub(crate) fn accept_assigned_seat(&mut self, seat: HeldSeat) {
        self.searching = None;
        self.search_request = None;
        self.awaiting_match_start = false;
        self.held_seat = Some(seat.clone());
        self.push_command(HostCommand::KeepSeat(Some(seat)));
        self.bump_dashboard_revision();
    }

    pub(crate) fn clear_awaiting_match_start(&mut self) {
        self.awaiting_match_start = false;
    }

    pub(super) fn sync_primary_target(&mut self, at: Instant, phase: Phase) -> DashboardOutcome {
        let service = self.accounts.service();
        let profile = self.accounts.profile();
        let nickname = profile.nickname.as_str();
        let login = (!profile.login.is_empty()).then_some(profile.login.as_str());
        let same_endpoint = self.active_target.as_ref().is_some_and(|current| {
            current.kind.id == service.kind.id
                && current.address == service.address
                && current.login.as_deref() == login
        });
        if !same_endpoint {
            let wanted = Target {
                kind: service.kind,
                address: service.address.clone(),
                login: login.map(str::to_owned),
                nickname: nickname.to_owned(),
            };
            let was_searching = self.searching.is_some();
            let mut outcome = self.stop_searching(at);
            let stored_session = wanted
                .login
                .as_deref()
                .and_then(|login| self.sessions.get(wanted.kind.id, &wanted.address, login));
            self.active_target = Some(wanted.clone());
            self.logged_in_me = None;
            self.pending_offer = None;
            self.offer_request = None;
            self.dismissed_offer = None;
            self.awaiting_match_start = false;
            self.search_prior_wait = StdDuration::ZERO;
            self.queue_cooldown = None;
            if self.showing_cooldown_notice || self.ladder.showing_notice {
                self.clear_notice();
            }
            let stale_internal: Vec<RequestId> =
                self.ladder.internal_requests.iter().copied().collect();
            self.ladder
                .on_service_change(self.view == DashboardView::Ladder);
            self.lose_service_lobbies(None);
            self.desk.turn_to(at_duration(at), wanted, stored_session);
            let next = self.pump_coordinator(at);
            for req in stale_internal {
                self.ladder.internal_requests.remove(&req);
            }
            if !matches!(next, DashboardOutcome::None) {
                outcome = next;
            }
            if matches!(outcome, DashboardOutcome::None) {
                outcome = self.disconnect_search_connection(was_searching, phase);
            }
            return outcome;
        }
        if let Some(current) = &mut self.active_target
            && current.nickname != nickname
        {
            current.nickname.clear();
            current.nickname.push_str(nickname);
            self.desk.set_nickname(nickname);
        }
        DashboardOutcome::None
    }

    fn pump_coordinator(&mut self, at: Instant) -> DashboardOutcome {
        self.drain_coordinator_errands();
        let mut outcome = DashboardOutcome::None;
        let mut saw_assigned = false;
        let mut recovered_matches: Vec<Assignment> = Vec::new();
        while let Some(DeskEvent { target, event }) = self.desk.next_event() {
            let is_primary = target.as_ref().is_some_and(|t| {
                self.active_target.as_ref().is_some_and(|cur| {
                    cur.kind.id == t.kind.id && cur.address == t.address && cur.login == t.login
                })
            });
            match event {
                Event::LoggedIn { me, session } => {
                    if is_primary {
                        let is_new_login =
                            self.logged_in_me.as_ref().map(|prev| prev.player) != Some(me.player);
                        self.logged_in_me = Some(me.clone());
                        if is_new_login {
                            self.request_own_profile(at, me.player);
                        }
                        if self.view == DashboardView::Ladder {
                            self.request_ladder(at);
                        }
                        self.service_lobbies.refresh();
                    }
                    if let Some(target) = &target {
                        let login = target.login.as_deref().unwrap_or(me.login.as_str());
                        if self
                            .sessions
                            .set(target.kind.id, &target.address, login, session)
                        {
                            self.keep_sessions();
                        }
                    }
                    self.bump_dashboard_revision();
                }
                Event::Assigned(assignment) => {
                    saw_assigned = true;
                    recovered_matches.clear();
                    self.pending_offer = None;
                    self.offer_request = None;
                    self.dismissed_offer = None;
                    self.awaiting_match_start = false;
                    self.search_prior_wait = StdDuration::ZERO;
                    self.service_lobbies.on_match_settled();
                    let next = self.apply_assignment(assignment, true);
                    if !matches!(next, DashboardOutcome::None) {
                        outcome = next;
                    }
                }
                Event::ActiveMatch(assignment) => {
                    self.pending_offer = None;
                    self.offer_request = None;
                    self.dismissed_offer = None;
                    if assignment.key.is_none() || self.in_network_match {
                        self.awaiting_match_start = false;
                        continue;
                    }
                    if is_primary && !saw_assigned {
                        recovered_matches.push(assignment);
                    }
                }
                Event::Answered { request, result } => {
                    if !self.ladder.internal_requests.remove(&request) {
                        self.last_answer = Some((
                            request,
                            match &result {
                                Ok(_) => Ok(()),
                                Err(fault) => Err(fault.kind),
                            },
                        ));
                    }
                    let ended_session = self.session_ending_requests.remove(&request);
                    if self.offer_request == Some(request) {
                        self.offer_request = None;
                        if let Err(fault) = &result {
                            self.pending_offer = None;
                            if fault.kind != FaultKind::Unreachable {
                                self.awaiting_match_start = false;
                            }
                            self.set_notice_of(fault_notice_token(fault.kind));
                        }
                    }
                    if self.search_request == Some(request) {
                        self.search_request = None;
                        if let Err(fault) = &result {
                            self.searching = None;
                            self.search_prior_wait = StdDuration::ZERO;
                            if fault.kind == FaultKind::Throttled
                                && let Some(wait) = fault.retry_after
                                && !wait.is_zero()
                            {
                                self.start_queue_cooldown(at, wait);
                            } else {
                                self.set_notice_of(fault_notice_token(fault.kind));
                            }
                        }
                    }
                    if self.account_requests.remove(&request)
                        && let Err(fault) = &result
                    {
                        self.forms.set_notice(fault_notice_token(fault.kind));
                        self.bump_dashboard_revision();
                    }
                    let _ = self.on_ladder_answered(at, request, &result);
                    let _ = self.on_player_answered(at, request, &result);
                    let _ = self.on_avatars_answered(at, request, &result);
                    self.on_lobby_answered(at, request, &result);
                    self.on_own_avatar_answered(at, request, &result);
                    match &result {
                        Ok(_) if ended_session => {
                            if is_primary {
                                self.logged_in_me = None;
                                self.pending_offer = None;
                                self.offer_request = None;
                                self.dismissed_offer = None;
                                self.awaiting_match_start = false;
                                self.search_prior_wait = StdDuration::ZERO;
                                self.queue_cooldown = None;
                                if self.showing_cooldown_notice || self.ladder.showing_notice {
                                    self.clear_notice();
                                }
                                self.ladder
                                    .on_service_change(self.view == DashboardView::Ladder);
                                self.lose_service_lobbies(None);
                            }
                            if let Some(target) = &target
                                && let Some(login) = target.login.as_deref()
                                && self.sessions.remove(target.kind.id, &target.address, login)
                            {
                                self.keep_sessions();
                            }
                            self.bump_dashboard_revision();
                        }
                        Err(fault)
                            if matches!(
                                fault.kind,
                                FaultKind::SessionEnded | FaultKind::Banned
                            ) =>
                        {
                            if is_primary {
                                self.logged_in_me = None;
                                self.ladder
                                    .on_service_change(self.view == DashboardView::Ladder);
                                self.lose_service_lobbies(None);
                            }
                            if let Some(target) = &target
                                && let Some(login) = target.login.as_deref()
                                && self.sessions.remove(target.kind.id, &target.address, login)
                            {
                                self.keep_sessions();
                            }
                            self.bump_dashboard_revision();
                        }
                        _ => {}
                    }
                }
                Event::SearchEnded { cooldown } => {
                    self.searching = None;
                    self.search_request = None;
                    self.search_prior_wait = StdDuration::ZERO;
                    self.pending_offer = None;
                    self.offer_request = None;
                    self.dismissed_offer = None;
                    self.awaiting_match_start = false;
                    if !cooldown.is_zero() {
                        self.start_queue_cooldown(at, cooldown);
                    }
                    self.bump_dashboard_revision();
                }
                Event::Offered(mut offer) => {
                    offer.answer_within = offer.answer_within.min(MAX_READY_CHECK_DEADLINE);
                    if is_primary
                        && !self.in_network_match
                        && self.dismissed_offer != Some(offer.offer)
                    {
                        let updating_active = self
                            .pending_offer
                            .as_ref()
                            .is_some_and(|cur| cur.offer.offer == offer.offer);
                        if updating_active || self.searching.is_some() {
                            let (received_at, answered) = match self.pending_offer.as_ref() {
                                Some(cur) if cur.offer.offer == offer.offer => {
                                    (cur.received_at, cur.answered)
                                }
                                _ => (at, false),
                            };
                            self.pending_offer = Some(PendingOffer {
                                offer,
                                received_at,
                                answered,
                            });
                            self.queue_cooldown = None;
                            if self.showing_cooldown_notice {
                                self.clear_notice();
                            }
                        }
                    }
                    self.bump_dashboard_revision();
                }
                Event::OfferFailed {
                    offer,
                    still_searching,
                } => {
                    if self.dismissed_offer == Some(offer) {
                        self.dismissed_offer = None;
                    }
                    if self
                        .pending_offer
                        .as_ref()
                        .is_some_and(|o| o.offer.offer == offer)
                    {
                        self.pending_offer = None;
                        self.offer_request = None;
                    }
                    self.awaiting_match_start = false;
                    if !still_searching {
                        self.searching = None;
                        self.search_request = None;
                        self.search_prior_wait = StdDuration::ZERO;
                    }
                    self.bump_dashboard_revision();
                }
                Event::AwaitingServer { .. } => {
                    self.pending_offer = None;
                    self.offer_request = None;
                    self.awaiting_match_start = true;
                    self.bump_dashboard_revision();
                }
                Event::Notice(fault) => {
                    self.searching = None;
                    self.search_request = None;
                    self.search_prior_wait = StdDuration::ZERO;
                    self.pending_offer = None;
                    self.offer_request = None;
                    self.awaiting_match_start = false;
                    self.service_lobbies.on_match_settled();
                    self.set_notice_of(fault_notice_token(fault.kind));
                }
                Event::Ended(fault) => {
                    if is_primary {
                        self.lose_service_lobbies(Some(ended_notice_token(fault.kind)));
                        self.logged_in_me = None;
                        self.pending_offer = None;
                        self.offer_request = None;
                        self.dismissed_offer = None;
                        if fault.kind.stops_reconnect() || fault.kind.clears_session() {
                            self.awaiting_match_start = false;
                        }
                    }
                    if fault.kind.clears_session()
                        && let Some(target) = &target
                        && let Some(login) = target.login.as_deref()
                        && self.sessions.remove(target.kind.id, &target.address, login)
                    {
                        self.keep_sessions();
                    }
                    if self.searching.take().is_some() {
                        self.search_request = None;
                        self.search_prior_wait = StdDuration::ZERO;
                        self.set_notice_of(ended_notice_token(fault.kind));
                    }
                    self.bump_dashboard_revision();
                }
                Event::Searching(info) => {
                    if is_primary && !self.in_network_match {
                        let card = card_of(info.queue);
                        match &self.searching {
                            Some(current) if current.card == card => {}
                            _ => {
                                self.searching = Some(Search {
                                    card,
                                    allows_bots: self.allow_bots[card.index()],
                                    since: at,
                                });
                                self.search_prior_wait = info.waited;
                                self.queue_cooldown = None;
                                if self.showing_cooldown_notice {
                                    self.clear_notice();
                                }
                            }
                        }
                    }
                    self.bump_dashboard_revision();
                }
                Event::MatchOver(_) => {
                    if is_primary
                        && let Some(player) = self.logged_in_me.as_ref().map(|me| me.player)
                    {
                        self.request_own_profile(at, player);
                        if self.view == DashboardView::Ladder {
                            self.request_ladder(at);
                        }
                        self.service_lobbies.on_match_settled();
                    }
                    self.bump_dashboard_revision();
                }
                Event::Lobby(view) if is_primary => self.on_service_lobby(at, view),
                Event::LobbyLeft(lobby, why) if is_primary => self.on_lobby_left(at, lobby, why),
                Event::Welcome { .. } | Event::Lobby(_) | Event::LobbyLeft(..) => {
                    self.bump_dashboard_revision();
                }
            }
        }
        if !saw_assigned && let Some(assignment) = self.select_recovered_match(recovered_matches) {
            let auto_join = std::mem::take(&mut self.awaiting_match_start);
            let next = self.apply_assignment(assignment, auto_join);
            if !matches!(next, DashboardOutcome::None) {
                outcome = next;
            }
        }
        self.drain_coordinator_errands();
        outcome
    }

    /// Deterministically chooses one active match to recover when a coordinator reports multiple
    /// ongoing matches (for example when `games_per_account > 1`): prefers assignments with a
    /// compatible transport endpoint and the highest `MatchId` (breaking ties by latest arrival).
    fn select_recovered_match(&self, matches: Vec<Assignment>) -> Option<Assignment> {
        let transports = self.capabilities.game_transports();
        matches
            .into_iter()
            .enumerate()
            .max_by_key(|(order, assignment)| {
                let compatible = assignment.address.preferred(transports).is_some();
                let match_id = assignment.match_id.map_or(0, |id| id.0);
                (compatible, assignment.match_id.is_some(), match_id, *order)
            })
            .map(|(_, assignment)| assignment)
    }

    fn start_queue_cooldown(&mut self, at: Instant, duration: StdDuration) {
        self.queue_cooldown = Some((at, duration));
        let secs = remaining_seconds(at, at, duration);
        if secs > 0 {
            self.set_cooldown_notice(secs);
        }
    }

    fn format_cooldown_notice(&self, seconds: u32) -> String {
        let prefix = self
            .localized_line("DotaOSS_Queue_Cooldown")
            .unwrap_or_else(|| "Matchmaking cooldown:".to_owned());
        format!("{prefix} {seconds}s")
    }

    fn set_cooldown_notice(&mut self, seconds: u32) {
        self.status_message = Some(self.format_cooldown_notice(seconds));
        self.status_is_error = true;
        self.showing_cooldown_notice = true;
        self.ladder.showing_notice = false;
        self.bump_dashboard_revision();
    }

    fn localized_line(&self, line: &str) -> Option<String> {
        let menu = self.dashboard.as_ref().map(|(menu, _)| menu.ui.locale());
        let words = self.locale.as_deref().into_iter().chain(menu);
        words
            .filter_map(|words| Some(words.get(&words.token(line).ok()?)?.to_owned()))
            .next()
    }

    fn drain_coordinator_errands(&mut self) {
        while let Some(errand) = self.desk.next_errand() {
            match errand {
                Errand::Dial { link, dial } => self.push_command(HostCommand::Dial { link, dial }),
                Errand::HangUp(link) => self.push_command(HostCommand::HangUp(link)),
            }
        }
    }

    fn apply_assignment(&mut self, assignment: Assignment, auto_join: bool) -> DashboardOutcome {
        if !assignment.address.is_direct() && assignment.key.is_none() {
            self.searching = None;
            self.search_request = None;
            self.set_notice_of("DotaOSS_Services_InvalidAssignment");
            return DashboardOutcome::None;
        }
        let Some(address) = assignment
            .address
            .preferred(self.capabilities.game_transports())
        else {
            self.searching = None;
            self.search_request = None;
            self.set_notice_of("DotaOSS_Services_NoCompatibleEndpoint");
            return DashboardOutcome::None;
        };
        let address = address.to_owned();
        let nickname = assignment.nickname;
        if let Some(key) = assignment.key {
            let seat_key = SeatKey(key.0);
            let Some(seat) = HeldSeat::new(&address, &nickname, seat_key) else {
                self.searching = None;
                self.search_request = None;
                self.set_notice_of("DotaOSS_Services_InvalidAssignment");
                return DashboardOutcome::None;
            };
            if !auto_join {
                self.searching = None;
                self.search_request = None;
                self.search_prior_wait = StdDuration::ZERO;
                let same_held = self.held_seat.as_ref().is_some_and(|held| {
                    held.address() == seat.address() && held.key() == seat.key()
                });
                if !same_held {
                    self.held_seat = Some(seat.clone());
                    self.push_command(HostCommand::KeepSeat(Some(seat)));
                    self.bump_dashboard_revision();
                }
                return DashboardOutcome::None;
            }
            DashboardOutcome::Rejoin {
                seat,
                replaces_seat: true,
            }
        } else {
            DashboardOutcome::ResetAndConnect {
                address,
                name: nickname,
                role: Role::Player,
            }
        }
    }
}

fn at_duration(at: Instant) -> StdDuration {
    StdDuration::from_nanos(at.nanos())
}

fn offer_expired(at: Instant, pending: &PendingOffer) -> bool {
    let elapsed_ns = at.since(pending.received_at).map_or(0, |d| d.nanos());
    let limit = pending
        .offer
        .answer_within
        .min(MAX_READY_CHECK_DEADLINE)
        .saturating_add(OFFER_CLIENT_GRACE);
    let limit_ns = limit.as_nanos().min(u128::from(u64::MAX)) as u64;
    elapsed_ns >= limit_ns
}

fn remaining_seconds(at: Instant, started: Instant, duration: StdDuration) -> u32 {
    let elapsed_ns = at.since(started).map_or(0, |d| d.nanos());
    let total_ns = duration.as_nanos().min(u128::from(u64::MAX)) as u64;
    let rem_ns = total_ns.saturating_sub(elapsed_ns);
    rem_ns.div_ceil(1_000_000_000).min(u64::from(u32::MAX)) as u32
}

const fn queue_of(card: QueueCard) -> CoordinatorQueue {
    match card {
        QueueCard::SoloMidUnranked => CoordinatorQueue {
            mode: CoordinatorMode::SoloMid,
            is_ranked: false,
        },
        QueueCard::AllPickUnranked => CoordinatorQueue {
            mode: CoordinatorMode::AllPick,
            is_ranked: false,
        },
        QueueCard::SoloMidRanked => CoordinatorQueue {
            mode: CoordinatorMode::SoloMid,
            is_ranked: true,
        },
        QueueCard::AllPickRanked => CoordinatorQueue {
            mode: CoordinatorMode::AllPick,
            is_ranked: true,
        },
    }
}

const fn card_of(queue: CoordinatorQueue) -> QueueCard {
    match (queue.mode, queue.is_ranked) {
        (CoordinatorMode::SoloMid, false) => QueueCard::SoloMidUnranked,
        (CoordinatorMode::AllPick, false) => QueueCard::AllPickUnranked,
        (CoordinatorMode::SoloMid, true) => QueueCard::SoloMidRanked,
        (CoordinatorMode::AllPick, true) => QueueCard::AllPickRanked,
    }
}

const fn ended_notice_token(kind: FaultKind) -> &'static str {
    match kind {
        FaultKind::Unreachable => "DotaOSS_Services_ConnectionLost",
        other => fault_notice_token(other),
    }
}

const fn fault_notice_token(kind: FaultKind) -> &'static str {
    match kind {
        FaultKind::BadAddress => "DotaOSS_Services_BadAddress",
        FaultKind::Unavailable => "DotaOSS_Accounts_Unreachable",
        FaultKind::Unreachable => "DotaOSS_Services_Unreachable",
        FaultKind::NotTrusted => "DotaOSS_Services_NotTrusted",
        FaultKind::NotThisService => "DotaOSS_Services_NotThisService",
        FaultKind::ServiceIsNewer => "DotaOSS_Services_Newer",
        FaultKind::ServiceIsOlder => "DotaOSS_Services_Older",
        FaultKind::OtherBuild => "DotaOSS_Services_OtherBuild",
        FaultKind::Busy => "DotaOSS_Services_Busy",
        FaultKind::Throttled => "DotaOSS_Services_Throttled",
        FaultKind::NotLoggedIn => "DotaOSS_Accounts_NotLoggedIn",
        FaultKind::BadCredentials => "DotaOSS_Accounts_BadCredentials",
        FaultKind::SessionEnded => "DotaOSS_Accounts_SessionEnded",
        FaultKind::Banned => "DotaOSS_Accounts_Banned",
        FaultKind::LoginTaken => "DotaOSS_Accounts_LoginTaken",
        FaultKind::BadText => "DotaOSS_Accounts_BadText",
        FaultKind::BadAvatar => "DotaOSS_Accounts_BadAvatar",
        FaultKind::AlreadyPlaying => "DotaOSS_Services_AlreadyPlaying",
        FaultKind::NoSuchQueue => "DotaOSS_Services_NoSuchQueue",
        FaultKind::OfferGone => "DotaOSS_Services_OfferGone",
        FaultKind::NoSuchLobby => "DotaOSS_Services_NoSuchLobby",
        FaultKind::LobbyFull => "DotaOSS_Services_LobbyFull",
        FaultKind::BadLobbyPassword => "DotaOSS_Services_BadLobbyPassword",
        FaultKind::BadLobbyName => "DotaOSS_Services_BadLobbyName",
        FaultKind::LobbyNameTaken => "DotaOSS_Services_LobbyNameTaken",
        FaultKind::NotLobbyOwner => "DotaOSS_Services_NotLobbyOwner",
        FaultKind::TooFewPlayers => "DotaOSS_Services_TooFewPlayers",
        FaultKind::NotAllReady => "DotaOSS_Services_NotAllReady",
        FaultKind::LobbyStarting => "DotaOSS_Services_LobbyStarting",
        FaultKind::SeatTaken => "DotaOSS_Services_SeatTaken",
        FaultKind::NoCheats => "DotaOSS_Services_NoCheats",
        FaultKind::NotAllowed => "DotaOSS_Services_NotAllowed",
        FaultKind::NotOffered => "DotaOSS_Services_NotOffered",
        FaultKind::ServiceFault => "DotaOSS_Services_Fault",
    }
}

/// Filter predicate deciding which stock `PopupSettingsReborn` capability-gated keys are mounted.
/// Mounts the complete stock Dota settings tree without pruning convars; only omits
/// platform-unavailable hardware capabilities (such as swapchain `VSyncToggle` on Web).
#[must_use]
pub fn accept_setting_key(key: &str, caps: &MenuCapabilities) -> bool {
    match key {
        "VSyncToggle" => caps.can_toggle_vsync(),
        _ => true,
    }
}

impl MenuStage {
    #[must_use]
    pub fn has_any(&self) -> bool {
        self.boot_loading.is_some()
            || self.dashboard.is_some()
            || self.ready_check.is_some()
            || self.settings.is_some()
            || self.selection.is_some()
    }

    #[must_use]
    pub fn has_boot_loading(&self) -> bool {
        self.boot_loading.is_some()
    }

    #[must_use]
    pub fn has_dashboard(&self) -> bool {
        self.dashboard.is_some()
    }

    /// Show shader compilation progress. Once nothing is left to compile the loading screen stays
    /// until something else is shown.
    pub fn set_shader_loading(&mut self, progress: Option<(u32, u32)>) -> bool {
        if self.shader_loading == progress {
            return false;
        }
        self.shader_loading = progress;
        progress.is_none_or(|(compiled, total)| {
            let shown = self.show_loading(LoadingProgress::Shaders(compiled, total));
            shown.is_ok()
        })
    }

    /// Tells on the loading screen, if there is one, how far something is.
    pub fn show_loading(&mut self, progress: LoadingProgress) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.boot_loading
            && screen.sync(progress)?
        {
            screen.ui_mut().flush();
            surface.invalidate(screen.ui())?;
        }
        Ok(())
    }

    pub fn drop_loading(&mut self) {
        self.boot_loading = None;
    }

    #[must_use]
    pub fn has_ready_check(&self) -> bool {
        self.ready_check.is_some()
    }

    /// Whether the match ready-check modal is mounted and displaying an active offer.
    #[must_use]
    pub fn shows_ready_check(&self) -> bool {
        self.pending_offer.is_some() && self.ready_check.is_some()
    }

    #[must_use]
    pub fn has_settings(&self) -> bool {
        self.settings.is_some()
    }

    #[must_use]
    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    /// What the settings say.
    pub(crate) fn settings(&self) -> &SettingsStore {
        &self.settings_store
    }

    pub(crate) fn shows_damage_numbers(&self) -> bool {
        !self.settings_store.on("dota_hud_disable_damage_numbers")
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn set_setting(&mut self, name: &str, on: bool) {
        self.settings_store.set_bool(name, on);
    }

    #[cfg(feature = "snapshot")]
    pub(crate) fn choose_setting(&mut self, name: &str, value: &str) {
        self.settings_store.set_choice(name, value);
    }

    #[must_use]
    pub fn settings_open(&self) -> bool {
        self.settings_open && self.settings.is_some()
    }

    /// Whether the settings are to be seen: open, or on their way out.
    #[must_use]
    pub fn shows_settings(&self) -> bool {
        (self.settings_open || self.settings_closed_at.is_some()) && self.settings.is_some()
    }

    /// Whether the dashboard is out of focus, for something is in front of it.
    fn blurs_dashboard(&self) -> bool {
        let settings = self.settings.as_ref().zip(self.settings_closed_at);
        let is_leaving = settings.is_some_and(|((settings, _), closed_at)| {
            let now = settings.ui.time().as_micros();
            now.saturating_sub(closed_at.as_micros()) < SHARPENS_AFTER_MICROS
        });
        self.popup_blur || self.settings_open || is_leaving
    }

    pub fn take_pending_settings_open(&mut self) -> bool {
        std::mem::take(&mut self.pending_settings_open)
    }

    /// The revision of the dashboard that is on the screen.
    pub(crate) fn bound_revision(&self) -> Option<u64> {
        self.dashboard.as_ref()?.0.bound_revision()
    }

    #[must_use]
    pub fn has_missing_glyphs(&self) -> bool {
        self.boot_loading
            .as_ref()
            .is_some_and(|(b, _)| b.ui().has_missing_glyphs())
            || self
                .dashboard
                .as_ref()
                .is_some_and(|(d, _)| d.ui.has_missing_glyphs())
            || self
                .ready_check
                .as_ref()
                .is_some_and(|(r, _)| r.ui.has_missing_glyphs())
            || self
                .settings
                .as_ref()
                .is_some_and(|(s, _)| s.ui.has_missing_glyphs())
            || self
                .selection
                .as_ref()
                .is_some_and(|(s, _)| s.ui().has_missing_glyphs())
    }

    pub fn set_fonts(&mut self, fonts: Arc<gemdota_ui::Fonts>) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.boot_loading {
            surface.apply_fonts(screen.ui_mut(), Arc::clone(&fonts))?;
        }
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.apply_fonts(&mut dash.ui, Arc::clone(&fonts))?;
        }
        if let Some((rc, surface)) = &mut self.ready_check {
            surface.apply_fonts(&mut rc.ui, Arc::clone(&fonts))?;
        }
        if let Some((settings, surface)) = &mut self.settings {
            surface.apply_fonts(&mut settings.ui, Arc::clone(&fonts))?;
        }
        if let Some((selection, surface)) = &mut self.selection {
            surface.apply_fonts(selection.ui_mut(), fonts)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn dashboard_over_match(&self) -> bool {
        self.dashboard_over_match
    }

    pub fn set_dashboard_over_match(&mut self, open: bool) {
        if self.dashboard_over_match != open {
            self.dashboard_over_match = open;
            self.bump_dashboard_revision();
        }
    }

    /// Whether the Dashboard surface should be rendered and receive input in `phase`.
    #[must_use]
    pub fn shows_dashboard(&self, phase: Phase) -> bool {
        matches!(
            phase,
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
        ) || (self.dashboard_over_match && matches!(phase, Phase::Starting | Phase::Playing))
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

    /// What is looked for now.
    #[must_use]
    pub fn search(&self) -> Option<Search> {
        self.searching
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

    /// Surface a network connection error (including `BuildMismatch`) into the menu status UI,
    /// exiting any plain-server search state without hiding an active coordinator queue.
    pub fn report_connection_error(&mut self, reason: impl Into<String>) {
        if self.is_plain_target() {
            self.searching = None;
        }
        let text = reason.into();
        let formatted = if text.starts_with("Disconnected:") {
            text
        } else {
            format!("Disconnected: {text}")
        };
        self.status_message = Some(formatted);
        self.status_is_error = true;
        self.showing_cooldown_notice = false;
        self.bump_dashboard_revision();
    }

    /// Surface a non-network host or asset error (boot failure, Blocking shard abort, local
    /// recording error) with a neutral prefix instead of `"Disconnected:"`.
    pub fn report_host_error(&mut self, reason: impl Into<String>) {
        let text = reason.into();
        let formatted = if text.starts_with("Error:")
            || text.starts_with("Asset load error:")
            || text.starts_with("Cannot ")
        {
            text
        } else {
            format!("Error: {text}")
        };
        self.status_message = Some(formatted);
        self.status_is_error = true;
        self.showing_cooldown_notice = false;
        self.bump_dashboard_revision();
    }

    pub(crate) fn clear_notice(&mut self) {
        self.status_message = None;
        self.status_is_error = false;
        self.showing_cooldown_notice = false;
        self.ladder.showing_notice = false;
        self.bump_dashboard_revision();
    }

    /// Tell the trouble that this line of the language of the game is about.
    pub(crate) fn set_notice_of(&mut self, line: &str) {
        if let Some(notice) = self.localized_line(line) {
            self.set_notice(notice, true);
        }
    }

    pub fn set_notice(&mut self, notice: impl Into<String>, is_error: bool) {
        self.status_message = Some(notice.into());
        self.status_is_error = is_error;
        self.showing_cooldown_notice = false;
        self.ladder.showing_notice = false;
        self.bump_dashboard_revision();
    }

    fn push_command(&mut self, cmd: HostCommand) {
        if self.commands.len() >= MAX_HOST_COMMANDS {
            self.commands.pop_front();
        }
        self.commands.push_back(cmd);
    }

    pub fn set_capabilities(&mut self, caps: MenuCapabilities) {
        let offered = |caps: &MenuCapabilities| (caps.can_toggle_vsync(), caps.owns_window());
        let is_offer_changed = offered(&caps) != offered(&self.capabilities);
        self.capabilities = caps;
        if let Some(mode) = self.capabilities.fresh_present_mode()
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
        if is_offer_changed && self.settings.is_some() {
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

    /// The seat that the player can come back to.
    #[must_use]
    pub fn held_seat(&self) -> Option<&HeldSeat> {
        self.held_seat.as_ref()
    }

    /// Offer the seat that a process or a page before this one has kept.
    pub fn restore_seat(&mut self, seat: HeldSeat) {
        self.held_seat = Some(seat);
        self.bump_dashboard_revision();
    }

    /// The player has the seat of this key in a match that goes on.
    pub(crate) fn hold_seat(&mut self, key: SeatKey) {
        self.awaiting_match_start = false;
        if self
            .held_seat
            .as_ref()
            .is_some_and(|seat| seat.key() == key)
        {
            return;
        }
        let Some(seat) = HeldSeat::new(self.server_address().trim(), self.player_name(), key)
        else {
            return;
        };
        self.held_seat = Some(seat.clone());
        self.push_command(HostCommand::KeepSeat(Some(seat)));
        self.bump_dashboard_revision();
    }

    /// There is no way back any more to the seat of this key. One of another match stays.
    pub(crate) fn let_go_of_seat(&mut self, key: Option<SeatKey>) -> Option<HeldSeat> {
        self.awaiting_match_start = false;
        let seat = self.held_seat.take_if(|seat| Some(seat.key()) == key)?;
        self.push_command(HostCommand::KeepSeat(None));
        self.bump_dashboard_revision();
        Some(seat)
    }

    /// Have the host drop its connection.
    pub(crate) fn hang_up(&mut self) {
        if self.commands.back() != Some(&HostCommand::Disconnect) {
            self.push_command(HostCommand::Disconnect);
        }
    }

    /// What the dock offers: the way back into a match, on the screen behind the menu or on a server.
    /// While a server is asked for the seat, the player can ask anew or give it up, and nothing else.
    fn active_match(&self, phase: Phase) -> ActiveMatchDock {
        match phase {
            Phase::Starting | Phase::Playing => ActiveMatchDock::Running,
            Phase::Disconnected => ActiveMatchDock::Disconnected,
            Phase::Offline | Phase::Connecting if self.held_seat.is_some() => {
                ActiveMatchDock::Disconnected
            }
            _ => ActiveMatchDock::Idle,
        }
    }

    pub fn set_connect_target(&mut self, address: &str, name: &str) {
        self.accounts.aim_at(address, name);
        self.dialed = Some(address.to_owned());
        self.bump_dashboard_revision();
    }

    /// The server that was asked last, or that would be asked first.
    fn server_address(&self) -> &str {
        let service = || self.accounts.service().address.as_str();
        self.dialed.as_deref().unwrap_or_else(service)
    }

    pub fn set_local_recordings(&mut self, recordings: impl Into<LocalRecordings>) {
        self.recordings = recordings.into();
        self.bump_dashboard_revision();
    }

    #[must_use]
    pub fn recording_perspective(&self) -> Perspective {
        self.recording_perspective
    }

    pub fn set_recording_perspective(&mut self, perspective: Perspective) {
        self.recording_perspective = perspective;
    }

    pub fn set_dashboard_view(&mut self, view: DashboardView) {
        if self.view != view {
            self.history.truncate(self.history_cursor + 1);
            if self.history.last().copied() != Some(view) {
                self.history.push(view);
                if self.history.len() > MAX_NAV_HISTORY {
                    self.history.remove(0);
                }
                self.history_cursor = self.history.len().saturating_sub(1);
            }
            self.show_view(view);
        }
    }

    /// Whatever was open over the last page goes with it.
    fn show_view(&mut self, view: DashboardView) {
        self.view = view;
        self.demo_menu.is_open = false;
        self.direct_address = None;
        self.forms = profile::Forms::default();
        self.ladder.close_inspected();
        self.service_lobbies.close_prompt();
        self.service_lobbies.refresh();
        if view == DashboardView::Ladder {
            self.ladder.needs_refresh = true;
        } else if self.ladder.showing_notice {
            self.clear_notice();
        }
        if let Some((dash, _)) = &mut self.dashboard {
            dash.set_hero_fullscreen(false);
        }
        self.bump_dashboard_revision();
    }

    fn navigate_back(&mut self) {
        if self.history_cursor > 0 {
            self.history_cursor -= 1;
            self.show_view(self.history[self.history_cursor]);
        }
    }

    fn navigate_forward(&mut self) {
        if self.history_cursor + 1 < self.history.len() {
            self.history_cursor += 1;
            self.show_view(self.history[self.history_cursor]);
        }
    }

    /// Goes up to a page that is above this one, which is a way back if it was come from there.
    fn navigate_up(&mut self, view: DashboardView) {
        let last = self.history_cursor.checked_sub(1);
        if last.is_some_and(|last| self.history[last] == view) {
            self.navigate_back();
        } else {
            self.set_dashboard_view(view);
        }
    }

    /// Shows the hero before this one or after it on the same page, which the way back has no part of.
    fn turn_to_hero(&mut self, forward: bool) {
        let shown = self.view.hero();
        let next = shown
            .zip(self.dashboard.as_ref())
            .and_then(|(place, (dash, _))| {
                dash.adjacent_hero_index(place.into(), &self.hero_search, forward)
            });
        if let Some(place) = next.and_then(|next| u16::try_from(next).ok()) {
            let view = self.view.of_hero(place);
            self.history[self.history_cursor] = view;
            self.show_view(view);
        }
    }

    pub fn set_dashboard_popup_blur(&mut self, blurred: bool) -> Result<(), ClientError> {
        self.popup_blur = blurred;
        let blurs = self.blurs_dashboard();
        if let Some((dash, _)) = &mut self.dashboard {
            dash.set_popup_blur(blurs)?;
            dash.ui.flush();
        }
        Ok(())
    }

    /// Keep the Video `DisplayModeDropDown` synchronized with host fullscreen/windowed state
    /// (`--windowed`, `F11`, or OS display mode changes).
    pub fn set_display_fullscreen(&mut self, fullscreen: bool) {
        self.settings_store.set_dropdown(
            "DisplayModeDropDown",
            if fullscreen {
                store::FULLSCREEN
            } else {
                "window"
            },
        );
    }

    pub fn open_settings(&mut self, open: bool) {
        let next = open && self.settings.is_some();
        if self.settings_open != next {
            self.settings_open = next;
            self.settings_closed_at = None;
            if !next {
                self.listening_key = None;
            }
            if let Some((settings, _)) = &mut self.settings {
                let turned = if next {
                    settings.open()
                } else {
                    settings.set_listening(None).and_then(|()| settings.close())
                };
                debug_assert!(turned.is_ok(), "settings window: {turned:?}");
                let is_leaving = !next && turned.is_ok();
                self.settings_closed_at = is_leaving.then(|| settings.ui.time());
            }
            let blurs = self.blurs_dashboard();
            if let Some((dash, _)) = &mut self.dashboard
                && dash.set_popup_blur(blurs).is_ok()
            {
                dash.ui.flush();
            }
        }
    }

    pub(crate) fn shown_settings(&self) -> Vec<gemdota_ui::menu::Field> {
        let settings = self.settings.iter().flat_map(|(settings, _)| {
            let fields = settings.fields().iter();
            fields.filter(|field| settings.is_shown(field)).cloned()
        });
        settings.collect()
    }

    pub fn select_settings_section(&mut self, section_id: &str) -> Result<bool, ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(false);
        };
        let Some(panel) = settings.section_by_name(section_id) else {
            return Ok(false);
        };
        settings.select(panel)?;
        settings.ui.flush();
        Ok(true)
    }

    pub fn select_settings_subsection(
        &mut self,
        subsection_attr: &str,
    ) -> Result<bool, ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(false);
        };
        let Some((section, target, _)) = settings.subsection_by_attr(subsection_attr) else {
            return Ok(false);
        };
        settings.select_subsection(section, target)?;
        settings.ui.flush();
        Ok(true)
    }

    pub fn set_settings_search(&mut self, query: &str) -> Result<(), ClientError> {
        let Some((settings, _)) = &mut self.settings else {
            return Ok(());
        };
        settings.set_search(query)?;
        settings.ui.flush();
        Ok(())
    }

    pub fn on_settings_wheel(&mut self, steps: i32) -> Result<bool, ClientError> {
        if !self.settings_open() {
            return Ok(false);
        }
        // A key that waits for what to be bound to takes the wheel as well.
        if self.listening_key.is_some() {
            return Ok(false);
        }
        let Some((settings, _)) = &mut self.settings else {
            return Ok(false);
        };
        settings.scroll_by(-steps.saturating_mul(72))?;
        settings.ui.flush();
        Ok(true)
    }

    #[must_use]
    pub fn player_name(&self) -> &str {
        &self.accounts.profile().nickname
    }

    #[must_use]
    pub fn preferred_hero_id(&self) -> HeroId {
        self.selected_hero_id()
            .unwrap_or(dotaoss_core::HEROES[0].id)
    }

    #[must_use]
    pub fn selected_hero_id(&self) -> Option<HeroId> {
        let idx = self.view.hero()?;
        let (dash, _) = self.dashboard.as_ref()?;
        let ui_id = dash.hero_id(idx.into())?;
        let raw = u16::try_from(ui_id.get().checked_sub(1)?).ok()?;
        Some(HeroId(raw))
    }

    /// The hero whose page is on the screen.
    #[must_use]
    pub fn shown_hero_page(&self, phase: Phase) -> Option<HeroId> {
        let shown = self.shows_dashboard(phase) && self.has_dashboard();
        self.selected_hero_id().filter(|_| shown)
    }

    #[must_use]
    pub fn dashboard_abilities_populated(&self) -> bool {
        self.dashboard_abilities_populated
    }

    #[must_use]
    pub fn dashboard_texture_links(&self) -> Option<&[Link<Texture>]> {
        self.dashboard
            .as_ref()
            .map(|(_, surface)| surface.texture_links.as_slice())
    }

    pub fn set_dashboard_ability_icons(
        &mut self,
        icons: BTreeMap<AbilityId, UiImage>,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
    ) -> Result<(), ClientError> {
        let Some((dash, surface)) = &mut self.dashboard else {
            return Ok(());
        };
        for def in &dotaoss_core::HEROES {
            let Some(ui_hero_id) = gemdota_ui::hud::HeroId::new(u32::from(def.id.0) + 1) else {
                continue;
            };
            let list: Vec<(gemdota_ui::hud::AbilityId, UiImage)> =
                crate::hydrate::hero_visible_abilities(def)
                    .filter_map(|ab| {
                        let img = icons.get(&ab)?.clone();
                        let ui_ab = gemdota_ui::hud::AbilityId::new(u32::from(ab.0) + 1)?;
                        Some((ui_ab, img))
                    })
                    .collect();
            dash.set_hero_abilities(ui_hero_id, list);
        }
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        surface.invalidate(&dash.ui)?;
        self.dashboard_ability_icons = icons;
        self.dashboard_abilities_populated = true;
        self.bump_dashboard_revision();
        Ok(())
    }

    #[must_use]
    pub fn active_dashboard_hero_filters(&self) -> &[HeroFilter] {
        self.dashboard
            .as_ref()
            .map_or(&[], |(dash, _)| dash.active_hero_filters())
    }

    /// Tell the host which cursor to show, if it is another one than before or looks different.
    pub(crate) fn tell_cursor(&mut self, kind: CursorKind, has_pictures: bool) {
        let told = ToldCursor {
            kind,
            has_pictures,
            scale: self.cursor_scale(),
        };
        if std::mem::replace(&mut self.told_cursor, told) != told {
            self.push_command(HostCommand::SetCursor(kind));
        }
    }

    /// How large the settings want the cursor, in thousandths. Nothing leaves it to the display.
    pub(crate) fn cursor_scale(&self) -> Option<i32> {
        let store = &self.settings_store;
        if store.bools.get("AutoCursorScaleButton") != Some(&false) {
            return None;
        }
        Some(store.sliders.get("cl_cursor_scale")?.millis())
    }

    pub fn drain_commands(&mut self) -> Vec<HostCommand> {
        self.commands.drain(..).collect()
    }

    pub fn clear(&mut self) {
        self.boot_loading = None;
        self.dashboard = None;
        self.ready_check = None;
        self.settings = None;
        self.selection = None;
        self.locale = None;
        self.settings_open = false;
        self.settings_closed_at = None;
        self.pending_settings_open = false;
        self.popup_blur = false;
        self.settings_needs_remount = false;
        self.listening_key = None;
        self.searching = None;
        self.commands.clear();
        self.hero_count = 0;
        self.dashboard_abilities_populated = false;
        self.dashboard_ability_icons.clear();
    }

    pub fn on_transport_closed(&mut self, reason: Option<String>) {
        if self.is_plain_target() {
            self.searching = None;
        }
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

    pub fn mount_boot_loading(
        &mut self,
        mut screen: BootLoading,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        if let Some((compiled, total)) = self.shader_loading {
            screen.sync(LoadingProgress::Shaders(compiled, total))?;
            screen.ui_mut().flush();
        }
        let surface = UiSurface::new(screen.ui(), Vec::new(), regions)?;
        self.boot_loading = Some((screen, surface));
        Ok(())
    }

    pub fn mount_dashboard(
        &mut self,
        mut dash: Dashboard,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        dash.set_can_quit(self.capabilities.can_quit)?;
        dash.set_popup_blur(self.blurs_dashboard())?;
        dash.ui.flush();
        let hero_count = dash
            .ui
            .panels()
            .iter()
            .filter(|p| p.name.as_deref().is_some_and(|n| n.starts_with("Card")))
            .count();
        self.hero_count = hero_count;
        let mut surface = UiSurface::new(&dash.ui, Vec::new(), regions)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.dashboard = Some((dash, surface));
        self.dashboard_abilities_populated = false;
        self.dashboard_ability_icons.clear();
        Ok(())
    }

    pub fn mount_ready_check(
        &mut self,
        ready_check: ReadyCheck,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let surface = UiSurface::new(&ready_check.ui, Vec::new(), regions)?;
        self.ready_check = Some((ready_check, surface));
        Ok(())
    }

    pub fn mount_settings(
        &mut self,
        mut settings: Settings,
        texture_links: Vec<Link<Texture>>,
        texture_regions: Vec<Option<PaintRegion>>,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let owns_window = self.capabilities.owns_window();
        let is_offered =
            |name: &str| has_effect(name) && (owns_window || !store::OF_THE_WINDOW.contains(&name));
        settings.show_only(is_offered, &store::IDLE_CHOICES)?;
        let mut surface = UiSurface::new(&settings.ui, Vec::new(), regions)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.settings = Some((settings, surface));
        self.settings_closed_at = None;
        self.settings_needs_remount = false;
        Ok(())
    }

    pub fn mount_selection(
        &mut self,
        screen: SelectionScreen,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let surface = UiSurface::new(screen.ui(), Vec::new(), regions)?;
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
        let mut surface = UiSurface::new(screen.ui(), Vec::new(), regions)?;
        surface.texture_links = texture_links;
        surface.texture_regions = texture_regions;
        self.selection = Some((screen, surface));
        Ok(())
    }

    pub fn set_locale(&mut self, locale: Arc<Locale>) {
        self.locale = Some(locale);
    }

    pub fn refresh_surface_regions(
        &mut self,
        mut resolve_tex: impl FnMut(&[Link<Texture>]) -> Vec<Option<PaintRegion>>,
        regions: &BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.boot_loading {
            surface.regions.extend(regions.clone());
            surface.invalidate(screen.ui())?;
        }
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.texture_regions = resolve_tex(&surface.texture_links);
            surface.regions.extend(regions.clone());
            surface.invalidate(&dash.ui)?;
        }
        if let Some((rc, surface)) = &mut self.ready_check {
            surface.texture_regions = resolve_tex(&surface.texture_links);
            surface.regions.extend(regions.clone());
            surface.invalidate(&rc.ui)?;
        }
        if let Some((settings, surface)) = &mut self.settings {
            surface.texture_regions = resolve_tex(&surface.texture_links);
            surface.regions.extend(regions.clone());
            surface.invalidate(&settings.ui)?;
        }
        if let Some((selection, surface)) = &mut self.selection {
            surface.texture_regions = resolve_tex(&surface.texture_links);
            surface.regions.extend(regions.clone());
            surface.invalidate(selection.ui())?;
        }
        Ok(())
    }

    /// Synchronize every mounted Settings widget from live engine/audio/camera/key/GPU state
    /// and the client `SettingsStore`.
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
            if field.kind == FieldKind::DropDown {
                if let Some(wanted) = self.settings_store.dropdowns.get(&field.name)
                    && let Ok(opts) = settings
                        .ui
                        .dropdown_options(field.panel)
                        .map(<[PanelId]>::to_vec)
                    && let Some(opt_id) = opts.into_iter().find(|&o| {
                        settings.ui.panel(o).ok().is_some_and(|p| {
                            p.attr("value") == Some(wanted.as_str())
                                || p.name.as_deref() == Some(wanted.as_str())
                        })
                    })
                {
                    settings.ui.set_dropdown_selected(field.panel, opt_id)?;
                }
                continue;
            }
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
                other => match &field.kind {
                    FieldKind::Key => {
                        let chord = keys.chord_for_action(other);
                        let text = chord.and_then(|c| PlayerText::new(&c.display()).ok());
                        Some(SettingValue::Key(text))
                    }
                    FieldKind::Check => Some(SettingValue::Check(
                        self.settings_store
                            .bools
                            .get(other)
                            .copied()
                            .unwrap_or(false),
                    )),
                    FieldKind::Choice(opts) => {
                        let chosen = self
                            .settings_store
                            .choices
                            .get(other)
                            .map(String::as_str)
                            .or_else(|| opts.first().map(|(_, v)| v.as_str()));
                        chosen.map(SettingValue::Choice)
                    }
                    FieldKind::Slider { min, max } => {
                        let raw = self
                            .settings_store
                            .sliders
                            .get(other)
                            .copied()
                            .unwrap_or(*min);
                        let clamped =
                            Amount::from_millis(raw.millis().clamp(min.millis(), max.millis()));
                        Some(SettingValue::Slider(clamped))
                    }
                    FieldKind::DropDown => None,
                },
            };
            if let Some(value) = val
                && settings.set(field.panel, value).is_err()
            {
                continue;
            }
        }
        // Apply stock CSS state classes driven by interrelated settings.
        let use_custom_res = self
            .settings_store
            .choices
            .get("CustomResolution")
            .is_some_and(|v| v == "UseCustomResolution");
        let use_advanced_video = self
            .settings_store
            .choices
            .get("VideoDetails")
            .is_none_or(|v| v == "UseAdvancedVideoButton");
        let direct_cast = self
            .settings_store
            .bools
            .get("DirectCastBindingCheckBox")
            .copied()
            .unwrap_or(false);
        let bg = self
            .settings_store
            .choices
            .get("dota_minimap_background_option")
            .map_or("2", String::as_str);
        let primary = self
            .settings_store
            .choices
            .get("dota_minimap_primary_option")
            .map_or("0", String::as_str);
        let secondary = self
            .settings_store
            .choices
            .get("dota_minimap_secondary_option")
            .map_or("3", String::as_str);
        settings.sync_dependent_states(
            use_custom_res,
            use_advanced_video,
            direct_cast,
            [bg, primary, secondary],
            self.settings_store.on("dota_hud_colorblind"),
        )?;
        settings.ui.flush();
        Ok(())
    }

    pub fn resize(&mut self, viewport: Viewport) {
        if let Some((screen, _)) = &mut self.boot_loading {
            screen.resize(viewport);
        }
        if let Some((dash, _)) = &mut self.dashboard {
            dash.resize(viewport);
        }
        if let Some((rc, _)) = &mut self.ready_check {
            rc.resize(viewport);
        }
        if let Some((settings, _)) = &mut self.settings {
            settings.resize(viewport);
        }
        if let Some((screen, _)) = &mut self.selection {
            screen.resize(viewport);
        }
    }

    pub fn invalidate(&mut self) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.boot_loading {
            surface.invalidate(screen.ui())?;
        }
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.invalidate(&dash.ui)?;
        }
        if let Some((rc, surface)) = &mut self.ready_check {
            surface.invalidate(&rc.ui)?;
        }
        if let Some((settings, surface)) = &mut self.settings {
            surface.invalidate(&settings.ui)?;
        }
        if let Some((screen, surface)) = &mut self.selection {
            surface.invalidate(screen.ui())?;
        }
        Ok(())
    }

    pub fn invalidate_boot_loading(&mut self) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.boot_loading {
            surface.invalidate(screen.ui())?;
        }
        Ok(())
    }

    pub fn invalidate_dashboard(&mut self) -> Result<(), ClientError> {
        if let Some((dash, surface)) = &mut self.dashboard {
            surface.invalidate(&dash.ui)?;
        }
        Ok(())
    }

    pub fn invalidate_ready_check(&mut self) -> Result<(), ClientError> {
        if let Some((rc, surface)) = &mut self.ready_check {
            surface.invalidate(&rc.ui)?;
        }
        Ok(())
    }

    pub fn invalidate_settings(&mut self) -> Result<(), ClientError> {
        if let Some((settings, surface)) = &mut self.settings {
            surface.invalidate(&settings.ui)?;
        }
        Ok(())
    }

    pub fn invalidate_selection(&mut self) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.selection {
            surface.invalidate(screen.ui())?;
        }
        Ok(())
    }

    #[must_use]
    pub fn boot_loading_ui(&self) -> Option<&Ui> {
        self.boot_loading.as_ref().map(|(s, _)| s.ui())
    }

    #[must_use]
    pub fn dashboard_ui(&self) -> Option<&Ui> {
        self.dashboard.as_ref().map(|(d, _)| &d.ui)
    }

    pub fn dashboard_ui_mut(&mut self) -> Option<&mut Ui> {
        self.dashboard.as_mut().map(|(d, _)| &mut d.ui)
    }

    #[must_use]
    pub fn ready_check_ui(&self) -> Option<&Ui> {
        self.ready_check.as_ref().map(|(r, _)| &r.ui)
    }

    pub fn ready_check_ui_mut(&mut self) -> Option<&mut Ui> {
        self.ready_check.as_mut().map(|(r, _)| &mut r.ui)
    }

    #[must_use]
    pub fn settings_ui(&self) -> Option<&Ui> {
        self.settings.as_ref().map(|(s, _)| &s.ui)
    }

    /// The settings once they are closed, while they fade over the screen that has the input again.
    #[must_use]
    pub fn fading_ui(&self) -> Option<&Ui> {
        self.settings_ui()
            .filter(|_| self.settings_closed_at.is_some())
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

    #[must_use]
    pub fn selection(&self) -> Option<&SelectionScreen> {
        self.selection.as_ref().map(|(s, _)| s)
    }

    /// What every mounted menu asks to sound, oldest document first.
    pub fn drain_cues(&mut self) -> Vec<gemdota_ui::Cue> {
        let dashboard = self.dashboard.iter_mut().map(|(d, _)| &mut d.ui);
        let ready_check = self.ready_check.iter_mut().map(|(r, _)| &mut r.ui);
        let selection = self.selection.iter_mut().map(|(s, _)| s.ui_mut());
        let settings = self.settings.iter_mut().map(|(s, _)| &mut s.ui);
        dashboard
            .chain(ready_check)
            .chain(selection)
            .chain(settings)
            .flat_map(Ui::drain_cues)
            .collect()
    }

    pub fn selection_mut(&mut self) -> Option<&mut SelectionScreen> {
        self.selection.as_mut().map(|(s, _)| s)
    }

    #[must_use]
    pub fn active_ui(&self, phase: Phase) -> Option<&Ui> {
        if self.shows_ready_check() {
            return self.ready_check_ui();
        }
        if self.settings_open() {
            return self.settings_ui();
        }
        self.base_ui(phase)
    }

    pub fn active_ui_mut(&mut self, phase: Phase) -> Option<&mut Ui> {
        if self.shows_ready_check() {
            return self.ready_check_ui_mut();
        }
        if self.settings_open() {
            return self.settings_ui_mut();
        }
        self.base_ui_mut(phase)
    }

    /// Underlying menu UI behind an open modal (Dashboard or SelectionScreen), or `None` for match HUD.
    #[must_use]
    pub fn base_ui(&self, phase: Phase) -> Option<&Ui> {
        if phase == Phase::Selecting {
            return self.selection_ui();
        }
        if self.shows_dashboard(phase) {
            return self.dashboard_ui();
        }
        None
    }

    pub fn base_ui_mut(&mut self, phase: Phase) -> Option<&mut Ui> {
        if phase == Phase::Selecting {
            return self.selection_ui_mut();
        }
        if self.shows_dashboard(phase) {
            return self.dashboard_ui_mut();
        }
        None
    }

    /// Propagate newly resident pack image display dimensions into every mounted menu `Ui`,
    /// invalidating any screen whose dimensions changed.
    pub fn sync_stock_image_sizes(
        &mut self,
        pack: &gemdota_assets::Pack,
        assets: &gemdota_assets::Assets,
        shared: Option<&crate::hydrate::PanoramaShared>,
    ) -> Result<bool, ClientError> {
        let mut changed = false;
        if let Some((screen, surface)) = &mut self.boot_loading
            && crate::hydrate::register_ui_stock_image_sizes(pack, assets, screen.ui_mut(), shared)
        {
            surface.invalidate(screen.ui())?;
            changed = true;
        }
        if let Some((dash, surface)) = &mut self.dashboard
            && crate::hydrate::register_ui_stock_image_sizes(pack, assets, &mut dash.ui, shared)
        {
            surface.invalidate(&dash.ui)?;
            changed = true;
        }
        if let Some((rc, surface)) = &mut self.ready_check
            && crate::hydrate::register_ui_stock_image_sizes(pack, assets, &mut rc.ui, shared)
        {
            surface.invalidate(&rc.ui)?;
            changed = true;
        }
        if let Some((settings, surface)) = &mut self.settings
            && crate::hydrate::register_ui_stock_image_sizes(pack, assets, &mut settings.ui, shared)
        {
            surface.invalidate(&settings.ui)?;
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
            surface.invalidate(selection.ui())?;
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
            .present(UiTime::from_micros(at.nanos() / 1000))?;
        if !settings.is_fading()? {
            self.settings_closed_at = None;
        }
        Ok(Some(&settings.ui))
    }

    pub fn bind_ready_check_for_frame(&mut self, at: Instant) -> Result<Option<&Ui>, ClientError> {
        self.expire_pending_offer(at);
        let Some(pending) = &self.pending_offer else {
            return Ok(None);
        };
        let offer = MatchOffer {
            accepted: pending.offer.accepted,
            of: pending.offer.of,
            remaining_seconds: remaining_seconds(
                at,
                pending.received_at,
                pending.offer.answer_within,
            ),
            answered: pending.answered,
        };
        let Some((ready_check, _)) = &mut self.ready_check else {
            return Ok(None);
        };
        ready_check.bind(UiTime::from_micros(at.nanos() / 1000), offer)?;
        Ok(Some(&ready_check.ui))
    }

    pub fn sync_selection_chat(&mut self, chat: &VecDeque<ChatLine>) -> Result<(), ClientError> {
        let Some((screen, _)) = &mut self.selection else {
            return Ok(());
        };
        screen.bind_chat(chat)?;
        Ok(())
    }

    pub fn bind_selection_for_frame(
        &mut self,
        at: Instant,
        lobby: LobbyView<'_>,
    ) -> Result<Option<(&Ui, &UiSurface)>, ClientError> {
        let Some((screen, surface)) = &mut self.selection else {
            return Ok(None);
        };
        screen.bind(at, lobby)?;
        Ok(Some((screen.ui(), surface)))
    }

    pub fn bind_dashboard_for_frame(
        &mut self,
        at: Instant,
        phase: Phase,
        lobby: LobbyView<'_>,
    ) -> Result<Option<(&Ui, &UiSurface)>, ClientError> {
        let blurs = self.blurs_dashboard();
        let active_match = self.active_match(phase);
        let ladder_connected = self.can_query_ladder();
        if self.view == DashboardView::Ladder
            && self.ladder.from_service
            && let Some((dash, _)) = &self.dashboard
        {
            let range = dash
                .visible_ladder_range(self.ladder.rows.len(), avatar::MAX_VISIBLE_LADDER_AVATARS);
            if self.ladder.update_visible_range(range) {
                self.touch_visible_avatars();
                self.bump_dashboard_revision();
                self.flush_avatar_requests(at);
                self.drain_coordinator_errands();
            }
        }
        let avatar_service = self.active_avatar_service_key();
        let own_remote_avatar = self.own_remote_avatar_image();
        let inspected_avatar = self.inspected_avatar_image();
        let ladder_rows = self
            .ladder
            .displayed_rows_with_avatars(avatar_service.as_ref(), &self.avatar_cache);
        let ladder_own = self
            .ladder
            .own_row_with_avatar(avatar_service.as_ref(), &self.avatar_cache);
        let inspected_ratings = self.ladder.inspected_ratings();
        let player_card = self
            .ladder
            .inspected_view(&inspected_ratings, inspected_avatar);
        let own_ratings = self.ladder.own_ratings();
        let cooldown_secs = if let Some((started, duration)) = self.queue_cooldown {
            let rem = remaining_seconds(at, started, duration);
            if rem == 0 {
                self.queue_cooldown = None;
                if self.showing_cooldown_notice {
                    self.clear_notice();
                }
                None
            } else {
                if self.showing_cooldown_notice {
                    self.status_message = Some(self.format_cooldown_notice(rem));
                }
                Some(rem)
            }
        } else {
            None
        };
        let Some((dash, surface)) = &mut self.dashboard else {
            return Ok(None);
        };
        dash.set_popup_blur(blurs)?;
        let ui_time = UiTime::from_micros(at.nanos() / 1000);
        let recordings = self.recordings.newest.iter().take(MAX_RECORDINGS);
        let recording_rows: Vec<RecordingRow> = recordings
            .filter_map(|rec| {
                let note = rec.status_note.as_deref();
                Some(RecordingRow {
                    label: PlayerText::new(&rec.label).ok()?,
                    players: rec.players,
                    capacity: rec.capacity,
                    compatible: rec.compatible,
                    note: note.and_then(|note| PlayerText::new(note).ok()),
                })
            })
            .collect();
        let shown_accounts = profile::Shown::new(
            &self.accounts,
            self.desk.descriptors(),
            &self.forms,
            dash.ui.locale(),
            own_remote_avatar,
        )?;

        let player_name = PlayerText::new(&self.accounts.profile().nickname)?;
        let is_at_server = phase == Phase::Lobby && !lobby.seats.is_empty();
        let room = if is_at_server {
            // Whoever is in a lobby has found the server.
            self.direct_address = None;
            let service = &self.accounts.service().address;
            let address = self.dialed.as_ref().unwrap_or(service);
            Some(self.lobbies.room(lobby, address, &player_name)?)
        } else {
            let me = self.logged_in_me.as_ref();
            let server = &self.accounts.service().name;
            me.and_then(|me| self.service_lobbies.room(at, me.player, server))
        };
        let has_service =
            service_lobby::has_lobbies(self.logged_in_me.as_ref(), self.active_target.as_ref());
        let service_rows = has_service.then(|| self.service_lobbies.rows(&dash.ui));

        let searching = self.searching.map(|search| {
            let elapsed_ns = at.since(search.since).map_or(0, |d| d.nanos());
            let prior_ns = self.search_prior_wait.as_nanos().min(u128::from(u64::MAX)) as u64;
            let secs =
                (elapsed_ns.saturating_add(prior_ns) / 1_000_000_000).min(i32::MAX as u64) as i32;
            (search.card, secs)
        });
        let status_message = self
            .status_message
            .as_deref()
            .and_then(|s| PlayerText::new(s).ok());

        let connecting = (phase == Phase::Connecting)
            .then(|| dash.ui.token("DotaOSS_Lobbies_Connecting").ok())
            .flatten()
            .and_then(|line| dash.ui.locale().get(&line));
        let connecting = connecting.and_then(|line| {
            let address = self.dialed.as_deref()?;
            PlayerText::new(&format!("{line} {address}")).ok()
        });
        let direct_connect = self.direct_address.as_deref().map(|address| DirectConnect {
            address,
            has_local: self.capabilities.local_server_address.is_some(),
            is_ready: active_match == ActiveMatchDock::Idle,
            status: status_message.clone().or(connecting),
            is_error: self.status_is_error,
        });
        let profile_tab = match self.view {
            DashboardView::Profile(tab) => tab,
            _ => ProfileTab::History,
        };
        let page = if is_at_server {
            MenuPage::Lobbies
        } else {
            self.view.page()
        };
        let state = DashboardState {
            page,
            can_back: self.history_cursor > 0,
            can_forward: self.history_cursor + 1 < self.history.len(),
            player_name,
            searching,
            allow_bots: self.allow_bots,
            status_message,
            status_is_error: self.status_is_error,
            active_match,
            lobbies: service_rows
                .as_deref()
                .unwrap_or_else(|| self.lobbies.listed()),
            lobby_browser: self
                .service_lobbies
                .browser(has_service, self.lobbies.search()),
            lobby_search: self.lobbies.search(),
            lobby_password: self.service_lobbies.prompt(),
            lobby_form: self.lobbies.form(has_service, &self.service_lobbies),
            lobby_maps: self.lobbies.maps(),
            direct_connect,
            room: room.as_ref(),
            profile: shown_accounts.view(
                &self.forms,
                profile_tab,
                &self.accounts,
                self.desk.descriptors(),
                self.logged_in_me.is_some(),
                own_ratings,
            ),
            recordings: &recording_rows,
            recordings_on_disk: self.recordings.on_disk,
            ladder_mode_all_pick: self.ladder.mode_all_pick,
            ladder_filter: self.ladder.filter,
            ladder_search: &self.ladder.search,
            ladder_rows: &ladder_rows,
            ladder_own: ladder_own.as_ref(),
            ladder_connected,
            player_card,
            selected_hero: self.view.hero().map(usize::from),
            demo_menu: self.demo_menu,
            hero_search: &self.hero_search,
        };
        let effective_revision = dashboard_effective_revision(
            self.dashboard_revision,
            phase,
            searching,
            [cooldown_secs, self.service_lobbies.countdown(at)],
            lobby,
        );
        let showcase_tip =
            dash.hovered_showcase_ability()
                .and_then(|(ui_hero, ui_ability, anchor)| {
                    let hero = HeroId(u16::try_from(ui_hero.get().checked_sub(1)?).ok()?);
                    let ability = AbilityId(u16::try_from(ui_ability.get().checked_sub(1)?).ok()?);
                    gemdota_engine::api::hero_ability_tooltip(
                        &dash.ui,
                        hero,
                        ability,
                        anchor,
                        &self.dashboard_ability_icons,
                    )
                });
        let tooltip = showcase_tip.or_else(|| dash.hero_card_tooltip());
        dash.bind_tooltip(ui_time, tooltip.as_ref())?;
        dash.bind(ui_time, &state, effective_revision)?;
        if self.service_lobbies.takes_focus() {
            dash.focus_lobby_password()?;
        }
        Ok(Some((&dash.ui, surface)))
    }

    #[must_use]
    pub fn ready_check_regions(&self) -> Option<&BTreeMap<String, PaintRegion>> {
        self.ready_check.as_ref().map(|(_, s)| &s.regions)
    }

    #[must_use]
    pub fn settings_regions(&self) -> Option<&BTreeMap<String, PaintRegion>> {
        self.settings.as_ref().map(|(_, s)| &s.regions)
    }

    #[must_use]
    pub fn active_texture_links(&self, phase: Phase) -> &[Link<Texture>] {
        if self.shows_ready_check() {
            return self
                .ready_check
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links);
        }
        if self.settings_open() {
            return self
                .settings
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links);
        }
        if phase == Phase::Selecting {
            return self
                .selection
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links);
        }
        if self.shows_dashboard(phase) {
            return self
                .dashboard
                .as_ref()
                .map_or(&[], |(_, s)| &s.texture_links);
        }
        &[]
    }

    #[must_use]
    pub fn surface_publication(&self, which: MenuSurfaceKind) -> Option<&Publication> {
        match which {
            MenuSurfaceKind::BootLoading => self.boot_loading.as_ref().map(|(_, s)| &s.publication),
            MenuSurfaceKind::Dashboard => self.dashboard.as_ref().map(|(_, s)| &s.publication),
            MenuSurfaceKind::ReadyCheck => self.ready_check.as_ref().map(|(_, s)| &s.publication),
            MenuSurfaceKind::Settings => self.settings.as_ref().map(|(_, s)| &s.publication),
            MenuSurfaceKind::Selection => self.selection.as_ref().map(|(_, s)| &s.publication),
        }
    }

    #[must_use]
    pub fn surface_fresh_atlas_baseline(&self, which: MenuSurfaceKind) -> bool {
        match which {
            MenuSurfaceKind::BootLoading => self
                .boot_loading
                .as_ref()
                .is_some_and(|(_, s)| s.last_refresh_was_fresh_baseline()),
            MenuSurfaceKind::Dashboard => self
                .dashboard
                .as_ref()
                .is_some_and(|(_, s)| s.last_refresh_was_fresh_baseline()),
            MenuSurfaceKind::ReadyCheck => self
                .ready_check
                .as_ref()
                .is_some_and(|(_, s)| s.last_refresh_was_fresh_baseline()),
            MenuSurfaceKind::Settings => self
                .settings
                .as_ref()
                .is_some_and(|(_, s)| s.last_refresh_was_fresh_baseline()),
            MenuSurfaceKind::Selection => self
                .selection
                .as_ref()
                .is_some_and(|(_, s)| s.last_refresh_was_fresh_baseline()),
        }
    }

    #[must_use]
    pub fn surface_glyph_atlas_side(&self, which: MenuSurfaceKind) -> Option<u32> {
        match which {
            MenuSurfaceKind::BootLoading => self
                .boot_loading
                .as_ref()
                .map(|(_, s)| s.glyph_atlas_side()),
            MenuSurfaceKind::Dashboard => {
                self.dashboard.as_ref().map(|(_, s)| s.glyph_atlas_side())
            }
            MenuSurfaceKind::ReadyCheck => {
                self.ready_check.as_ref().map(|(_, s)| s.glyph_atlas_side())
            }
            MenuSurfaceKind::Settings => self.settings.as_ref().map(|(_, s)| s.glyph_atlas_side()),
            MenuSurfaceKind::Selection => {
                self.selection.as_ref().map(|(_, s)| s.glyph_atlas_side())
            }
        }
    }

    #[must_use]
    pub fn surface_glyph_atlas_stats(
        &self,
        which: MenuSurfaceKind,
    ) -> Option<(gemdota_engine::api::GlyphAtlasStats, u64)> {
        match which {
            MenuSurfaceKind::BootLoading => self
                .boot_loading
                .as_ref()
                .map(|(_, s)| (s.glyph_atlas_stats(), s.glyph_atlas_overflows())),
            MenuSurfaceKind::Dashboard => self
                .dashboard
                .as_ref()
                .map(|(_, s)| (s.glyph_atlas_stats(), s.glyph_atlas_overflows())),
            MenuSurfaceKind::ReadyCheck => self
                .ready_check
                .as_ref()
                .map(|(_, s)| (s.glyph_atlas_stats(), s.glyph_atlas_overflows())),
            MenuSurfaceKind::Settings => self
                .settings
                .as_ref()
                .map(|(_, s)| (s.glyph_atlas_stats(), s.glyph_atlas_overflows())),
            MenuSurfaceKind::Selection => self
                .selection
                .as_ref()
                .map(|(_, s)| (s.glyph_atlas_stats(), s.glyph_atlas_overflows())),
        }
    }

    pub fn publication(&self, phase: Phase) -> Option<&Publication> {
        if self.shows_ready_check() {
            return self.ready_check.as_ref().map(|(_, s)| &s.publication);
        }
        if self.settings_open() {
            return self.settings.as_ref().map(|(_, s)| &s.publication);
        }
        if phase == Phase::Selecting {
            return self.selection.as_ref().map(|(_, s)| &s.publication);
        }
        if self.shows_dashboard(phase) {
            return self.dashboard.as_ref().map(|(_, s)| &s.publication);
        }
        None
    }

    #[must_use]
    pub fn clamped_frames(&self) -> u64 {
        self.dashboard.as_ref().map_or(0, |(_, s)| s.clamped_frames)
            + self
                .ready_check
                .as_ref()
                .map_or(0, |(_, s)| s.clamped_frames)
            + self.settings.as_ref().map_or(0, |(_, s)| s.clamped_frames)
            + self.selection.as_ref().map_or(0, |(_, s)| s.clamped_frames)
    }

    #[must_use]
    pub fn complex_clip_fallbacks(&self) -> u64 {
        self.dashboard
            .as_ref()
            .map_or(0, |(_, s)| s.complex_clip_fallbacks)
            + self
                .ready_check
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
                    settings.set_listening(None)?;
                    settings.ui.flush();
                }
            } else if let Some((settings, _)) = &mut self.settings
                && !settings.search_query().is_empty()
            {
                settings.set_search("")?;
                settings.ui.set_focus(None)?;
                settings.ui.flush();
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
                settings.set_listening(None)?;
            }
            self.sync_settings_values(camera, audio, keys)?;
            return Ok(true);
        }
        if let Some((settings, _)) = &mut self.settings
            && settings.search_focused()
        {
            match code {
                "Enter" | "NumpadEnter" => {
                    settings.ui.set_focus(None)?;
                    settings.ui.flush();
                }
                "Backspace" => {
                    let mut next = settings.search_query().to_owned();
                    next.pop();
                    settings.set_search(&next)?;
                    settings.ui.flush();
                }
                _ => {
                    if let Some(ch) = crate::w3c_printable_char(code, modifiers) {
                        let mut next = settings.search_query().to_owned();
                        if next.chars().count() < 64 {
                            next.push(ch);
                            settings.set_search(&next)?;
                            settings.ui.flush();
                        }
                    }
                }
            }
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
        keys: &mut Keys,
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
        let result = settings.ui.pointer(
            UiTime::from_micros(at.nanos() / 1000),
            pointer.source,
            event,
        )?;
        settings.follow_pointer()?;
        let Some(action) = result.activate.and_then(|t| settings.action(t)) else {
            return Ok(());
        };
        match action {
            SettingAction::Close => {
                self.open_settings(false);
            }
            SettingAction::Section(section) => {
                settings.select(section)?;
                settings.ui.flush();
            }
            SettingAction::SubSection {
                section, target, ..
            } => {
                settings.select_subsection(section, target)?;
                settings.ui.flush();
            }
            SettingAction::ClearSearch => {
                settings.set_search("")?;
                settings.ui.flush();
            }
            SettingAction::ApplyResolution => {
                self.sync_settings_values(camera, audio, keys)?;
            }
            SettingAction::ClearKey(panel) => {
                if let Some(field) = settings.fields().iter().find(|f| f.panel == panel).cloned() {
                    keys.unbind_action(&field.name);
                    self.sync_settings_values(camera, audio, keys)?;
                }
            }
            SettingAction::ResetDefaults(scope) => {
                match scope {
                    ResetScope::Hotkeys => {
                        keys.reset_defaults();
                        self.settings_store.reset_hotkeys();
                    }
                    ResetScope::Video => {
                        self.settings_store.reset_video();
                        if let Some(mode) = self.capabilities.fresh_present_mode()
                            && self.present_mode != mode
                        {
                            self.present_mode = mode;
                            self.push_command(HostCommand::SetPresentMode(mode));
                        }
                    }
                    ResetScope::Audio => {
                        audio.set_gains(AudioGains::default());
                        self.settings_store.reset_audio();
                    }
                }
                self.sync_settings_values(camera, audio, keys)?;
            }
            SettingAction::Choose { field, option } => {
                let entry = settings.fields().iter().find(|f| f.panel == field).cloned();
                if let Some(entry) = entry {
                    match &entry.kind {
                        FieldKind::Choice(opts) => {
                            if let Some((_, val)) = opts.iter().find(|(id, _)| *id == option) {
                                self.settings_store
                                    .choices
                                    .insert(entry.name.clone(), val.clone());
                                self.sync_settings_values(camera, audio, keys)?;
                            }
                        }
                        FieldKind::DropDown => {
                            if let Ok(opt_panel) = settings.ui.panel(option)
                                && let Some(val) = opt_panel
                                    .attr("value")
                                    .or(opt_panel.name.as_deref())
                                    .map(str::to_owned)
                            {
                                if entry.name == "DisplayModeDropDown" {
                                    self.push_command(HostCommand::SetFullscreen(val != "window"));
                                }
                                self.settings_store.dropdowns.insert(entry.name, val);
                            }
                            self.sync_settings_values(camera, audio, keys)?;
                        }
                        _ => {}
                    }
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
                        settings.set_listening(Some(panel))?;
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
                        other => {
                            let cur = self
                                .settings_store
                                .bools
                                .get(other)
                                .copied()
                                .unwrap_or(false);
                            self.settings_store.bools.insert(other.to_owned(), !cur);
                            self.sync_settings_values(camera, audio, keys)?;
                        }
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
                                other => {
                                    self.settings_store.sliders.insert(other.to_owned(), amount);
                                }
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

    /// Type into the text entry that has the focus, if one has.
    fn type_text(
        &mut self,
        at: Instant,
        phase: Phase,
        code: &str,
        modifiers: crate::Modifiers,
        down: bool,
    ) -> Option<DashboardOutcome> {
        let Some((dash, _)) = &self.dashboard else {
            return None;
        };
        let focused = dash.ui.focused().and_then(|id| dash.ui.panel(id).ok());
        let name = focused.and_then(|panel| panel.name.clone())?;
        let (text, capacity) = self.typed_text(&name)?;
        if !down {
            return Some(DashboardOutcome::None);
        }
        let mut is_changed = false;
        let is_entered = matches!(code, "Enter" | "NumpadEnter");
        match code {
            "Escape" | "Enter" | "NumpadEnter" => {
                if let Some((dash, _)) = &mut self.dashboard {
                    let cleared = dash.ui.set_focus(None);
                    debug_assert!(cleared.is_ok(), "clearing dashboard focus cannot fail");
                    dash.ui.flush();
                }
            }
            "Backspace" => is_changed = text.pop().is_some(),
            _ => match crate::w3c_printable_char(code, modifiers) {
                Some(letter) if text.chars().count() < capacity => {
                    text.push(letter);
                    is_changed = true;
                }
                _ => return Some(DashboardOutcome::None),
            },
        }
        let mut outcome = DashboardOutcome::None;
        match name.as_str() {
            "LadderSearch" if is_entered => {
                self.request_ladder(at);
                outcome = self.pump_coordinator(at);
            }
            "LadderSearch" if is_changed => self.schedule_ladder_search(at),
            "LobbySearchTextEntry" if is_entered || is_changed => {
                self.on_lobby_search_typed(at, is_entered);
                outcome = self.pump_coordinator(at);
            }
            "PasswordTextEntry" if is_entered && self.service_lobbies.has_prompt() => {
                outcome = self.join_with_password(at, phase);
            }
            // The player never clicked into that field, so they have nothing to get out of first.
            "PasswordTextEntry" if code == "Escape" => self.service_lobbies.close_prompt(),
            _ => {}
        }
        self.bump_dashboard_revision();
        Some(outcome)
    }

    fn on_heroes_search_key(
        &mut self,
        code: &str,
        modifiers: crate::Modifiers,
        down: bool,
    ) -> Option<DashboardOutcome> {
        match code {
            "Escape" if !self.hero_search.is_empty() => {
                if down {
                    self.hero_search.clear();
                    self.bump_dashboard_revision();
                }
                Some(DashboardOutcome::None)
            }
            "Backspace" if !self.hero_search.is_empty() => {
                if down {
                    self.hero_search.pop();
                    self.bump_dashboard_revision();
                }
                Some(DashboardOutcome::None)
            }
            _ => {
                let ch = crate::w3c_printable_char(code, modifiers)?;
                if !(ch.is_ascii_alphanumeric() || ch == ' ' || ch == '-') {
                    return None;
                }
                if down && self.hero_search.chars().count() < 32 {
                    self.hero_search.push(ch);
                    self.bump_dashboard_revision();
                }
                Some(DashboardOutcome::None)
            }
        }
    }

    /// Handle keyboard input on focused Dashboard text entries and
    /// stock `DOTAHeroGridNew` type-to-search / `DOTAHeroPageNewV2` Escape navigation.
    pub fn on_dashboard_key(
        &mut self,
        at: Instant,
        phase: Phase,
        code: &str,
        modifiers: crate::Modifiers,
        down: bool,
    ) -> Option<DashboardOutcome> {
        if !self.shows_dashboard(phase) {
            return None;
        }
        if self.on_player_card_key(code, down) {
            return Some(DashboardOutcome::None);
        }
        if let Some(outcome) = self.type_text(at, phase, code, modifiers, down) {
            return Some(outcome);
        }
        if self.on_lobby_key(phase, code, down) || self.on_account_key(code, down) {
            return Some(DashboardOutcome::None);
        }
        let Some((dash, _)) = &mut self.dashboard else {
            return None;
        };
        if let Some(above) = self.view.above() {
            if code != "Escape" {
                return None;
            }
            if !down {
                return Some(DashboardOutcome::None);
            }
            if self.demo_menu.is_open {
                self.demo_menu.is_open = false;
                self.bump_dashboard_revision();
            } else if dash.hero_fullscreen() {
                dash.set_hero_fullscreen(false);
                self.bump_dashboard_revision();
            } else {
                self.navigate_up(above);
            }
            return Some(DashboardOutcome::None);
        }
        if self.view != DashboardView::Heroes {
            return None;
        }
        self.on_heroes_search_key(code, modifiers, down)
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
        // A click beside the menu of the maps closes it, whatever else it does.
        if self.demo_menu.is_open && gesture == Gesture::Down && !dash.is_on_demo_menu(pt) {
            self.demo_menu.is_open = false;
            self.dashboard_revision = self.dashboard_revision.wrapping_add(1);
        }
        let shown = (dash.lobby_choice()?, dash.lobby_mode_filter()?);
        let result = dash
            .ui
            .pointer(UiTime::from_micros(at.nanos() / 1000), source, event)?;
        let action = result.activate.and_then(|t| dash.action(t));
        let chosen = (dash.lobby_choice()?, dash.lobby_mode_filter()?);
        if chosen.0 != shown.0 {
            self.sync_lobby_choice(chosen.0);
        }
        if chosen.1 != shown.1 {
            self.filter_lobbies(chosen.1);
        }
        let Some(action) = action else {
            return Ok(DashboardOutcome::None);
        };
        let match_locked = match self.active_match(phase) {
            ActiveMatchDock::Running => self.dashboard_over_match,
            ActiveMatchDock::Disconnected => true,
            ActiveMatchDock::Idle => false,
        };
        let is_cancel_search = matches!(
            action,
            MenuAction::FindOrCancel(card)
                if self.searching.is_some_and(|search| search.card == card)
        );
        if match_locked
            && !is_cancel_search
            && matches!(
                action,
                MenuAction::FindOrCancel(_)
                    | MenuAction::DemoHero
                    | MenuAction::JoinLocalServer
                    | MenuAction::DirectJoin
                    | MenuAction::CreateLobby
                    | MenuAction::JoinLobby
                    | MenuAction::SubmitLobbyPassword
                    | MenuAction::WatchRecording(_)
                    | MenuAction::OpenReplay
            )
        {
            return Ok(DashboardOutcome::None);
        }
        if !is_cancel_search && self.service_lobbies.forbids(action) {
            return Ok(DashboardOutcome::None);
        }
        if self.is_for_service_lobby(phase, action) {
            return Ok(self.on_service_lobby_action(at, phase, action));
        }
        match action {
            MenuAction::OpenPage(page) => {
                let hero = self.view.hero().unwrap_or_default();
                self.set_dashboard_view(match page {
                    MenuPage::Home => DashboardView::Home,
                    MenuPage::Heroes => DashboardView::Heroes,
                    MenuPage::Hero => DashboardView::Hero(hero),
                    MenuPage::HeroAbout => DashboardView::HeroAbout(hero),
                    MenuPage::Lobbies => DashboardView::Lobbies,
                    MenuPage::Ladder => DashboardView::Ladder,
                    MenuPage::Watch => DashboardView::Watch,
                    MenuPage::Profile => DashboardView::Profile(ProfileTab::History),
                });
                self.flush_ladder_query(at);
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::Back => {
                self.navigate_back();
                self.flush_ladder_query(at);
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::Forward => {
                self.navigate_forward();
                self.flush_ladder_query(at);
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::Settings => {
                if self.settings.is_some() {
                    self.open_settings(true);
                }
                return Ok(DashboardOutcome::OpenSettings);
            }
            MenuAction::Quit => {
                if self.capabilities.can_quit {
                    self.push_command(HostCommand::Quit);
                }
            }
            MenuAction::FindOrCancel(card) => {
                if self.searching.is_some_and(|search| search.card == card) {
                    self.status_message = None;
                    self.status_is_error = false;
                    let cancel_out = self.stop_searching(at);
                    if !matches!(cancel_out, DashboardOutcome::None) {
                        return Ok(cancel_out);
                    }
                    return Ok(self.disconnect_search_connection(true, phase));
                }
                self.status_message = None;
                self.status_is_error = false;
                self.awaiting_match_start = false;
                self.dismissed_offer = None;
                self.search_prior_wait = StdDuration::ZERO;
                let sync_out = self.sync_primary_target(at, phase);
                if !matches!(sync_out, DashboardOutcome::None) {
                    return Ok(sync_out);
                }
                self.searching = Some(Search {
                    card,
                    allows_bots: self.allow_bots[card.index()],
                    since: at,
                });
                let request = self.desk.ask(
                    at_duration(at),
                    Command::Search {
                        queue: queue_of(card),
                        allows_bots: self.allow_bots[card.index()],
                    },
                );
                self.search_request = Some(request);
                self.bump_dashboard_revision();
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::ToggleAllowBots(card) => {
                self.allow_bots[card.index()] ^= true;
                self.bump_dashboard_revision();
            }
            MenuAction::SelectHero(idx) => self.set_dashboard_view(DashboardView::Hero(idx)),
            MenuAction::ToggleHeroFilter(filter) => {
                if let Some((dash, _)) = &mut self.dashboard {
                    dash.toggle_hero_filter(filter);
                }
                self.bump_dashboard_revision();
            }
            MenuAction::HeroShowcaseToggleFullscreen => {
                if let Some((dash, _)) = &mut self.dashboard {
                    dash.toggle_hero_fullscreen();
                }
                self.bump_dashboard_revision();
            }
            MenuAction::HeroShowcasePrev => self.turn_to_hero(false),
            MenuAction::HeroShowcaseNext => self.turn_to_hero(true),
            MenuAction::DemoHero => {
                let hero = self.preferred_hero_id();
                self.status_message = None;
                self.status_is_error = false;
                self.demo_menu.is_open = false;
                self.bump_dashboard_revision();
                return Ok(DashboardOutcome::LaunchDemo {
                    hero,
                    map: self.demo_menu.map,
                });
            }
            MenuAction::ToggleDemoMenu => {
                self.demo_menu.is_open ^= true;
                self.bump_dashboard_revision();
            }
            // The game leaves the menu open, so that a player sees what is chosen now.
            MenuAction::ChooseDemoMap(map) => {
                self.demo_menu.map = map;
                self.bump_dashboard_revision();
            }
            MenuAction::JoinLocalServer => {
                if let Some(address) = self.capabilities.local_server_address.clone() {
                    let cancel_out = self.stop_searching(at);
                    if !matches!(cancel_out, DashboardOutcome::None) {
                        return Ok(cancel_out);
                    }
                    return Ok(self.connect_to(address));
                }
            }
            MenuAction::DirectJoin => {
                let address = self.direct_address.as_deref().unwrap_or_default().trim();
                if !address.is_empty() {
                    let address = address.to_owned();
                    let cancel_out = self.stop_searching(at);
                    if !matches!(cancel_out, DashboardOutcome::None) {
                        return Ok(cancel_out);
                    }
                    return Ok(self.connect_to(address));
                }
            }
            MenuAction::OpenDirectConnect => {
                self.status_message = None;
                self.status_is_error = false;
                self.direct_address = Some(self.server_address().to_owned());
                self.bump_dashboard_revision();
            }
            MenuAction::CloseDirectConnect => {
                if self.close_direct_connect(phase) {
                    return Ok(DashboardOutcome::ResetOffline);
                }
            }
            MenuAction::CreateLobby
            | MenuAction::EditLobby
            | MenuAction::CloseLobbyForm
            | MenuAction::SubmitLobby
            | MenuAction::HidePassword
            | MenuAction::ToggleCheats
            | MenuAction::ToggleBots
            | MenuAction::ToggleAdvanced
            | MenuAction::Seat(_)
            | MenuAction::SwapTeams
            | MenuAction::StartLobby => {
                self.status_message = None;
                self.status_is_error = false;
                if matches!(action, MenuAction::CreateLobby | MenuAction::SubmitLobby) {
                    // Whoever makes a lobby no longer waits in matchmaking queue.
                    let cancel_out = self.stop_searching(at);
                    if !matches!(cancel_out, DashboardOutcome::None) {
                        return Ok(cancel_out);
                    }
                }
                let outcome = self.on_lobby_action(action);
                if action == MenuAction::CreateLobby && phase != Phase::Offline {
                    self.push_command(HostCommand::Disconnect);
                    return Ok(DashboardOutcome::ResetOffline);
                }
                return Ok(outcome);
            }
            // A lobby of a service was asked for, which `on_service_lobby_action` has done.
            MenuAction::RefreshLobbies
            | MenuAction::SelectLobby(_)
            | MenuAction::JoinLobby
            | MenuAction::SubmitLobbyPassword
            | MenuAction::HideJoinPassword
            | MenuAction::CloseLobbyPassword
            | MenuAction::LobbyReady(_)
            | MenuAction::RemoveMember(_)
            | MenuAction::LeaveSeat => {
                self.bump_dashboard_revision();
            }
            MenuAction::RefreshRecordings => {
                self.bump_dashboard_revision();
                self.push_command(HostCommand::RefreshRecordings);
            }
            MenuAction::OpenReplay => {
                self.status_message = None;
                self.status_is_error = false;
                self.bump_dashboard_revision();
                self.push_command(HostCommand::ChooseRecording);
            }
            MenuAction::ProfileTab(tab) => {
                self.set_dashboard_view(DashboardView::Profile(tab));
            }
            MenuAction::Accounts(action) => return Ok(self.on_accounts_action(at, phase, action)),
            MenuAction::WatchRecording(idx) => {
                if let Some(rec) = self.recordings.newest.get(usize::from(idx)).cloned() {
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
                self.ladder.mode_all_pick = all_pick;
                self.request_ladder(at);
                self.bump_dashboard_revision();
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::LadderFilter(filter) => {
                self.ladder.filter = filter;
                self.request_ladder(at);
                self.bump_dashboard_revision();
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::InspectPlayer(index) => {
                self.inspect_ladder_row(at, index);
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::InspectOwnPlayer => {
                self.inspect_own_ladder_row(at);
                return Ok(self.pump_coordinator(at));
            }
            MenuAction::ClosePlayerCard => {
                self.ladder.close_inspected();
                self.bump_dashboard_revision();
            }
            MenuAction::Leave | MenuAction::DisconnectMatch | MenuAction::AbandonMatch => {
                let _ = self.stop_searching(at);
                self.status_message = None;
                self.status_is_error = false;
                self.set_dashboard_view(if action == MenuAction::Leave {
                    DashboardView::Lobbies
                } else {
                    DashboardView::Home
                });
                let held = self.held_seat.as_ref().map(HeldSeat::key);
                if action == MenuAction::AbandonMatch
                    && let Some(seat) = self.let_go_of_seat(held)
                {
                    self.push_command(HostCommand::GiveUpSeat(seat));
                }
                self.push_command(HostCommand::Disconnect);
                if matches!(phase, Phase::Lobby | Phase::Starting | Phase::Playing) {
                    return Ok(DashboardOutcome::LeaveAndDisconnect);
                }
                return Ok(DashboardOutcome::ResetOffline);
            }
            MenuAction::ReturnToGame => {
                self.set_dashboard_over_match(false);
                return Ok(DashboardOutcome::ReturnToGame);
            }
            MenuAction::ReconnectMatch => {
                let Some(seat) = self.held_seat.clone() else {
                    return Ok(self.connect_to(self.server_address().to_owned()));
                };
                return Ok(DashboardOutcome::Rejoin {
                    seat,
                    replaces_seat: false,
                });
            }
        }
        Ok(DashboardOutcome::None)
    }

    /// Handle pointer input on the centered match ready-check modal overlay.
    pub fn on_ready_check_pointer(
        &mut self,
        at: Instant,
        source: Pointer,
        gesture: Gesture,
        cursor: [u32; 2],
    ) -> Result<DashboardOutcome, ClientError> {
        let Some((ready_check, _)) = &mut self.ready_check else {
            return Ok(DashboardOutcome::None);
        };
        let pt = ready_check
            .ui
            .viewport()
            .point(cursor[0] as i32, cursor[1] as i32);
        let event = match gesture {
            Gesture::Down => PointerEvent::Down(pt),
            Gesture::Up => PointerEvent::Up(pt),
            Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
        };
        let result =
            ready_check
                .ui
                .pointer(UiTime::from_micros(at.nanos() / 1000), source, event)?;
        let Some(action) = result.activate.and_then(|t| ready_check.action(t)) else {
            return Ok(DashboardOutcome::None);
        };
        let accepts = action == ReadyCheckAction::Accept;
        if let Some(pending) = &mut self.pending_offer
            && !pending.answered
        {
            let offer = pending.offer.offer;
            self.awaiting_match_start = accepts;
            let request = self
                .desk
                .ask(at_duration(at), Command::Answer { offer, accepts });
            if accepts {
                pending.answered = true;
                self.offer_request = Some(request);
            } else {
                self.dismissed_offer = Some(offer);
                self.pending_offer = None;
                self.offer_request = None;
            }
            self.bump_dashboard_revision();
            return Ok(self.pump_coordinator(at));
        }
        Ok(DashboardOutcome::None)
    }

    /// Have the host connect to a server.
    pub(crate) fn dial(&mut self, address: String, name: String, role: Role) {
        self.status_message = None;
        self.status_is_error = false;
        self.showing_cooldown_notice = false;
        self.bump_dashboard_revision();
        self.dialed = Some(address.clone());
        self.push_command(HostCommand::Connect {
            address,
            name,
            role,
        });
    }

    fn connect_to(&mut self, address: String) -> DashboardOutcome {
        let name = self.player_name().to_owned();
        DashboardOutcome::ResetAndConnect {
            address,
            name,
            role: Role::Player,
        }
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
        match screen.pointer(at, lobby, source, event)? {
            Some(SelectionAction::Submit(input)) => Ok(Some(input)),
            Some(SelectionAction::Settings) => {
                if self.settings.is_some() {
                    self.open_settings(true);
                } else {
                    self.pending_settings_open = true;
                }
                Ok(None)
            }
            Some(SelectionAction::Dashboard) => {
                self.set_dashboard_view(DashboardView::Home);
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Bind and refresh the explicit menu surface (`Settings`, `Selection`, or `Dashboard`)
    /// so held transitions can keep presenting the previous ready surface even after `phase`
    /// has moved on.
    pub fn bind_surface_for_frame(
        &mut self,
        which: MenuSurfaceKind,
        at: Instant,
        phase: Phase,
        lobby: LobbyView<'_>,
    ) -> Result<bool, ClientError> {
        match which {
            MenuSurfaceKind::BootLoading => {
                let Some((screen, _)) = &mut self.boot_loading else {
                    return Ok(false);
                };
                if let Some((compiled, total)) = self.shader_loading {
                    screen.sync(LoadingProgress::Shaders(compiled, total))?;
                }
                screen
                    .ui_mut()
                    .present(UiTime::from_micros(at.nanos() / 1000))?;
                Ok(true)
            }
            MenuSurfaceKind::ReadyCheck => Ok(self.bind_ready_check_for_frame(at)?.is_some()),
            MenuSurfaceKind::Settings => {
                let Some((settings, _)) = &mut self.settings else {
                    return Ok(false);
                };
                settings
                    .ui
                    .present(UiTime::from_micros(at.nanos() / 1000))?;
                Ok(true)
            }
            MenuSurfaceKind::Selection => Ok(self.bind_selection_for_frame(at, lobby)?.is_some()),
            MenuSurfaceKind::Dashboard => {
                Ok(self.bind_dashboard_for_frame(at, phase, lobby)?.is_some())
            }
        }
    }

    pub fn refresh_bound_surface(
        &mut self,
        which: MenuSurfaceKind,
        page_keys: &[ResidencyKey],
        available: OffscreenAvailability,
    ) -> Result<Option<(OverlayFrame, DetectedOffscreen)>, ClientError> {
        match which {
            MenuSurfaceKind::BootLoading => {
                let Some((screen, surface)) = &mut self.boot_loading else {
                    return Ok(None);
                };
                let detected = surface.refresh_with_offscreen(screen.ui(), available)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            MenuSurfaceKind::ReadyCheck => {
                let Some((rc, surface)) = &mut self.ready_check else {
                    return Ok(None);
                };
                let detected = surface.refresh_with_offscreen(&rc.ui, available)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            MenuSurfaceKind::Settings => {
                let Some((settings, surface)) = &mut self.settings else {
                    return Ok(None);
                };
                let detected = surface.refresh_with_offscreen(&settings.ui, available)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            MenuSurfaceKind::Selection => {
                let Some((screen, surface)) = &mut self.selection else {
                    return Ok(None);
                };
                let detected = surface.refresh_with_offscreen(screen.ui(), available)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
            MenuSurfaceKind::Dashboard => {
                let Some((dash, surface)) = &mut self.dashboard else {
                    return Ok(None);
                };
                let detected = surface.refresh_with_offscreen(&dash.ui, available)?;
                Ok(Some((surface.overlay_frame(page_keys), detected)))
            }
        }
    }

    pub fn bind_and_refresh_surface(
        &mut self,
        which: MenuSurfaceKind,
        at: Instant,
        phase: Phase,
        lobby: LobbyView<'_>,
        page_keys: &[ResidencyKey],
        available: OffscreenAvailability,
    ) -> Result<Option<(OverlayFrame, DetectedOffscreen)>, ClientError> {
        if !self.bind_surface_for_frame(which, at, phase, lobby)? {
            return Ok(None);
        }
        self.refresh_bound_surface(which, page_keys, available)
    }
}

/// Explicit menu surface selector for [`MenuStage::bind_surface_for_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuSurfaceKind {
    BootLoading,
    Dashboard,
    ReadyCheck,
    Settings,
    Selection,
}

fn dashboard_effective_revision(
    base: u64,
    phase: Phase,
    searching: Option<(QueueCard, i32)>,
    countdowns: [Option<u32>; 2],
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
    for countdown in countdowns {
        mix(&[u8::from(countdown.is_some())]);
        mix(&countdown.unwrap_or_default().to_le_bytes());
    }
    mix(&[u8::from(lobby.same_heroes)]);
    mix(&[lobby.slot.map_or(u8::MAX, SlotId::index)]);
    mix(&(lobby.seats.len() as u32).to_le_bytes());
    for seat in lobby.seats {
        mix(&[
            seat.slot.index(),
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
    mix(&[match lobby.pick {
        dotaoss_proto::PickPhase::Waiting => 0,
        dotaoss_proto::PickPhase::Selecting { .. } => 1,
        dotaoss_proto::PickPhase::CaptainsMode(_) => 2,
        dotaoss_proto::PickPhase::Tactical { .. } => 3,
        dotaoss_proto::PickPhase::Late { .. } => 4,
        dotaoss_proto::PickPhase::AbilityDraft(_) => 5,
    }]);
    hash.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota_coordinator::GameAddress;

    #[test]
    fn apply_assignment_refuses_non_direct_assignment_without_seat_key() {
        let mut stage = MenuStage::default();
        let address = GameAddress::told_by("wss://game.example.org:7421", false).expect("valid");
        let outcome = stage.apply_assignment(
            Assignment {
                match_id: None,
                address,
                nickname: "Alice".into(),
                key: None,
            },
            true,
        );
        assert!(matches!(outcome, DashboardOutcome::None));

        let direct = GameAddress::chosen_by_player("127.0.0.1:7420");
        let direct_out = stage.apply_assignment(
            Assignment {
                match_id: None,
                address: direct,
                nickname: "Alice".into(),
                key: None,
            },
            true,
        );
        assert!(matches!(
            direct_out,
            DashboardOutcome::ResetAndConnect { .. }
        ));
    }

    #[test]
    fn keep_sessions_host_command_redacts_bearer_token_in_debug() {
        let cmd = HostCommand::KeepSessions(Some(Secret::new(
            "gemdota sessions 1\nleague\twss://a\talice\tsecret_token_999\n".into(),
        )));
        let formatted = format!("{cmd:?}");
        assert!(!formatted.contains("secret_token_999"));
        assert!(formatted.contains("Secret"));
    }

    #[test]
    fn pruning_sessions_on_profile_removal_and_edits_prevents_cap_exhaustion() {
        use gemdota_coordinator::{Descriptor, Unavailable};
        use gemdota_ui::menu::AccountsAction;

        static LEAGUE: Descriptor = accounts::account_service_descriptor("league");

        let t0 = gemdota_engine::api::Manual::instant(0);
        let mut stage = MenuStage::new(vec![
            accounts::plain_server(),
            Box::new(Unavailable(&LEAGUE)),
        ]);
        let base_doc = "gemdota accounts 1\n\
            service\tdotaoss\tLocal server\t127.0.0.1:7420\n\
            service\tleague\tArena\twss://arena.example.org\n\
            profile\t0\tPlayer\t\n\
            profile\t1\tAlice\talice_0\n\
            active\t1\n";
        assert!(stage.restore_accounts(base_doc));
        assert!(stage.sessions.set(
            "league",
            "wss://arena.example.org",
            "alice_0",
            Secret::new("tok_alice_0".into()),
        ));
        stage.commands.clear();

        // 1. Editing the profile's login prunes the old token and emits KeepSessions(None).
        stage.on_accounts_action(t0, Phase::Offline, AccountsAction::EditProfile(1));
        if let Some((login, _)) = stage.account_field("LoginEntry") {
            *login = "alice_renamed".into();
        }
        stage.on_accounts_action(t0, Phase::Offline, AccountsAction::SaveProfile);
        assert_eq!(
            stage
                .sessions
                .get("league", "wss://arena.example.org", "alice_0"),
            None
        );
        assert!(
            stage
                .commands
                .iter()
                .any(|cmd| matches!(cmd, HostCommand::KeepSessions(None)))
        );

        // 2. Removing a profile deletes its token and emits KeepSessions(None).
        assert!(stage.sessions.set(
            "league",
            "wss://arena.example.org",
            "alice_renamed",
            Secret::new("tok_renamed".into()),
        ));
        stage.commands.clear();
        stage.on_accounts_action(t0, Phase::Offline, AccountsAction::RemoveProfile(1));
        stage.on_accounts_action(t0, Phase::Offline, AccountsAction::RemoveProfile(1));
        assert!(stage.sessions.is_empty());
        assert!(
            stage
                .commands
                .iter()
                .any(|cmd| matches!(cmd, HostCommand::KeepSessions(None)))
        );

        // 3. Creating, storing a token for, and deleting 10 profiles in sequence never hits the
        //    8-slot cap or silently drops persistence.
        for i in 1..=10_u32 {
            let login = format!("player_{i}");
            let nick = format!("Player{i}");
            stage.on_accounts_action(t0, Phase::Offline, AccountsAction::AddProfile);
            stage.on_accounts_action(t0, Phase::Offline, AccountsAction::ChooseService(1));
            if let Some((field, _)) = stage.account_field("NicknameEntry") {
                *field = nick;
            }
            if let Some((field, _)) = stage.account_field("LoginEntry") {
                *field = login.clone();
            }
            stage.on_accounts_action(t0, Phase::Offline, AccountsAction::SaveProfile);
            assert!(
                stage.sessions.set(
                    "league",
                    "wss://arena.example.org",
                    &login,
                    Secret::new(format!("token_{i:060x}")),
                ),
                "profile cycle {i} must persist its session token"
            );
            stage.commands.clear();
            stage.on_accounts_action(t0, Phase::Offline, AccountsAction::RemoveProfile(1));
            stage.on_accounts_action(t0, Phase::Offline, AccountsAction::RemoveProfile(1));
            assert!(stage.sessions.is_empty());
            assert!(
                stage
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, HostCommand::KeepSessions(None)))
            );
        }
    }

    fn scripted_league_stage() -> (
        MenuStage,
        gemdota_coordinator::fixture::ScriptHandle,
        LinkId,
    ) {
        use gemdota_coordinator::{Descriptor, Dial, Me, PlayerId, fixture::Scripted};

        static LEAGUE: Descriptor = accounts::account_service_descriptor("league");

        let (scripted, handle) = Scripted::new(&LEAGUE);
        let scripted = scripted.with_dial(Dial {
            url: "wss://arena.example.org/control".into(),
            max_message_bytes: 4096,
        });
        let mut stage = MenuStage::new(vec![accounts::plain_server(), Box::new(scripted)]);
        let accounts_doc = "gemdota accounts 1\n\
            service\tdotaoss\tLocal server\t127.0.0.1:7420\n\
            service\tleague\tArena\twss://arena.example.org\n\
            profile\t0\tPlayer\t\n\
            profile\t1\tAlice\talice_0\n\
            active\t1\n";
        let sessions_doc = "gemdota sessions 1\nleague\twss://arena.example.org\talice_0\ttok_a\n";
        assert!(stage.restore_sessions(sessions_doc));
        assert!(stage.restore_accounts(accounts_doc));

        let t0 = gemdota_engine::api::Manual::instant(1_000_000_000);
        let _ = stage.step_coordinator(t0, Phase::Offline, false);
        let link = stage
            .drain_commands()
            .into_iter()
            .find_map(|cmd| match cmd {
                HostCommand::Dial { link, .. } => Some(link),
                _ => None,
            })
            .expect("dial link");
        handle.push_event(Event::Welcome {
            name: "Arena".into(),
            queues: vec![],
        });
        handle.push_event(Event::LoggedIn {
            me: Me {
                player: PlayerId(1),
                login: "alice_0".into(),
                nickname: "Alice".into(),
            },
            session: Secret::new("tok_a".into()),
        });
        let t1 = gemdota_engine::api::Manual::instant(1_016_000_000);
        let _ = stage.on_coordinator_message(t1, link, b"ready", false);
        drop(handle.take_recorded());
        drop(stage.drain_commands());
        (stage, handle, link)
    }

    #[test]
    fn unsolicited_offer_is_dropped_and_decline_or_grace_timeout_clears_offer() {
        let (mut stage, handle, link) = scripted_league_stage();
        let queue = CoordinatorQueue {
            mode: CoordinatorMode::AllPick,
            is_ranked: true,
        };
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);

        // 1. Unsolicited offer while not searching is dropped cleanly.
        handle.push_event(Event::Offered(Offer {
            offer: OfferId(10),
            queue,
            answer_within: StdDuration::from_secs(30),
            accepted: 1,
            of: 2,
        }));
        let _ = stage.on_coordinator_message(t2, link, b"unsolicited", false);
        assert!(stage.pending_offer().is_none());

        // 2. While searching, offers are accepted; declining closes immediately even if the
        //    service stays silent, and late updates for the declined offer do not reopen it.
        stage.searching = Some(Search {
            card: QueueCard::AllPickRanked,
            allows_bots: true,
            since: t2,
        });
        handle.push_event(Event::Offered(Offer {
            offer: OfferId(11),
            queue,
            answer_within: StdDuration::from_secs(30),
            accepted: 1,
            of: 2,
        }));
        let _ = stage.on_coordinator_message(t2, link, b"offer11", false);
        assert_eq!(stage.pending_offer().map(|o| o.offer), Some(OfferId(11)));

        handle.queue_reply(Ok(gemdota_coordinator::Answer::Done));
        let t3 = gemdota_engine::api::Manual::instant(3_000_000_000);
        let _ = stage.coordinator_ask(
            t3,
            Phase::Playing,
            false,
            Command::Answer {
                offer: OfferId(11),
                accepts: false,
            },
        );
        assert!(stage.pending_offer().is_none());

        handle.push_event(Event::Offered(Offer {
            offer: OfferId(11),
            queue,
            answer_within: StdDuration::from_secs(30),
            accepted: 2,
            of: 2,
        }));
        let t4 = gemdota_engine::api::Manual::instant(4_000_000_000);
        let _ = stage.on_coordinator_message(t4, link, b"late11", false);
        assert!(stage.pending_offer().is_none());

        // 3. Stalled offer expires automatically after answer_within + OFFER_CLIENT_GRACE.
        handle.push_event(Event::Offered(Offer {
            offer: OfferId(12),
            queue,
            answer_within: StdDuration::from_secs(20),
            accepted: 1,
            of: 2,
        }));
        let _ = stage.on_coordinator_message(t4, link, b"offer12", false);
        assert_eq!(stage.pending_offer().map(|o| o.offer), Some(OfferId(12)));
        let t_grace = gemdota_engine::api::Manual::instant(28_000_000_000);
        let _ = stage.step_coordinator(t_grace, Phase::Playing, false);
        assert!(stage.pending_offer().is_some());
        let t_expired = gemdota_engine::api::Manual::instant(29_000_000_000);
        let _ = stage.step_coordinator(t_expired, Phase::Playing, false);
        assert!(stage.pending_offer().is_none());

        // 4. Offers arriving while an active network match is running are dropped.
        handle.push_event(Event::Offered(Offer {
            offer: OfferId(13),
            queue,
            answer_within: StdDuration::from_secs(30),
            accepted: 1,
            of: 2,
        }));
        let _ = stage.on_coordinator_message(t_expired, link, b"offer13", true);
        assert!(stage.pending_offer().is_none());
    }

    #[test]
    fn accept_whose_reply_is_lost_in_link_drop_still_joins_recovered_active_match() {
        use gemdota_coordinator::{MatchId, Me, PlayerId, SeatKey as CoordinatorSeatKey};

        let (mut stage, handle, link) = scripted_league_stage();
        let queue = CoordinatorQueue {
            mode: CoordinatorMode::AllPick,
            is_ranked: true,
        };
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        stage.searching = Some(Search {
            card: QueueCard::AllPickRanked,
            allows_bots: true,
            since: t2,
        });
        handle.push_event(Event::Offered(Offer {
            offer: OfferId(21),
            queue,
            answer_within: StdDuration::from_secs(30),
            accepted: 1,
            of: 2,
        }));
        let _ = stage.on_coordinator_message(t2, link, b"offer21", false);
        assert!(stage.pending_offer().is_some());

        // Accept without an immediate server reply: simulate on_ready_check_pointer setting
        // offer_request + awaiting_match_start, then drop the link before Reply::Done arrives.
        let req = stage.desk.ask(
            at_duration(t2),
            Command::Answer {
                offer: OfferId(21),
                accepts: true,
            },
        );
        stage.offer_request = Some(req);
        stage.awaiting_match_start = true;
        let _ = stage.pump_coordinator(t2);

        let t3 = gemdota_engine::api::Manual::instant(2_500_000_000);
        let _ = stage.on_coordinator_closed(t3, link, LinkEnd::Closed, false);
        assert!(
            stage.awaiting_match_start,
            "link drop during Answer must keep awaiting_match_start true"
        );

        let t_reconnect = gemdota_engine::api::Manual::instant(5_000_000_000);
        let _ = stage.step_coordinator(t_reconnect, Phase::Playing, false);
        let new_link = stage
            .drain_commands()
            .into_iter()
            .find_map(|cmd| match cmd {
                HostCommand::Dial { link, .. } => Some(link),
                _ => None,
            })
            .expect("reconnect dial");

        let assignment = Assignment {
            match_id: Some(MatchId(77)),
            address: GameAddress::told_by("wss://game.example.org:7421/m77", false).expect("valid"),
            nickname: "Alice".into(),
            key: Some(CoordinatorSeatKey([0x33; 32])),
        };
        handle.push_event(Event::Welcome {
            name: "Arena".into(),
            queues: vec![queue],
        });
        handle.push_event(Event::LoggedIn {
            me: Me {
                player: PlayerId(1),
                login: "alice_0".into(),
                nickname: "Alice".into(),
            },
            session: Secret::new("tok_a2".into()),
        });
        handle.push_event(Event::ActiveMatch(assignment));
        let t4 = gemdota_engine::api::Manual::instant(5_100_000_000);
        let outcome = stage.on_coordinator_message(t4, new_link, b"resumed", false);
        assert!(
            matches!(
                outcome,
                DashboardOutcome::Rejoin {
                    replaces_seat: true,
                    ..
                }
            ),
            "resumed ActiveMatch must auto-join after drop lost Answer reply, got {outcome:?}"
        );

        // Explicit OfferGone refusal still clears awaiting_match_start.
        let req2 = stage.desk.ask(
            at_duration(t4),
            Command::Answer {
                offer: OfferId(22),
                accepts: true,
            },
        );
        stage.offer_request = Some(req2);
        stage.awaiting_match_start = true;
        handle.push_event(Event::Answered {
            request: req2,
            result: Err(FaultKind::OfferGone.into()),
        });
        let t5 = gemdota_engine::api::Manual::instant(5_200_000_000);
        let _ = stage.on_coordinator_message(t5, new_link, b"gone", false);
        assert!(!stage.awaiting_match_start);
    }

    #[test]
    fn active_match_does_not_overwrite_held_seat_in_network_match_and_never_auto_connects_direct_without_key()
     {
        use gemdota_coordinator::{MatchId, SeatKey as CoordinatorSeatKey};

        let (mut stage, handle, link) = scripted_league_stage();
        let seat_a = HeldSeat::new(
            "wss://game-a.example.org:7421",
            "Alice",
            SeatKey([0xaa; 32]),
        )
        .expect("seat a");
        stage.restore_seat(seat_a.clone());
        drop(stage.drain_commands());

        // While a network match is active, Event::ActiveMatch for another server must not
        // overwrite held_seat or emit KeepSeat.
        handle.push_event(Event::ActiveMatch(Assignment {
            match_id: Some(MatchId(88)),
            address: GameAddress::told_by("wss://game-b.example.org:7421", false).expect("valid"),
            nickname: "Alice".into(),
            key: Some(CoordinatorSeatKey([0xbb; 32])),
        }));
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        let outcome = stage.on_coordinator_message(t2, link, b"other_match", true);
        assert!(matches!(outcome, DashboardOutcome::None));
        assert_eq!(stage.held_seat(), Some(&seat_a));
        assert!(
            !stage
                .drain_commands()
                .iter()
                .any(|cmd| matches!(cmd, HostCommand::KeepSeat(_)))
        );

        // Trim 2: Direct Event::ActiveMatch without a SeatKey never auto-connects (even when
        // awaiting_match_start was set).
        stage.awaiting_match_start = true;
        handle.push_event(Event::ActiveMatch(Assignment {
            match_id: Some(MatchId(89)),
            address: GameAddress::chosen_by_player("127.0.0.1:7420"),
            nickname: "Alice".into(),
            key: None,
        }));
        let t3 = gemdota_engine::api::Manual::instant(3_000_000_000);
        let direct_outcome = stage.on_coordinator_message(t3, link, b"direct_active", false);
        assert!(matches!(direct_outcome, DashboardOutcome::None));
        assert!(!stage.awaiting_match_start);
    }

    #[test]
    fn searching_event_restores_menu_search_state_after_reconnect() {
        use gemdota_coordinator::{Me, PlayerId, Searching};

        let (mut stage, handle, link) = scripted_league_stage();
        let queue = CoordinatorQueue {
            mode: CoordinatorMode::AllPick,
            is_ranked: true,
        };
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        stage.searching = Some(Search {
            card: QueueCard::AllPickRanked,
            allows_bots: true,
            since: t2,
        });

        // Transient drop clears local searching state.
        let t3 = gemdota_engine::api::Manual::instant(3_000_000_000);
        let _ = stage.on_coordinator_closed(t3, link, LinkEnd::Closed, false);
        assert!(!stage.is_searching());

        // Reconnect resumes and emits Event::Searching -> menu restores searching state so the
        // player sees Cancel instead of Find Match.
        let t4 = gemdota_engine::api::Manual::instant(6_000_000_000);
        let _ = stage.step_coordinator(t4, Phase::Offline, false);
        let new_link = stage
            .drain_commands()
            .into_iter()
            .find_map(|cmd| match cmd {
                HostCommand::Dial { link, .. } => Some(link),
                _ => None,
            })
            .expect("reconnect dial");
        handle.push_event(Event::Welcome {
            name: "Arena".into(),
            queues: vec![queue],
        });
        handle.push_event(Event::LoggedIn {
            me: Me {
                player: PlayerId(1),
                login: "alice_0".into(),
                nickname: "Alice".into(),
            },
            session: Secret::new("tok_a3".into()),
        });
        handle.push_event(Event::Searching(Searching {
            queue,
            waited: StdDuration::from_secs(14),
            position: 1,
            waiting: 4,
            is_overloaded: false,
        }));
        let t5 = gemdota_engine::api::Manual::instant(6_100_000_000);
        let _ = stage.on_coordinator_message(t5, new_link, b"restored_search", false);
        assert_eq!(
            stage.search().map(|s| s.card),
            Some(QueueCard::AllPickRanked)
        );
        assert_eq!(stage.search_prior_wait, StdDuration::from_secs(14));
    }

    #[test]
    fn excessive_offer_answer_within_is_clamped_to_max_ready_check_deadline() {
        let (mut stage, handle, link) = scripted_league_stage();
        let queue = CoordinatorQueue {
            mode: CoordinatorMode::AllPick,
            is_ranked: true,
        };
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        stage.searching = Some(Search {
            card: QueueCard::AllPickRanked,
            allows_bots: true,
            since: t2,
        });
        handle.push_event(Event::Offered(Offer {
            offer: OfferId(55),
            queue,
            answer_within: StdDuration::from_millis(u64::from(u32::MAX)),
            accepted: 1,
            of: 2,
        }));
        let _ = stage.on_coordinator_message(t2, link, b"huge_deadline", false);
        assert_eq!(
            stage.pending_offer().map(|o| o.answer_within),
            Some(MAX_READY_CHECK_DEADLINE)
        );

        // Still open at 124 s (inside 120 s cap + 5 s grace), expired at 125 s.
        let t_before = gemdota_engine::api::Manual::instant(126_000_000_000);
        let _ = stage.step_coordinator(t_before, Phase::Playing, false);
        assert!(stage.pending_offer().is_some());

        let t_after = gemdota_engine::api::Manual::instant(127_000_000_000);
        let _ = stage.step_coordinator(t_after, Phase::Playing, false);
        assert!(stage.pending_offer().is_none());
    }

    #[test]
    fn multiple_recovered_active_matches_deterministically_select_newest_match_id() {
        use gemdota_coordinator::{MatchId, SeatKey as CoordinatorSeatKey};

        let make_assignment = |id: u64, byte: u8| Assignment {
            match_id: Some(MatchId(id)),
            address: GameAddress::told_by(&format!("wss://game.example.org:7421/m{id}"), false)
                .expect("valid"),
            nickname: "Alice".into(),
            key: Some(CoordinatorSeatKey([byte; 32])),
        };

        // Regardless of wire order ([older, newer] or [newer, older]), auto-join picks match 205.
        for order in [
            [make_assignment(100, 0x11), make_assignment(205, 0x22)],
            [make_assignment(205, 0x22), make_assignment(100, 0x11)],
        ] {
            let (mut stage, handle, link) = scripted_league_stage();
            stage.awaiting_match_start = true;
            for assignment in order {
                handle.push_event(Event::ActiveMatch(assignment));
            }
            let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
            let outcome = stage.on_coordinator_message(t2, link, b"multi_handoffs", false);
            match outcome {
                DashboardOutcome::Rejoin {
                    seat,
                    replaces_seat: true,
                } => {
                    assert_eq!(seat.address(), "wss://game.example.org:7421/m205");
                    assert_eq!(seat.key(), SeatKey([0x22; 32]));
                }
                other => panic!("expected Rejoin for newest match 205, got {other:?}"),
            }
        }

        // Without awaiting_match_start, held_seat deterministically records newest match 309.
        let (mut stage, handle, link) = scripted_league_stage();
        handle.push_event(Event::ActiveMatch(make_assignment(150, 0x33)));
        handle.push_event(Event::ActiveMatch(make_assignment(309, 0x44)));
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        let outcome = stage.on_coordinator_message(t2, link, b"multi_dock", false);
        assert!(matches!(outcome, DashboardOutcome::None));
        assert_eq!(
            stage.held_seat().map(HeldSeat::address),
            Some("wss://game.example.org:7421/m309")
        );
    }

    #[test]
    fn ladder_queries_on_open_login_filters_debounce_drops_stale_and_preserves_rows_on_fault() {
        use gemdota_coordinator::{
            Answer, Group, LadderPage, LadderRow as CoordRow, Mode, PlayerId,
        };
        use gemdota_ui::menu::LadderFilter;

        let (mut stage, handle, link) = scripted_league_stage();
        let row = |id: u64, rank: u32, nick: &str, rating: i32| CoordRow {
            player: PlayerId(id),
            rank,
            nickname: nick.into(),
            rating,
            deviation: 45,
            games: 20,
            wins: 12,
            losses: 8,
        };

        // 1. Opening Ladder while logged in issues Command::Ladder (SoloMid / Humans / "").
        stage.set_dashboard_view(DashboardView::Ladder);
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        let _ = stage.step_coordinator(t2, Phase::Offline, false);
        let recorded = handle.take_recorded();
        assert_eq!(recorded.len(), 1);
        let req1 = recorded[0].request;
        assert_eq!(
            recorded[0].command,
            Command::Ladder {
                mode: Mode::SoloMid,
                group: Group::Humans,
                prefix: String::new(),
            }
        );

        // 2. Switching to AllPick + Bots before req1 replies supersedes req1 with req2.
        stage.ladder.mode_all_pick = true;
        stage.ladder.filter = LadderFilter::Bots;
        stage.request_ladder(t2);
        let recorded2 = handle.take_recorded();
        assert_eq!(recorded2.len(), 1);
        let req2 = recorded2[0].request;
        assert_eq!(
            recorded2[0].command,
            Command::Ladder {
                mode: Mode::AllPick,
                group: Group::Bots,
                prefix: String::new(),
            }
        );

        // Deliver req2 first, then stale req1 out of order: req1 MUST be dropped!
        handle.push_event(Event::Answered {
            request: req2,
            result: Ok(Answer::Ladder(LadderPage {
                mode: Mode::AllPick,
                group: Group::Bots,
                prefix: String::new(),
                rows: vec![row(20, 1, "BotPrime", 2200)],
                own: Some(row(1, 77, "Alice", 1540)),
            })),
        });
        handle.push_event(Event::Answered {
            request: req1,
            result: Ok(Answer::Ladder(LadderPage {
                mode: Mode::SoloMid,
                group: Group::Humans,
                prefix: String::new(),
                rows: vec![row(99, 1, "StaleHuman", 3000)],
                own: None,
            })),
        });
        let t3 = gemdota_engine::api::Manual::instant(2_016_000_000);
        let _ = stage.on_coordinator_message(t3, link, b"out_of_order_ladder", false);
        assert_eq!(stage.ladder.rows.len(), 1);
        assert_eq!(stage.ladder.rows[0].player.as_str(), "BotPrime");
        assert_eq!(stage.ladder.players, vec![PlayerId(20)]);
        assert_eq!(stage.ladder.own.as_ref().map(|r| r.rank), Some(77));
        assert_eq!(stage.ladder.own_player, Some(PlayerId(1)));
        let avatar_reqs = handle.take_recorded();
        assert_eq!(avatar_reqs.len(), 1);
        assert!(matches!(
            avatar_reqs[0].command,
            Command::Avatars(ref qs) if qs.len() == 2
                && qs[0].player == PlayerId(20)
                && qs[1].player == PlayerId(1)
        ));

        // 3. Typing a prefix schedules a debounce that fires only once elapsed.
        stage.ladder.search = "Bo".into();
        stage.schedule_ladder_search(t3);
        let t_too_early = gemdota_engine::api::Manual::instant(2_100_000_000);
        let _ = stage.step_coordinator(t_too_early, Phase::Offline, false);
        assert!(handle.take_recorded().is_empty());

        let t_due = gemdota_engine::api::Manual::instant(2_200_000_000);
        let _ = stage.step_coordinator(t_due, Phase::Offline, false);
        let recorded3 = handle.take_recorded();
        assert_eq!(recorded3.len(), 1);
        let req3 = recorded3[0].request;
        assert_eq!(
            recorded3[0].command,
            Command::Ladder {
                mode: Mode::AllPick,
                group: Group::Bots,
                prefix: "Bo".into(),
            }
        );

        // 4. Coordinator Fault keeps previous valid rows intact instead of wiping them.
        handle.push_event(Event::Answered {
            request: req3,
            result: Err(FaultKind::Busy.into()),
        });
        let t4 = gemdota_engine::api::Manual::instant(2_216_000_000);
        let _ = stage.on_coordinator_message(t4, link, b"ladder_fault", false);
        assert_eq!(stage.ladder.rows.len(), 1);
        assert_eq!(stage.ladder.rows[0].player.as_str(), "BotPrime");
        assert!(stage.ladder.showing_notice);

        // 5. Logging in while already on Ladder triggers an immediate Command::Ladder.
        handle.push_event(Event::LoggedIn {
            me: Me {
                player: PlayerId(1),
                login: "alice_0".into(),
                nickname: "Alice".into(),
            },
            session: Secret::new("tok_b".into()),
        });
        let t5 = gemdota_engine::api::Manual::instant(2_300_000_000);
        let _ = stage.on_coordinator_message(t5, link, b"relogin_on_ladder", false);
        let recorded4 = handle.take_recorded();
        assert_eq!(recorded4.len(), 1);
        assert!(matches!(recorded4[0].command, Command::Ladder { .. }));
    }

    #[test]
    fn player_card_tracks_requests_drops_stale_replies_handles_fault_and_syncs_own_ratings() {
        use gemdota_coordinator::{
            Answer, Group, LadderPage, LadderRow as CoordRow, MatchId, MatchOver, Mode, PlayerCard,
            PlayerId,
        };

        let (mut stage, handle, link) = scripted_league_stage();
        let make_row = |id: u64, rank: u32, nick: &str, rating: i32| CoordRow {
            player: PlayerId(id),
            rank,
            nickname: nick.into(),
            rating,
            deviation: 40,
            games: 30,
            wins: 20,
            losses: 10,
        };

        // 1. Seed ladder rows and inspect row 0, then immediately switch to row 1 before row 0 answers.
        stage.ladder.apply_page(&LadderPage {
            mode: Mode::AllPick,
            group: Group::Humans,
            prefix: String::new(),
            rows: vec![
                make_row(10, 1, "TopOne", 2600),
                make_row(20, 2, "RunnerUp", 2400),
            ],
            own: Some(make_row(1, 50, "Alice", 1600)),
        });
        let t2 = gemdota_engine::api::Manual::instant(2_000_000_000);
        stage.inspect_ladder_row(t2, 0);
        let req_a = handle.take_recorded()[0].request;
        stage.inspect_ladder_row(t2, 1);
        let rec_b = handle.take_recorded();
        assert_eq!(rec_b.len(), 1);
        assert_eq!(rec_b[0].command, Command::Player(PlayerId(20)));
        let req_b = rec_b[0].request;

        // Deliver stale req_a first, then req_b: stale req_a must not overwrite row 1's card!
        handle.push_event(Event::Answered {
            request: req_a,
            result: Ok(Answer::Player(PlayerCard {
                player: PlayerId(10),
                nickname: "TopOne".into(),
                avatar: None,
                ratings: vec![(Mode::AllPick, make_row(10, 1, "TopOne", 2600))],
            })),
        });
        handle.push_event(Event::Answered {
            request: req_b,
            result: Ok(Answer::Player(PlayerCard {
                player: PlayerId(20),
                nickname: "RunnerUp".into(),
                avatar: None,
                ratings: vec![
                    (Mode::AllPick, make_row(20, 2, "RunnerUp", 2400)),
                    (Mode::SoloMid, make_row(20, 5, "RunnerUp", 2150)),
                ],
            })),
        });
        let t3 = gemdota_engine::api::Manual::instant(2_016_000_000);
        let _ = stage.on_coordinator_message(t3, link, b"player_cards", false);
        let inspected = stage.ladder.inspected.as_ref().expect("card open");
        assert_eq!(inspected.player, PlayerId(20));
        assert_eq!(inspected.nickname, "RunnerUp");
        assert_eq!(stage.ladder.inspected_ratings().len(), 2);

        // 2. Escape dismisses the card cleanly.
        assert!(stage.on_player_card_key("Escape", true));
        assert!(stage.ladder.inspected.is_none());

        // 3. Fault on inspected player surfaces error token cleanly on the modal.
        stage.inspect_own_ladder_row(t3);
        let req_own_inspect = handle.take_recorded()[0].request;
        handle.push_event(Event::Answered {
            request: req_own_inspect,
            result: Err(FaultKind::NotAllowed.into()),
        });
        let t4 = gemdota_engine::api::Manual::instant(2_032_000_000);
        let _ = stage.on_coordinator_message(t4, link, b"player_fault", false);
        assert_eq!(
            stage.ladder.inspected.as_ref().and_then(|p| p.error),
            Some("DotaOSS_Services_NotAllowed")
        );

        // 4. Event::MatchOver triggers Command::Player(me.player) and updates own_ratings().
        handle.push_event(Event::MatchOver(MatchOver {
            match_id: MatchId(99),
            is_won: Some(true),
            rating: Some([1600, 1625]),
        }));
        let t5 = gemdota_engine::api::Manual::instant(2_048_000_000);
        let _ = stage.on_coordinator_message(t5, link, b"match_over", false);
        let sync_rec = handle.take_recorded();
        assert_eq!(sync_rec.len(), 1);
        assert_eq!(sync_rec[0].command, Command::Player(PlayerId(1)));
        let sync_req = sync_rec[0].request;
        handle.push_event(Event::Answered {
            request: sync_req,
            result: Ok(Answer::Player(PlayerCard {
                player: PlayerId(1),
                nickname: "Alice".into(),
                avatar: None,
                ratings: vec![
                    (Mode::SoloMid, make_row(1, 12, "Alice", 1710)),
                    (Mode::AllPick, make_row(1, 44, "Alice", 1625)),
                ],
            })),
        });
        let t6 = gemdota_engine::api::Manual::instant(2_064_000_000);
        let _ = stage.on_coordinator_message(t6, link, b"own_synced", false);
        assert_eq!(stage.ladder.own_ratings(), [Some(1710), Some(1625)]);
    }

    fn test_avatar_png(rgb: [u8; 3]) -> gemdota_coordinator::AvatarBytes {
        let mut buf = Vec::new();
        let side = avatar::AVATAR_SIDE as u32;
        let mut enc = png::Encoder::new(&mut buf, side, side);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("header");
        let pixels = rgb.repeat(avatar::AVATAR_SIDE * avatar::AVATAR_SIDE);
        writer.write_image_data(&pixels).expect("pixels");
        writer.finish().expect("finish");
        gemdota_coordinator::AvatarBytes::new(buf).expect("bounded avatar bytes")
    }

    #[test]
    fn remote_avatars_send_cached_versions_handle_updates_removals_and_own_avatar_sync() {
        use gemdota_coordinator::{
            Answer, AvatarData, AvatarDelta, AvatarQuery, AvatarVersion, Group, LadderPage,
            LadderRow as CoordRow, Mode, PlayerId,
        };
        let (mut stage, handle, link) = scripted_league_stage();
        let t1 = gemdota_engine::api::Manual::instant(2_000_000_000);
        let peer_v1 = AvatarVersion([0x11; 32]);
        let peer_v2 = AvatarVersion([0x22; 32]);
        let peer_row = CoordRow {
            player: PlayerId(10),
            rank: 1,
            nickname: "PeerOne".into(),
            rating: 2500,
            deviation: 45,
            games: 50,
            wins: 38,
            losses: 12,
        };
        stage.view = DashboardView::Ladder;
        stage.request_ladder(t1);
        let lreq1 = handle.take_recorded()[0].request;
        handle.push_event(Event::Answered {
            request: lreq1,
            result: Ok(Answer::Ladder(LadderPage {
                mode: Mode::SoloMid,
                group: Group::Humans,
                prefix: String::new(),
                rows: vec![peer_row.clone()],
                own: None,
            })),
        });
        let _ = stage.on_coordinator_message(t1, link, b"ladder1", false);
        let av1 = handle.take_recorded();
        assert_eq!(
            av1[0].command,
            Command::Avatars(vec![AvatarQuery {
                player: PlayerId(10),
                cached: None,
            }])
        );
        handle.push_event(Event::Answered {
            request: av1[0].request,
            result: Ok(Answer::Avatars(vec![AvatarDelta {
                player: PlayerId(10),
                avatar: Some(AvatarData {
                    version: peer_v1,
                    bytes: test_avatar_png([200, 40, 40]),
                }),
            }])),
        });
        let t2 = gemdota_engine::api::Manual::instant(2_016_000_000);
        let _ = stage.on_coordinator_message(t2, link, b"av1", false);
        let _ = stage.step_coordinator(t2, Phase::Offline, false);
        let svc = stage.active_avatar_service_key().expect("service key");
        assert!(stage.avatar_cache.get(&svc, PlayerId(10)).is_some());

        // Revisiting ladder sends cached: Some(peer_v1), and peer update/removal updates cache.
        stage.request_ladder(t2);
        let lreq2 = handle.take_recorded()[0].request;
        handle.push_event(Event::Answered {
            request: lreq2,
            result: Ok(Answer::Ladder(LadderPage {
                mode: Mode::SoloMid,
                group: Group::Humans,
                prefix: String::new(),
                rows: vec![peer_row],
                own: None,
            })),
        });
        let _ = stage.on_coordinator_message(t2, link, b"ladder2", false);
        let av2 = handle.take_recorded();
        assert_eq!(
            av2[0].command,
            Command::Avatars(vec![AvatarQuery {
                player: PlayerId(10),
                cached: Some(peer_v1),
            }])
        );
        handle.push_event(Event::Answered {
            request: av2[0].request,
            result: Ok(Answer::Avatars(vec![AvatarDelta {
                player: PlayerId(10),
                avatar: Some(AvatarData {
                    version: peer_v2,
                    bytes: test_avatar_png([40, 180, 90]),
                }),
            }])),
        });
        let _ = stage.on_coordinator_message(t2, link, b"av2", false);
        let t3 = gemdota_engine::api::Manual::instant(2_032_000_000);
        let _ = stage.step_coordinator(t3, Phase::Offline, false);
        assert_eq!(
            stage.avatar_cache.version(&svc, PlayerId(10)),
            Some(peer_v2)
        );

        // Own SetAvatar/RemoveAvatar syncs cache cleanly.
        let (set_req, _) = stage.coordinator_ask(
            t2,
            Phase::Offline,
            false,
            Command::SetAvatar(test_avatar_png([40, 80, 220])),
        );
        drop(handle.take_recorded());
        handle.push_event(Event::Answered {
            request: set_req,
            result: Ok(Answer::Done),
        });
        let _ = stage.on_coordinator_message(t2, link, b"set_av_done", false);
        let after_set = handle.take_recorded();
        assert_eq!(after_set.len(), 1);
        assert_eq!(after_set[0].command, Command::Player(PlayerId(1)));
    }

    fn deliver_avatar_batch(
        stage: &mut MenuStage,
        handle: &gemdota_coordinator::fixture::ScriptHandle,
        link: LinkId,
        count: u64,
        t: &mut u64,
    ) {
        use gemdota_coordinator::{
            Answer, AvatarData, AvatarDelta, AvatarVersion, Group, LadderPage,
            LadderRow as CoordRow, Mode, PlayerId,
        };
        let rows: Vec<CoordRow> = (0..count)
            .map(|i| CoordRow {
                player: PlayerId(100 + i),
                rank: (i + 1) as u32,
                nickname: format!("Peer_{i:02}"),
                rating: 2500 - i as i32,
                deviation: 45,
                games: 20,
                wins: 12,
                losses: 8,
            })
            .collect();
        stage.view = DashboardView::Ladder;
        stage.request_ladder(gemdota_engine::api::Manual::instant(*t));
        let lreq = handle.take_recorded()[0].request;
        handle.push_event(Event::Answered {
            request: lreq,
            result: Ok(Answer::Ladder(LadderPage {
                mode: Mode::SoloMid,
                group: Group::Humans,
                prefix: String::new(),
                rows,
                own: None,
            })),
        });
        let _ = stage.on_coordinator_message(
            gemdota_engine::api::Manual::instant(*t),
            link,
            b"l",
            false,
        );
        let av_req = handle.take_recorded()[0].request;
        let deltas: Vec<AvatarDelta> = (0..count)
            .map(|i| {
                let mut tag = [0u8; 32];
                tag[0] = (i + 1) as u8;
                AvatarDelta {
                    player: PlayerId(100 + i),
                    avatar: Some(AvatarData {
                        version: AvatarVersion(tag),
                        bytes: test_avatar_png([(i * 15) as u8, 120, 200]),
                    }),
                }
            })
            .collect();
        handle.push_event(Event::Answered {
            request: av_req,
            result: Ok(Answer::Avatars(deltas)),
        });
        *t += 16_000_000;
        let _ = stage.on_coordinator_message(
            gemdota_engine::api::Manual::instant(*t),
            link,
            b"av16",
            false,
        );
    }

    #[test]
    fn avatar_decodes_are_budgeted_per_frame_and_sheet_skips_unrelated_dashboard_revisions() {
        let (mut stage, handle, link) = scripted_league_stage();
        let mut t = 2_000_000_000u64;
        deliver_avatar_batch(&mut stage, &handle, link, 16, &mut t);
        let mut decoded = vec![stage.avatar_cache.decode_attempts()];
        for _ in 0..8 {
            // A page steps its coordinator twice in a frame, both times at the time of the frame.
            for _ in 0..2 {
                let at = gemdota_engine::api::Manual::instant(t);
                let _ = stage.step_coordinator(at, Phase::Offline, false);
            }
            decoded.push(stage.avatar_cache.decode_attempts());
            t += 16_000_000;
        }
        let two_a_frame: Vec<usize> = (0..=8)
            .map(|frame| frame * ladder::MAX_AVATAR_DECODES_PER_FRAME)
            .collect();
        assert_eq!(decoded, two_a_frame);
        assert!(stage.ladder.pending_avatar_decodes.is_empty());

        assert!(stage.avatars().is_some());
        let rebuilds_before = stage.avatar_sheet.rebuilds();
        for _ in 0..10 {
            stage.bump_dashboard_revision();
            assert!(stage.avatars().is_some());
        }
        assert_eq!(stage.avatar_sheet.rebuilds(), rebuilds_before);
    }

    /// The seconds between the refusals of a service that gives no time to wait, which is asked for
    /// the picture of a row and for as many others at once.
    fn waits_between_refusals(others: u64) -> Vec<u64> {
        const STEP_MILLIS: u64 = 100;
        let (mut stage, handle, link) = scripted_league_stage();
        let mut t = 2_000_000_000u64;
        deliver_avatar_batch(&mut stage, &handle, link, 1, &mut t);
        let decodes = gemdota_engine::api::Manual::instant(t);
        let _ = stage.step_coordinator(decodes, Phase::Offline, false);
        stage.ladder.avatars_checked.clear();
        let service = stage.active_avatar_service_key().expect("service key");
        let batches = (1 + others).div_ceil(avatar::MAX_AVATAR_BATCH as u64);
        t += 16_000_000;
        let mut asked_at = Vec::new();
        for step in 0..2_500u64 {
            let at = gemdota_engine::api::Manual::instant(t + step * STEP_MILLIS * 1_000_000);
            for other in 0..others {
                let player = gemdota_coordinator::PlayerId(500 + other);
                stage.ladder.queue_avatar(&service, player);
            }
            let _ = stage.step_coordinator(at, Phase::Offline, false);
            let asked = handle.take_recorded();
            if asked.is_empty() {
                continue;
            }
            assert_eq!(asked.len() as u64, batches, "all are refused together");
            asked_at.push(step * STEP_MILLIS / 1_000);
            for asked in asked {
                assert!(matches!(asked.command, Command::Avatars(_)));
                handle.push_event(Event::Answered {
                    request: asked.request,
                    result: Err(FaultKind::NotAllowed.into()),
                });
            }
            let _ = stage.on_coordinator_message(at, link, b"refused", false);
        }
        asked_at.windows(2).map(|pair| pair[1] - pair[0]).collect()
    }

    #[test]
    fn avatar_refusals_without_retry_after_double_the_wait_up_to_a_minute() {
        let waits = [1, 2, 4, 8, 16, 32, 60, 60, 60];
        assert_eq!(waits_between_refusals(0), waits);
        assert_eq!(
            waits_between_refusals(40),
            waits,
            "for batches together too"
        );
    }

    #[test]
    fn service_change_keeps_last_answer_intact_and_own_profile_rejects_mismatched_player() {
        use gemdota_coordinator::{Answer, PlayerCard, PlayerId};
        let (mut stage, handle, link) = scripted_league_stage();
        let t1 = gemdota_engine::api::Manual::instant(2_000_000_000);

        // 1. Own profile reply for a different player ID must be ignored.
        stage.request_own_profile(t1, PlayerId(1));
        let own_req = handle.take_recorded()[0].request;
        handle.push_event(Event::Answered {
            request: own_req,
            result: Ok(Answer::Player(PlayerCard {
                player: PlayerId(999),
                nickname: "Impostor".into(),
                avatar: None,
                ratings: vec![],
            })),
        });
        let _ = stage.on_coordinator_message(t1, link, b"wrong_own", false);
        assert!(stage.ladder.own_card.is_none());

        // 2. Record a real user answer, then queue an internal ladder request and switch service:
        //    the failed internal request from turn_to must NOT overwrite last_coordinator_answer.
        let (user_req, _) = stage.coordinator_ask(t1, Phase::Offline, false, Command::CancelSearch);
        drop(handle.take_recorded());
        handle.push_event(Event::Answered {
            request: user_req,
            result: Ok(Answer::Done),
        });
        let t2 = gemdota_engine::api::Manual::instant(2_016_000_000);
        let _ = stage.on_coordinator_message(t2, link, b"user_done", false);
        assert_eq!(stage.last_coordinator_answer(), Some((user_req, Ok(()))));

        stage.view = DashboardView::Ladder;
        stage.request_ladder(t2);
        drop(handle.take_recorded());
        assert!(stage.accounts.use_profile(0));
        let t3 = gemdota_engine::api::Manual::instant(2_032_000_000);
        let _ = stage.step_coordinator(t3, Phase::Offline, false);
        assert_eq!(stage.last_coordinator_answer(), Some((user_req, Ok(()))));
        assert!(stage.ladder.internal_requests.is_empty());
    }
}
