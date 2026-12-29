# Audio

Counts of installed content are for Dota 7.42a, build 7029. A figure from another build says so.

## In a match

`gemdota2_engine::api::Soundtrack` is the one consumer. Live, recorded and local matches feed it
the same ticks, and Native and Web pull the same samples from it.

- **Cook.** `gemdota2_cooker::audio` writes one bank with the catalogue, every binding, the
  ambience of each map and the phoneme table. Each hero and the announcer has a voice bank of its
  own. It names its clips, so one request brings both, and it joins the catalogue when it arrives.
  Clips lie in themed bundles that no screen waits for. A hero's bundle holds only what nothing
  else starts, for a match must not fetch a hero to hear an item. Every hero carries each line this
  client can call for in a match, 35,139 of the full roster. That is 3.5 MiB for the median hero,
  39 MiB for the largest and 690 MiB for all, which is why the ceiling of a pack leaves sounds out.
  The other lines are for a cosmetic, for an ability or an item that is gone, or for an occasion or
  a fact that `dialogue.rs` does not list. A client could tell some of those, such as the form a
  hero has taken.
- **Fetch.** No screen waits for a sound. In the background, what a queued cue starts with comes
  first, then the rules every speaker chooses its lines by, then all that the units in sight, the
  announcer and the hero of the player here can start. Everything that is not a sound follows. The
  lines of the other heroes come last, as many whole voices as fit in 128 MiB unpacked. A line of
  one that does not fit is asked for when it is chosen, and misses as much of its start as its
  bundle is late.
- **One cause, one sound.** A `Key` is the occurrence of a fact and its role. A change told by no
  fact has a number of its own. A role that a unit's animation starts itself is left out of the
  bank, and a marker does not repeat what a fact has just started. The cry of a neutral creep is
  only in its death animation. The fact starts it, for the body may be gone before that plays.
- **What a cast starts.** Recorded matches and the installed game tell it, in `data/*.tsv`. The
  `AbilitySound` of a script does not: only the trivia game of the stock client reads it. Of the
  557 there are, fewer than half name what the cast starts. The others name an impact, a loop, or
  the sound of the hero the script was copied from. It stands in only for an ability or an item of
  whose use nothing else is known to sound, and never across heroes. Beside a known sound it would
  be heard on top of that. Stock itself borrows a few sounds, and only those rows cross.
- **What has no end of its own.** A loop is bound to the effect, the channel, the zone or the
  missile it belongs to and never to what happens once, for nothing would stop it. An audit plays
  every sound of such a role for a minute and refuses one that goes on. A row for an effect names
  the stock modifier, since most spells lay several and one of them has the sound. Each bearer has
  a loop of its own. A zone is known by its spell, side and center, for the number that a view
  gives it changes as another ends. The loop of a missile moves with it, and between two ticks it is
  where the frame draws the missile. Stock keeps a second start of some sounds from the ears for a
  while. What lasts is not over by then, so it waits its turn and is heard after that. That while
  counts from when the first is heard, which is later than it was due if its clip came late.
- **What comes after the cast.** No fact tells that a spell strikes some time after its cast or
  rolls on from there. The values of the ability do, by its level and by the orbs and the talents of
  its caster, and the rows `after:` and `rolls:` name them. Whoever is told where the cast was aimed
  hears each of these on its moment. Whoever is not hears the blast where and when it deals its
  damage, and of a spell that strikes again and again each strike, however many there are. That is
  less than in the game, for want of facts: see the known gaps. A spell that winds up on its caster
  is no longer heard once its effect there is gone, for then the caster has fallen or has called it
  off. No view tells of what is under way. So what a viewer was told of a cast is kept until the
  session ends: a meteor is heard to roll on from where it is, and a blast on its moment, once a
  client that fell more than three seconds behind a match has caught up, a recording was taken back,
  or it is watched from the same side again. What one viewer was told is never given to another:
  neither to the other side nor to or from whoever watches both. A session that is left takes all of
  it along. The Reconnect button opens a new one, which takes the seat back and knows of no cast. A
  connection that broke and was made again by itself goes on with the same session.
