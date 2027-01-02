#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[path = "support/gpu.rs"]
mod gpu;

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[must_use]
pub(crate) struct GpuPermit {
    state: &'static (std::sync::Mutex<usize>, std::sync::Condvar),
    held: &'static std::thread::LocalKey<std::cell::Cell<bool>>,
    _not_send: std::marker::PhantomData<*const ()>,
}

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
impl Drop for GpuPermit {
    fn drop(&mut self) {
        self.held.set(false);
        let mut avail = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *avail += 1;
        self.state.1.notify_one();
    }
}

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
fn gpu_permit() -> GpuPermit {
    static GPU_SEM: (std::sync::Mutex<usize>, std::sync::Condvar) =
        (std::sync::Mutex::new(3), std::sync::Condvar::new());
    thread_local! {
        static GPU_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    assert!(
        !GPU_HELD.get(),
        "thread already holds a GPU permit; drop the previous permit before acquiring another"
    );
    let mut avail = GPU_SEM.0.lock().unwrap_or_else(|e| e.into_inner());
    while *avail == 0 {
        avail = GPU_SEM.1.wait(avail).unwrap_or_else(|e| e.into_inner());
    }
    *avail -= 1;
    drop(avail);
    GPU_HELD.set(true);
    GpuPermit {
        state: &GPU_SEM,
        held: &GPU_HELD,
        _not_send: std::marker::PhantomData,
    }
}

/// Cap concurrent Vulkan render tests to 3 so parallel 4K/offscreen tests stay within VRAM limits.
#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
pub(crate) fn shared_device() -> (GpuPermit, wgpu::Device, wgpu::Queue) {
    let permit = gpu_permit();

    static GPU: std::sync::OnceLock<(wgpu::Device, wgpu::Queue)> = std::sync::OnceLock::new();
    let (device, queue) = GPU
        .get_or_init(|| pollster::block_on(gpu::device()))
        .clone();
    (permit, device, queue)
}

#[cfg(all(feature = "snapshot", not(target_arch = "wasm32")))]
#[test]
fn reentrant_gpu_permit_panics_instead_of_deadlocking() {
    let first = gpu_permit();
    let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _second = gpu_permit();
    })) else {
        panic!("re-entrant gpu_permit must panic instead of deadlocking");
    };
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("");
    assert!(
        message.contains("already holds a GPU permit"),
        "unexpected panic message: {message}"
    );
    drop(first);

    let unwound = std::panic::catch_unwind(|| {
        let _held = gpu_permit();
        panic!("simulated failure while holding permit");
    });
    assert!(unwound.is_err());
    let _again = gpu_permit();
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
