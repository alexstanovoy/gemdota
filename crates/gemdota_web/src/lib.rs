//! One complete dotaoss frame per WebSocket message. The browser supplies stamps
//! in microseconds relative to performance.timeOrigin. No polling timer.
include!("../../../tools/product_guard.rs");

use gemdota_assets::{
    CompleteOutcome, Compression, CurrentIndex, Epoch, JobId, JobOutcome, LoadJob, Loader, Pack,
    Request, format_hex32,
    pack::bundle::{
        decode_bundle_wire, decode_bundle_wire_to_flat, transcode_decoded_to_lz4_bundle,
    },
    parse_hex32,
};
#[cfg(target_arch = "wasm32")]
use gemdota_assets::{
    aligned::AlignedBuf,
    pack::bundle::{FLAT_HEADER_LEN, parse_flat_header},
};
use gemdota_present::api::{
    AllyClick, BUILD_FINGERPRINT, Clock, Connector, CursorKind, Farewell, Gesture, HeldSeat,
    HeroId, HostCommand, HostEvent, HostTime, Input, Instant, Match, MenuCapabilities, Modifiers,
    PRODUCT_SAFE, Perspective, Phase, Pointer, Presenter, Redials, Role, SlotId,
    WEBSOCKET_IDLE_CLOSE, check_recording_size, plain_server, resolve_hero_name,
};
#[cfg(target_arch = "wasm32")]
use gemdota_present::api::{
    Batching, DEFAULT_SHADER_PRECOMPILE_BATCH, LocalMoment, TransitionState,
    gpu::{self, SurfaceState},
};
use std::{collections::BTreeSet, fmt::Write as _, sync::Arc, time::Duration};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

const DEFAULT_SIZE: [u32; 2] = [1280, 720];
/// Maximum browser worker pool concurrency (`<= 4` dedicated fetch+verify+decode Web Workers).
const WEB_MAX_IN_FLIGHT: usize = 4;

struct WebPackState {
    pack: Arc<Pack>,
    requests: Vec<Request>,
    loader: Loader,
    /// Jobs of the pack as it was mounted before, that a worker may still be at.
    abandoned: Vec<JobId>,
    last_work_sig: Option<u64>,
}