- **Where it is.** Stock puts some sounds of a cast on the ground. The aim of an enemy is
  withheld, and a spell without one, such as a Shadowraze, tells no spot. Such a sound is heard
  where the aimed unit stands, or else the caster.
- **Who hears it.** `project_tick` grants an emitter to every unit in the viewer's own view, and to
  every missile that has a sound. Nothing else can sound. What was seen to fall can be heard there
  for ten more seconds, so the last blow and the last words are whole. A frame only moves those
  emitters. Purse, bag and refusals go to the player alone. The far end of an enemy's teleport is
  heard only where the viewer has eyes on it. Stock keeps twelve cues of a spell to the side of its
  caster: the warning of a Light Strike Array, a Torrent, a Ghostship, a Nether Blast, a Sun Strike,
  a Firestorm and a Pit of Malice, and the first sound of a Dark Pact, an Epicenter, a Powershot and
  a Global Silence, of which the other side has one of its own. This was heard from build 7029 with
  a hero on either side, so an enemy is not to hear these, whatever more it is told one day. The
  rows `result:allies`, `phase:allies` and `result:enemies` do the same. What follows is for
  everyone. Whoever watches both sides hears what the caster's side does.
- **What a pointer is answered with.** Nothing, unless the style of the control names a sound or the
  control does something that has one. In build 7029 a hero card sounds as the pointer comes, a
  small button as it is pressed, a page of the menu and the shop as they open. No control sounds
  as it is let go of, or for being a button. A style that names one sound for a pointer above a
  control and another for a press is heard again as the button is let go, but no stock control has
  two.
- **Voices.** The stock rules pick each line. They are told what the client knows of the moment:
  the time, the health of the speaker, whom the line is about, on whose side the target of a cast
  is and what dealt the blow. A hero answers one order at a time: a line, one second, then the
  three-second pause stock shows between answers. Asked for what it cannot do, it is calm the first
  time and loses patience the sooner it is asked again. Every hero in sight says a word a second
  and a half after the horn, when the server of the stock game calls for one. In a demo it calls
  for none. The announcer queues its news and drops what is six seconds old. A pause one of its
  lines asks for holds back that line alone. A match takes its voices with it, for the next has
  speakers of its own.
- **Score.** The stock director event gets the state of the match through its own controls. The
  client's own trigger for battle music is closed code. Here four heroes trading blows near the
  player within four seconds start it, once a minute at most.
- **Faces.** The line that sounds moves the vertices of its speaker through the flex rules of the
  model, in the world and on the portrait.

Known gap: an enemy hears less of a spell than in the game. This is not how it should be. In build
7029 both sides hear all of a spell but the twelve cues above. Here the server does not tell the
other side enough to play it. The facts that are missing are listed in `DOTAOSS-NEEDS.md`, and once
they are told these are to be heard:

- The wind-up of a spell. An enemy is told that one is wound up and not which. Those of a Firestorm,
  a Pit of Malice and an Epicenter stay with the side of the caster even then.
- A Chaos Meteor that rolls and an Ice Vortex that pulls. An enemy is not told where they are.
- A blast that strikes nobody. An enemy is told of no more than the damage that one deals.

Other known gaps: nobody tells of a cast again. A client that comes to a match in the middle, be it
for the first time or in a new session, or a recording that is taken to a moment whose casts it has
not played for this side, therefore does not hear a meteor roll, a vortex pull or a blast come that
were cast before, and an enemy that burns already hears the meteor land once more. So it is after
every change to a side that has not been watched until then. Of a recording, the feed reads the
ticks from the last keyframe on, but hands on none before that moment. Of the meteors that a talent
adds, and of the strikes of Cataclysm, one is heard. The end of a Kinetic Field and of an Earth
Splitter is not bound. The stance that Kez takes and whether Morphling replicates or returns are not
told, and are silent. So is the music of Largo's songs, for none tells which he plays. A Chakram is
heard at its thrower and a Black Hole at Enigma. A few spells have a sound for each form that they
take, and only one of those is bound, such as that of Dragon Tail out of dragon form. Most sounds of
an ability's impact are not bound yet. `calc_distant_dsp` has no filter, so a few far sounds play
without their muffling. `ui_startup` music and gank music are not played. The client has no order to
sell an item yet, so the sound of a sale is bound and never heard. Nobody tells a client that a
purchase was an expensive one or that a death ends in a reincarnation, and the lines for those stay
unsaid. The interface raises the sounds that stylesheets name, and not those in an action of a
layout. No layout of a pack has such an action.

