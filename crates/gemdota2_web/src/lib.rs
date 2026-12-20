//! One complete dotaoss frame per WebSocket message. The browser supplies stamps
//! in microseconds relative to performance.timeOrigin. No polling timer.
include!("../../../tools/product_guard.rs");

use gemdota2_assets::{
    CompleteOutcome, Descriptor, JobOutcome, LoadJob, Loader, Priority, Request,
    web::{Budget, Manifest, WebPack},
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
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

const DEFAULT_SIZE: [u32; 2] = [1280, 720];
/// Pull-model browser concurrency matching HTTP/2 fetch lanes so high-priority Blocking
/// shards preempt immediately without waiting for oversized waves (P1-7).
const WEB_MAX_IN_FLIGHT: usize = 6;

enum PackStage {
    Pending {
        desc: Box<Descriptor>,
        manifest: Manifest,
    },
    Mounted {
        web_pack: WebPack,
        requests: Vec<Request>,
        loader: Loader,
    },
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct WebClient {
    clock: Clock<HostTime>,
    last_micros: u64,
    presenter: Presenter,
    pack: Option<PackStage>,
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

    /// Verify a cooked descriptor + HTTP range manifest and return `[offset, len, total]`
    /// for fetching the pack index via HTTP 206.
    pub fn begin_pack(
        &mut self,
        desc_bytes: &[u8],
        manifest_bytes: &[u8],
    ) -> Result<Vec<u64>, String> {
        let desc = Descriptor::decode(desc_bytes).map_err(|e| format!("descriptor: {e}"))?;
        let manifest = Manifest::decode(manifest_bytes, desc.identity, Budget::MATCH)
            .map_err(|e| format!("manifest: {e}"))?;
        let range = manifest.index();
        let out = vec![range.offset(), range.byte_len() as u64, manifest.byte_len()];
        self.pack = Some(PackStage::Pending {
            desc: Box::new(desc),
            manifest,
        });
        Ok(out)
    }

    /// Verify the HTTP 206 index response, mount the pack into the presenter, and return
    /// flattened `[ordinal, offset, len, ...]` byte ranges for every shard.
    pub fn mount_pack_index(
        &mut self,
        status: u16,
        content_range: &str,
        index_bytes: &[u8],
    ) -> Result<Vec<u64>, String> {
        let Some(PackStage::Pending { desc, manifest }) = self.pack.take() else {
            return Err("begin_pack must be called before mount_pack_index".into());
        };
        let web_pack = manifest
            .open(status, content_range, index_bytes)
            .map_err(|e| format!("pack index: {e}"))?;
        if web_pack.pack().graph() != desc.graph {
            return Err("pack graph mismatch with descriptor".into());
        }
        let at = self.clock.now().map_err(|e| format!("clock: {e:?}"))?;
        let epoch = self
            .presenter
            .mount_pack(at, web_pack.shared(), Some(*desc))
            .map_err(|e| format!("mount pack: {e}"))?;
        let requests: Vec<Request> = web_pack.pack().requests(epoch).collect();
        let mut ranges = Vec::with_capacity(requests.len() * 3);
        for (ordinal, &req) in requests.iter().enumerate() {
            let range = web_pack
                .range(req)
                .map_err(|e| format!("shard range: {e}"))?;
            ranges.push(ordinal as u64);
            ranges.push(range.offset());
            ranges.push(range.byte_len() as u64);
        }
        let loader = Loader::with_first_job_id(
            web_pack.pack().graph(),
            epoch,
            requests.len(),
            WEB_MAX_IN_FLIGHT,
            self.next_job_id,
        );
        self.pack = Some(PackStage::Mounted {
            web_pack,
            requests,
            loader,
        });
        #[cfg(target_arch = "wasm32")]
        {
            self.has_presented_ready = false;
        }
        Ok(ranges)
    }

    /// Return flattened `[ordinal, offset, len, ...]` HTTP 206 ranges for currently needed
    /// shards (`Blocking` first, then `Prefetch`), pull-dispatched up to `WEB_MAX_IN_FLIGHT`
    /// through the deterministic `Loader`.
    pub fn desired_pack_shards(&mut self) -> Result<Vec<u64>, String> {
        let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
        let Some(PackStage::Mounted {
            web_pack, loader, ..
        }) = &mut self.pack
        else {
            return Ok(Vec::new());
        };
        loader.want(blocking, Priority::Blocking);
        loader.want(prefetch, Priority::Prefetch);
        let mut jobs: Vec<LoadJob> = Vec::new();
        loader.poll_jobs(&mut jobs);
        self.next_job_id = self.next_job_id.max(loader.next_job_id());
        let mut ranges = Vec::with_capacity(jobs.len() * 3);
        for job in jobs {
            let ordinal = job.request.ordinal() as u32;
            let range = web_pack
                .range(job.request)
                .map_err(|e| format!("desired shard range: {e}"))?;
            ranges.push(u64::from(ordinal));
            ranges.push(range.offset());
            ranges.push(range.byte_len() as u64);
        }
        Ok(ranges)
    }

    /// Verify and publish one HTTP 206 shard response. Decode/integrity rejections are marked
    /// terminally rejected (`rejected = true`) rather than retried as transient HTTP errors.
    /// Returns true when no pending assets remain.
    pub fn push_pack_shard(
        &mut self,
        ordinal: u32,
        status: u16,
        content_range: &str,
        bytes: &[u8],
    ) -> Result<bool, String> {
        let decoded = {
            let Some(PackStage::Mounted {
                web_pack,
                requests,
                loader,
            }) = &mut self.pack
            else {
                return Err("pack index not mounted".into());
            };
            let req = *requests
                .get(ordinal as usize)
                .ok_or_else(|| format!("shard ordinal {ordinal} out of range"))?;
            match web_pack.decode(req, status, content_range, bytes) {
                Ok(completion) => {
                    if let Some(job_id) = loader.job_for_ordinal(ordinal as usize) {
                        let _ = loader.complete(job_id, JobOutcome::Ready);
                    } else {
                        loader.mark_ready(req);
                    }
                    Ok(completion)
                }
                Err(err) => {
                    if let Some(job_id) = loader.job_for_ordinal(ordinal as usize) {
                        let _ = loader.complete(job_id, JobOutcome::Failed { rejected: true });
                    } else {
                        loader.mark_failed(req, true);
                    }
                    Err((req, format!("shard {ordinal}: {err}")))
                }
            }
        };
        let at = self.clock.now().map_err(|e| format!("clock: {e:?}"))?;
        match decoded {
            Ok(completion) => {
                self.presenter
                    .on_pack_ready(at, completion)
                    .map_err(|e| format!("publish shard {ordinal}: {e}"))?;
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

    pub fn pack_shard_failed(&mut self, ordinal: u32, rejected: bool) -> Result<(), String> {
        let terminal_req = {
            let Some(PackStage::Mounted {
                requests, loader, ..
            }) = &mut self.pack
            else {
                return Err("pack index not mounted".into());
            };
            let req = *requests
                .get(ordinal as usize)
                .ok_or_else(|| format!("shard ordinal {ordinal} out of range"))?;
            if let Some(job_id) = loader.job_for_ordinal(ordinal as usize) {
                match loader.complete(job_id, JobOutcome::Failed { rejected }) {
                    Some(CompleteOutcome::Retrying { .. }) => None,
                    _ => Some((req, rejected)),
                }
            } else {
                loader.mark_failed(req, rejected);
                Some((req, rejected))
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
