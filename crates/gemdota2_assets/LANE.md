# Assets

The default build reads packs on native and wasm. Enable `cache` for native disk storage or `cook` for the importer and disk cache. Keep the main workspace dependency and lint tables at integration. The reader accepts schema 5 only.

## Integration

1. Select `Tier` with `Compression::select` before device creation or download. `cook::Install::open(DOTA_DIR)` mounts the main VPK. Optional `overlay` packages take priority. `read` verifies CRC. `resource` lends the original compiled block table.
2. Fingerprint the immutable install once off-thread with `install_digest`. `Plan::identity(&install, digest)` also covers cooker sources, Cargo inputs, compiler, mount order, roots, top mip skip and tier. Use the same identity on web and native.
3. `Catalog::read` resolves hero includes and unit BaseClass. `add_map` adds active placements. Narrow raw Q48.16 map origins through `world_origin`. One map trigger exceeds Q16.16. The host selects the disclosed template and loadout. No gameplay inference.
4. Feed `Cosmetics::assemble(&install, template, selections, &mut plan)` to `plan.appearance`. The body, portrait, persona, equipment, bone maps and style-filtered modifiers are shared. Activate changes only from authorized facts. `Plan` also accepts individual models, materials, textures and original domain resources. `plan.particle` follows VPCF references, including snapshots, models, materials and textures with sprite sheets. Repeated child declarations remain in the original VPCF.
5. On a native `Cache::open(expected)` miss use `plan.cook`, then `cache.store`. The index is published after every shard passes validation. On web, open the index with `Pack::open`. `pack.key(link)` and `keys::<T>()` produce typed handles. `pack.closure(key,epoch)` lists the required shards.
6. Create `Assets::new(&pack, epoch)` per feed. A loader calls `cache.load` or fetches each request by digest and exact length for `pack.decode`. The host stamps the result. Call `publish` or `failed` at that event, with a fresh epoch after cancellation. `get` borrows Ready data, reports Pending or names a Missing reason. Suppress missing `surface` bindings.
7. Use `Model::levels` and `visible` with authored masks. Switch values have no verified camera-distance interpretation. Positions are Q16.16 inches and joint weights sum to 32768 over both sets. `Mesh::face` holds sparse deltas and checked flex programs. `Model::cloth` maps nodes to bones. Pass linked `SourceModel.bytes` to animation for full ASEQ and PHYS. Older PHYS can omit `first_position_driven`. The loader preserves that absence.
8. `Texture::upload().take(&mut byte_budget)` borrows whole rows. Respect storage vs display size, packing and transfer. BC passes through. ASTC uses 4×4 for UI and heroes, 6×6 for world. ETC2 RGB is used for fully opaque chains, RGBA otherwise. Map `Format::Etc2Rgb` to `Etc2Rgb8Unorm` with the same sRGB handling as RGBA. Volume lookup tables retain their slices per mip. Mobile BC6H inputs report an unsupported format.

## Evidence

With DOTA_DIR set, run `cargo test --release --all-targets --all-features`. One integration binary shares immutable inputs. The acceptance run passed 21 tests and exposed a missing partition field on 18 unit models. After the schema fix the affected scenario and a new legacy/current PHYS round trip passed, **23 tests covered**. Clippy with warnings denied and the wasm32-unknown-unknown release reader check passed.

| Check | Result |
|---|---|
| VPK, NPC, map | 18,683 VMDLs, 127 enabled heroes, 194 distinct unit models, 3,119 placed models |
| Model and deformation | 531,687 / 335,170 default triangles, 1,112 attachments, 121 morph bodies, 9,362 PHYS nodes on 99 bodies |
| Appearance | 580 default wearable models in stock order. Axe default gear, style, rig swap, persona and portrait. Faceless Void complete default closure |
| Materials and textures | Axe BC bytes and upload chunks, independent mobile decode per channel, missing texture census |
| Effects | Hook, Chronosphere, Supernova egg, Duel ring and victory yielded 5, 22, 20, 23 and 6 distinct systems. All references in those closures resolved. |
| Format and cache | Deterministic order, truncation, corruption, mixed shards, late epoch, stale identity, atomic admission and repair |

`cargo run --release --features cook --example asset_cost -- 2 14 41 104 110` on Linux, 9950X3D, schema 4, full BC, five default loadouts including particle resources. Thread CPU time, 5 × 100,000 iterations. Median **439 ns/frame** (439–479 ns) for typed resident lookup and first-LOD triangle counts across 5 appearances and 31 models. No GPU or full frame measured.

| In-memory probe | Cost |
|---|---|
| Cook including install tables, excluding full install digest | 1.264 s CPU, 425 MiB peak process RSS |
| Index and two shards, 351 ready, zero missing | 16,248,579 bytes stored, 35,104,868 bytes raw |
| Decode and publish | 56.0 ms CPU, 35,481,871 bytes decoded including 23,303,304 texture bytes, excluding allocator and index |

Next on main, bind the schema 4 graph to the host loader, verify older cloth handling in animation and measure real GPU uploads and mobile rendering. The digest test used a small file tree. The cost probe kept the pack in memory and skipped hashing the 71 GiB installation.

## Stock and web extension

`Encoded::write_web` streams the same index and shards into one range-addressable file. Pin the returned `web::Manifest` with its identity and URL. `Manifest::decode` applies the transfer limit. Fetch `index().header()` then `open` with HTTP status and Content-Range. Check `range(req)` and call `decode` per requested shard. Serve identity-encoded bytes. The separate boot budget allows 1 MiB transferred, 2 MiB decoded, four ranges.

`Plan::world` uses the map overlay and active descriptors to retain scene objects, aggregate fragments, entity placements, grass, per-draw materials and particle placements. Focused range and world tests passed. The default map supplied 17,017 placements, 11,925 fragments and 226 emitters. Coverage and tier measurements follow.

The `stock` example sweeps each domain with one shared import path. Run `cargo run --release --features cook --example stock -- --check` with DOTA_DIR, optionally naming domains (`roster map images effects sound`). `--record` advances checked TSVs only if each previous success remains and the hashed set of names is unchanged. `--report` prints all misses without writing. Scan bounds cover the main and shared VPKs plus the selected map. The scan verified all 127 default hero closures, 580 wearables, 39 creep, 67 neutral and 40 building templates, all 1,037 map models, 13 terrain materials, 47,046 raster and 394 vector images. Volume depth and normalized sound paths are supported. Remaining gaps are listed in `coverage/effects.tsv` and `coverage/sound.tsv`. The effect check uses heatel's strict parser, including 11 rejections before any domain-level normalization. A missing reference in an unused event dictionary still counts. These are asset inputs, with no claim of playback or shader parity.

[Full match delivery](DELIVERY.md) has measured BC, ASTC and ETC2 costs, exact replay inputs, LOD counts and Chromium timings. Use `tools/measure.sh` inside the queue with a fresh ignored output directory. The optional wasm probe checks headers before reading bodies, then runs the same digest and graph checks as native. New shards stop at domain boundaries so fetching a UI page cannot fetch an adjacent audio bank.