## Integration

- CPAL lives in `gemdota2_native` and the Wasm output adapter in `gemdota2_web`. Audio logic and the offline mixer have no device dependency.
- Mount dota before core. `Cooker::load` follows
  `soundevents/soundevents_manifest.vrman` and explicit overrides in order.
  `npc` reads GameSoundsFile and VoiceFile. `Routing::read` takes soundmixers
  and main VMIX bytes. Load the selected `Book` includes and sound scripts.
- `Bindings::read` visits NPC includes, shared abilities, items and evidence.
  `load` resolves the entire install for audit. For match cooking feed chosen
  animation markers and stylesheets, then `resolve` against mounted
  content. `Catalog::compile` takes the graph, routing and selected roots,
  including `Bindings::roots`, `Book::events` and `Scape::events`. Hold IDs
  within one catalog and epoch. Register the returned hooks with `bind`.
- Join live simulator IDs per namespace via `Hooks::registry`. A missing ID
  differs from an ID with empty roles. `fire_at` supplies independent authorized
  caster, target and world positions. Never fill an absent origin from another
  layer. Use `unit` to suppress table roles owned by the chosen sequence,
  `fire_marker` at unsuppressed marker deadlines and `cancel` on stop-on-change.
  `panel_sound` resolves the UI's actual style edge. `enter` and `cancel` use
  one key per ambient placement.
- `AudioEngine::new(catalog,epoch,perspective,seed,sample,game)` starts at 1×.
  Time uses absolute 48 kHz stereo frames, or signed `GameTime::ticks(tick,
  phase_q16,hz)` / microseconds. `set_rate` holds game deadlines and restores
  the previous mix after pause. UI stays on output frames. `Point` uses
  thousandths of a world unit. `project` replaces the complete disclosed view.
  `submit_group` requires every member. `set_listener` moves only the camera.
- `submit`, `cancel`, then `advance(until,&media)` commit [sample, until).
  Same-sample cancellation wins. A `Key` identifies occurrence, role, marker
  and layer. Set only disclosed music inputs with `set_control` in millionths.
  Drain ordered commands and receipts independently. On `Waiting` publish
  media at a recorded cut or call `decode_failed`. Late clips skip missed time.
- `register_book`, then `speak` with a typed `VoiceEvent` or `respond_ranked`
  with disclosed criteria. Priority is a byte, ties keep order. Player, team,
  enemy and spectator grants are explicit. Orders require the local speaker.
  Resolve `drain_replies` with fresh target facts. `face(subject)` shares the
  voice cursor for portrait and world. `Face::sample` emits expression, viseme
  and normalized morph contributions using `Phonemes::read`.
- `record_kill` requires ordered public real-death credit and signed game time.
  Only call `begin_kill_history` for a complete feed. `announce` applies the
  selected VRR book. History across an incomplete baseline stays unknown.

## Trigger ledger

`cargo run --release --example fact_coverage -- PATH_TO_IDS_TXT` produces a row
per live simulator ID with declared behavior, each resolved role and origin,
explicit silence, missing and ambiguous event references.

Measured on build 6997:

| Simulator space | Keys with a direct role / live keys |
|---|---:|
| Hero | 127 / 127 |
| Unit | 292 / 323 |
| Neutral | 61 / 61 |
| Ability | 642 / 926 |
| Item | 124 / 365 |
| Effect | 27 / 1,076 |

These counts include non-cast roles. Among definitions with point, unit,
no-target, toggle or vector behavior and without PASSIVE, 94 ability IDs
and 19 items lack a direct binding. An absent binding does not imply silence.
Among heroes, table programs resolve 125 attacks, 98 pre-attacks, 65 projectile
impacts and 42 deaths before selected animation markers. Empty attack markers
still require the appropriate disclosed attack variant.

