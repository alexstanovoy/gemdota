# Simulator handoff

Pinned at `f11570c7a`. No protocol edits in the client.

| Need | Status | Evidence and proposed minimum |
|---|---|---|
| Deterministic admission through play | Open | `LocalLobby` pre-seats bots. `LocalMatch::step_with_lines` allows tactical calls only. `game_loop::run_with` accepts TCP listeners and its manual Outside clock controls the service limit only. Expose a unified in-memory match host (`Host::advance(now, ports)`) with framed delivery for hello, lobby chat, selection and play. Until then use a real private loopback server, lockstep and causal reads. |
| Pure session | Delivered | `dotaoss_client_sdk` without default features has no sockets, entropy, or `dotaoss_wire`; transport lives behind the optional `transport` feature. |
| Observed order | Delivered | `ClientMsg::Order` carries `seen` and `layout` (`ability_layout_epoch`), paired with `OrderSettlement` and explicit `OrderRejection` fates. |
| Resume | Delivered | `ServerMsg::Resumed { committed, fates, baseline }` provides the authoritative contiguous commit cursor, settled fates, and pinned baseline (including team scans) so the client replays only the proven uncommitted suffix. |
| Ability slots | Open | The client compares the projected slot, ID, aim, alternate action and `ability_layout_epoch`. Give each visible button its actual script slot with `AbilityId::EMPTY` placeholders where appropriate, and validate the binding revision at admission. Keep Unknown forwardable. |
| Game time | Delivered | `WorldView.clock: MatchClock` supplies signed `game` ticks relative to the horn, `paused`, `day`, and temporary `light` overrides. |
| Order timing | Delivered | Buyback stamping now matches the published event tick (`bought_back_at` aligns with `EventKind::BoughtBack`). |
| Motion | Partial (velocity vector declined) | `ActivityFlags::MOVING` is exposed on `UnitView.activity` and forced displacement lives in `UnitView.forced`. A separate velocity vector is declined: velocity is derivable from consecutive frames. |
| Atomic batch ownership | Delivered | `Seat::ingest` yields a single immutable complete record combining `view` and `events`. |
| Cast continuity | Partial (wire delivered) | `UnitView.action: Option<UnitActionView>` exposes `began`, `phase`, `phase_zero` (`Beat`), and `inflictor` across windup, channel, and backswing. Enemy cast windup disclosure remains open. |
| Animation actions | Partial (wire delivered) | `UnitActionView` exposes `began`, `phase`, `phase_zero`, and `inflictor` through recovery. Full enemy cast disclosure and interruption edges remain open. |
| Effects | Delivered (no terminal reasons) | `EffectView.key` and `GroundZoneView.id` provide viewer-local stable instance keys; `GroundZoneView.shape` carries circle, ring, and wall geometry. Terminal reasons are intentionally omitted. |
| Attack missiles | Open | In build 7029 the missile on the screen arrives with the damage: over twenty recorded attacks 1 ms apart on average, with a spread of 45 ms. It flies at its authored speed from the hand to the target's hull. `throw_raw_projectile_from` starts ours where the attacker stands and `step_missile` lands it on the target's centre. Start an attack's missile at the attachment offset per unit/attack and land it at the target's `ProjectileCollisionSize` or hull. |
| Which way buildings face and how high they stand | Open | The map of build 7029 turns 18 of its 22 towers, 10 of its 12 barracks, all 14 fillers and both Ancients, and places 19 of the 66 buildings off the height field. Give each building entry its `Angle` and elevation in map data and spawn with them. |
| Objectives out of sight | Delivered | Watchers stand ready at the horn with `UnitView.objective_ready` disclosed to both sides. |
| Audio outcomes | Open | Include the permitted result on the causal action, the originating action of a cut or planted tree, and listener-authorized position or recipient. Wire `EventKind::Landed` and `EventKind::Proc` are now defined; full emission coverage remains open. |
| Repeated effects | Open | Disclose a distinct occurrence and authorized origin per pulse or proc, effective attack class at impact, primary victim versus splash, chain identity, linked summons and area lifetimes. Wire `EventKind::Proc` is now defined; full per-pulse emission remains open. |
| Courier | Open | `UnitView.owner` and `AbilityView` already identify the body and delivery slot. Expose a shared secret-shop destination query keyed by map, side and flight state. |
| HUD detail | Delivered | `OwnPlayerView.kit_mana` supplies dead-hero current mana, `OwnUnitView.courier: Option<CourierView>` supplies courier phase, and `WorldView.sights` supplies fog-of-war sight circles. See [HUD handoff](crates/gemdota2_ui/FACTS.md). |
| Purchase terms | Declined | Dota has no maximum-price purchase order; `Order::Buy { item }` stays unchanged. |
| Team abilities | Delivered | `ServerMsg::Resumed` carries `baseline.view.scans` alongside the baseline and committed ledger so reconnecting viewers rebuild Scan state without prior frame history. |
| HUD | Delivered | `CooldownView { left, total }` is projected on abilities, items, charges, and neutral equipment; `WorldView.scores` preserves authoritative team scores; `PlayerView.connected` distinguishes disconnect from `abandoned`. |
| When the next charge of an item comes | Delivered | `OwnItemView.recharge_left` projects remaining passive charge restore ticks for Holy Locket, Consecrated Wraps, and Hand of Midas to the owning side (withheld from opponents). |
| HUD stats & courier | Delivered | `OwnUnitView.panel: Option<StatPanelView>` exposes base vs bonus splits, `spell_amp_bp`, and `slow_resist_bp`; `OwnUnitView.courier: Option<CourierView>` exposes `phase`, `auto_deliver`, and `carries_for_others`. |
| Gold that no event tells | Delivered | `EventKind::Paid { to, team, payment: Payment::Gold { amount, gross, why }, from }` reports every gold payment (kill/flagbearer/assist/team/boss/bounty-rune bounties, item and ability gold) with pre-cap `gross` amounts. |
| The reach of an item | Open | `OwnItemView.range` is now `Option<i32>` on the wire; projecting effective cast reach including bonus cast-range modifiers remains open. |
| Hero Demo target dummy template | Open | `Cheat::DemoDummy` spawns `npc_dota_hero_target_dummy`, which still lacks a registry template row in `dotaoss_core` (`UnitView.template == None`). Register a template row using its stock NPC KV definition. |
| Hero Demo Madstone bundle grant | Open | Stock `hero_demo` `OnGiveMadstoneButtonPressed` grants `item_madstone_bundle`. Map it in `dotaoss_client_sdk` hero demo cheats so the client's local mapping can go away. |
| Orbs around Invoker | Open | Project one `EffectView` per active Invoker orb in oldest-first order rather than one static row per learned orb kind. |
| Falls of the Tormentor | Delivered | `WorldView.lairs` now carries `LairView.objective: ObjectiveKind`, projecting both Roshan and Tormentor fall state to both sides. |
| Slots without a spell | Open | Project `AbilityId::EMPTY` placeholders in Rubick and Doom's empty steal/devour slots matching `hero_data(hero).abilities` from match start. |
| Talents without data | Open | Import `AbilityData` rows for `special_bonus_unique_beastmaster_5`, `special_bonus_unique_beastmaster_6`, and `special_bonus_unique_faceless_void_4`. |
| What an effect changes | Open | Populate `effect_stat` rows for the remaining aura/rune/bottle/urn/dot modifier properties (and Viscous Nasal Goo base armor/slow values) so buff tooltips display all numbers. |
| Values told in percent | Open | Import script `display_type` (`kBuffPercentage`, `kMagicalDamagePercentage`, …) onto `AbilityValue`. |
| Gain of Madstone | Delivered | `EventKind::Paid { to, team, payment: Payment::Madstone { amount }, from }` reports Madstone gains with recipient and amount. |
| Neutral items of the demo | Partial (wire delivered) | `OwnNeutralView.crafted_tier` is now on the wire. Making Demo `Cheat::EquipNeutral` independent of `crafted_tier`/offer progression and unlocking all tiers from start in Demo remain open. |
| Castability after a change of sides | Open | Allow a session with cheats to accept castability for the new side across `Cheat::DemoSwapTeam`. |
| Looks that anybody can see | Partial (wire delivered) | `UnitView.look: u8` is now on the wire for publicly visible model/form rank variants. Full projection for Tiny Grow, Dragon Form, and Monkey King Mischief disguises remains open. |
| Hero Demo spawn spacing | Open | Settle `Cheat::CreateHero { at }` clear of existing unit bodies as `find_clear_space_for` already does for motions. |
| Where a delayed spell strikes and rolls | Open | Wire `EventKind::Landed` is defined; emitting it for delayed strikes (Sun Strike, Light Strike Array, Torrent, Ghostship, Nether Blast, Split Earth, E.M.P.) and projecting Chaos Meteor, Tornado, Deafening Blast, and Ice Vortex remain open. |
| Which spell an enemy winds up | Partial (wire delivered) | `UnitView.action: Option<UnitActionView>` carries `inflictor`; projecting enemy cast windup inflictors remains open. |
| Where Cataclysm strikes | Open | Wire `EventKind::Landed` is defined; emitting per-strike `Landed` events for Cataclysm remains open. |
| Whether an item is switched on | Delivered (live simulation) | `ItemView.on: Option<bool>` and `OwnNeutralView.on: Option<bool>` disclose toggle state for Radiance, Armlet, Berserker's Sabatons, and Stonefeather Satchel. Replay converter `m_iStat` support for Stonefeather Satchel remains open. |
| Modes of Hydra's Breath and Specialist's Array | Declined | Both items are passive in Dota 2 build 7029 and have no single-target toggle mode. |
| Upgrades of the demo for a hero that chooses | Open | Let `item_ultimate_scepter_roshan` / `item_aghanims_shard_roshan` wait for choice on heroes with upgrade options and let demo cheats grant those items directly. |
| The kind of damage of a value | Open | Import script `DamageTypeTooltip` onto `AbilityValue`. |
| Light of spells | Partial (wire delivered) | `WorldView.sights: Vec<SightView>` is now on the wire (`team`, `at`, `radius`, `until`, `flying`, `true_sight`); full spell-viewer projection remains open. |
| Illusions nobody can touch | Delivered | `StatusFlags::NO_HEALTH_BAR` is now projected on the wire. |
| A sweep that strikes nobody | Open | Wire `EventKind::Proc` is defined; emitting cleave sweeps that strike no secondary target remains open. |
| The orb of an attack | Open | Project the active orb `Inflictor` onto attack `ProjectileLaunched` / `ProjectileView`. |
| What a unit hangs on | Partial (wire delivered) | `UnitView.host: Option<EntityId>` is now on the wire; positioning latched Swarm beetles and Phantom's Embrace phantoms at their build 7029 offsets remains open. |
| Who hangs on a unit pushes it | Open | Exclude a host and units latched onto it from mutual body separation in `push_apart`. |
| When a phantom takes hold | Open | Match build 7029 Phantom's Embrace latch proximity (~0.40 s vs 0.53 s at 550 units). |
| Beetles of The Swarm in flight | Open | Project in-flight Swarm beetles as projectiles before they latch. |
| What goes off | Open | Emit a blast event with inflictor and position when a Proximity Mine detonates even if it hits nobody. |
| Whom Shadow Wave healed | Open | Emit heal events in chain order for each unit healed by Dazzle's Shadow Wave. |
| The innate of Invoker | Open | Mark Invoke as Invoker's hero innate (`is_hero_innate`) matching the other 127 heroes. |
| The size of Pudge | Open | Expose Graft Flesh stacks so the client can derive Pudge's visual scale (Dota's server does not track scale separately). |
| Vector casts started on a tree | Open | Admit `Target::Vector { start, end }` when `start` hits a standing tree for Dead Shot and honour `end` for the ricochet direction. |
| Independent neutral artifact and enchantment slots in Demo | Delivered | `NeutralEquipmentView.artifact` is now `Option<ItemId>` and `Cheat::EquipNeutral` accepts independent optional `tier`, `artifact`, and `enchantment` (`NeutralEnchantmentView`). |
| Scepter self-cast unlock on abilities | Open | Project Scepter-unlocked self-cast alternate actions directly so `has_active_scepter_unlock` can be removed. |
| Barrier remaining amount on `EffectView.stacks` | Open | Stop projecting barrier remaining HP onto `EffectView.stacks` when `UnitView.barriers` already carries the barrier amount. |
| Per-tier rolled neutral pools in `NeutralOfferView` | Delivered | `OwnPlayerView.neutral_offers: Vec<NeutralOfferView>` exposes all per-tier rolled artifact/enchantment pools and previously selected items across tiers. |
| Visual template during Morphling Morph | Open | Expose the copied visual template directly on `UnitView` during Morph so client inference from copied abilities can go away. |
| `State::HIDDEN_BODY` on hidden-in-dash modifiers | Open | Set `State::HIDDEN_BODY` on Waveform, Ball Lightning, Sleight of Fist, Fire Remnant, Phantasm, and Mirror Image invulnerability modifiers so `hidden_body_7029.tsv` can go away. |
| `ForcedView` vertical arc on Mirana Leap | Open | Project `ForcedView` (`ForcedPhase::Airborne`) with parabolic height for Mirana Leap so the modifier-based lift workaround can go away. |
| Zeus Heavenly Jump `ForcedView` ability ID | Open | Project `zuus_heavenly_jump` (via `ForcedView.inflictor`) with its 250-unit airborne hop height instead of Crystal Clone's ID. |
| Jakiro autocast Liquid Fire approach range | Open | Fix autocast orb approach range to use `orb_swing_range` (600u) instead of base `attack_range` (400u) so `combat/known.rs` exemptions can be dropped. |
| Refused stranger connection lingering against seat reconnect | Open | Release or exempt refused (`NotAdmitted`) connections from lingering against the per-IP stranger cap so legitimate seat reconnects are not blocked. |
| Cast target and point during windup | Open | Build 7029 starts windup effects that span from caster to cast target or point during `OnAbilityPhaseStart` (for example Chaos Knight's Reality Rift spawns `chaos_knight_reality_rift.vpcf` with `CP1 = target` and `CP2 = rift_point` 0.25 s before the teleport). `UnitActionView` carries `inflictor` without target or ground point, so the client learns the target only when `EventKind::AbilityCast` fires at cast completion and starts Reality Rift from `Trigger::Cast` using `PositionDiscontinuity` origins. Disclose the authorized cast `target` and `point` during windup so windup effects can start on phase begin with accurate endpoints. |
| Channel total duration and active channeled item | Open | `UnitActionView` in `ActionPhase::Channel` carries elapsed progress (`phase_zero`) without `total` ticks, unlike `TeleportView` (which supplies both `ticks_total` and `ticks_left`). Abilities whose channel duration varies with Scepter, talents, target type, or target status resistance (such as Primal Beast Pulverize, Chen Scepter Hand of God, Riki Scepter Tricks of the Trade, Lich Sinister Gaze, Warlock Upheaval, Puck Phase Shift, Shadow Shaman Shackles, Bane Fiend's Grip, and Pudge Dismember) — and enemy ranked channels whose `AbilityView.level` is redacted — cannot be reconstructed accurately from static data alone. Likewise, `OwnUnitView.active_item` is omitted on opposing units and always `None` in converted matches (`dotaoss_dem_convert`), so channeled active items (Meteor Hammer, Forager's Kit) cannot drive the channel bar for enemies or converted replays. Expose channel total duration and disclose active channeled items on visible channeling units. |

Protocol v2 (`957a28d38`) also delivered `EventKind::AbilityCast.aim_end` and `ZoneShape::Wall` for wall/vector geometry, `UnitView.upgrades: UnitUpgrades` on visible heroes, and `EventKind::Died.pose: Option<DeathPose>` replacing `UnitDeathPose`.

[Action and visibility witnesses](crates/gemdota2_anim/FACTS.md) include the cases that cannot be recovered from the current record. Each protocol proposal needs owner approval.
