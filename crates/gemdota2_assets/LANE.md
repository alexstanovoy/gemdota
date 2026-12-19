# Assets · schema 6

## Coverage on build 6997

**498,775 / 499,037 checks passed.** Each TSV names the failed inputs and reasons. A shared dependency may fail several checks. The denominator includes unused and event content, and counts a name once per domain and class. These checks establish importability, not activation or visual parity.

| Domain | Passed / checked | Evidence and gaps |
|---|---:|---|
| [Roster](../gemdota2_cooker/coverage/roster.tsv) | 9,880 / 9,880 | 127 default hero closures, 580 wearable models, 39 creep, 67 neutral and 40 building templates, 175 other unit templates |
| [Active map](../gemdota2_cooker/coverage/map.tsv) | 20,129 / 20,129 | 1,037 models, 17,017 placements including 11,925 aggregate fragments, 13 terrain materials, grass |
| [Other variants](../gemdota2_cooker/coverage/variants.tsv) | 13,568 / 13,593 | 2,569 / 2,578 complete models including 123 / 124 lane creeps, 66 / 66 neutrals and 627 / 629 structures. Seven absent material paths |
| [Particle inputs](../gemdota2_cooker/coverage/effects.tsv) | 186,937 / 187,037 | 83,771 / 83,771 definitions through the client decoder. 83,697 complete inputs. One installed developer snapshot lacks its hitbox string table |
| [Images](../gemdota2_cooker/coverage/images.tsv) | 47,441 / 47,441 | 47,046 raster images through the BC cook, 394 vector sources and one image material |
| [Documents](../gemdota2_cooker/coverage/documents.tsv) | 10,591 / 10,622 | All 1,929 layouts, 1,962 stylesheets and 439 other UI textures. 31 missing image references |
| [Sound](../gemdota2_cooker/coverage/sound.tsv) | 210,229 / 210,335 | All 105,089 original sound files, 956 dictionaries and 14 stacks. 106 unresolved event file references. Legacy wave names use the exact compiled VSND stem. A bank can explicitly bind its own loose add-on recording via `Plan::addon_sound` |

Run `cargo run --release -p gemdota2_cooker --example stock -- --check` with DOTA_DIR. Select affected domains by appending any of `roster map variants effects images documents sound`. `--report` lists misses without writing. `--record` rejects a changed set of stock names and any newly missing asset, even if the total rises. Counts use the main and shared VPKs plus the default map overlay. The roster, map and effects use the actual importers and check dependencies transitively. If a repair exposes new inputs, `--record DOMAIN --add=CLASS=PATH` accepts only working additions and rechecks every old name after excluding them. UI reference and sound-event checks include path resolution.

## Remaining inputs

The 917 original failed checks fell by **655**. Of those, 616 event names used source extensions. Every recovered VSND has the exact stem and a matching MP3 input in REDI/RED2. A loose Conquest sound belongs to its own bank. The other 38 checks recovered through the client particle decoder, wide positions and N-way flex programs. The restored sky card exposed two more working dependencies. The ratchet verified the previous set before admitting them.

[ABSENT.tsv](../gemdota2_cooker/ABSENT.tsv) traces the 262 remaining checks to 167 absent paths affecting 258 checks and one malformed snapshot affecting four. The missing paths comprise 106 sounds, 31 textures, 12 materials, 12 snapshots, four vectors and two models. `particles/dev/placeholder.vsnap_c` declares 900 hitbox string indices at offset 32,400 but has no string table. Its name and status are retained. No placeholder or similar filename resolves a miss.

Run `python3 crates/gemdota2_cooker/tools/verify_absence.py` with DOTA_DIR. The independent scan verifies build 6997, fingerprints the directory trees in 747 VPK indexes (455,900 entries) and the names of 5,619 loose files under game, including core, language packs, maps and add-ons. It checks folded exact paths and applicable source spellings. Counts per absent path follow the recorded dependency chain. Use `--record` only after a coverage update.

## Integration

- The default reader supports native and wasm. Enable `cache` for native disk storage; offline cooking lives in `gemdota2_cooker`. Replay and browser probes use target-specific development dependencies. Keep workspace dependency and lint tables at integration.
- Select `Compression::tier` before requesting a device or URL. Desktop requires BC. Mobile prefers ASTC and then ETC2. The latter uses RGB only when every retained mip, layer and face is opaque. `Texture::upload().take(&mut byte_budget)` borrows block rows. Respect packing, sRGB, storage vs display size, volume slices and sprite rectangles. BC6H needs an HDR-capable tier.
- Open `gemdota2_cooker::Install`, set `with_core` for shared resources and `overlay` for the map. Read-only VPK reads check CRC. Fingerprint each immutable installation root once off-thread with `install_digest`. `Plan::identity` also covers cooker sources, Cargo inputs, compiler, mounts, selected roots, mip skip and tier.
- Use `Catalog::read` and `add_map` for templates. Narrow map origins via `world_origin`. The host supplies the disclosed form and equipment. Pass `Cosmetics::assemble` to `plan.appearance` for one shared body, portrait, bone map and ordered visual changes. `plan.world`, `particle` and `layouts` follow authored dependencies. Particle order and repetitions remain in the VPCF.
- On a native `Cache::open` miss, `plan.cook` then `cache.store` publish the index after shard validation. On web, `Encoded::write_web` produces a file and manifest. Pin the manifest and identity. Fetch the index, then `pack.closure(key,epoch)` ranges. Check HTTP 206 headers and length before reading bodies. Serve identity-encoded bytes.
- Resolve `pack.key(link)` or enumerate `keys::<T>()`. A worker calls `cache.load` or `WebPack::decode`. Stamp the result on the host and call `publish` or `failed` at that event. Use a fresh epoch after cancellation. `get` borrows Ready, reports Pending or names a Missing reason. Suppress missing `surface` bindings.
- `Model::levels` and `visible` use authored masks. Do not assume switch values are camera distances. Model positions retain 16 fractional bits in compact or wide storage. Use `positions.get(i)` for wide coordinates and `position_q16(i)` for checked render conversion. Weights sum to 32768 across both sets. `Mesh::face` holds sparse deltas and checked flex programs, including the five-input N-way ramp. `Model::cloth` maps PHYS controllers. Pass linked `SourceModel.bytes` to animation. Older PHYS can omit the first position-driven node.

## Verification and costs

[Pixel 10 plan](PIXEL.md) proposes a 2,048 MiB ceiling. Expected live allocations are 1,753 MiB ASTC and 1,946 MiB ETC2 after dropping uploaded CPU texture copies and streaming the measured 360 MiB audio set. These steps still require host and renderer work and physical-device validation.

- 40 release tests passed. Native Clippy with warnings denied and the wasm probe check passed. Run `cargo test --release --all-targets --all-features` with DOTA_DIR. No generated packs or game files are tracked.
- [Full match delivery](DELIVERY.md) covers the ten-player replay, per-tier memory, LOD chains, boot budget and measured HTTP range loads. Full texture blocks were 974.50 MiB BC, 777.21 MiB ASTC and 969.68 MiB ETC2. Chromium ran on the workstation.
- Earlier five-hero CPU probe `cargo run --release -p gemdota2_cooker --example asset_cost -- 2 14 41 104 110` took 439 ns/frame median for resident key lookups and first-LOD triangle counts across 31 models. It excluded rendering.
- Next verify on a physical Pixel with GPU uploads and actual presentation, and reconcile the listed unresolved inputs with domain readers. No fabricated replacements.