- Stock scripts contain 128 enabled heroes, 1,323 distinct hero abilities, 675
  shared definitions, 566 items and 359 units. Only 545 hero abilities and
  two items declare AbilitySound. 20 referenced names are absent
  from all 955 resources (111,202 distinct names). Three nested manifest
  references are unavailable (Dark Carnival act 2, test, staging). The cook
  covers 23 named local actions, 6 ping kinds and 9 rune activations. The
  independent marker scan linked 334 distinct names. Counts by definition
  include non-live rows and differ from the simulator registry above.
- `data/bindings.tsv` distinguishes observed activations, conditional outcomes,
  interface bindings and ambiguous candidates. `data/replay_6997.tsv` adds
  456 bindings. `python3 tools/verify_witnesses.py data/replay_6997.tsv DUMPS`
  confirmed 30,530 starts across 38 public matches in both directions on
  match, tick, multiplicity and emitter class/role or world origin. This is
  observational evidence. Only projected audiences grant playback. The audit rejected an
  aggregate-only Centaur movement match.
- `data/edges_742a.tsv` holds what 324 public matches of patch 7.42a and the installed game say of
  casts, wind-ups, impacts and lifetimes. The method that made it finds 404 of the 408 casts and
  uses of `replay_6997.tsv` by itself, 403 of them at the same emitter. A `quiet` row names an
  active ability or item that was used often and started nothing: Power Treads in 121,574 uses.
  `sound_audit.rs` of the cooker holds the whole roster against the install.
- 1,908 layouts and 1,944 styles reference 173 resolved UI events. The 128
  models carry 6,633 PlaySound, 30 position, 74 stop, 189 attack, 5 backstab
  and 449 speech markers. Both soundscape scripts yield 100 definitions and
  487 entries. The phoneme table contains 31 keys and 48 rows.

## Simulator gaps

All rows require event-time audience, an ordered occurrence key, permitted
spatial precision and unpaused game time, including skipped ticks. Unknown
or redacted information stays unknown. Never send asset choices to the wire.

| Trigger needing a fact | Minimum missing gameplay input |
|---|---|
| Cast windup, cancel, channel, toggle, recovery | Action/parent ID, public inflictor through recovery, phase edges and reasons, progress, rate/hold, origin and disclosed aim. AbilityCast already gives commitment |
| Contact, latch, return and release | Flight and action keys, each contact with point, permitted victim and outcome, reversal and release separately from terminal impact. Hook illustrates all four |
| Per-strike, pulse or reaction | Actual strike ID, caster/inflictor, resolved spot or recipient and ordered time for each application, including empty-area explosions and passive activations |
| Zone and modifier loops | Stable side-local IDs, application, refresh, activation, dormancy, pulse, removal and end reason, authorized age on reveal, independent lifetime for overlapping fields |
| Paired and outcome cues | Locked participants and roles, relation result, winner/reward, rebirth or destruction, failed vs killing cast. Death credit alone cannot decide Duel, Supernova or Culling Blade |
| Attacks and locomotion | Swing ID, real windup, release-to-strike/flight link, impact including zero damage, attack class/variant, cancel, motion/forced movement and template identity for missing unit aliases |
| Death, last hit, spree, first blood | Real death vs removal, death pose origin and inflictor, victim and credited seats or explicit shared credit, public first-blood award. Use existing per-recipient gross awards |
| Purchases and inventory | Applied skill/slot, purchase vs cheat grant, ordinary pickup, consumption vs gifting, confirmed drop, transfer or ownership change and recipient. ItemUsed gives commitment, ItemProc needs the precise reaction distinction when outcomes differ |
| Item and teleport positioning | Authorized use origin and destination, channel identity, cancellation, affected target role and outcome. Do not compare old and new transforms |
| Announcer, objectives, music | Threat start/end, structure deny, courier team, disclosed smoke termination cause. Use explicit match winner, clock/phase, buyback, boss, scan and public credit edges |
| Contextual speech | Public target, cast cause, form, stolen-spell status, latched subject, multicast and strike count when a VRR criterion needs them. No cached hidden values or inferred combat results |
| Reconnect or perspective change | Baseline identity and continuity, per-field grants and authoritative game time. A rendered fog mask never grants sound |

Unresolved names, missing hooks for disambiguated triggers, UI behavior,
ambient placement, streak windows and score policy remain client evidence work.

## Output and memory

