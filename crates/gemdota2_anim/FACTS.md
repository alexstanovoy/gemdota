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

## Installed route coverage on 7.42a build 6997

Every enabled body selected a regular attack at both (distance 0, speed 100) and (450, 400). The second speed exercises fast variants. Of 127 bodies, 43 declare attack-speed thresholds and seven declare range thresholds. The three without a plain attack all carry an explicit range tier from zero.

| 1,310 merged hero definitions | Plain activity | Requires tags | Absent on base model | Explicitly disabled | Unspecified |
|---|---:|---:|---:|---:|---:|
| Cast | 622 | 8 | 130 | 76 | 474 |
| Channel | 6 | 1 | 5 | 0 | 1,298 |

These are routing outcomes, not 1,310 playable casts. The catalog includes passive and unused definitions. The roster test checks required modifiers separately and never assumes them in play. Missing activity references, including Meat Hook's cast, remain explicit. An authored override or channel is not evidence that the game chose it. Resolve the corresponding client hook before using it.

## Cast lookup boundary

The 76 explicit invalid values suppress an animation. The 130 other failed lookups already have nonempty local `AbilityCastAnimation` values. An inherited activity cannot replace an explicit value just because a particular body lacks the sequence. Keep an unresolved reference distinct from suppression, empty and absent. Do not pair an override with a cast by suffix.

Ask for an effective gameplay form, stance, upgrade or inflictor only where it changes the visible action and cannot be read directly. Choosing an alternate activity on the same body requires an authored client mapping or an independent observation. A missing clip by itself adds no simulator requirement.

The raw table above counts local fields. Fifteen of the 474 omissions declare an explicit `_base` reference. Their parent scripts supply ten suppressions, three plain activities and two tagged activities. The effective totals are 459 absent, 86 suppressed, 130 unresolved against the base body, ten tagged and 625 plain. No `ability_base` cast animation exists in this install.

The 130 unresolved model names include 52 passive declarations and nine attack autocasts. A passive proc has no ordinary cast windup. Route an authorized swing independently through the attack binding. For a passive that becomes castable or an attack toggle that changes behavior, retain the effective gameplay mode and the disclosed execution kind. Never infer a swing from a cast or toggle.

One child also inherits its parent's explicit channel. Three inherit DEFAULT gesture placement. Effective channel counts are 1,297 absent, five missing, one tagged and seven plain. Effective gesture slots are 1,167 absent, 137 DEFAULT, five ABSOLUTE and one ATTACK.

Two abilities have a different declaring and acting unit. The unit's explicit ability slot and own model resolve both Spirit Bear Fetch and Dark Troll Raise Dead. Use the disclosed actor's template and action lifetime. No extra simulator field is needed when those are already present.
