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
- `Cooker::load` takes a VPK read callback and a manifest or explicit override.
  Mount dota first, then core. The build 6997 root manifest yields 8,798 event
  names and 118 stacks across those mounts. Three unavailable imports (dark
  carnival act 2, test, staging) are reported in `unavailable`. A missing root fails.
  `npc` adds GameSoundsFile and VoiceFile and returns authored bindings.
  `Catalog::compile` follows stack imports and child starts from selected roots.
  The catalog scenario checks these links, the three Axe attack files, intentional
  silence, and decoding a VO line with lip data.
- At each committed sample boundary call `project` with a complete disclosed view,
  `set_rate` / `set_mix` for changes, `submit` and `cancel`, then `advance(until, media)`
  for a half-open interval. Drain commands and receipts independently. On overflow
  recover from a paired engine/mixer checkpoint or reset the epoch. Treat `Source`
  as an explicit disclosure, never substitute the listener for a redacted point.
- Ordered operator interpreter shares imported programs across effects, speech and
  music. Controls and selection are fixed-point. Draw v1 uses the public seed, key,
  child path and purpose. No callback or render timing affects selection.
- Both install scenarios in `tests/engine.rs` passed (five heroes, delayed layer,
  hidden inputs and revocation, bit-exact 4,800 frames with seven pull sizes).
- `Book::read` resolves VRR includes, groups, VCD speech and expression tracks. Load
  its `scripts` and NPC voice file, include reachable `events()` as catalog roots,
  then `register_book`. `respond` takes audience, speaker and current facts (including
  classname). Trigger/mute policy uses build 6997 client measurements. `drain_replies`
  returns authored followups for a fresh authorized target query. Sample `face`
  from the audible checkpoint for portrait and world. The Axe spawn install scenario
  passed rule, keyed draw, delay, first phoneme, PCM cursor, pause and interrupt checks.
- Bind score inputs once via `Catalog::control` and supply current disclosed values
  through `set_control` (millionths). The music event runs the same interpreter,
  including timer deadlines, track priority, sync points and imported child arguments.
  Install tests passed day/night three-layer request times and actual decoded
  battle_01 loop bounds, late admission and transition to death music.
- Admission tests fill all 64 voices, delay a missing lower-priority clip, verify
  refusal and then a deterministic steal at voice 65. Exact checks also cover
  duplicate delivery, cancel at equality, stale epoch rejection, projection
  rotation and distance, two simultaneous layers and release times.
- Reuse compiled node slots across updates. A late clip keeps its original draw,
  uses the current authorized position and catches up by elapsed domain time.
  Two new install scenarios passed late arrival across pause + 2× and paired
  engine/VMIX checkpoints with a moving listener and unequal pull sizes.
- First native release cost probe, deterministic-render, 64 followed voices and
  main VMIX, 200 stereo frames per pull. Mixing averaged 147 µs, changing
  projection 798 µs (p99 1,133 µs), unchanged advance 0.6 µs. Selected media
  7,287,260 PCM bytes. This motivated compiled links and node reuse. Final cost
  and remaining coverage below will supersede this baseline.
- `set_rate(PAUSED)` selects the stock pause mix when present and restores the
  previous mix on resume. Start ramps retain their nonzero authored onset, hold
  with gameplay and scale with rate. Exact fade and director restart scenarios passed.
- `Cooker::soundscapes` reads manifest order (100 definitions, 487 entries).
  `ambience` lowers raw wave entries into the installed legacy 2D/3D programs.
  Include `Scape::events()` as roots then `bind` against the resulting catalog.
  Use `enter` with a distinct key per map/weather placement, `cancel` on leave.
  Two-placement install test passed without restarting the surviving loop.
- Archive census covers 75 Dota stacks, 947 operators and 58 classes plus four VMIX files.
  The interpreter has branches for 57 classes including partial support. This is
  class coverage only. The UI stereo curve/bypass and a two-member projected
  accumulator pass. `submit_group` checks all handles at submission and during
  playback. Cubic response uses the stock incoming and outgoing tangent fields.
  `calc_distant_dsp`, Steam Audio HRTF and pitch-shift DSP remain gaps.
- Load `Phonemes::read` from the heroes' phoneme table. `Face::sample` emits
  fixed-point expression, viseme and normalized morph contributions for the
  model's flex pass. Tests use all 31 keys and 48 rows and a 44.1 kHz line.
- `decode_failed` releases unresolved requests. Playback rejects stale epochs or
  sequence reversal and zeroes the entire failed pull. Stop commands keep capacity
  for all 64 voices under normal command pressure. Both recovery checks passed.
