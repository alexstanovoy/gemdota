mod support;

pub(crate) fn shared_install() -> &'static support::Install {
    static SHARED: std::sync::OnceLock<support::Install> = std::sync::OnceLock::new();
    SHARED.get_or_init(support::Install::open)
}

#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[path = "support/compute.rs"]
mod compute_support;

#[path = "anim/actions.rs"]
mod actions;
#[path = "anim/anchors.rs"]
mod anchors;
#[cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[path = "anim/compute.rs"]
mod compute;
#[path = "anim/face.rs"]
mod face;
#[path = "anim/install.rs"]
mod install;
#[path = "anim/packed.rs"]
mod packed;