/// The time that a page tells with everything it says. It never goes back.
fn stamped(
    clock: &mut Clock<HostTime>,
    last_micros: &mut u64,
    micros: u64,
) -> Result<Instant, String> {
    *last_micros = micros.max(*last_micros);
    let elapsed = Duration::from_micros(*last_micros);
    *clock.port_mut() = HostTime::measured(elapsed);
    clock.now().map_err(|e| format!("clock: {e:?}"))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct WebClient {
    clock: Clock<HostTime>,
    last_micros: u64,
    presenter: Presenter,
    coordinators: coordinator::CoordinatorSockets,
    pack: Option<WebPackState>,
    next_job_id: u64,
    compression: Compression,
    redials: Redials,
    /// When to dial again a connection that broke.
    redial_at: Option<Instant>,
    #[cfg(target_arch = "wasm32")]
    has_presented_ready: bool,
    #[cfg(target_arch = "wasm32")]
    surface: Option<SurfaceState<'static>>,
}

#[cfg(target_arch = "wasm32")]
fn local_time() -> LocalMoment {
    let now = js_sys::Date::new_0();
    LocalMoment {
        year: now.get_full_year() as u16,
        month: now.get_month() as u8 + 1,
        day: now.get_date() as u8,
        hour: now.get_hours() as u8,
        minute: now.get_minutes() as u8,
    }
}

impl WebClient {
    fn from_session(
        micros: u64,
        make: impl FnOnce(Instant) -> Result<Match, String>,
    ) -> Result<Self, String> {
        #[cfg(target_arch = "wasm32")]
        log::init();
        let mut clock = Clock::new(HostTime::measured(Duration::from_micros(micros)));
        let at = clock.now().map_err(|e| format!("clock: {e:?}"))?;
        let coordinators: Vec<Box<dyn Connector>> = vec![
            plain_server(),
            gemdota_radovid::connector(BUILD_FINGERPRINT),
        ];
        let mut presenter = Presenter::with_coordinators(make(at)?, at, DEFAULT_SIZE, coordinators);
        presenter.set_menu_capabilities(MenuCapabilities::web());
        #[cfg(target_arch = "wasm32")]
        {
            presenter.set_local_clock(local_time);
            if let Some(text) = coordinator::load_sessions()
                && !presenter.restore_sessions(&text)
            {
                coordinator::store_sessions(None);
            }
        }
        Ok(WebClient {
            clock,
            last_micros: micros,
            presenter,
            coordinators: coordinator::CoordinatorSockets::default(),
            pack: None,
            next_job_id: 1,
            compression: Compression {
                bc: true,
                astc: true,
                etc2: true,
            },
            redials: Redials::TO_A_MATCH,
            redial_at: None,
            #[cfg(target_arch = "wasm32")]
            has_presented_ready: false,
            #[cfg(target_arch = "wasm32")]
            surface: None,
        })
    }

    fn parse_hero(hero: &str) -> Result<HeroId, String> {
        if hero.trim().is_empty() {
            Ok(HeroId(0))
        } else {
            resolve_hero_name(hero).ok_or_else(|| format!("unknown hero: {hero}"))
        }
    }

    fn stamp(&mut self, micros: u64) -> Result<Instant, String> {
        stamped(&mut self.clock, &mut self.last_micros, micros)
    }

    /// Give the pack to what is on now. The workers drop the jobs that are `abandoned`.
    fn mount(
        &mut self,
        at: Instant,
        pack: Arc<Pack>,
        max_in_flight: usize,
        abandoned: Vec<JobId>,
    ) -> Result<(), String> {
        let epoch = self
            .presenter
            .mount_pack(at, Arc::clone(&pack))
            .map_err(|e| format!("mount pack: {e}"))?;
        let requests: Vec<Request> = pack.requests(epoch).collect();
        let loader = Loader::with_first_job_id(
            pack.graph(),
            epoch,
            requests.len(),
            max_in_flight,
            self.next_job_id,
        );
        self.pack = Some(WebPackState {
            pack,
            requests,
            loader,
            abandoned,
            last_work_sig: None,
        });
        Ok(())
    }

    fn apply_decoded_completion(
        &mut self,
        bucket: u32,
        decoded: Result<gemdota_assets::Completion, (Request, String)>,
    ) -> Result<bool, String> {
        let at = self.clock.now().map_err(|e| format!("clock: {e:?}"))?;
        match decoded {
            Ok(completion) => {
                self.presenter
                    .on_pack_ready(at, completion)
                    .map_err(|e| format!("publish bucket {bucket}: {e}"))?;
                Ok(self.presenter.pack_census().is_some_and(|c| c.pending == 0))
            }
            Err((req, msg)) => {
                if let Err(fail_err) = self.presenter.on_pack_failed(at, req, true) {
                    return Err(format!("{msg} (record failed: {fail_err})"));
                }
                Err(msg)
            }
        }
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl WebClient {
    /// Open an offline menu client ready for Main Menu, Hero Demo, local practice, or Direct Join.
    pub fn open_menu(micros: u64) -> Result<WebClient, String> {
        Self::from_session(micros, |_| Ok(Match::network()))
    }

    /// Launch an embedded in-browser Hero Demo match for `hero` (key, short slug, numeric ID,
    /// or empty string for the default hero).
    pub fn launch_demo(&mut self, hero: &str, micros: u64) -> Result<(), String> {
        let hero_id = Self::parse_hero(hero)?;
        let at = self.stamp(micros)?;
        self.presenter
            .launch_demo(at, hero_id)
            .map_err(|e| e.to_string())
    }

    /// Launch an embedded in-browser local practice (1 hero) OR full 5v5 10-hero All Pick match
    /// (10 comma-separated hero names/IDs) on the full Dota map.
    pub fn launch_practice(&mut self, hero: &str, micros: u64) -> Result<(), String> {
        let at = self.stamp(micros)?;
        if hero.contains(',') {
            let parsed: Vec<HeroId> = hero
                .split(',')
                .map(|part| Self::parse_hero(part.trim()))
                .collect::<Result<Vec<_>, _>>()?;
            let heroes: [HeroId; 10] = parsed.try_into().map_err(|v: Vec<HeroId>| {
                format!("all_pick_5v5 requires 10 heroes, got {}", v.len())
            })?;
            self.presenter
                .launch_all_pick_5v5(at, heroes)
                .map_err(|e| e.to_string())
        } else {
            let hero_id = Self::parse_hero(hero)?;
            self.presenter
                .launch_practice(at, hero_id)
                .map_err(|e| e.to_string())
        }
    }

    /// Open an in-memory `.drp` recording in `"radiant"`, `"dire"`, or `"spectator"` perspective.
    pub fn open_recording(
        bytes: &[u8],
        micros: u64,
        perspective: &str,
    ) -> Result<WebClient, String> {
        let view: Perspective = perspective.parse().map_err(str::to_owned)?;
        Self::from_session(micros, |at| {
            Match::recording(bytes.to_vec(), at, view).map_err(|e| e.to_string())
        })
    }

    /// Whether a recording of so many bytes may take the place of what is on. If not, the menu or the
    /// HUD tells why.
    pub fn admits_recording(&mut self, size: f64) -> bool {
        if !self.presenter.admits_recording() {
            return false;
        }
        let admitted = check_recording_size(size as u64);
        if let Err(error) = &admitted {
            self.on_recording_error(&error.to_string());
        }
        admitted.is_ok()
    }

    /// Go on with the services and the profiles that a page before this one kept, unless they are damaged.
    pub fn restore_accounts(&mut self, text: &str) -> bool {
        self.presenter.restore_accounts(text)
    }

    /// Whether the player is choosing an avatar now.
    pub fn wants_avatar(&self) -> bool {
        self.presenter.wants_avatar()
    }

    /// Take the picture that the player chose for an avatar. The menu tells why it cannot be one.
    pub fn on_avatar_chosen(&mut self, bytes: &[u8]) {
        self.presenter.on_avatar_chosen(bytes);
    }

    /// Tell in the menu why a recording cannot be played.
    pub fn on_recording_error(&mut self, reason: &str) {
        let reason = format!("Cannot open recording: {reason}");
        self.presenter.report_host_error(reason);
    }

    /// Play a recording instead of what is on, with the pack that is mounted. What is on stays if
    /// the recording is broken, and the menu tells why. A match that has begun since the file was
    /// chosen stays as well.
    pub fn play_recording(&mut self, micros: u64, bytes: Vec<u8>) -> Result<bool, String> {
        let at = self.stamp(micros)?;
        if !self.presenter.admits_recording() {
            return Ok(false);
        }
        let perspective = self.presenter.recording_perspective();
        let opened = self.presenter.open_recording(at, bytes, perspective);
        // The menu has the reason by now.
        if opened.is_err() {
            return Ok(false);
        }
        if let Some(WebPackState { pack, loader, .. }) = self.pack.take() {
            let abandoned = loader.in_flight_job_ids();
            self.next_job_id = self.next_job_id.max(loader.next_job_id());
            self.mount(at, pack, loader.max_in_flight(), abandoned)?;
        }
        Ok(true)
    }

    /// Jump the recording to `second` and keep the camera on the hero of seat `slot`.
    pub fn watch_player(&mut self, micros: u64, slot: u8, second: u32) -> Result<(), String> {
        let at = self.stamp(micros)?;
        let slot = SlotId::new(slot).ok_or_else(|| format!("invalid seat slot {slot}"))?;
        self.presenter
            .watch_player(at, slot, second)
            .map_err(|e| e.to_string())
    }

    /// Take in what the server says. False tells the page to hang up and to ask
    /// `on_disconnect` what comes next.
    pub fn incoming(&mut self, micros: u64, frame: &[u8]) -> Result<bool, String> {
        let at = self.stamp(micros)?;
        match self.presenter.on_server_frame(at, frame) {
            Ok(()) => {
                if !self.presenter.is_link_lost() {
                    self.redials.answered();
                }
                Ok(true)
            }
            Err(err) if err.is_seat_held() => {
                self.presenter.on_link_lost(at);
                Ok(false)
            }
            // The menu has the reason by now, and nothing is left to come back to.
            Err(_) if self.presenter.phase() == Phase::Offline => Ok(false),
            Err(err) => Err(format!("server frame: {err}")),
        }
    }

    /// The socket has closed, or never opened. It is dialed again after a while, unless the match has
    /// ended, the server has turned the player away or hung up by itself, or all attempts are spent.
    pub fn on_disconnect(
        &mut self,
        micros: u64,
        was_clean: bool,
        code: u16,
        reason: String,
    ) -> Result<(), String> {
        let at = self.stamp(micros)?;
        let phase = self.presenter.phase();
        if phase == Phase::Offline {
            return Ok(());
        }
        // A server that lets go of a page which was asleep means no farewell either.
        let is_broken = !was_clean || code == WEBSOCKET_IDLE_CLOSE;
        // Whoever was never answered is told at once that nobody is there.
        if is_broken && phase != Phase::Connecting {
            self.presenter.on_link_lost(at);
        }
        let is_wanted = is_broken && self.presenter.is_link_lost();
        let wait = is_wanted.then(|| self.redials.next_wait()).flatten();
        self.redial_at = wait.and_then(|wait| at.after(wait).ok());
        if self.redial_at.is_none() {
            self.redials = Redials::TO_A_MATCH;
            self.presenter.on_transport_closed(Some(reason));
        }
        Ok(())
    }

    /// Whether it is time to dial again. The client has a greeting for the new socket then. A page
    /// asks once a frame, and again when returning to visibility, so that one which nobody sees
    /// does not dial until it is seen again.
    pub fn redials(&mut self, micros: u64) -> Result<bool, String> {
        let at = self.stamp(micros)?;
        self.presenter
            .step_coordinator(at)
            .map_err(|e| e.to_string())?;
        let is_due = self.redial_at.is_some_and(|due| due <= at);
        if is_due {
            self.redial_at = None;
            self.presenter.dial_again(at).map_err(|e| e.to_string())?;
        }
        Ok(is_due)
    }

    /// Whatever is dialed or left now is not what broke before.
    fn forget_redial(&mut self) {
        self.redials = Redials::TO_A_MATCH;
        self.redial_at = None;
    }

    /// Offer the way back to the seat that the page before this one has kept. False for a text that
    /// is no seat.
    pub fn restore_seat(&mut self, text: &str) -> bool {
        let seat = HeldSeat::from_text(text);
        let is_seat = seat.is_some();
        if let Some(seat) = seat {
            self.presenter.restore_seat(seat);
        }
        is_seat
    }

    /// Give up a seat that the page was told of with `give_up_seat`.
    pub fn farewell(&self, micros: u64, text: &str) -> Result<SeatFarewell, String> {
        let seat = HeldSeat::from_text(text).ok_or("no seat")?;
        let mut clock = Clock::new(HostTime::measured(Duration::from_micros(micros)));
        let at = clock.now().map_err(|e| format!("clock: {e:?}"))?;
        Ok(SeatFarewell {
            clock,
            last_micros: micros,
            farewell: Farewell::new(seat, at),
        })
    }

    pub fn outgoing(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.presenter
            .next_outgoing_frame()
            .map_err(|e| format!("outgoing frame: {e:?}"))
    }

    pub fn phase(&self) -> String {
        format!("{:?}", self.presenter.phase())
    }

    pub fn is_screen_ready(&self) -> bool {
        self.presenter.is_screen_ready()
    }

    /// Drain browser-actionable host commands as flat tagged strings:
    /// `["connect", address, name, role_code, ...]`, `["disconnect", ...]`,
    /// `["cursor", name, ...]`, `["choose_recording", ...]`, `["choose_avatar", ...]`,
    /// `["keep_accounts", text, ...]`, `["keep_seat", text, ...]`,
    /// `["forget_seat", ...]` and `["give_up_seat", address, text, ...]`.
    pub fn take_host_commands(&mut self) -> Vec<String> {
        if let Ok(at) = self.clock.now() {
            let clock = &mut self.clock;
            let last_micros = &mut self.last_micros;
            self.coordinators.pump(&mut self.presenter, at, |micros| {
                stamped(clock, last_micros, micros)
            });
        }
        let cmds = self.presenter.drain_host_commands();
        let mut out = Vec::new();
        for cmd in cmds {
            match cmd {
                HostCommand::Connect {
                    address,
                    name,
                    role,
                } => {
                    let role_code = match role {
                        Role::Player => "0",
                        Role::Spectator => "1",
                        Role::Bot => "2",
                        Role::Referee => "3",
                    };
                    out.push("connect".to_owned());
                    out.push(address);
                    out.push(name);
                    out.push(role_code.to_owned());
                }
                HostCommand::Disconnect => {
                    out.push("disconnect".to_owned());
                }
                HostCommand::SetCursor(kind) => {
                    out.extend(["cursor", kind.name()].map(str::to_owned));
                }
                HostCommand::ChooseRecording => out.push("choose_recording".to_owned()),
                HostCommand::ChooseAvatar => out.push("choose_avatar".to_owned()),
                HostCommand::KeepAccounts(text) => {
                    out.extend(["keep_accounts".to_owned(), text]);
                }
                HostCommand::KeepSessions(text) => {
                    #[cfg(target_arch = "wasm32")]
                    coordinator::store_sessions(text.as_ref().map(|s| s.expose()));
                    #[cfg(not(target_arch = "wasm32"))]
                    drop(text);
                }
                HostCommand::Dial { link, dial } => {
                    self.coordinators.dial(link, dial);
                    self.coordinators.flush(&mut self.presenter);
                }
                HostCommand::HangUp(link) => {
                    self.coordinators.hang_up(link);
                }
                HostCommand::KeepSeat(Some(seat)) => {
                    out.extend(["keep_seat".to_owned(), seat.to_text()]);
                }
                HostCommand::KeepSeat(None) => out.push("forget_seat".to_owned()),
                HostCommand::GiveUpSeat(seat) => {
                    let address = seat.address().to_owned();
                    out.extend(["give_up_seat".to_owned(), address, seat.to_text()]);
                }
                HostCommand::SetPresentMode(_)
                | HostCommand::SetFullscreen(_)
                | HostCommand::Quit
                | HostCommand::RefreshRecordings
                | HostCommand::OpenRecording { .. } => {}
            }
        }
        out
    }

    /// How many pixels of the display a cursor is wide and high, where each of the page has `density`
    /// of them.
    pub fn cursor_side(&self, density: f64) -> u16 {
        self.presenter.cursor_side(density)
    }

    /// The picture of the cursor of that name with so many pixels a side: the one that points, then
    /// the colours of its rows from the top. Nothing until the pack has it.
    pub fn cursor_picture(&self, name: &str, side: u16) -> Option<Vec<u8>> {
        let image = self
            .presenter
            .cursor_image(CursorKind::named(name)?, side)?;
        let spot = image.spot.map(|n| n as u8);
        Some([spot.as_slice(), &image.rgba].concat())
    }

    /// Transition the network state machine into `Connecting` for Direct Join
    /// (`role_code`: 0 = player, 1 = observer, 2 = bot, 3 = referee).
    pub fn begin_connect(
        &mut self,
        micros: u64,
        name: String,
        role_code: u8,
    ) -> Result<(), String> {
        let at = self.stamp(micros)?;
        let role = match role_code {
            0 => Role::Player,
            1 => Role::Spectator,
            2 => Role::Bot,
            3 => Role::Referee,
            _ => return Err(format!("unknown role code {role_code}")),
        };
        self.forget_redial();
        // The menu greets by itself, and with the key of the seat if there is one to come back to.
        if self.presenter.phase() == Phase::Connecting {
            return Ok(());
        }
        if self.presenter.phase() != Phase::Offline {
            self.presenter.reset_network(at);
        }
        self.presenter
            .input(at, Input::Connect { name, role })
            .map_err(|e| format!("connect: {e}"))?;
        Ok(())
    }

    /// Reset network session back to `Offline` after browser WebSocket teardown.
    pub fn disconnect(&mut self, micros: u64) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.forget_redial();
        if self.presenter.phase() != Phase::Offline
            && self.presenter.client().session().is_network()
        {
            self.presenter.reset_network(at);
        }
        Ok(())
    }

    /// Surface a browser WebSocket dial/protocol failure in the menu UI and return to `Offline`.
    pub fn on_connect_error(&mut self, micros: u64, reason: String) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.forget_redial();
        self.presenter.reset_network(at);
        self.presenter.report_connection_error(reason);
        Ok(())
    }

    pub fn select_keymap(&mut self, template: &str) -> Result<(), String> {
        self.presenter
            .select_keymap(template)
            .map_err(|e| e.to_string())
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        let dims = [width.max(1), height.max(1)];
        #[cfg(target_arch = "wasm32")]
        if let Some(surface) = &mut self.surface {
            surface.resize(dims);
        }
        self.presenter.resize(dims).map_err(|e| e.to_string())
    }

    /// Pass physical W3C `KeyboardEvent.code` directly through the unified key router.
    /// `flags` bitmask: `1 = alt`, `2 = ctrl`, `4 = shift`, `8 = repeat`.
    /// Returns `true` when the key was consumed so JS calls `event.preventDefault()`.
    pub fn key_event(
        &mut self,
        micros: u64,
        code: &str,
        flags: u8,
        down: bool,
    ) -> Result<bool, String> {
        let at = self.stamp(micros)?;
        let modifiers = Modifiers {
            alt: (flags & 1) != 0,
            ctrl: (flags & 2) != 0,
            shift: (flags & 4) != 0,
        };
        let repeat = (flags & 8) != 0;
        self.presenter
            .on_key(at, code, modifiers, down, repeat)
            .map_err(|e| e.to_string())
    }

    /// `kind`: 0 = move, 1 = primary down, 2 = primary up, 3 = context click, 4 = pointer lost,
    /// 5 = window out of focus, which loses the pointer and every key.
    pub fn pointer_event(
        &mut self,
        micros: u64,
        kind: u8,
        x: u32,
        y: u32,
        shift: bool,
    ) -> Result<(), String> {
        let at = self.stamp(micros)?;
        let source = Pointer::Mouse;
        let pointer = |gesture| HostEvent::Pointer {
            source,
            gesture,
            pixel: [x, y],
            shift,
        };
        let event = match kind {
            0 => pointer(Gesture::Move),
            1 => pointer(Gesture::Down),
            2 => pointer(Gesture::Up),
            3 => pointer(Gesture::Context(AllyClick::Follow)),
            4 => HostEvent::PointerLost { source },
            5 => HostEvent::FocusLost,
            _ => return Err("unknown pointer gesture".into()),
        };
        self.presenter
            .on_event(at, event)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn wheel_event(&mut self, micros: u64, steps: i32) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .on_event(at, HostEvent::Wheel { steps })
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Validate `current.json` against `CLIENT_ABI` (`format`, `schema`, `SCHEMA_SHAPE`) and
    /// select the lowercase 64-char BLAKE3 root digest for this GPU adapter's texture tier.
    pub fn select_pack_root(&self, current_json: &str) -> Result<String, String> {
        let index =
            CurrentIndex::from_json(current_json).map_err(|e| format!("current.json: {e}"))?;
        let (_, root_b3) = index
            .select_root(self.compression)
            .map_err(|e| format!("current.json tier: {e}"))?;
        Ok(format_hex32(&root_b3))
    }

    /// Verify a Pack v13 `.gd2m` manifest against `root_b3_hex` + `SCHEMA_SHAPE`, mount it into
    /// `Presenter` with the exact JS worker `pool_size` (`max_in_flight`), and return JSON
    /// `{epoch, bucket_count, stored_bytes, raw_bytes, live_blobs}` (for OPFS GC).
    pub fn mount_pack_manifest(
        &mut self,
        root_b3_hex: &str,
        manifest_bytes: &[u8],
        max_in_flight: u32,
    ) -> Result<String, String> {
        let expected_root = parse_hex32(root_b3_hex).map_err(|e| format!("root hex: {e}"))?;
        let pack = Pack::open_manifest(manifest_bytes, Some(expected_root), None)
            .map_err(|e| format!("manifest: {e}"))?;
        let at = self.clock.now().map_err(|e| format!("clock: {e:?}"))?;
        let pool_cap = if max_in_flight == 0 {
            WEB_MAX_IN_FLIGHT
        } else {
            (max_in_flight as usize).clamp(1, WEB_MAX_IN_FLIGHT)
        };
        self.mount(at, Arc::new(pack), pool_cap, Vec::new())?;
        let Some(WebPackState { pack, loader, .. }) = &self.pack else {
            return Err("pack manifest not mounted".into());
        };
        let live_blobs: BTreeSet<[u8; 32]> = pack.buckets().iter().map(|b| b.bundle_b3).collect();
        let mut meta = String::with_capacity(live_blobs.len().saturating_mul(67) + 128);
        write!(
            meta,
            "{{\"epoch\":{},\"bucket_count\":{},\"stored_bytes\":{},\"raw_bytes\":{},\"live_blobs\":[",
            loader.epoch().raw(),
            pack.buckets().len(),
            pack.stored_bytes(),
            pack.raw_bytes(),
        )
        .map_err(|e| format!("json format: {e}"))?;
        for (idx, b3) in live_blobs.iter().enumerate() {
            if idx > 0 {
                meta.push(',');
            }
            write!(meta, "\"{}\"", format_hex32(b3)).map_err(|e| format!("json format: {e}"))?;
        }
        meta.push_str("]}");
        #[cfg(target_arch = "wasm32")]
        {
            self.has_presented_ready = false;
        }
        Ok(meta)
    }

    /// Lightweight check whether active screen state, loader capacity, or an expired host-time
    /// retry backoff changed since the last `desired_pack_jobs()` call so idle frames skip JSON work.
    pub fn pack_work_dirty(&self) -> bool {
        let Some(mounted) = &self.pack else {
            return false;
        };
        let sig = self.presenter.pack_work_signature();
        if mounted.last_work_sig != Some(sig) {
            return true;
        }
        if let Some(retry_at) = mounted.loader.next_retry_at_ns()
            && self.last_micros.saturating_mul(1_000) >= retry_at
        {
            return true;
        }
        mounted.loader.queued_count() > 0
            && mounted.loader.in_flight_count() < mounted.loader.max_in_flight()
    }

    /// Synchronize active screen bucket wants, cancel/preempt abandoned or lower-priority in-flight
    /// jobs, advance host-time retry backoff, and return JSON `{"jobs":[...], "cancel":[...]}`.
    pub fn desired_pack_jobs(&mut self) -> Result<String, String> {
        let now_ns = self.clock.now().map_or(0, |t| t.nanos());
        let sig = self.presenter.pack_work_signature();
        let evicted = self.presenter.take_evicted_buckets();
        let _ = self.presenter.take_released_blob_buckets();
        let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
        let Some(mounted) = &mut self.pack else {
            return Ok("{\"jobs\":[],\"cancel\":[]}".to_owned());
        };
        for bid in evicted {
            mounted.loader.mark_evicted(bid.index());
        }
        mounted.last_work_sig = Some(sig);
        mounted.loader.sync_wants(now_ns, &blocking, &prefetch);
        let mut jobs: Vec<LoadJob> = Vec::new();
        mounted.loader.poll_jobs(&mut jobs);
        let mut cancelled = std::mem::take(&mut mounted.abandoned);
        cancelled.extend(mounted.loader.take_cancelled());
        self.next_job_id = self.next_job_id.max(mounted.loader.next_job_id());

        let mut json =
            String::with_capacity(jobs.len().saturating_mul(240) + cancelled.len() * 12 + 24);
        json.push_str("{\"jobs\":[");
        for (idx, job) in jobs.iter().enumerate() {
            if idx > 0 {
                json.push(',');
            }
            let req = job.request;
            write!(
                json,
                "{{\"job_id\":{},\"epoch\":{},\"bucket\":{},\"bundle_b3\":\"{}\",\"codec\":{},\"stored_len\":{},\"raw_len\":{},\"raw_digest\":\"{}\",\"attempt\":{},\"priority\":{}}}",
                job.id.raw(),
                req.epoch().raw(),
                req.ordinal(),
                format_hex32(&req.digest()),
                req.codec() as u8,
                req.byte_len(),
                req.raw_len(),
                format_hex32(&req.raw_digest()),
                job.attempt,
                job.priority as u8,
            )
            .map_err(|e| format!("json format: {e}"))?;
        }
        json.push_str("],\"cancel\":[");
        for (idx, id) in cancelled.iter().enumerate() {
            if idx > 0 {
                json.push(',');
            }
            write!(json, "{}", id.raw()).map_err(|e| format!("json format: {e}"))?;
        }
        json.push_str("]}");
        Ok(json)
    }

    /// Install one off-thread verified & decoded flat bundle transferred from the worker pool.
    /// On `wasm32`, accepts `js_sys::Uint8Array` directly and copies `bulk` straight into
    /// `AlignedBufMut` with zero intermediate `Vec<u8>` bulk copy.
    #[cfg(target_arch = "wasm32")]
    pub fn push_decoded_bundle(
        &mut self,
        job_id: u64,
        epoch: u64,
        bucket: u32,
        flat_bytes: js_sys::Uint8Array,
    ) -> Result<bool, String> {
        let ep = Epoch::new(epoch);
        let job = JobId::from_raw(job_id);
        let now_ns = self.last_micros.saturating_mul(1_000);
        let decoded = {
            let Some(mounted) = &mut self.pack else {
                return Err("pack manifest not mounted".into());
            };
            if ep != mounted.loader.epoch()
                || mounted.loader.job_for_ordinal(bucket as usize) != Some(job)
            {
                return Ok(false);
            }
            mounted.last_work_sig = None;
            let req = *mounted
                .requests
                .get(bucket as usize)
                .ok_or_else(|| format!("bucket ordinal {bucket} out of range"))?;
            let unpack = (|| -> gemdota_assets::Result<gemdota_assets::Completion> {
                let total_len = flat_bytes.byte_length() as usize;
                if total_len < FLAT_HEADER_LEN {
                    return Err(gemdota_assets::Error::Invalid("flat bundle header"));
                }
                let mut hdr = [0_u8; FLAT_HEADER_LEN];
                flat_bytes
                    .subarray(0, FLAT_HEADER_LEN as u32)
                    .copy_to(&mut hdr);
                let (meta_len, bulk_len) =
                    parse_flat_header(req.ordinal() as u16, req.raw_len(), total_len, &hdr)?;
                let meta = if meta_len > 0 {
                    flat_bytes
                        .subarray(FLAT_HEADER_LEN as u32, (FLAT_HEADER_LEN + meta_len) as u32)
                        .to_vec()
                } else {
                    Vec::new()
                };
                let bulk = if bulk_len > 0 {
                    let bulk_start = (FLAT_HEADER_LEN + meta_len) as u32;
                    let mut bulk_mut = gemdota_assets::AlignedBufMut::zeroed(bulk_len)?;
                    flat_bytes
                        .subarray(bulk_start, total_len as u32)
                        .copy_to(bulk_mut.as_bytes_mut());
                    bulk_mut.freeze()
                } else {
                    AlignedBuf::empty()
                };
                mounted.pack.decode_parts(req, &meta, bulk)
            })();
            match unpack {
                Ok(completion) => {
                    let _ = mounted
                        .loader
                        .complete_for_epoch(ep, job, now_ns, JobOutcome::Ready);
                    Ok(completion)
                }
                Err(err) => {
                    let _ = mounted.loader.complete_for_epoch(
                        ep,
                        job,
                        now_ns,
                        JobOutcome::Failed { rejected: true },
                    );
                    Err((req, format!("bucket {bucket}: {err}")))
                }
            }
        };
        self.apply_decoded_completion(bucket, decoded)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn push_decoded_bundle(
        &mut self,
        job_id: u64,
        epoch: u64,
        bucket: u32,
        flat_bytes: &[u8],
    ) -> Result<bool, String> {
        let ep = Epoch::new(epoch);
        let job = JobId::from_raw(job_id);
        let now_ns = self.last_micros.saturating_mul(1_000);
        let decoded = {
            let Some(mounted) = &mut self.pack else {
                return Err("pack manifest not mounted".into());
            };
            if ep != mounted.loader.epoch()
                || mounted.loader.job_for_ordinal(bucket as usize) != Some(job)
            {
                return Ok(false);
            }
            mounted.last_work_sig = None;
            let req = *mounted
                .requests
                .get(bucket as usize)
                .ok_or_else(|| format!("bucket ordinal {bucket} out of range"))?;
            match mounted.pack.decode_flat(req, flat_bytes) {
                Ok(completion) => {
                    let _ = mounted
                        .loader
                        .complete_for_epoch(ep, job, now_ns, JobOutcome::Ready);
                    Ok(completion)
                }
                Err(err) => {
                    let _ = mounted.loader.complete_for_epoch(
                        ep,
                        job,
                        now_ns,
                        JobOutcome::Failed { rejected: true },
                    );
                    Err((req, format!("bucket {bucket}: {err}")))
                }
            }
        };
        self.apply_decoded_completion(bucket, decoded)
    }

    /// Record a worker fetch/verify/decode failure, validating `(epoch, job_id)` so stale failures
    /// never pollute a newer mount epoch. Transient errors retry cleanly up to the loader cap.
    pub fn pack_bundle_failed(
        &mut self,
        job_id: u64,
        epoch: u64,
        bucket: u32,
        rejected: bool,
    ) -> Result<(), String> {
        let ep = Epoch::new(epoch);
        let job = JobId::from_raw(job_id);
        let now_ns = self.last_micros.saturating_mul(1_000);
        let terminal_req = {
            let Some(mounted) = &mut self.pack else {
                return Err("pack manifest not mounted".into());
            };
            if ep != mounted.loader.epoch()
                || mounted.loader.job_for_ordinal(bucket as usize) != Some(job)
            {
                return Ok(());
            }
            mounted.last_work_sig = None;
            match mounted.loader.complete_for_epoch(
                ep,
                job,
                now_ns,
                JobOutcome::Failed { rejected },
            ) {
                Some(CompleteOutcome::Failed { request, rejected }) => Some((request, rejected)),
                Some(CompleteOutcome::Retrying { .. }) | Some(CompleteOutcome::Ready(_)) | None => {
                    None
                }
            }
        };
        if let Some((req, is_rejected)) = terminal_req {
            let at = self.clock.now().map_err(|e| format!("clock: {e:?}"))?;
            self.presenter
                .on_pack_failed(at, req, is_rejected)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn hydrate_pack(&mut self, micros: u64) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter.hydrate_pack(at);
        Ok(())
    }

    /// Cheap zero-allocation check for whether either `boot_error` or `last_load_error` is active,
    /// letting steady 60 FPS web frames skip building and parsing `pack_status()` JSON.
    pub fn has_pack_error(&self) -> bool {
        self.presenter.boot_error().is_some() || self.presenter.last_load_error().is_some()
    }

    /// Swapchain mode in use, or `None` without an attached canvas.
    #[cfg(target_arch = "wasm32")]
    fn present_mode(&self) -> Option<String> {
        self.surface
            .as_ref()
            .map(|surface| format!("{:?}", surface.present_mode()))
    }

    /// Native builds of this crate have no canvas.
    #[cfg(not(target_arch = "wasm32"))]
    fn present_mode(&self) -> Option<String> {
        None
    }

    /// Compact JSON snapshot of mounted pack hydration state and any boot/load error.
    pub fn pack_status(&self) -> String {
        let stats = self.presenter.mount_stats();
        let json_opt = |opt: Option<&str>| match opt {
            Some(msg) => json_escape_string(msg),
            None => "null".to_owned(),
        };
        let boot_error_json = json_opt(self.presenter.boot_error());
        let error_json = json_opt(
            self.presenter
                .boot_error()
                .or_else(|| self.presenter.last_load_error()),
        );
        let rebuilds = self.presenter.scene_rebuild_count();
        let residency_failures = self.presenter.residency_failures();
        let blocking_pending = self.presenter.desired_shard_requests().len();
        let resident_bytes = stats.census.resident_bytes;
        let gpu_bytes = self.presenter.gpu_resident_bytes();
        let rig_errors = stats.errors.rig;
        let pipeline_compiles = self.presenter.pipeline_compiles();
        let (shaders_compiled, shaders_total) = self
            .presenter
            .shader_warm_progress()
            .map_or((0, 0), |p| (p.compiled, p.total));
        let settings_open = self.presenter.settings_open();
        let settings_pending_images = self.presenter.settings_pending_images();
        let shop_open = self.presenter.shop_open();
        let present_mode_json = json_opt(self.present_mode().as_deref());
        format!(
            "{{\"mounted\":{},\"ready\":{},\"missing\":{},\"pending\":{},\"blocking_pending\":{},\"world\":{},\"terrain\":{},\"hud\":{},\"audio\":{},\"actors\":{},\"particles\":{},\"rebuilds\":{},\"residency_failures\":{},\"rig_errors\":{},\"pipeline_compiles\":{},\"shaders_compiled\":{},\"shaders_total\":{},\"present_mode\":{},\"settings_open\":{},\"settings_pending_images\":{},\"shop_open\":{},\"resident_bytes\":{},\"gpu_bytes\":{},\"boot_error\":{},\"error\":{}}}",
            stats.has_pack,
            stats.census.ready,
            stats.census.missing,
            stats.census.pending,
            blocking_pending,
            stats.has_world,
            stats.has_terrain_grid,
            stats.has_hud,
            stats.has_audio,
            stats.actor_count,
            stats.particle_defs,
            rebuilds,
            residency_failures,
            rig_errors,
            pipeline_compiles,
            shaders_compiled,
            shaders_total,
            present_mode_json,
            settings_open,
            settings_pending_images,
            shop_open,
            resident_bytes,
            gpu_bytes,
            boot_error_json,
            error_json,
        )
    }
}

/// Gives a seat up over sockets of its own, as `WebClient` plays over one: the page opens a socket when
/// `redials` says so, sends what is `outgoing`, tells of what is `incoming`, and is done once it
/// `is_over`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct SeatFarewell {
    clock: Clock<HostTime>,
    last_micros: u64,
    farewell: Farewell,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl SeatFarewell {
    pub fn redials(&mut self, micros: u64) -> Result<bool, String> {
        let at = stamped(&mut self.clock, &mut self.last_micros, micros)?;
        Ok(self.farewell.redials(at))
    }

    pub fn outgoing(&mut self) -> Result<Option<Vec<u8>>, String> {
        let frame = self.farewell.outgoing();
        frame.map_err(|e| format!("outgoing frame: {e}"))
    }

    /// False tells the page to hang up.
    pub fn incoming(&mut self, frame: &[u8]) -> bool {
        self.farewell.incoming(frame)
    }

    /// The socket has closed, or never opened.
    pub fn on_disconnect(&mut self, micros: u64) -> Result<(), String> {
        let at = stamped(&mut self.clock, &mut self.last_micros, micros)?;
        self.farewell.on_disconnect(at);
        Ok(())
    }

    pub fn is_over(&self) -> bool {
        self.farewell.is_over()
    }
}

/// Without a page a test puts the screens there itself.
#[cfg(not(target_arch = "wasm32"))]
impl AsMut<Presenter> for WebClient {
    fn as_mut(&mut self) -> &mut Presenter {
        &mut self.presenter
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WebClient {
    pub async fn attach_canvas(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
    ) -> Result<(), String> {
        let dims = [canvas.width().max(1), canvas.height().max(1)];
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|e| e.to_string())?;
        let ctx = gpu::request_for_surface(&instance, &surface, Some("gemdota-web"))
            .await
            .map_err(|e| e.to_string())?;
        let features = ctx.device.features();
        self.compression = Compression {
            bc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_BC),
            astc: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ASTC),
            etc2: features.contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2),
        };
        let state = SurfaceState::new(surface, ctx, dims).map_err(|e| e.to_string())?;
        self.presenter.set_incremental_shader_precompile(true);
        self.presenter
            .attach_gpu(
                state.device().clone(),
                state.queue().clone(),
                state.format(),
                dims,
                Batching::Indirect,
            )
            .map_err(|e| e.to_string())?;
        self.surface = Some(state);
        Ok(())
    }

    pub fn present(&mut self, micros: u64) -> Result<bool, String> {
        // The clock goes on whatever fails, for the page counts its retries by it.
        let at = self.stamp(micros)?;
        {
            let clock = &mut self.clock;
            let last_micros = &mut self.last_micros;
            self.coordinators
                .pump(&mut self.presenter, at, |event_micros| {
                    stamped(clock, last_micros, event_micros)
                });
        }
        // Then the sound, for the frame may take longer than what the page was given lasts.
        if let Err(err) = self.presenter.forecast_audio() {
            tracing::warn!(error = %err, "audio forecast error");
        }
        let waiting_transition = matches!(
            self.presenter.transition_state(),
            TransitionState::Waiting { .. }
        );
        if !self.has_presented_ready && !self.presenter.is_screen_ready() && !waiting_transition {
            self.presenter.hydrate_pack(at);
            let compiling_with_ui =
                !self.presenter.shaders_ready() && self.presenter.active_ui().is_some();
            if !self.presenter.is_screen_ready() && !compiling_with_ui {
                if !self.presenter.shaders_ready() && self.presenter.boot_error().is_none() {
                    let _ = self
                        .presenter
                        .precompile_shaders_step(DEFAULT_SHADER_PRECOMPILE_BATCH);
                }
                return Ok(false);
            }
        }
        let Some(surface) = &self.surface else {
            return Ok(false);
        };
        let presented = self
            .presenter
            .present_to_surface(at, surface)
            .map_err(|e| e.to_string())?;
        if presented && self.presenter.is_screen_ready() {
            self.has_presented_ready = true;
        }
        Ok(presented)
    }

    pub fn attach_audio(&mut self, outlet: BrowserOutlet) -> Result<(), String> {
        let supervisor = self.presenter.supervisor_mut();
        supervisor.attach_outlet(Box::new(outlet))?;
        Ok(())
    }
}

/// Dedicated Web Worker entry point: cryptographically verifies (`BLAKE3` on wire OR `raw_digest`
/// on transcoded OPFS reads) and decompresses one `.gd2b` bundle off the main thread, returning a
/// compact `GD2FLAT` buffer whose `ArrayBuffer` transfers zero-copy to the main thread.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn worker_decode_bundle(
    bucket: u16,
    expected_b3_hex: &str,
    expected_stored_len: u32,
    expected_raw_len: u32,
    expected_raw_digest_hex: &str,
    verify_stored: bool,
    wire_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let stored_digest = if verify_stored {
        if wire_bytes.len() != expected_stored_len as usize {
            return Err(format!(
                "bundle {bucket}: length {} != expected {expected_stored_len}",
                wire_bytes.len()
            ));
        }
        Some(parse_hex32(expected_b3_hex).map_err(|e| format!("bundle {bucket} hex: {e}"))?)
    } else {
        None
    };
    let raw_digest = parse_hex32(expected_raw_digest_hex)
        .map_err(|e| format!("bundle {bucket} raw hex: {e}"))?;
    decode_bundle_wire_to_flat(
        bucket,
        stored_digest,
        expected_raw_len,
        raw_digest,
        wire_bytes,
    )
    .map_err(|e| format!("decode bundle {bucket}: {e}"))
}

/// Lazy background Web Worker helper: decodes a verified `.gd2b` wire bundle and re-encodes it
/// into an LZ4 `.gd2b` bundle for fast warm OPFS cache reads, verifying `raw_digest` matches
/// before writing to OPFS.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn worker_transcode_bundle_lz4(
    bucket: u16,
    expected_b3_hex: &str,
    expected_stored_len: u32,
    expected_raw_len: u32,
    expected_raw_digest_hex: &str,
    wire_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    if wire_bytes.len() != expected_stored_len as usize {
        return Err(format!(
            "transcode bundle {bucket}: length {} != expected {expected_stored_len}",
            wire_bytes.len()
        ));
    }
    let stored_digest =
        parse_hex32(expected_b3_hex).map_err(|e| format!("bundle {bucket} hex: {e}"))?;
    let raw_digest = parse_hex32(expected_raw_digest_hex)
        .map_err(|e| format!("bundle {bucket} raw hex: {e}"))?;
    let decoded = decode_bundle_wire(
        bucket,
        Some(stored_digest),
        expected_raw_len,
        raw_digest,
        wire_bytes,
    )
    .map_err(|e| format!("transcode decode {bucket}: {e}"))?;
    transcode_decoded_to_lz4_bundle(bucket, &decoded)
        .map_err(|e| format!("transcode lz4 {bucket}: {e}"))
}

