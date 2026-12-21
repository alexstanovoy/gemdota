mod support;

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[path = "support/device.rs"]
mod device;

#[path = "particles/analytic.rs"]
mod analytic;
#[path = "particles/install.rs"]
mod install;
