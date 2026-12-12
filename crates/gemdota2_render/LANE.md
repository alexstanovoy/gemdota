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

`Scene` borrows homogeneous texture arrays, VMAT parameters and model pools.
One slot spans all body parts of a model. `Batch` carries an epoch, contiguous
sequence from zero and generational slot changes. Supply complete palette rows
(model × inverse bind), signed Q16.16 origins, a shared `Sample::at` bracket,
column-major clip matrices and projected R8 fog rectangles. A hold or teleport
uses the same transform twice. No timing depends on a particular tick rate.

## Progress

The build validates WGSL with Naga and reflects typed bind groups, POD field
offsets and strides. The first install probe read the five declared default
bodies (17,394 triangles and 285 bones), base colours, alpha-green normals
and masks directly from build 6997. The test follows the script's Model key.
The GPU pipeline and measurements are pending.