- Create `Mixer::new(catalog.routing().clone(),epoch,sample)` and
  `DeviceSupervisor::new(mixer,capacity)`. From the dedicated producer call
  `produce_streaming` with the committed horizon, retaining the command suffix
  after `consumed`. Offline `Mixer::pull` accepts any block size with resident
  media. For streams call `Media::prepare` in blocks of up to 512 frames.
  Restore paired engine/mixer checkpoints after failure. On epoch change
  rebind books and reanchor. The reader stays attached.
- `DeviceSupervisor::forecast` fills the ring behind what is final. A copy of the mixer
  goes on without new commands, and what `produce` mixes next takes the place of that. The
  client keeps 64 ms final, so a press is heard about that much later, and 171 ms in all, so
  a frame may come that late unheard. If a device has begun to play a forecast that did not
  come true, sound turns from it over 5 ms. It fades as long where a forecast ends. After
  that the voices are moved to where the device is in one step, however far that is. What a
  frame mixes goes on the ring in one piece, so a device is never between new and old.
- A sound waits for the frame that raises it, and starts where the final part ended when that
  frame began. If the frame works for longer than that lasts, some 50 to 60 ms, the sound
  loses the part of its beginning that the device has passed by then.
- `DeviceSupervisor::attach_outlet` is for an output that cannot read the ring. The mixer asks
  the `Outlet` how far it has played in `listen` and before every forecast, and gives it all
  that is to follow after every forecast. It is let go once it answers with nothing.
  Its answer has to grow while a frame is at work. `AudioContext.currentTime` does in
  Chromium, the only browser this was tested in. In one that moves it only between tasks, a
  new sound would start late by as long as its frame works.
- The client counts from what the device has played. The wall clock only bridges the time
  between its periods, and what it gains on the device is taken back once a second.
- `Media::with_budgets` bounds decoded PCM and encoded payload. Transport, decoder
  scratch, metadata, lip curves and output rings are additional. `decode` keeps an MP3
  of up to 512 KiB and cooked samples of up to 8 MiB decoded whole, and pages what is
  longer. `stream` forces paging. Up to 32 streams have eight pages each, of 4,096 frames
  for an MP3 and 5,120 for cooked samples, 320 KiB maximum per stereo window. When the
  voices of one clip need more pages than that, the latest are silent meanwhile, and
  `Meters::stream_starved` counts what they miss. Evict unpinned clips only.
- Native hosts call `NativeDevice::open` or `NativeDevice::open_on`, prime and `play`. On loss call
  `recover` outside the callback and prime the new generation. CPAL negotiated
  stereo at 48 kHz and reopened with a process-local ALSA null configuration.
- Serve `gemdota2_web/audio/device.js` and `worklet.js` together over HTTPS or localhost.
  Call `audioDevice(connect,onStatus)` on the page, where `connect(outlet)` passes the
  `BrowserOutlet` to `attach_outlet`. The page mixes on its own thread, and posts what it is
  given under the frame of the AudioContext it begins at. The worklet plays the newest
  message. It asks for nothing, so nothing can fall behind. It turns from one message to the
  next over 5 ms, from whatever is heard at that moment. The context runs at 48 kHz or is
  refused, and the browser converts that for the hardware. Each message transfers 64 KiB,
  which goes back for the next one. See `examples/browser_probe.rs`.

## Verification

Use `DOTA_DIR` pointing at game/dota with sibling game/core. Install checks
are opt-in. From the workspace root run the following under the host wrapper.

```sh
cargo clippy -p gemdota2_audio --offline --all-targets --all-features -- -D warnings
cargo test -p gemdota2_audio --offline --release --all-targets --all-features -- --include-ignored --test-threads=1 --nocapture
cargo build -p gemdota2_audio --offline --release --example probe_media
cargo build -p gemdota2_web --offline --release --target wasm32-unknown-unknown --features snapshot,deterministic-render --example browser_probe
python3 -B crates/gemdota2_web/audio/probe/check.py
```

`tools/gate extended` runs the last three. Set `AUDIO_TARGET` to the target
directory if it is not that of the workspace. The browser probe requires
Chromium and matching wasm-bindgen. It serves temporary media over loopback and
deletes it on exit.

