//! One complete dotaoss frame per WebSocket message. The browser supplies stamps
//! in microseconds relative to performance.timeOrigin. No polling timer.
include!("../../../tools/product_guard.rs");

use gemdota2_assets::{
    CompleteOutcome, Epoch, JobId, JobOutcome, LoadJob, Loader, Pack, Request,
    pack::bundle::{
        DecodedBundle, decode_bundle_wire, pack_decoded_bundle_flat,
        transcode_decoded_to_lz4_bundle, unpack_decoded_bundle_flat,
    },
    web::{Budget, check_pack_budget},
};
use gemdota2_present::api::{
    AllyClick, Clock, Gesture, HeroId, HostCommand, HostEvent, HostTime, Input, Instant, Match,
    MenuCapabilities, Modifiers, PRODUCT_SAFE, Perspective, Phase, Pointer, Presenter, Role,
    resolve_hero_name,
};
#[cfg(target_arch = "wasm32")]
use gemdota2_present::api::{
    Batching,
    gpu::{self, SurfaceState},
};
use std::{fmt::Write as _, sync::Arc, time::Duration};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

const DEFAULT_SIZE: [u32; 2] = [1280, 720];
/// Pull-model browser worker pool concurrency (`<= 4` dedicated fetch+verify+decode Web Workers)
/// so high-priority `Blocking` buckets preempt immediately without waiting behind stale queues.
const WEB_MAX_IN_FLIGHT: usize = 4;

