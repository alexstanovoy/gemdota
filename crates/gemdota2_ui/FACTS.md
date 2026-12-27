# HUD fact handoff

Pin `1d799215f`. Inputs must be from the presented viewer cut. A withheld value stays absent. The engine must recheck admission against current authority before sending an action. No simulator edits in this lane.

## Missing or insufficient at the pin

| Surface | Minimum simulator fact or shared query |
|---|---|
| Scoreboard and top bar | Authoritative team scores for each side. Individual `PlayerView.kills` need not sum to that total. Include connection state in the baseline to distinguish reconnecting seats from `abandoned`. |
| Ability, item, courier and ultimate timers | For each permitted slot supply effective total cooldown, recharge duration, maximum charges, paused or rate-adjusted remaining duration and slot revision. `AbilityView.cooldown_left`, `charge_restore_left`, `ItemView.cooldown_left` and neutral cooldowns give remaining digits. They cannot establish radial progress. |
| Minimap | Supply the authorized sight mask or a shared rules projection that produces it, plus viewer-scoped reveal, conceal and remembered-marker lifetimes as appropriate. `WorldView.units` and disclosed vision radii alone cannot reconstruct fog or authorize a hidden marker. Pings use the disclosed chat stream. |
| Courier | Disclose current delivery phase and permitted destination/recipient if that indicator is desired. Bag, movement and order history cannot distinguish a delivery from an unrelated trip. |
| Death and reconnect | Supply current mana for the dead HUD in the projected kit. The pinned `Kit` exposes only the maximum. |
| Tooltips | Expose a shared query or projected resolved special values and overrides by observed unit, slot, level and revision. Include the source and duration of disclosed temporary changes. Static KV and localization contain templates, not the current actor's computed values. |
| Timing and ordering | Carry signed optional game time, pause state and event-time anchors through skipped observations. Include a disclosed occurrence ID for deduplication after reconnect and the displayed revision for any action whose binding can change. |

## Available now

- For dead heroes, own-side `PlayerView` retains unit identity, respawn and buyback. Its `kit` includes abilities, inventory, maximum health and mana, reincarnation and optional death recap including killer.

- `dotaoss_proto/src/view.rs` has player K/D/A, level, XP, optional gold, reliable gold, buyback cost and ready tick, respawn, courier bag and respawn, observed ability state and courier roles, inventory, neutral equipment, stock and glyphs. Use `dotaoss_core::buyback_refusal` and shared readiness where applicable. No new UI strings on the wire.
- `event.rs` discloses Scan charges, next recharge and radar outcomes by side. Use the session's scan ledger. `Died` distinguishes physical killer, credited hero, deny, assists and gross bounty. Never derive credit from damage history.
- `chat.rs` supplies audience and body. `msg.rs` supplies `MatchOver` winner and final stats. Chat editing, scroll position, menu actions, the continuing service's signout status, localization, font resolution and item or hero artwork stay client-side.