The initial release acceptance run passed 47 checks. The cooldown fixture had
incorrectly reset its audience to public. Preserving its player recipient made
the focused retry pass, for 48 distinct passing checks. Formatting, strict
Clippy and the Wasm browser-feature check passed. Offline native PCM matched
bit for bit across seven pull sizes for 4,800 stereo frames. Impulse, gain,
phase, pause, rebind, hidden actors, voice 65, overlapping ducks and exact
speech timing have independent assertions. No stored PCM golden.

Native 9950X3D, release with deterministic-render, 240 pulls of 200 stereo
frames and listener updates every fourth pull. Installed Chronosphere voices
and main VMIX. Times in µs, mean / p99, on a shared machine.

| Voices | Start batch | Mix per pull | Projection change | Unchanged advance |
|---|---:|---:|---:|---:|
| 8 | 166 | 61 / 67 | 28 / 42 | 0.08 / 0.24 |
| 64 | 664 | 186 / 218 | 230 / 265 | 0.51 / 0.88 |

Native decode of 32 Axe lines took 22.9 ms total, 715 µs mean and 1,819 µs
p99. The selected five-hero bank held 7,287,260 PCM bytes in 17 clips. Peak
test process RSS was 65,432 KiB including VPK and cook overhead.

The table is from before voices were mixed in spans and silent groups were left out. On one
busy machine that took 8 voices from 77 to 13 µs per pull and 64 from 218 to 45 µs, median,
with the same samples bit for bit.

Headless Chromium with gesture-required autoplay passed forced failure,
trusted retry and rebind. Wasm decoded 32 Axe lines, 3,151,449 scalar samples,
in 52.3 ms. Two 49,152-frame runs spent 38.3 and 34.8 ms producing music
and main VMIX. Last reported quantum 128, queue 2,048, zero starved frames.
The 92 s music track retained 2,963,459 encoded bytes and 262,144 PCM bytes.
Seek, wrap and tail PCM matched a full decode bitwise. The 8× track scenario
pulled 8,192 frames without missed pages or device starvation.

Remaining work includes validating the player path and speaker audiences
against real-client transcripts, phone timing and physical device latency.
57 of 58 operator classes have branches, with partial field support. Distant
reverb, Steam Audio HRTF, pitch shifting and procedural VSND graphs remain gaps.

### Usage-led batches

`tools/rank.py LIVE_TSV DUMPS` streams the 38 hook-audit matches and
ranks previously unbound inputs by occurrences. Candidate counts are
coincidences, never runtime predicates. `data/edges_6997.tsv` contains reviewed
rows. A role with different observed emitters requires the supplied location.
The six batches added 136 roles for 101 keys, covering 82 more ability IDs
and 20 more item IDs. Essence Distiller occurs in both spaces. All 129 distinct
events resolve as installed programs. Seven focused install tests passed,
plus strict Clippy on the changed test and coverage example. Reproduce with
`cargo test --release --features cook,deterministic-render --test audio high_use -- --ignored`.

1. Placement, stance and high-use activations. Ward Dispenser had 1,562 uses
   but only 351 observer and 589 sentry starts with matching casters. Bind
   `Hooks::result` to the actual deployed ward key. Kez's 364 switches gave
   183 Sai and 181 Katana starts. No result means no cue. Tree cuts matched
   all 1,439 Quelling uses, Watcher channel all 700 starts, planted trees
   101/101. Use the specific tree edge **instead of** the generic tree hook.
   Mana Draught matched 118 casters and 7 targets. Essence Distiller has 52
   caster and 37 world starts. Supply each actual origin. Both placement and high-use install checks passed.

Additional gaps require the deployed subtype, the stance entered by a switch,
the causal action and inflictor of a tree change with authorized cut/plant
position, and the actual recipient/point of a mixed unit or ground cast.
Ward mode switches and transfers must not start a placement sound. The 5,242 Power Treads uses,
4,798 courier transfer orders, 4,683 Invoker orb casts, 3,412 Morphling
attribute changes and 1,838 Madstone uses show no unambiguous server sound
in this audit. Verify local UI/audio with controlled captures before binding.

