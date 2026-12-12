# Audio

Standalone during lane work. Integrator removes the local workspace table and switches
`heatel` to the workspace dependency. No device or simulator dependency.

- `Clock` maps signed gameplay ticks plus Q0.16 phase or microseconds to absolute
  48 kHz stereo frames. Anchor once per segment. UI uses output frames during pause.
- Rust scenarios in `tests/clock.rs` pin marker deadlines and phase across speed changes.
- `Clip::decode` reads original VSND streams through heatel and nanomp3, keeps source
  rate, channels, gapless trim, half-open loop bounds and embedded lipsync.
- First release run passed both clock scenarios and PCM input checks.
- `Command` uses epoch, absolute sample, logical game/UI time, causal sequence and
  disclosed occurrence/role/marker/layer. `Mixer::pull` takes an ordered slice plus a
  stereo destination, returning the consumed prefix. Keep later commands. Install a
  new mixer and discard queued output on epoch change. Retain the selected `Media`
  registrations through consumption. Each `Mixer` clone holds a full DSP checkpoint.
- `Routing::read` cooks all mixes, authored priority, path/class/level matching,
  triggers and the main VMIX graph. `deterministic-render` uses libm for dynamics.
  Install checks need `DOTA_DIR` pointing at game/dota, sibling game/core and
  `-- --include-ignored`. Release routing and exact impulse, seam, ramp tests passed.
- Next are stack execution, projected source lifetimes, speech, music and cost.
