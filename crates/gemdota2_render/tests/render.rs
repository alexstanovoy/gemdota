#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "support/gpu.rs"]
mod gpu;

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
pub(crate) fn shared_device() -> (wgpu::Device, wgpu::Queue) {
    static GPU: std::sync::OnceLock<(wgpu::Device, wgpu::Queue)> = std::sync::OnceLock::new();
    GPU.get_or_init(|| pollster::block_on(gpu::device()))
        .clone()
}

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
#[path = "cases/stock.rs"]
mod stock;
