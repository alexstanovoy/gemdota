# Animation inputs missing from the simulator

Example — two visible casts enter recovery with identical `ActionPhaseView`. Both lost `cast` and `channel`. On first sight the client cannot know which activity is still playing. Keep the authorized inflictor, occurrence and progress through recovery.

| Need | Read now | Required gameplay distinction when disclosed |
|---|---|---|
| Lifetime | Unit generation, tick, event ordinal | Viewer-local swing/cast/channel lifetime, phase start and age at reveal. Distinguish a reveal from a fresh start. Order concurrent actions, cancellation, interrupt, commit, release and end, including zero-length phases in one step. |
| Attack progress | `attack_time`, `attack_point` in ms, exact stat via `attack_speed_fraction`, elapsed phase beats | Actual swing progress from start, effective strike/recovery thresholds and gain in beats per second, including holds and off-facing penalties. Expose the attack kind and each independently observable strike. Nominal sheet ms already include speed. |
| Attack context | `AggroView.swing` only when target is visible, current reach and positions | Authorized attack-time separation or an exact shared query on that observation, plus effective swing speed when distinct from the sheet. Seven units use range tiers, three have no unmodified attack. Avoid reconstructing target distance after movement or through fog. |
| Cast and channel | `CastView.ability`, countdown, `ChannelView.ability` and elapsed ticks, private `active_item` | Permitted inflictor and level at start, including item, stolen and reflected executions. Actual point, channel and recovery progress, gain and hold on changes. Retain aim, endpoints, facing and simultaneous motion only as authorized. |
| Form and status | Current effect rows and aggregate controls | Effective form, stance, size, injury and suspension, distinguishing active effects from dormant ones. Give attack- or action-specific visible modifiers with lifetimes. A hidden source stays unknown. |
| Movement | Current facing, position, speed stat, forced kind | Disclosed walk, rest, turn, blocked or forced state, signed actual turn and effective limit over the same step, actual travel rate and an age anchor. Distinguish teleports and other discontinuities for cloth. |
| Attachment endpoints | Disclosed entity and clipped tether spans | Event-time owner generation, linked flight/contact, visible endpoints and their independent disclosure. A visible middle span cannot authorize either hidden hand. |
| Time | Match rate and transport tick | Signed game-time and pause anchors for every delivered event, including skipped observations. |

Client-owned data includes activities, ordered modifier tags, equipment, gesture slots, pose parameters, random draws, cloth and sockets. Keep these out of the wire. Model omissions need installed bindings or capture evidence. They do not justify adding simulator presentation fields.

## Cast audit implications

- A passive that becomes castable needs its effective gameplay mode only if that mode cannot be read from an authorized observation. Distinguish passive triggers, activations, toggles and actual directed attacks. Nine default attack-autocast declarations need a real swing occurrence for attack playback.
- For summoned actors use the disclosed acting unit's template, slot, ability key and lifetime. The declaring hero does not identify the caster. No extra field is needed when those facts are already visible.
- Never ask the simulator for a replacement activity, cosmetic model, negative animation result or animation-overlay index. See [the install audit](CASTS.md) for client-side gaps.
