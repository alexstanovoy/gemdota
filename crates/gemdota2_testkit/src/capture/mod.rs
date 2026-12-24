//! Reusable deterministic frame-capture, structural inspection, repeat-determinism,
//! and Native-vs-Web parity testing library (strictly behind `feature = "capture"`).
//!
//! No rendered image or hash is ever treated as a blessed golden baseline; captures
//! verify structural invariants, bitwise same-backend repeat determinism, and
//! Native-vs-Web parity while exporting inspectable PNG/JSON artifacts for review.
pub mod attacks;
pub mod buildings;
pub mod cases;
mod cdp;
mod chromium;
pub mod combat;
pub mod compare;
pub mod hud_demo;
pub mod hud_match;
pub mod lights;
pub mod looks;
pub mod menus;
pub mod native;
mod page;
pub mod pips;
mod process_group;
pub mod spells;
pub mod transitions;
pub mod web;
pub mod world_actors;

/// A page or process that has not done the next thing for this long hangs.
const HANG_GUARD: Duration = gemdota2_scratch::hang_guard();

/// Look again and again until there is something, or nothing for as long as [`HANG_GUARD`].
fn wait_until<T>(
    mut look: impl FnMut() -> Result<Option<T>, CaptureError>,
) -> Result<Option<T>, CaptureError> {
    const PAUSE: Duration = Duration::from_millis(25);
    for _ in 0..HANG_GUARD.as_millis() / PAUSE.as_millis() {
        if let Some(found) = look()? {
            return Ok(Some(found));
        }
        thread::sleep(PAUSE);
    }
    Ok(None)
}

pub use compare::{
    CaptureComparison, ParityPolicy, PixelMetrics, StructuralMismatch, compare_captures,
    write_diff_png,
};
pub use gemdota2_present::capture::{
    AbilitySnapshot, BuffSnapshot, CameraSnapshot, CameraTarget, CaptureBatching, CaptureMeta,
    CapturePerspective, CaptureScene, CaptureSpec, EffectDraw, EffectPrimitive, EffectSnapshot,
    EnvironmentSnapshot, FrameCapture, FrameStatsSnapshot, GpuSnapshot, ImageMeta, ItemSnapshot,
    KeyStep, PanelSnapshot, PointerGesture, PointerStep, TooltipSnapshot, UiSnapshot, UnitSnapshot,
    ViewSnapshot, WorldPlateSnapshot, WorldSnapshot,
};
pub use native::NativeHarness;
pub use page::PlayedPage;
pub use web::{
    EndUserWebAudioReport, EndUserWebBootReport, EndUserWebEdgePanReport,
    EndUserWebLateSpawnReport, EndUserWebLifecycleReport, WebAudioPathReport, WebAudioStretch,
    WebHarness, WebNewDeviceReport, run_end_user_web_audio_check, run_end_user_web_boot_checks,
    run_end_user_web_edge_pan_check, run_end_user_web_late_spawn_check,
    run_end_user_web_lifecycle_check, run_web_audio_path_check, run_web_new_device_check,
};

use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_sibling(path: &Path) -> PathBuf {
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("capture");
    path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()))
}

struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn defuse(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active
            && let Err(err) = fs::remove_file(&self.path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("cleanup temp file {}: {err}", self.path.display());
        }
    }
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), CaptureError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_sibling(path);
    let mut guard = TempFileGuard::new(tmp.clone());
    {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_data()?;
    }
    fs::rename(&tmp, path)?;
    guard.defuse();
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("PNG encode error: {0}")]
    Png(#[from] png::EncodingError),
    #[error("PNG decode error: {0}")]
    Picture(#[from] png::DecodingError),
    #[error("GPU adapter or device unavailable: {0}")]
    Gpu(String),
    #[error("asset pack error: {0}")]
    Pack(String),
    #[error("replay error: {0}")]
    Replay(String),
    #[error("presentation error: {0}")]
    Present(String),
    #[error("browser WebGPU harness error: {0}")]
    Web(String),
    #[error("repeat determinism failed on {backend} for {id}: {detail}")]
    NonDeterministic {
        backend: String,
        id: String,
        detail: String,
    },
    #[error("invalid capture spec: {0}")]
    InvalidSpec(String),
}

/// Complete serializable specification for one deterministic frame capture.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameSpec {
    pub id: String,
    #[serde(default)]
    pub scene: CaptureScene,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_path: Option<PathBuf>,
    #[serde(skip)]
    pub replay_bytes: Option<Vec<u8>>,
    pub pack_dir: PathBuf,
    pub tick: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_from_tick: Option<u32>,
    #[serde(default)]
    pub fraction_q16: u16,
    pub perspective: CapturePerspective,
    pub viewport: [u32; 2],
    pub camera: CameraTarget,
    #[serde(default)]
    pub zoom_steps: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_steps: Vec<KeyStep>,
    #[serde(default)]
    pub pointer_steps: Vec<PointerStep>,
    #[serde(default)]
    pub batching: CaptureBatching,
}