fn json_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

const _: () = assert!(
    !cfg!(gemdota_product) || PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);

mod coordinator;

#[cfg(target_arch = "wasm32")]
mod audio;
#[cfg(target_arch = "wasm32")]
pub use audio::BrowserOutlet;
#[cfg(target_arch = "wasm32")]
mod log;

#[cfg(all(
    target_arch = "wasm32",
    feature = "snapshot",
    feature = "deterministic-render"
))]
mod capture;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn hidden_tab_skips_coordinator_redial_until_visibility_return_calls_redials() {
        let mut client = WebClient::open_menu(1_000_000).expect("open menu");
        let accounts = "gemdota accounts 1\n\
            service\tdotaoss\tLocal server\t127.0.0.1:7420\n\
            service\tradovid\tArena\twss://arena.example.org\n\
            profile\t0\tPlayer\t\n\
            profile\t1\tAlice\talice_0\n\
            active\t1\n";
        let sessions =
            "gemdota sessions 1\nradovid\twss://arena.example.org\talice_0\ttok_alice_hidden\n";
        assert!(client.as_mut().restore_sessions(sessions));
        assert!(client.restore_accounts(accounts));

        // Initial step opens link 1; hostless coordinator transport queues immediate disconnect.
        assert!(!client.redials(1_016_000).expect("initial step"));
        let _ = client.take_host_commands();
        // Next command pump delivers the closed notification into Desk, scheduling backoff.
        let _ = client.take_host_commands();

        // While the tab is hidden, animation frames stop so `redials` is never invoked; calling
        // `take_host_commands` on wakeups emits zero new Dial errands.
        for _ in 0..3 {
            let _ = client.take_host_commands();
            let dials: Vec<_> = client
                .as_mut()
                .drain_host_commands()
                .into_iter()
                .filter(|cmd| matches!(cmd, HostCommand::Dial { .. }))
                .collect();
            assert!(
                dials.is_empty(),
                "hidden tab must not redial without wakeup"
            );
        }

        // Returning to visibility invokes `redials(later)` past backoff, immediately queuing Dial.
        assert!(!client.redials(6_000_000).expect("visibility return redial"));
        let woken_dials: Vec<_> = client
            .as_mut()
            .drain_host_commands()
            .into_iter()
            .filter(|cmd| matches!(cmd, HostCommand::Dial { .. }))
            .collect();
        assert_eq!(
            woken_dials.len(),
            1,
            "returning to visibility must immediately redial coordinator"
        );
    }
}
