//! Headless Native Vulkan frame times of one player's view of a `.drp` recording.
//!
//! Seeks to `--start-sec`, follows the hero of `--follow-slot` and draws `--duration-sec` of the
//! match at a fixed simulated cadence. Frames go to an offscreen texture back to back, each one
//! waiting for the GPU, so no display and no vsync limits them. Prints one line of JSON.
//!
//! `tools/bench_replay.py` builds and runs this, and runs the same window in Chromium.

mod common;

use common::{FORMAT, SimClock, compression, gpu_wait, offscreen_target, pump_one};
use gemdota2_native::loader::{NativePackLoader, read_recording_sync};
use gemdota2_present::api::{
    Batching, Perspective, Phase, Presenter, SlotId,
    gpu::{self, GpuContext},
};
use std::{
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tracing::span;

/// Frames that may pass before the match is on screen with everything it needs.
const MAX_LOADING_FRAMES: usize = 20_000;

/// Start value of the running FNV-1a hash over the digests of all frames.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

struct Options {
    recording: String,
    pack_dir: PathBuf,
    seat: SlotId,
    perspective: Perspective,
    start_sec: u32,
    warmup_sec: u32,
    duration_sec: u32,
    fps: u64,
    size: [u32; 2],
    frames_dir: Option<PathBuf>,
    /// Which frames of the window to save.
    keyframes: Vec<u64>,
}

fn parse<T: FromStr>(name: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("bad value for {name}: {value}"))
}

impl Options {
    fn from_args(args: &[String]) -> Result<Self, String> {
        let find = |name: &str| {
            let mut pairs = args.as_chunks::<2>().0.iter();
            pairs.find_map(|[key, value]| (key == name).then_some(value.as_str()))
        };
        let need = |name: &str| find(name).ok_or_else(|| format!("{name} is required"));
        let (width, height) = need("--resolution")?
            .split_once('x')
            .ok_or("--resolution takes WIDTHxHEIGHT")?;
        Ok(Self {
            recording: need("--replay")?.to_owned(),
            pack_dir: PathBuf::from(need("--pack")?),
            seat: SlotId::new(parse("--follow-slot", need("--follow-slot")?)?)
                .ok_or("--follow-slot out of range")?,
            perspective: need("--perspective")?.parse()?,
            start_sec: parse("--start-sec", need("--start-sec")?)?,
            warmup_sec: parse("--warmup-sec", need("--warmup-sec")?)?,
            duration_sec: parse("--duration-sec", need("--duration-sec")?)?,
            fps: parse::<u64>("--fps", need("--fps")?)?.max(1),
            size: [
                parse("--resolution", width)?,
                parse("--resolution", height)?,
            ],
            frames_dir: find("--save-frames").map(PathBuf::from),
            keyframes: find("--keyframes")
                .unwrap_or_default()
                .split(',')
                .filter(|index| !index.is_empty())
                .map(|index| parse("--keyframes", index))
                .collect::<Result<_, _>>()?,
        })
    }
}

struct PhaseTime {
    name: &'static str,
    entered: Option<Instant>,
    /// In the present frame.
    spent: Duration,
    /// In every frame of the window so far.
    frames: Vec<Duration>,
}

/// Adds up how long each `trace_span!` of the frame path is open.
#[derive(Clone, Default)]
struct PhaseTimes(Arc<Mutex<Vec<PhaseTime>>>);

