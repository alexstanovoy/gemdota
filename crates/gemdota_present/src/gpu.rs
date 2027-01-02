//! Single portable WebGPU adapter, device, and surface bootstrap shared by
//! native, browser, deterministic capture, and headless tests.
use gemdota_assets::Tier as AssetTier;
use gemdota_render::Tier;
use std::fmt;

/// Portable WebGPU limits contract shared across native, web, and capture.
#[must_use]
pub fn limits() -> wgpu::Limits {
    wgpu::Limits::default()
}

/// Convert a renderer compression tier to the matching pack asset tier.
#[must_use]
pub const fn asset_tier(tier: Tier) -> AssetTier {
    match tier {
        Tier::Bc => AssetTier::Bc,
        Tier::Astc => AssetTier::Astc,
        Tier::Etc2 => AssetTier::Etc2,
    }
}

#[derive(Debug)]
pub enum GpuError {
    Adapter(String),
    Device(String),
    Surface(String),
    Compression(gemdota_render::Error),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Adapter(err) => write!(f, "GPU adapter: {err}"),
            Self::Device(err) => write!(f, "GPU device: {err}"),
            Self::Surface(err) => write!(f, "GPU surface: {err}"),
            Self::Compression(err) => write!(f, "GPU texture compression tier: {err}"),
        }
    }
}

impl std::error::Error for GpuError {}

/// Initialized WebGPU adapter, device, queue, and selected compression tier.
pub struct GpuContext {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
    pub tier: Option<Tier>,
}

async fn request_adapter_inner(
    instance: &wgpu::Instance,
    compatible_surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, GpuError> {
    let attempts = if cfg!(target_arch = "wasm32") { 6 } else { 1 };
    let mut last_err = String::new();
    for _ in 0..attempts {
        match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface,
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
        {
            Ok(adapter) => return Ok(adapter),
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(GpuError::Adapter(last_err))
}

async fn open_device(
    adapter: wgpu::Adapter,
    label: Option<&str>,
    required_limits: wgpu::Limits,
    memory_hints: wgpu::MemoryHints,
    require_compression: bool,
) -> Result<GpuContext, GpuError> {
    let info = adapter.get_info();
    let tier = match Tier::choose(adapter.features()) {
        Ok(tier) => Some(tier),
        Err(err) if require_compression => return Err(GpuError::Compression(err)),
        Err(_) => None,
    };
    let required_features = tier.map_or(wgpu::Features::empty(), Tier::feature);
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label,
            required_features,
            required_limits,
            memory_hints,
            ..Default::default()
        })
        .await
        .map_err(|err| GpuError::Device(err.to_string()))?;
    Ok(GpuContext {
        adapter,
        device,
        queue,
        info,
        tier,
    })
}

/// The adapter of every headless device of the process. A driver fills tables of the process while
/// adapters are looked for, and two threads that do so at once crash in it.
#[cfg(not(target_arch = "wasm32"))]
pub fn headless_adapter() -> Result<wgpu::Adapter, GpuError> {
    static FOUND: std::sync::OnceLock<Result<wgpu::Adapter, String>> = std::sync::OnceLock::new();
    let found = FOUND.get_or_init(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        pollster::block_on(request_adapter_inner(&instance, None)).map_err(|err| err.to_string())
    });
    found.clone().map_err(GpuError::Adapter)
}

/// Request a headless WebGPU device using the shared portable limits contract.
pub async fn request_headless(
    label: Option<&str>,
    require_compression: bool,
) -> Result<GpuContext, GpuError> {
    request_headless_with_limits(label, limits(), require_compression).await
}

/// Request a headless WebGPU device with explicit custom limits (e.g. floor tests).
pub async fn request_headless_with_limits(
    label: Option<&str>,
    required_limits: wgpu::Limits,
    require_compression: bool,
) -> Result<GpuContext, GpuError> {
    #[cfg(not(target_arch = "wasm32"))]
    let adapter = headless_adapter()?;
    #[cfg(target_arch = "wasm32")]
    let adapter = {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        request_adapter_inner(&instance, None).await?
    };
    // Many of them stand side by side in a test process, most of them small.
    let hints = wgpu::MemoryHints::MemoryUsage;
    open_device(adapter, label, required_limits, hints, require_compression).await
}

