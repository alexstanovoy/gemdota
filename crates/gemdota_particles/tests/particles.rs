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
#[must_use]
pub(crate) struct GpuPermit {
    state: &'static (std::sync::Mutex<usize>, std::sync::Condvar),
    held: &'static std::thread::LocalKey<std::cell::Cell<bool>>,
    _not_send: std::marker::PhantomData<*const ()>,
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
impl Drop for GpuPermit {
    fn drop(&mut self) {
        self.held.set(false);
        let mut avail = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        *avail += 1;
        self.state.1.notify_one();
    }
}

/// Cap concurrent Vulkan particle compute tests to 2 inside the `particles` harness.
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
pub(crate) fn gpu_permit() -> GpuPermit {
    static GPU_SEM: (std::sync::Mutex<usize>, std::sync::Condvar) =
        (std::sync::Mutex::new(2), std::sync::Condvar::new());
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

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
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