impl FrameSpec {
    pub fn load_replay_bytes(&self) -> Result<Vec<u8>, CaptureError> {
        if let Some(bytes) = &self.replay_bytes {
            return Ok(bytes.clone());
        }
        let path = self.replay_path.as_ref().ok_or_else(|| {
            CaptureError::InvalidSpec(format!(
                "spec {:?} needs replay_path or replay_bytes",
                self.id
            ))
        })?;
        Ok(fs::read(path)?)
    }

    #[must_use]
    pub fn to_capture_spec(&self) -> CaptureSpec {
        CaptureSpec {
            id: self.id.clone(),
            scene: self.scene.clone(),
            tick: self.tick,
            play_from_tick: self.play_from_tick,
            fraction_q16: self.fraction_q16,
            perspective: self.perspective,
            viewport: self.viewport,
            camera: self.camera,
            zoom_steps: self.zoom_steps,
            key_steps: self.key_steps.clone(),
            pointer_steps: self.pointer_steps.clone(),
            batching: self.batching,
        }
    }
}

/// Common deterministic capture backend interface shared by `NativeHarness` and `WebHarness`.
pub trait CaptureBackend {
    fn name(&self) -> &'static str;

    fn capture(&self, spec: &FrameSpec) -> Result<FrameCapture, CaptureError>;

    fn capture_batch(&self, specs: &[FrameSpec]) -> Result<Vec<FrameCapture>, CaptureError> {
        specs.iter().map(|spec| self.capture(spec)).collect()
    }
}

/// Render `spec` twice on the same backend and verify bitwise RGBA8 + exact JSON identity.
pub fn assert_repeat_deterministic(
    backend: &impl CaptureBackend,
    spec: &FrameSpec,
) -> Result<FrameCapture, CaptureError> {
    let mut pair = backend.capture_batch(&[spec.clone(), spec.clone()])?;
    let second = pair.pop().ok_or_else(|| CaptureError::NonDeterministic {
        backend: backend.name().to_owned(),
        id: spec.id.clone(),
        detail: "missing second capture".into(),
    })?;
    let first = pair.pop().ok_or_else(|| CaptureError::NonDeterministic {
        backend: backend.name().to_owned(),
        id: spec.id.clone(),
        detail: "missing first capture".into(),
    })?;
    let cmp = compare_captures(&first, &second, &ParityPolicy::bitwise_identical());
    if !cmp.passed || first.rgba8 != second.rgba8 || first != second {
        let detail = format!(
            "differing={:?} structural_mismatches={} equal_pixels={}/{} max_channel_diff={} \
             rgba_blake3=({} vs {})",
            differing(&first, &second),
            cmp.structural_mismatches.len(),
            cmp.pixels.equal_pixels,
            cmp.pixels.total_pixels,
            cmp.pixels.max_channel_diff,
            first.image.rgba_blake3,
            second.image.rgba_blake3,
        );
        return Err(CaptureError::NonDeterministic {
            backend: backend.name().to_owned(),
            id: spec.id.clone(),
            detail,
        });
    }
    Ok(first)
}

