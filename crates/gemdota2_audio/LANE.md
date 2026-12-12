# Audio

Standalone during lane work. Integrator removes the local workspace table and switches
`heatel` to the workspace dependency. No device or simulator dependency.

- `Clock` maps signed gameplay ticks plus Q0.16 phase or microseconds to absolute
  48 kHz stereo frames. Anchor once per segment. UI uses output frames during pause.
- Rust scenarios in `tests/clock.rs` pin marker deadlines and phase across speed changes.
- `Clip::decode` reads original VSND streams through heatel and nanomp3, keeps source
  rate, channels, gapless trim, half-open loop bounds and embedded lipsync.
- First release run passed both clock scenarios and PCM input checks.
- Next are install programs, projected sources, command delivery, PCM and measurements.
