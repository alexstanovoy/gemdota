# DotaOSS integration

The engine owns the clock, viewer, world history, binding decisions and occurrence order. Each lane publishes its smallest typed Rust API in its own crate. Keep standalone lane builds independent. Adapters on main convert at the boundary. A lane never needs the engine, a host, another lane's working copy or raw simulator state.

| Boundary | Data and units | Responsibility |
|---|---|---|
| Platform → engine | Monotonic nanoseconds from one origin. Timestamp inputs, arrivals, load completions and controls. | Host measures. Engine orders by instant, rank and sequence. After a synchronous wire dispatch, a rank inversion on a tied clock moves forward one nanosecond. The next distinct reading has no added offset once caught up. |
| Feed → engine | Match rate from MatchInfo, complete team snapshots with ordered events. Skips have events only. | Fold through the pinned Seat. No game event inferred from view differences. |
| Engine → anim | Entity lifetime, authorized action occurrence, signed game time, activity and segment anchors, brad angles, fixed weights. | Lane samples authored layers, bones and sockets. No assumed tick rate. |
| Engine → particles | System lifetime, parent, binding space, authorized CP sources and marker time. | Lane executes the authored graph. A hidden source cannot supply a position. |
| Engine → audio | Occurrence, role/layer, clip/program key, voice, bus, start/change/stop, absolute stereo frame at 48 kHz. | Lane pulls half-open sample ranges independently of drawing. No device time in decisions. |
| Engine ↔ UI | Typed bindings, viewport and monotonic UI time. Layout units are 1/64 px. | Lane returns retained paint and hits in the same order. Engine routes against the displayed revision. |
| Assets → consumers | Validated immutable typed resources with content identity and schema. Completion has a feed epoch and timestamp. | Host performs I/O. Lane validates and decodes. No file reads in engine. |
| Engine → render | Ordered scene cuts with epoch, sequence, bracketing ticks, Q0.16 fraction and generational keys. Positions in Q16.16 world units. | Render owns GPU layouts and upload. CPU mirror applies the same records. No reads of mutable engine state. |

## Shared Rust vocabulary

- `gemdota2_engine::api` is the host surface. `ClockPort` is sealed. Only native and web can import measurements through `HostTime`. Manual readings require `snapshot`. `Instant` and `Duration` are distinct. `TickRate` scales transport time only. Game clock values are signed, optional before play and frozen during pause.
- `gemdota2_gpu_types` carries semantic instance keys and integer transforms, with no device dependency. The particles crate re-exports `gemdota2_gpu_types::effects` for CPU and GPU programs. The engine consumes only the shared vocabulary. Shader layout conversions stay on the render side. `deterministic-render` is for verification only.
- Identity is scoped by feed epoch. Each complete batch has one sequence. A missing batch requires a baseline before reuse. A tick plus ordinal identifies a standalone event, never an ongoing action. Do not substitute a vector index for a lifetime.
- The lane's `LANE.md` records exact constructors, tests, missing facts and measurements. Only committed branch tips enter main. Local workspace tables, lockfiles and dependency paths are reconciled here.

`ClientApp::next_scene(&mut SceneReader)` drains visibility changes, observed template IDs, integer transforms and discontinuity flags. Use the batch before the next read. A baseline replaces the old history. Call `invalidate()` on downstream loss. `ClientApp::sample(at)` picks the permitted delayed cut. An instance's two transforms are equal across a hold or jump. Never display the receipt frontier directly.

`Soundtrack` routes an authorized marker at a signed tick plus Q0.16 phase through the lane's `AudioEngine`. Commit through an exclusive output sample with ready media, then feed `drain()` to the mixer's ordered pull. Testkit’s `mix_offline` pulls the production mixer into a caller buffer and reports the consumed prefix. Validate the sound binding and listener grant before scheduling. No event name lookup belongs on the frame path.

`Soundtrack::bind` joins every cooked binding once at load. Give each tick to `project_tick`, which grants the emitters its viewer may hear, and then to `commits`. On a frame call `project_frame` to move those emitters, `set_stage` for the score, and `press`, `panel`, `acknowledge` or `refuse` for what the person here did. `add_voice` joins a speaker whose bank arrives later, and `leave` ends a match and lets all of them go. `sample_face` holds a face where the line that is sounding has it. An `ActorDraw` carries those offsets, and `Renderer::set_face` applies them. See [the audio lane](crates/gemdota2_audio/LANE.md).

`MatchHud` receives the stock HUD with scoped button handles resolved at mount. Use `show_scores` to open or close the scoreboard. Bind it at the presentation timestamp to the app. It samples the frame and resolves the roster, seat and result from that same session. A press carries that observation until the engine rechecks the current hero, slot revision, target visibility and shared admission. The binding never sets geometry or colors. Mount the stock HUD with `Hud::with_history` to display the latest authorized chat lines up to that capacity. Speaker identity and receipt time are recorded together.

Mount the validated pack through `AssetEvent::Mount`. The application owns a fresh asset epoch. Workers use that epoch for `Pack::request` and send a stamped ready, fetch-failed or rejected event. The engine ignores and counts stale completions. Native cache access requires the `cache` feature.

