# Cooker · offline VPK importer

## Coverage on build 6997

**498,775 / 499,037 checks passed.** Each TSV names the failed inputs and reasons. A shared dependency may fail several checks. The denominator includes unused and event content, and counts a name once per domain and class. These checks establish importability, not activation or visual parity.

| Domain | Passed / checked | Evidence and gaps |
|---|---:|---|
| [Roster](coverage/roster.tsv) | 9,880 / 9,880 | 127 default hero closures, 580 wearable models, 39 creep, 67 neutral and 40 building templates, 175 other unit templates |
| [Active map](coverage/map.tsv) | 20,129 / 20,129 | 1,037 models, 17,017 placements including 11,925 aggregate fragments, 13 terrain materials, grass |
| [Other variants](coverage/variants.tsv) | 13,568 / 13,593 | 2,569 / 2,578 complete models including 123 / 124 lane creeps, 66 / 66 neutrals and 627 / 629 structures. Seven absent material paths |
| [Particle inputs](coverage/effects.tsv) | 186,937 / 187,037 | 83,771 / 83,771 definitions through the client decoder. 83,697 complete inputs. One installed developer snapshot lacks its hitbox string table |
| [Images](coverage/images.tsv) | 47,441 / 47,441 | 47,046 raster images through the BC cook, 394 vector sources and one image material |
| [Documents](coverage/documents.tsv) | 10,591 / 10,622 | All 1,929 layouts, 1,962 stylesheets and 439 other UI textures. 31 missing image references |
| [Sound](coverage/sound.tsv) | 210,229 / 210,335 | All 105,089 original sound files, 956 dictionaries and 14 stacks. 106 unresolved event file references. Legacy wave names use the exact compiled VSND stem. A bank can explicitly bind its own loose add-on recording via `Plan::addon_sound` |

Run `cargo run --release -p gemdota2_cooker --example stock -- --check` with `DOTA_DIR`. Select affected domains by appending any of `roster map variants effects images documents sound`. `--report` lists misses without writing. `--record` rejects a changed set of stock names and any newly missing asset, even if the total rises. Counts use the main and shared VPKs plus the default map overlay. The roster, map and effects use the actual importers and check dependencies transitively. If a repair exposes new inputs, `--record DOMAIN --add=CLASS=PATH` accepts only working additions and rechecks every old name after excluding them. UI reference and sound-event checks include path resolution.

## Remaining inputs

The 917 original failed checks fell by **655**. Of those, 616 event names used source extensions. Every recovered VSND has the exact stem and a matching MP3 input in REDI/RED2. A loose Conquest sound belongs to its own bank. The other 38 checks recovered through the client particle decoder, wide positions and N-way flex programs. The restored sky card exposed two more working dependencies. The ratchet verified the previous set before admitting them.

[ABSENT.tsv](ABSENT.tsv) traces the 262 remaining checks to 167 absent paths affecting 258 checks and one malformed snapshot affecting four. The missing paths comprise 106 sounds, 31 textures, 12 materials, 12 snapshots, four vectors and two models. `particles/dev/placeholder.vsnap_c` declares 900 hitbox string indices at offset 32,400 but has no string table. Its name and status are retained. No placeholder or similar filename resolves a miss.

Run `python3 tools/verify_absence.py` from this crate with `DOTA_DIR`. The independent scan verifies build 6997, fingerprints the directory trees in 747 VPK indexes (455,900 entries) and the names of 5,619 loose files under game, including core, language packs, maps and add-ons. It checks folded exact paths and applicable source spellings. Counts per absent path follow the recorded dependency chain. Use `--record` only after a coverage update.

## Probes & tests

- Install-backed cooker and runtime asset suite: `cargo test --release -p gemdota2_assets -p gemdota2_cooker --all-features` with `DOTA_DIR`.
- Five-hero CPU probe: `cargo run --release -p gemdota2_cooker --example asset_cost -- 2 14 41 104 110`.
- Replay census & delivery probe: `cargo run --release -p gemdota2_cooker --example match_assets -- "$GEMDOTA_REPLAYS/9107999222_1170877168.dem.zst"`.
- Runtime pack/cache schema notes live in [gemdota2_assets/LANE.md](../gemdota2_assets/LANE.md).