struct WebPackState {
    pack: Arc<Pack>,
    requests: Vec<Request>,
    loader: Loader,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct WebClient {
    clock: Clock<HostTime>,
    last_micros: u64,
    presenter: Presenter,
    pack: Option<WebPackState>,
    next_job_id: u64,
    #[cfg(target_arch = "wasm32")]
    has_presented_ready: bool,
    #[cfg(target_arch = "wasm32")]
    surface: Option<SurfaceState<'static>>,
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
        let mut presenter = Presenter::new(make(at)?, at, DEFAULT_SIZE);
        presenter.set_menu_capabilities(MenuCapabilities::web());
        Ok(WebClient {
            clock,
            last_micros: micros,
            presenter,
            pack: None,
            next_job_id: 1,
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
        let clamped = micros.max(self.last_micros);
        self.last_micros = clamped;
        let elapsed = Duration::from_micros(clamped);
        *self.clock.port_mut() = HostTime::measured(elapsed);
        self.clock.now().map_err(|e| format!("clock: {e:?}"))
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

    /// Launch an embedded in-browser solo local practice match for `hero`.
    pub fn launch_practice(&mut self, hero: &str, micros: u64) -> Result<(), String> {
        let hero_id = Self::parse_hero(hero)?;
        let at = self.stamp(micros)?;
        self.presenter
            .launch_practice(at, hero_id)
            .map_err(|e| e.to_string())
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

    pub fn incoming(&mut self, micros: u64, frame: &[u8]) -> Result<(), String> {
        let at = self.stamp(micros)?;
        self.presenter
            .on_server_frame(at, frame)
            .map_err(|e| format!("server frame: {e}"))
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

    pub fn on_disconnect(&mut self, reason: Option<String>) {
        self.presenter.on_transport_closed(reason);
    }

    /// Drain browser-actionable host commands as flat tagged strings:
    /// `["connect", address, name, role_code, ...]` and `["disconnect", ...]`.
    pub fn take_host_commands(&mut self) -> Vec<String> {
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
                HostCommand::SetPresentMode(_)
                | HostCommand::SetFullscreen(_)
                | HostCommand::Quit
                | HostCommand::RefreshRecordings
                | HostCommand::OpenRecording { .. } => {}
            }
        }
        out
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
        if self.presenter.phase() != Phase::Offline {
            self.presenter.reset_network(at);
        }
        Ok(())
    }

    /// Surface a browser WebSocket dial/protocol failure in the menu UI and return to `Offline`.
    pub fn on_connect_error(&mut self, micros: u64, reason: String) -> Result<(), String> {
        let at = self.stamp(micros)?;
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

    /// `kind`: 0 = move, 1 = primary down, 2 = primary up, 3 = context click, 4 = pointer lost.
    pub fn pointer_event(
        &mut self,
        micros: u64,
        kind: u8,
        x: u32,
        y: u32,
        shift: bool,
    ) -> Result<(), String> {
        let at = self.stamp(micros)?;
        if kind == 4 {
            return self
                .presenter
                .on_event(
                    at,
                    HostEvent::PointerLost {
                        source: Pointer::Mouse,
                    },
                )
                .map(|_| ())
                .map_err(|e| e.to_string());
        }
        let gesture = match kind {
            0 => Gesture::Move,
            1 => Gesture::Down,
            2 => Gesture::Up,
            3 => Gesture::Context(AllyClick::Follow),
            _ => return Err("unknown pointer gesture".into()),
        };
        self.presenter
            .on_event(
                at,
                HostEvent::Pointer {
                    source: Pointer::Mouse,
                    gesture,
                    pixel: [x, y],
                    shift,
                },
            )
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

    /// Verify a Pack v13 `.gd2m` manifest against `root_b3_hex` + `SCHEMA_SHAPE` + web budgets,
    /// mount it into `Presenter`, and return JSON `{epoch, bucket_count, stored_bytes, raw_bytes}`.
    pub fn mount_pack_manifest(
        &mut self,
        root_b3_hex: &str,
        manifest_bytes: &[u8],
    ) -> Result<String, String> {
        let expected_root = parse_hex_32(root_b3_hex)?;
        let pack = Pack::open_manifest(manifest_bytes, Some(expected_root), None)
            .map_err(|e| format!("manifest: {e}"))?;
        check_pack_budget(&pack, Budget::MATCH).map_err(|e| format!("budget: {e}"))?;
        let pack = Arc::new(pack);
        let at = self.clock.now().map_err(|e| format!("clock: {e:?}"))?;
        let epoch = self
            .presenter
            .mount_pack(at, Arc::clone(&pack))
            .map_err(|e| format!("mount pack: {e}"))?;
        let requests: Vec<Request> = pack.requests(epoch).collect();
        let loader = Loader::with_first_job_id(
            pack.graph(),
            epoch,
            requests.len(),
            WEB_MAX_IN_FLIGHT,
            self.next_job_id,
        );
        let meta = format!(
            "{{\"epoch\":{},\"bucket_count\":{},\"stored_bytes\":{},\"raw_bytes\":{}}}",
            epoch.raw(),
            requests.len(),
            pack.stored_bytes(),
            pack.raw_bytes(),
        );
        self.pack = Some(WebPackState {
            pack,
            requests,
            loader,
        });
        #[cfg(target_arch = "wasm32")]
        {
            self.has_presented_ready = false;
        }
        Ok(meta)
    }

    /// Synchronize active screen bucket wants (`cancel`/`demote` abandoned plans) and return a
    /// JSON array of worker jobs `[{job_id, epoch, bucket, bundle_b3, codec, stored_len, raw_len, raw_digest}, ...]`.
    pub fn desired_pack_jobs(&mut self) -> Result<String, String> {
        let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
        let Some(mounted) = &mut self.pack else {
            return Ok("[]".to_owned());
        };
        mounted.loader.sync_wants(&blocking, &prefetch);
        let mut jobs: Vec<LoadJob> = Vec::new();
        mounted.loader.poll_jobs(&mut jobs);
        self.next_job_id = self.next_job_id.max(mounted.loader.next_job_id());
        let mut json = String::with_capacity(jobs.len().saturating_mul(220) + 2);
        json.push('[');
        for (idx, job) in jobs.iter().enumerate() {
            if idx > 0 {
                json.push(',');
            }
            let req = job.request;
            write!(
                json,
                "{{\"job_id\":{},\"epoch\":{},\"bucket\":{},\"bundle_b3\":\"{}\",\"codec\":{},\"stored_len\":{},\"raw_len\":{},\"raw_digest\":\"{}\"}}",
                job.id.raw(),
                req.epoch().raw(),
                req.ordinal(),
                format_hex_32(&req.digest()),
                req.codec() as u8,
                req.byte_len(),
                req.raw_len(),
                format_hex_32(&req.raw_digest()),
            )
            .map_err(|e| format!("json format: {e}"))?;
        }
        json.push(']');
        Ok(json)
    }

    /// Install one off-thread verified & decoded flat bundle transferred from the worker pool.
    /// Stale `epoch` or `job_id` completions are ignored cleanly without mutating the active epoch.
    /// Returns `true` when no pending assets remain in the mounted pack.
    pub fn push_decoded_bundle(
        &mut self,
        job_id: u64,
        epoch: u64,
        bucket: u32,
        flat_bytes: &[u8],
    ) -> Result<bool, String> {
        let ep = Epoch::new(epoch);
        let job = JobId::from_raw(job_id);
        let decoded = {
            let Some(mounted) = &mut self.pack else {
                return Err("pack manifest not mounted".into());
            };
            if ep != mounted.loader.epoch()
                || mounted.loader.job_for_ordinal(bucket as usize) != Some(job)
            {
                return Ok(false);
            }
            let req = *mounted
                .requests
                .get(bucket as usize)
                .ok_or_else(|| format!("bucket ordinal {bucket} out of range"))?;
            match mounted.pack.decode_flat(req, flat_bytes) {
                Ok(completion) => {
                    let _ = mounted
                        .loader
                        .complete_for_epoch(ep, job, JobOutcome::Ready);
                    Ok(completion)
                }
                Err(err) => {
                    let _ = mounted.loader.complete_for_epoch(
                        ep,
                        job,
                        JobOutcome::Failed { rejected: true },
                    );
                    Err((req, format!("bucket {bucket}: {err}")))
                }
            }
        };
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
        let terminal_req = {
            let Some(mounted) = &mut self.pack else {
                return Err("pack manifest not mounted".into());
            };
            if ep != mounted.loader.epoch()
                || mounted.loader.job_for_ordinal(bucket as usize) != Some(job)
            {
                return Ok(());
            }
            match mounted
                .loader
                .complete_for_epoch(ep, job, JobOutcome::Failed { rejected })
            {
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

    /// Compact JSON snapshot of mounted pack hydration state and any boot/load error.
    pub fn pack_status(&self) -> String {
        let stats = self.presenter.mount_stats();
        let json_opt = |opt: Option<&str>| match opt {
            Some(msg) => {
                let escaped = msg.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            }
            None => "null".to_owned(),
        };
        let boot_error_json = json_opt(self.presenter.boot_error());
        let error_json = json_opt(
            self.presenter
                .boot_error()
                .or_else(|| self.presenter.last_load_error()),
        );
        format!(
            "{{\"mounted\":{},\"ready\":{},\"missing\":{},\"pending\":{},\"world\":{},\"terrain\":{},\"hud\":{},\"audio\":{},\"actors\":{},\"particles\":{},\"boot_error\":{},\"error\":{}}}",
            stats.has_pack,
            stats.census.ready,
            stats.census.missing,
            stats.census.pending,
            stats.has_world,
            stats.has_terrain_grid,
            stats.has_hud,
            stats.has_audio,
            stats.actor_count,
            stats.particle_defs,
            boot_error_json,
            error_json,
        )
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
        let ctx = gpu::request_for_surface(&instance, &surface, Some("gemdota2-web"))
            .await
            .map_err(|e| e.to_string())?;
        let state = SurfaceState::new(surface, ctx, dims).map_err(|e| e.to_string())?;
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
        let at = self.stamp(micros)?;
        if !self.has_presented_ready && !self.presenter.is_screen_ready() {
            self.presenter.hydrate_pack(at);
            if !self.presenter.is_screen_ready() {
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
        if presented {
            self.has_presented_ready = true;
        }
        Ok(presented)
    }

    pub fn attach_audio(&mut self, rate: u32) -> Result<BrowserDevice, String> {
        BrowserDevice::attach(self.presenter.supervisor_mut(), rate).map_err(str::to_owned)
    }
}

/// Dedicated Web Worker entry point: cryptographically verifies (`BLAKE3` + `raw_digest`)
/// and decompresses one `.gd2b` bundle off the main thread, returning a flat 16-byte-aligned
/// `GD2FLAT` buffer whose `ArrayBuffer` transfers zero-copy to the main thread.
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
        Some(parse_hex_32(expected_b3_hex)?)
    } else {
        None
    };
    let raw_digest = parse_hex_32(expected_raw_digest_hex)?;
    let decoded = decode_bundle_wire(
        bucket,
        stored_digest,
        expected_raw_len,
        raw_digest,
        wire_bytes,
    )
    .map_err(|e| format!("decode bundle {bucket}: {e}"))?;
    pack_decoded_bundle_flat(bucket, &decoded).map_err(|e| format!("pack flat {bucket}: {e}"))
}

/// Optional Web Worker helper: re-encodes a verified `GD2FLAT` decoded bundle into an LZ4
/// `.gd2b` bundle for ultra-fast warm OPFS reads while preserving exact `raw_digest`.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn worker_transcode_bundle_lz4(
    bucket: u16,
    expected_raw_len: u32,
    expected_raw_digest_hex: &str,
    flat_bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let raw_digest = parse_hex_32(expected_raw_digest_hex)?;
    let (meta, bulk) = unpack_decoded_bundle_flat(bucket, expected_raw_len, flat_bytes)
        .map_err(|e| format!("unpack flat {bucket}: {e}"))?;
    let decoded = DecodedBundle {
        meta,
        bulk,
        raw_digest,
    };
    transcode_decoded_to_lz4_bundle(bucket, &decoded)
        .map_err(|e| format!("transcode lz4 {bucket}: {e}"))
}

fn parse_hex_32(hex: &str) -> Result<[u8; 32], String> {
    let raw = hex.trim().as_bytes();
    if raw.len() != 64 {
        return Err(format!("expected 64-char hex digest, got {}", raw.len()));
    }
    let nibble = |b: u8| -> Result<u8, String> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err("invalid hex character in digest".into()),
        }
    };
    let mut out = [0_u8; 32];
    for (idx, byte) in out.iter_mut().enumerate() {
        let hi = nibble(raw[idx * 2])?;
        let lo = nibble(raw[idx * 2 + 1])?;
        *byte = (hi << 4) | lo;
    }
    Ok(out)
}

fn format_hex_32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

const _: () = assert!(
    !cfg!(gemdota_product) || PRODUCT_SAFE,
    "DotaOSS product cannot contain test features"
);

#[cfg(target_arch = "wasm32")]
mod audio;
#[cfg(target_arch = "wasm32")]
pub use audio::BrowserDevice;
#[cfg(target_arch = "wasm32")]
mod log;

#[cfg(all(
    target_arch = "wasm32",
    feature = "snapshot",
    feature = "deterministic-render"
))]
mod capture;