/// The parts in which two frames are not the same.
fn differing(a: &FrameCapture, b: &FrameCapture) -> Vec<&'static str> {
    let parts = [
        ("digest", a.frame_digest_blake3 == b.frame_digest_blake3),
        ("meta", a.meta == b.meta),
        ("camera", a.camera == b.camera),
        ("view", a.view == b.view),
        ("world", a.world == b.world),
        ("ui", a.ui == b.ui),
        ("gpu", a.gpu == b.gpu),
        ("effects", a.effects == b.effects),
        ("sound", a.sound == b.sound),
        ("image", a.image == b.image),
    ];
    let differing = parts.into_iter().filter(|(_, is_same)| !is_same);
    differing.map(|(part, _)| part).collect()
}

/// Render one frame via `presenter` onto an offscreen texture and read back tight row-major RGBA8 pixels.
pub fn render_and_readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    presenter: &mut gemdota2_present::Presenter,
    at: gemdota2_engine::api::Instant,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> Result<Vec<u8>, CaptureError> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gemdota2-testkit-offscreen"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let stats = presenter
        .present(at, &view)
        .map_err(|e| CaptureError::Present(e.to_string()))?;
    if stats.is_none() {
        return Err(CaptureError::Present(
            "presenter did not emit a rendered frame".into(),
        ));
    }

    let bytes_per_row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gemdota2-testkit-readback"),
        size: u64::from(bytes_per_row) * u64::from(size[1]),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(size[1]),
            },
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        tx.send(res).expect("map_async receiver live");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| CaptureError::Gpu(format!("device poll: {e:?}")))?;
    rx.recv()
        .map_err(|e| CaptureError::Gpu(format!("map channel: {e}")))?
        .map_err(|e| CaptureError::Gpu(format!("map buffer: {e}")))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|e| CaptureError::Gpu(format!("mapped range: {e}")))?;
    let mut pixels = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    for row in 0..size[1] as usize {
        let start = row * bytes_per_row as usize;
        pixels.extend_from_slice(&mapped[start..start + (size[0] * 4) as usize]);
    }
    drop(mapped);
    staging.unmap();
    Ok(pixels)
}

/// The pixels of a PNG file, four bytes each, row by row.
pub fn decode_png(file: &[u8]) -> Result<Vec<u8>, CaptureError> {
    let broken = |error: png::DecodingError| CaptureError::Web(format!("not a picture: {error}"));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(broken)?;
    let size = reader.output_buffer_size();
    let size = size.ok_or_else(|| CaptureError::Web("a picture without a size".into()))?;
    let mut pixels = vec![0; size];
    let read = reader.next_frame(&mut pixels).map_err(broken)?;
    pixels.truncate(read.buffer_size());
    Ok(pixels)
}