/// Request a WebGPU adapter and device compatible with `surface`.
pub async fn request_for_surface(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
    label: Option<&str>,
) -> Result<GpuContext, GpuError> {
    let adapter = request_adapter_inner(instance, Some(surface)).await?;
    let hints = wgpu::MemoryHints::default();
    open_device(adapter, label, limits(), hints, false).await
}

/// Configured swapchain surface owned by native or web hosts, with validated
/// resize and VSync (`PresentMode`) configuration.
pub struct SurfaceState<'window> {
    surface: wgpu::Surface<'window>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    format: wgpu::TextureFormat,
    supported_present_modes: Vec<wgpu::PresentMode>,
}

/// Pick the first supported 8-bit swapchain format (preferring sRGB directly, then
/// linear 8-bit paired with an sRGB view format).
/// Returns `(surface_config_format, render_view_format)`.
#[must_use]
pub fn select_surface_format(
    formats: &[wgpu::TextureFormat],
) -> Option<(wgpu::TextureFormat, wgpu::TextureFormat)> {
    let is_8bit_srgb = |f: wgpu::TextureFormat| {
        matches!(
            f,
            wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
        ) && gemdota_render::from_wgpu_format(f).is_ok()
    };
    if let Some(&fmt) = formats.iter().find(|&&f| is_8bit_srgb(f)) {
        return Some((fmt, fmt));
    }
    let is_8bit_unorm = |f: wgpu::TextureFormat| {
        matches!(
            f,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
        ) && gemdota_render::from_wgpu_format(f.add_srgb_suffix()).is_ok()
    };
    formats
        .iter()
        .find(|&&f| is_8bit_unorm(f))
        .map(|&fmt| (fmt, fmt.add_srgb_suffix()))
}

impl<'window> SurfaceState<'window> {
    /// Configure `surface` from a compatible `GpuContext` and initial physical size.
    pub fn new(
        surface: wgpu::Surface<'window>,
        ctx: GpuContext,
        size: [u32; 2],
    ) -> Result<Self, GpuError> {
        let dims = [size[0].max(1), size[1].max(1)];
        let caps = surface.get_capabilities(&ctx.adapter);
        let (surface_format, format) = select_surface_format(&caps.formats).ok_or_else(|| {
            GpuError::Surface("no supported 8-bit swapchain surface format".into())
        })?;
        let mut config = surface
            .get_default_config(&ctx.adapter, dims[0], dims[1])
            .ok_or_else(|| GpuError::Surface("unsupported swapchain surface".into()))?;
        config.format = surface_format;
        config.view_formats.clear();
        if config.format != format {
            config.view_formats.push(format);
        }
        surface.configure(&ctx.device, &config);
        Ok(Self {
            surface,
            device: ctx.device,
            queue: ctx.queue,
            config,
            format,
            supported_present_modes: caps.present_modes,
        })
    }

    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    #[must_use]
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    #[must_use]
    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    #[must_use]
    pub fn present_mode(&self) -> wgpu::PresentMode {
        self.config.present_mode
    }

    #[must_use]
    pub fn supported_present_modes(&self) -> &[wgpu::PresentMode] {
        &self.supported_present_modes
    }

