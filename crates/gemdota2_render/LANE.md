# Render lane

A standalone Rust 2024 crate. Remove the local `[workspace]` and rebase the
native test dependency on the workspace copy of `heatel` during integration.
No runtime VPK or simulator dependency.

## Contract in progress

The host owns display scheduling, surface and device recovery. A renderer owns
one viewer epoch, immutable geometry and material pages, instance and palette
slots, and the projected fog mask. The engine supplies ordered deltas and an
explicit sample in signed game microseconds. It determines authorization,
pose and visible lifetimes. A new projection baseline replaces the scene.
The renderer never reconstructs play from motion.

## Verification plan

Compare stable GPU compaction and fixed interpolation against a CPU reference,
exercise install data and analytic probes on Vulkan, then check WebGPU.
Measure release and deterministic builds separately. No frame golden admitted.