impl PhaseTimes {
    fn with<T>(&self, change: impl FnOnce(&mut Vec<PhaseTime>) -> T) -> T {
        change(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Close a frame, and note it when it belongs to the window.
    fn end_frame(&self, measured: bool) {
        self.with(|phases| {
            for phase in phases {
                let spent = std::mem::take(&mut phase.spent);
                if measured {
                    phase.frames.push(spent);
                }
            }
        });
    }
}

impl tracing::Subscriber for PhaseTimes {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_span() && metadata.target().starts_with("gemdota2_")
    }

    fn new_span(&self, attributes: &span::Attributes<'_>) -> span::Id {
        let name = attributes.metadata().name();
        let index = self.with(|phases| {
            phases
                .iter()
                .position(|phase| phase.name == name)
                .unwrap_or_else(|| {
                    phases.push(PhaseTime {
                        name,
                        entered: None,
                        spent: Duration::ZERO,
                        frames: Vec::new(),
                    });
                    phases.len() - 1
                })
        });
        span::Id::from_u64(index as u64 + 1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, _: &tracing::Event<'_>) {}

    #[expect(clippy::disallowed_methods, reason = "headless replay phase timing")]
    fn enter(&self, id: &span::Id) {
        let now = Instant::now();
        self.with(|phases| phases[id.into_u64() as usize - 1].entered = Some(now));
    }

    #[expect(clippy::disallowed_methods, reason = "headless replay phase timing")]
    fn exit(&self, id: &span::Id) {
        let now = Instant::now();
        self.with(|phases| {
            let phase = &mut phases[id.into_u64() as usize - 1];
            if let Some(entered) = phase.entered.take() {
                phase.spent += now.duration_since(entered);
            }
        });
    }
}

struct Watch {
    presenter: Presenter,
    loader: NativePackLoader,
    sim: SimClock,
}

impl Watch {
    fn open(options: &Options, ctx: &GpuContext) -> Result<Self, String> {
        let mut sim = SimClock::new(Duration::ZERO);
        let session = read_recording_sync(&options.recording, sim.next(), options.perspective)
            .map_err(|e| format!("open {}: {e}", options.recording))?;
        let mut presenter = Presenter::new(session, sim.next(), options.size);
        let (mut loader, pack) =
            NativePackLoader::open_for_compression(&options.pack_dir, compression(&ctx.device))
                .map_err(|e| format!("open pack: {e}"))?;
        presenter
            .attach_gpu(
                ctx.device.clone(),
                ctx.queue.clone(),
                FORMAT,
                options.size,
                Batching::Indirect,
            )
            .map_err(|e| format!("attach GPU: {e}"))?;
        presenter.precompile_all_shaders();
        let epoch = presenter
            .mount_pack(sim.next(), pack)
            .map_err(|e| format!("mount pack: {e}"))?;
        loader.rebind_epoch(epoch);
        Ok(Self {
            presenter,
            loader,
            sim,
        })
    }

    /// Draw the present moment of the match until nothing it needs is still to load.
    fn settle(&mut self, view: &wgpu::TextureView) -> Result<(), String> {
        for _ in 0..MAX_LOADING_FRAMES {
            self.draw(Duration::ZERO, view)?;
            let (blocking, prefetch) = self.presenter.desired_shard_requests_prioritized();
            if self.presenter.is_screen_ready()
                && self.presenter.phase() == Phase::Playing
                && blocking.is_empty()
                && prefetch.is_empty()
            {
                return Ok(());
            }
            self.loader.wait_timeout(Duration::from_millis(2));
        }
        Err("the match never finished loading".to_owned())
    }

    /// Returns how many files arrived for this frame, and what it drew.
    fn draw(
        &mut self,
        step: Duration,
        view: &wgpu::TextureView,
    ) -> Result<(usize, u32, u64), String> {
        self.sim.step = step;
        let at = self.sim.next();
        self.sim.step = Duration::ZERO;
        let span = tracing::trace_span!(target: "gemdota2_native", "files").entered();
        let arrived = pump_one(&mut self.presenter, &mut self.loader, &mut self.sim);
        drop(span);
        let stats = self
            .presenter
            .present(at, view)
            .map_err(|e| format!("present: {e}"))?;
        Ok(stats.map_or((arrived, 0, 0), |s| (arrived, s.draws, s.uploaded_bytes)))
    }
}

fn save_frame(ctx: &GpuContext, target: &wgpu::Texture, path: &Path) -> Result<(), String> {
    let row = (target.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("keyframe"),
        size: u64::from(row) * u64::from(target.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = ctx.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        target.size(),
    );
    ctx.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    gpu_wait(&ctx.device);
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|e| format!("read keyframe: {e}"))?;
    let pixels: Vec<u8> = mapped
        .chunks_exact(row as usize)
        .flat_map(|line| &line[..target.width() as usize * 4])
        .copied()
        .collect();
    std::fs::write(path, pixels).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Whole microseconds, as a JSON array.
fn micros(samples: &[Duration]) -> String {
    let list: Vec<_> = samples.iter().map(|s| s.as_micros().to_string()).collect();
    format!("[{}]", list.join(","))
}

#[expect(clippy::disallowed_methods, reason = "headless replay timing harness")]
fn run(options: &Options) -> Result<String, String> {
    let phases = PhaseTimes::default();
    tracing::subscriber::set_global_default(phases.clone())
        .map_err(|e| format!("phase timer: {e}"))?;
    let ctx = pollster::block_on(gpu::request_headless(Some("gemdota2-replay-bench"), false))
        .map_err(|e| e.to_string())?;
    let target = offscreen_target(&ctx.device, options.size);
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut watch = Watch::open(options, &ctx)?;
    watch.settle(&view)?;
    let opening = options
        .start_sec
        .checked_sub(options.warmup_sec)
        .ok_or("the warmup begins before the match")?;
    let at = watch.sim.next();
    watch
        .presenter
        .watch_player(at, options.seat, opening)
        .map_err(|e| format!("follow slot {}: {e}", options.seat.index()))?;
    watch.settle(&view)?;

    let warmup = u64::from(options.warmup_sec) * options.fps;
    let frames = u64::from(options.duration_sec) * options.fps;
    let stamp = |frame: u64| Duration::from_micros(frame * 1_000_000 / options.fps);
    let (mut cpu, mut whole) = (Vec::new(), Vec::new());
    let (mut draws, mut uploaded, mut arrived, mut pop_in) = (0_u64, 0_u64, 0_usize, 0_u32);
    let mut digests = FNV_OFFSET;
    for frame in 0..warmup + frames {
        let step = stamp(frame + 1).saturating_sub(stamp(frame));
        let started = Instant::now();
        let drawn = watch.draw(step, &view)?;
        let encoded = started.elapsed();
        gpu_wait(&ctx.device);
        let finished = started.elapsed();
        let index = frame.checked_sub(warmup);
        phases.end_frame(index.is_some());
        let Some(index) = index else {
            continue;
        };
        cpu.push(encoded);
        whole.push(finished);
        arrived += drawn.0;
        draws += u64::from(drawn.1);
        uploaded += drawn.2;
        pop_in += u32::from(!watch.presenter.is_screen_ready());
        digests = fold_digest(digests, &watch.presenter);
        if let (Some(dir), Some(kept)) = (
            &options.frames_dir,
            options.keyframes.iter().position(|&k| k == index),
        ) {
            save_frame(&ctx, &target, &dir.join(format!("{kept}.rgba")))?;
        }
    }
    let per_frame = |total: u64| total as f64 / frames as f64;
    let phase_us = phases.with(|phases| {
        let lists: Vec<_> = phases
            .iter()
            .map(|p| format!("\"{}\":{}", p.name, micros(&p.frames)))
            .collect();
        lists.join(",")
    });
    Ok(format!(
        "{{\"adapter\":{:?},\"frames\":{frames},\"frame_us\":{},\"cpu_us\":{},\"phase_us\":{{{phase_us}}},\
         \"draw_calls\":{:.1},\"uploaded_bytes\":{:.0},\"files_arrived\":{arrived},\"pop_in\":{pop_in},\
         \"residency_failures\":{},\"actor_poses\":{},\"unit_plate_quads\":{},\"world_chunks\":{},\
         \"draw_digest\":\"{digests:016x}\"}}",
        ctx.info.name,
        micros(&whole),
        micros(&cpu),
        per_frame(draws),
        per_frame(uploaded),
        watch.presenter.residency_failures(),
        watch.presenter.actor_pose_count(),
        watch.presenter.world_overlay_quad_count(),
        watch
            .presenter
            .last_world_upload_stats()
            .map_or(0, |s| s.uploaded_chunks + s.instanced_models),
    ))
}

/// Folds what identifies the last frame drawn into `seed` (FNV-1a). Only a build with the
/// `snapshot` feature hashes its frames, to compare them all and not to time them.
#[cfg(feature = "snapshot")]
fn fold_digest(seed: u64, presenter: &Presenter) -> u64 {
    presenter.last_frame_digest().map_or(seed, |digest| {
        digest.as_bytes().iter().fold(seed, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        })
    })
}

#[cfg(not(feature = "snapshot"))]
fn fold_digest(seed: u64, _: &Presenter) -> u64 {
    seed
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    println!("{}", run(&Options::from_args(&args)?)?);
    Ok(())
}
