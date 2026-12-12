# Simulator handoff

Pinned at `9bdf4d86`. No protocol edits in the client.

| Need | Evidence and proposed minimum |
|---|---|
| Deterministic admission through play | `LocalLobby` pre-seats bots. `LocalMatch::step_with_lines` allows tactical calls only. `game_loop::run_with` accepts TCP listeners and its manual Outside clock controls the service limit only. Expose the planned `Host::advance(now, ports)` with in-memory framed delivery for hello, lobby chat, selection and play. Until then use a real private loopback server, lockstep and causal reads. |
| Pure session | Native `bota_client_core` compiles socket and entropy paths with default features off. Split `bota_client::Session` and `ReadySeat` from transport. Keep the current Seat adapter outside the engine. |
| Observed order | `ClientSession::issue` uses the latest tick, mutates the ledger before enqueue without taking the disclosed `UnitView.ability_layout_epoch`. Accept a validated observed tick and binding revision and reserve the ledger transactionally. Carry explicit order fates. Never infer acceptance from movement. |
| Game time | Supply the planned signed optional `MatchClock.game`, pause and day anchors, including event time for skipped ticks. Tick/rate is transport time. |
| Motion | Provide the current authorized motion vector and locomotion state with an age anchor and movement holds. Speed alone cannot identify walking, turning, blocked or forced movement. The mirror holds the newest pose during the permitted extrapolation interval until velocity is disclosed. |
| Atomic batch ownership | `Seat::ingest(ServerMsg::Events)` consumes the event vector, while the observer borrows it only during the fold. Return an immutable shared complete record containing events and view. Currently the adapter clones the event vector, holds the incomplete snapshot outside Seat and keeps admission on the previous complete tick. |
| Animation actions | Two spells may be indistinguishable in recovery. Expose the authorized action handle, permitted inflictor through backswing, elapsed beats, gain, effective point and interruption/hold edges. `UnitView.action_phase` plus `cast` or `channel` cannot supply these. A release is never an inferred start. |
| Effects | Project stable action, application, zone and relation keys, disclosed contact geometry, progress and terminal reasons separately. A zone index may be reused. A projectile contact can precede termination. Listener and viewer permissions may differ. Supply game facts and per-field audiences only. |
| Audio outcomes | Include the permitted result on the causal action (deployed subtype or entered stance), the originating action of a cut or planted tree, and listener-authorized position or recipient. The [binding witnesses](crates/gemdota2_audio/LANE.md) show why the following inventory or pose cannot select a cue. |
| Repeated effects | Disclose a distinct occurrence and authorized origin per pulse or proc, effective attack class at impact, primary victim versus splash, chain identity and recipient per jump, and linked summon or area lifetime. This prevents one sound per victim for a single pulse. |
| HUD detail | Supply own-side current mana while dead (`PlayerView.kit` has max only), the authorized sight mask, courier delivery phase and resolved temporary ability overrides for the observed slot. See [HUD handoff](crates/gemdota2_ui/FACTS.md) for fields already available. |
| HUD | Return total cooldown, rate changes and recharge lifetime together with remaining ticks for each applicable slot. Today the digits can be displayed, but the radial fraction is unknown. Preserve the actual team score when it differs from the sum of public player kills and distinguish temporary disconnect from abandonment. |

[Action and visibility witnesses](crates/gemdota2_anim/FACTS.md) include the cases that cannot be recovered from the current record. Each protocol proposal needs owner approval.
