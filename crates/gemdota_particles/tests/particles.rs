mod support;

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[path = "support/device.rs"]
mod device;

/// The only adapter of the process.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
fn adapter() -> wgpu::Adapter {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let options = wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    };
    pollster::block_on(instance.request_adapter(&options)).expect("headless adapter")
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
pub(crate) struct GpuPermit {
    state: &'static (std::sync::Mutex<usize>, std::sync::Condvar),
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
impl Drop for GpuPermit {
    fn drop(&mut self) {
        let mut avail = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *avail += 1;
        self.state.1.notify_one();
    }
}

/// Cap concurrent Vulkan particle compute tests to 2 inside the `particles` harness.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
pub(crate) fn gpu_permit() -> GpuPermit {
    static GPU_SEM: std::sync::OnceLock<(std::sync::Mutex<usize>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    let sem = GPU_SEM.get_or_init(|| (std::sync::Mutex::new(2), std::sync::Condvar::new()));
    let mut avail = sem.0.lock().unwrap_or_else(|e| e.into_inner());
    while *avail == 0 {
        avail = sem.1.wait(avail).unwrap_or_else(|e| e.into_inner());
    }
    *avail -= 1;
    GpuPermit { state: sem }
}

#[path = "particles/analytic.rs"]
mod analytic;
#[path = "particles/authored.rs"]
mod authored;
#[path = "particles/events.rs"]
mod events;
#[path = "particles/install.rs"]
mod install;
#[path = "particles/moments.rs"]
mod moments;
#[path = "particles/neighbors.rs"]
mod neighbors;
#[path = "particles/placement.rs"]
mod placement;
#[path = "particles/pushes.rs"]
mod pushes;
#[path = "particles/written.rs"]
mod written;