2. Hit, heal and proc roles. For `Damaged` and `Healed`, use the explicit
   inflictor and the projected source/target, once per delivered occurrence.
   The trace ranking includes 5,426 Battle Fury, 4,278 Tormenter reflect,
   2,651 Great Cleave and 2,161 Quill damage records. Counts measure gameplay
   occurrences. A Tormenter aura tick alone does not identify
   a reflection. Repeated targets never manufacture a group pulse.

Additional gaps need a primary reaction ID and direct victim separate from
secondary physical/magic splash (2,048 gauntlet damage records), an ordered
chain ID with initial hit versus bounce and current recipient (1,497 Maelstrom
damage records), single resolved pulse with actual point/actor for each
Trample step, Shield Crash landing, Pulverize slam, Frost Shield tick and
Roshan slam, and a disclosed persistent area emitter for Acid Spray. An
anonymous emitter never inherits the caster or victim position.

3. Hero and neutral phases, casts, summon and zone origins, toggles and
   terminal hits. Every new event resolved to a nonempty installed program
   with clip references. Four focused install checks and strict Clippy passed.
   Registry movement by batch was +3 / +9, +23 / +4 and +35 / +1 for abilities /
   items respectively. These are **binding** counts. They include roles
   awaiting the specific facts below. Ward Dispenser, Berserker’s Sabatons,
   Kez switch and Morphling replicate have no unconditional route.

Additional gaps require exact phase starts (including neutral windups),
teleport origin and destination on the same channel key, per-cast resolved
strike position including Shadowraze without a victim, linked summon or thinker
position and lifetime for turret, creature, bomb, tornado and area audio,
explicit return, discharge, detonation and shield application edges, and
caster vs target origin for each gaze or dispel layer. Supply toggle direction,
resulting replicated/restored form, actual creep vs hero recipient and
ability mode. Use the public loadout for cosmetic replacement. Never pick a
cosmetic solely because a replay heard it.

4. Attack reactions and class-specific outcomes added 10 ability IDs and
   5 item IDs. The focused install test and strict Clippy passed. All 121
   reviewed rows reference 114 stock events with clips. Only 251 of 3,575
   Retaliate damage rows coincided with the target cue on a matching actor.
   Require the disclosed hero reaction. Generic damage cannot trigger it.

Additional gaps require the actual crit, bash, retaliation, pierce, armor
reduction or slow proc with strike, inflictor, affected subject and effective
attack class at impact. Use `AbilityCrit` for the credited strike, `AbilityProc`
for a passive that went off by itself, such as a bash, and `Healed` for each
attributed heal. Supply the actual horn team and world location, and distinct
roll-up and release action keys. Deduplicate any parallel modifier notification
of the same occurrence.

5. Installed loops added 2 ability IDs and 1 item ID. The traces show the
   gameplay lifetimes only. `Evidence::Installed` and the `fact:` prefix
   distinguish these from observed sound starts. Stock decode and strict
   Clippy passed. Duplicate submissions produced one start at sample 0 and
   losing disclosure produced an immediate stop at sample 200 for each.
   The ranker now reads the actual positive `e_channel` record and counts a
   candidate role at most once per fact. A Lion trace excerpt checked both.

Additional gaps require `EffectStart` for Rot on the caster only, and for each
Radiance debuff on its target. Supply a distinct lifetime key per instance,
source inflictor and active/suspended state. The 14,401 Rot and 8,791 Radiance
damage records never restart the loops. Mana Drain needs one `ChannelStart`
with the authorized emitter. Cancel each key on actual end or loss of grant.
The precise client emitter and audience still need a controlled capture.

6. Four neutral abilities and five manual release or toggle IDs. Dark Troll
   ensnare was cast at tick 27278 and applied at 27282 in 9107079036. Raise
   Dead had three caster starts at tick 11732 in 9105888027. Use one key per
   actual summon. Supply Harpy’s first target and Thunderhide’s slam pulse.

Additional gaps require the successful summon list, actual net application
time, first chain contact, slam emitter, resolved Largo toggle direction
and committed release or stop with parent action ID, caster and permitted
projectile point. Onslaught, Sharpshooter, Dive, Sun Ray and Largo already
have equivalent modifier routes. Share one key and deadline when both facts
describe the same occurrence. The focused test checks exact layer count and
origins. Never infer a release from a missing modifier or a phase end.