`gemdota2_render::Projection` maps ordered visible body parts to model slots. Supply the presented bracket, a model-specific elevation, scale, bounds and palette. The projection sends an ordered batch to `Renderer::apply` and returns the Q0.16 sample. An upload refusal leaves the previous mapping intact. Recreate the projection with the renderer on a new baseline.

`ResidentAppearance::pick_mesh` binds one authored hitbox set and mesh selection to an animation rig. `WorldFrame::picker` takes a physical cursor and camera with a caller-supplied ground depth. Supply the CPU pose at the presented instant to `consider`. Picked orders retain that cut. Use `Picker::context` for the configured right-click action and `Picker::attack` for explicit attacks. `Input::with_shift` requests a queue placement. The same simulator rule determines the admission and wire queue flag. Model and screen math are integer throughout.

`Upload` resolves the chosen LOD, skin, model groups and typed material links against resident pages. It uses the render lane’s single deduplicated material table for character, global lighting, terrain and water. Unsupported shader families fail explicitly. Dynamic parameter programs remain open. Supply the resulting scene to the renderer and projection at device setup. The integrated test reads back transforms and vertex positions only.

`gemdota2_audio::DeviceSupervisor` and the stereo converter are device-independent. The native crate owns CPAL and the web crate owns the Wasm producer and worklet. CPAL reads the ring from its callback. A page cannot, so it is an `Outlet`: the mixer asks it how far it has played right before it goes on, and hands it the sound right after. Generation-specific callbacks can report underruns or revoke only their own reader. The ring is always full. Its front is final, and the rest is a forecast of what plays if the next frame is late: call `forecast_audio` before a frame (`WebClient::present` does so itself), and `advance_frame` and `sound_frame` settle and mix the frame itself. Only the device says when a sample is due. Chrome probe assets live under `crates/gemdota2_web/audio`. Build the native media example from the audio crate and the browser example with web feature `snapshot`.

`SelectionScreen` binds an admitted hero pool to the installed grid. Nonzero menu handles are scoped to the dotaoss registry. Inspection is local. Locking rechecks the current roster and reserves both outgoing frames. The simulated match clock starts at MatchStart, independently of lobby duration.

`Wire::frame_with` and `receive_with` deliver each `TickContext` to animation, audio and effects during the fold. `last_dispatch` is the monotonic causal stamp. Testkit's `Client::record_network` taps inbound messages before Seat. `ScriptedNetwork::deliveries` replays them through the same framed input with caller-supplied delays and FIFO blocking. Recording is opt-in, bounded and memory-only.

For text ops in [a retained list](crates/gemdota2_ui/DRAW.md), bind `GlyphAtlas` to one font set and a cleared R8 layer. Resolve glyphs in paint order. Convert each pending mask to `Delta::Atlas` and each placed glyph to a renderer `Quad`. Send uploads and referring quads together. Call `accepted` only after success, `invalidate` after device loss. The caller owns enclosing clips and non-text ops. Unsupported style or a full page returns a typed error.

For live particle compute, require six storage bindings per shader stage. Keep the CPU evaluator on devices below this threshold. Dispatch the evaluator on the renderer’s device and queue. Pass only authorized system spans and resolved sheet bindings to `Renderer::draw_evaluated`. Identity, count, epoch and draw permission must match. Device buffers alternate. The integrated test compares both swaps with the independent CPU simulation.

`Keys::import` takes the original `cfg/dotakeys.lst` bytes and selected template at load. Bind by physical game key name and modifiers. Retain the slot revision from the displayed cut through targeting. Chords with dependency modifiers follow the selected template. Unsupported binders remain outside the action table.

`InputRouter::press` handles keyboard edges. `ability` takes the same displayed binding from the HUD. A pending aim is resolved with `release` against the actually displayed picker and rechecked by the application. A focus change cancels the pending action. Use the simulator's alternate action to distinguish self-cast and autocast.

`InputRouter::pointer` takes one physical cursor through the displayed picker. Bind the HUD to that same cut first. A mismatch in frame fraction, viewport or seat must be resolved before input. Return one hover owner. Call `pointer_lost` on loss of focus or capture. The active chat owns its hit region. Inactive history remains visible without intercepting the world.

Match HUD activations are typed as ability presses or direct commands. The courier adapter binds the disclosed role on the owned body and rechecks the same role, slot, layout, generation and viewer at issue. Bindings never search by fallback ability IDs.

Keep the scan ledger on the completed record and read Glyph from that same record. Check current Scan authority through the session, including any radar count limit. Neither team action needs a visible hero. Buyback also acts on the seat and is bound to the displayed fall and gold cost.

`ClientApp::send_next` commits dequeue only after the framed sink accepts the transmission. `Wire::send_all` leaves a blocked head in place. The sink tracks partial byte offsets. A transport loss requires fresh framing and baseline reconciliation. The pin does not support unambiguous cross-connection order retries.

`MatchHud::with_shop` joins the installed category order and localized search aliases to registry IDs. `open_shop` supplies the tab and query. The seat adapter prices the displayed cut through the shared purchase functions. A product click retains that price and seat. At enqueue compare with the newest complete record, then run ordinary order admission.