    /// Update the surface's VSync / present mode if supported by the adapter.
    /// Returns `true` if the mode is supported and applied, `false` otherwise.
    pub fn set_present_mode(&mut self, mode: wgpu::PresentMode) -> bool {
        if !self.supported_present_modes.contains(&mode) {
            return false;
        }
        if self.config.present_mode != mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.device, &self.config);
        }
        true
    }

    pub fn resize(&mut self, size: [u32; 2]) {
        let dims = [size[0].max(1), size[1].max(1)];
        if self.config.width != dims[0] || self.config.height != dims[1] {
            self.config.width = dims[0];
            self.config.height = dims[1];
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn reconfigure(&self) {
        self.surface.configure(&self.device, &self.config);
    }

    /// Acquire the next swapchain texture, render into it via `draw`, and present ONLY
    /// when `draw` returns `Ok(true)`. Drops unrendered/errored frames unpresented to prevent
    /// swapchain flicker. Reconfigures automatically on `Outdated` / `Lost` without failing.
    pub fn present_with<E>(
        &self,
        draw: impl FnOnce(&wgpu::TextureView) -> Result<bool, E>,
    ) -> Result<bool, E> {
        use wgpu::CurrentSurfaceTexture as Status;
        let frame = match self.surface.get_current_texture() {
            Status::Success(frame) | Status::Suboptimal(frame) => frame,
            Status::Lost | Status::Outdated => {
                self.reconfigure();
                return Ok(false);
            }
            _ => return Ok(false),
        };
        present_acquired_frame(
            frame,
            |frame| {
                let target = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.format),
                    ..Default::default()
                });
                draw(&target)
            },
            |frame| self.queue.present(frame),
        )
    }

    /// Present a single solid black loading frame while cold-boot shards finish streaming so
    /// native windows display a clean initialized surface instead of uninitialized memory.
    pub fn present_clear(&self) -> bool {
        self.present_clear_color(wgpu::Color::BLACK)
    }

    /// Present a distinct dark-red error clear frame when cold-boot UI assets failed terminally
    /// and no Dashboard UI could be mounted.
    pub fn present_error_clear(&self) -> bool {
        self.present_clear_color(wgpu::Color {
            r: 0.18,
            g: 0.03,
            b: 0.03,
            a: 1.0,
        })
    }

    fn present_clear_color(&self, color: wgpu::Color) -> bool {
        self.present_with::<std::convert::Infallible>(|target| {
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("boot-clear"),
                });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("boot-clear-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(color),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
            }
            self.queue.submit([encoder.finish()]);
            Ok(true)
        })
        .unwrap_or(false)
    }
}

fn present_acquired_frame<F, E>(
    frame: F,
    draw: impl FnOnce(&F) -> Result<bool, E>,
    present: impl FnOnce(F),
) -> Result<bool, E> {
    let result = draw(&frame);
    if matches!(result, Ok(true)) {
        present(frame);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{present_acquired_frame, select_surface_format};
    use wgpu::TextureFormat;

    #[test]
    fn surface_format_selection_skips_10bit_hdr_and_prefers_8bit_srgb() {
        assert_eq!(
            select_surface_format(&[
                TextureFormat::Rgb10a2Unorm,
                TextureFormat::Bgra8Unorm,
                TextureFormat::Bgra8UnormSrgb,
            ]),
            Some((TextureFormat::Bgra8UnormSrgb, TextureFormat::Bgra8UnormSrgb))
        );
        assert_eq!(
            select_surface_format(&[TextureFormat::Rgb10a2Unorm, TextureFormat::Bgra8Unorm]),
            Some((TextureFormat::Bgra8Unorm, TextureFormat::Bgra8UnormSrgb))
        );
        assert_eq!(
            select_surface_format(&[TextureFormat::Rgb10a2Unorm, TextureFormat::Rgba16Float]),
            None
        );
    }

    #[test]
    fn present_with_presents_only_rendered_frames() {
        let mut presented = false;
        let ok_true: Result<bool, &str> = present_acquired_frame(
            42u32,
            |_| Ok(true),
            |frame| {
                assert_eq!(frame, 42);
                presented = true;
            },
        );
        assert_eq!(ok_true, Ok(true));
        assert!(presented);

        let mut presented = false;
        let ok_false: Result<bool, &str> =
            present_acquired_frame(7u32, |_| Ok(false), |_| presented = true);
        assert_eq!(ok_false, Ok(false));
        assert!(!presented);

        let mut presented = false;
        let err: Result<bool, &str> =
            present_acquired_frame(9u32, |_| Err("late"), |_| presented = true);
        assert_eq!(err, Err("late"));
        assert!(!presented);
    }
}
