#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "support/gpu.rs"]
mod gpu;

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
pub(crate) struct GpuPermit {
    state: &'static (std::sync::Mutex<usize>, std::sync::Condvar),
}

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
impl Drop for GpuPermit {
    fn drop(&mut self) {
        let mut avail = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *avail += 1;
        self.state.1.notify_one();
    }
}

/// Cap concurrent Vulkan render tests to 3 so parallel 4K/offscreen tests stay within VRAM limits.
#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
pub(crate) fn shared_device() -> (GpuPermit, wgpu::Device, wgpu::Queue) {
    static GPU_SEM: std::sync::OnceLock<(std::sync::Mutex<usize>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    let sem = GPU_SEM.get_or_init(|| (std::sync::Mutex::new(3), std::sync::Condvar::new()));
    let mut avail = sem.0.lock().unwrap_or_else(|e| e.into_inner());
    while *avail == 0 {
        avail = sem.1.wait(avail).unwrap_or_else(|e| e.into_inner());
    }
    *avail -= 1;
    drop(avail);
    let permit = GpuPermit { state: sem };

    static GPU: std::sync::OnceLock<(wgpu::Device, wgpu::Queue)> = std::sync::OnceLock::new();
    let (device, queue) = GPU
        .get_or_init(|| pollster::block_on(gpu::device()))
        .clone();
    (permit, device, queue)
}

// `support/stock.rs` already owns `pub mod install` when `snapshot` is enabled; re-export it
// instead of declaring a second `#[path = "support/install.rs"]` module (avoids duplicate_mod).
#[cfg(all(not(feature = "snapshot"), not(target_arch = "wasm32")))]
#[path = "support/install.rs"]
pub mod install_support;

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "support/stock.rs"]
pub mod stock_support;

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
pub use stock_support::install as install_support;

#[path = "cases/bracket.rs"]
mod bracket;
#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "cases/face.rs"]
mod face;
#[cfg(not(target_arch = "wasm32"))]
#[path = "cases/install.rs"]
mod install;
#[cfg(all(
    feature = "deterministic-render",
    feature = "snapshot",
    not(target_arch = "wasm32")
))]
#[path = "cases/live_particles.rs"]
mod live_particles;
#[path = "cases/projection.rs"]
mod projection;
#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "cases/render.rs"]
mod render;
#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "cases/sprites.rs"]
mod sprites;
#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "cases/stock.rs"]
mod stock;