/// Write tight row-major RGBA8 pixels as a compressed PNG file atomically.
pub fn save_png(path: &Path, width: u32, height: u32, rgba8: &[u8]) -> Result<(), CaptureError> {
    let expected = (width as usize) * (height as usize) * 4;
    if rgba8.len() != expected {
        return Err(CaptureError::InvalidSpec(format!(
            "RGBA8 byte length {} != {} ({width}x{height}x4)",
            rgba8.len(),
            expected
        )));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = temp_sibling(path);
    let mut guard = TempFileGuard::new(tmp.clone());
    {
        let file = File::create(&tmp)?;
        let mut buf_writer = BufWriter::new(file);
        {
            let mut encoder = png::Encoder::new(&mut buf_writer, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut png_writer = encoder.write_header()?;
            png_writer.write_image_data(rgba8)?;
            png_writer.finish()?;
        }
        buf_writer.flush()?;
        let file = buf_writer
            .into_inner()
            .map_err(|e| CaptureError::Io(e.into_error()))?;
        file.sync_data()?;
    }
    fs::rename(&tmp, path)?;
    guard.defuse();
    Ok(())
}

/// Write a `FrameCapture`'s structured JSON metadata (excluding raw pixel bytes) atomically.
pub fn save_json(path: &Path, capture: &FrameCapture) -> Result<(), CaptureError> {
    let json = serde_json::to_string_pretty(capture)?;
    write_bytes_atomic(path, json.as_bytes())
}

/// Save `<dir>/<prefix>.png` and `<dir>/<prefix>.json` together.
pub fn save_capture_pair(
    dir: &Path,
    prefix: &str,
    capture: &FrameCapture,
) -> Result<(PathBuf, PathBuf), CaptureError> {
    fs::create_dir_all(dir)?;
    let png_path = dir.join(format!("{prefix}.png"));
    let json_path = dir.join(format!("{prefix}.json"));
    save_png(
        &png_path,
        capture.image.width,
        capture.image.height,
        &capture.rgba8,
    )?;
    save_json(&json_path, capture)?;
    Ok((png_path, json_path))
}

/// Save complete Native-vs-Web review artifacts into `<dir>/<case_id>/`:
/// `native.png`, `native.json`, `web.png`, `web.json`, `diff.png`, and `compare.json`.
pub fn save_comparison_artifacts(
    dir: &Path,
    case_id: &str,
    native: &FrameCapture,
    web: &FrameCapture,
    comparison: &CaptureComparison,
) -> Result<PathBuf, CaptureError> {
    let case_dir = dir.join(case_id);
    fs::create_dir_all(&case_dir)?;
    save_capture_pair(&case_dir, "native", native)?;
    save_capture_pair(&case_dir, "web", web)?;
    write_diff_png(native, web, &case_dir.join("diff.png"))?;
    let cmp_json = serde_json::to_string_pretty(comparison)?;
    write_bytes_atomic(&case_dir.join("compare.json"), cmp_json.as_bytes())?;
    Ok(case_dir)
}

/// Mean RGB (`[0..255]`) across the central 50% of a captured RGBA8 frame.
#[must_use]
pub fn mean_rgb_center(capture: &FrameCapture) -> [f64; 3] {
    let w = capture.image.width as usize;
    let h = capture.image.height as usize;
    let x0 = w / 4;
    let x1 = (w * 3) / 4;
    let y0 = h / 4;
    let y1 = (h * 3) / 4;
    let mut sum = [0.0_f64; 3];
    let mut count = 0_u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let off = (y * w + x) * 4;
            sum[0] += f64::from(capture.rgba8[off]);
            sum[1] += f64::from(capture.rgba8[off + 1]);
            sum[2] += f64::from(capture.rgba8[off + 2]);
            count += 1;
        }
    }
    let denom = count.max(1) as f64;
    [sum[0] / denom, sum[1] / denom, sum[2] / denom]
}

/// Rec.709 relative luminance (`[0..255]`) of an sRGB triple.
#[must_use]
pub fn luma_rgb(rgb: [f64; 3]) -> f64 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// A PNG file as its size and tight row-major RGB8 pixels. What it lets through is left out.
pub fn load_png(path: &Path) -> Result<([u32; 2], Vec<[u8; 3]>), CaptureError> {
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let channels = match reader.output_color_type().0 {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        other => {
            let told = format!("{} is {other:?} and not in colour", path.display());
            return Err(CaptureError::InvalidSpec(told));
        }
    };
    let bytes = reader.output_buffer_size().filter(|bytes| *bytes < 1 << 28);
    let bytes = bytes.ok_or_else(|| CaptureError::InvalidSpec("a picture too large".into()))?;
    let mut pixels = vec![0; bytes];
    let frame = reader.next_frame(&mut pixels)?;
    let pixels = pixels[..frame.buffer_size()].chunks_exact(channels);
    let colors = pixels.map(|pixel| [pixel[0], pixel[1], pixel[2]]);
    Ok(([frame.width, frame.height], colors.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_scratch::Scratch;

    #[test]
    fn atomic_writers_create_valid_png_and_clean_temp_files_on_error() {
        let dir = Scratch::new("atomic_writers");

        let png_path = dir.join("ok.png");
        save_png(&png_path, 2, 2, &[255u8; 16]).expect("save valid 2x2 png");
        let decoded = load_png(&png_path).expect("decode saved png");
        assert_eq!(decoded, ([2, 2], vec![[255; 3]; 4]));

        // Force rename failure by targeting an existing directory path; temp sibling must be cleaned up.
        let blocking_dir = dir.join("blocked");
        fs::create_dir_all(&blocking_dir).expect("create blocking dir");
        assert!(save_png(&blocking_dir, 2, 2, &[0u8; 16]).is_err());
        assert!(write_bytes_atomic(&blocking_dir, b"{}").is_err());

        let leftover_temps: Vec<_> = fs::read_dir(dir.path())
            .expect("read temp dir")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_temps.is_empty(),
            "temp files leaked on error: {leftover_temps:?}"
        );
    }
}
