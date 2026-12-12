# Assets

The default build reads packs on native and wasm. Enable `cook` on the native importer. For integration, inherit workspace lints and move the standalone dependencies to the workspace, including the pinned heatel and heatel_dota paths.

## Integration

1. Select `Tier` with `Compression::select` before device creation or download. `cook::Install::open(DOTA_DIR)` mounts the main VPK. Optional `overlay` packages take priority. `read` verifies CRC. `resource` lends the original compiled block table.
2. Fingerprint the immutable install once off-thread with `install_digest`. `Plan::identity(&install, digest)` also covers cooker sources, Cargo inputs, compiler, mount order, roots, top mip skip and tier. Use the same identity on web and native.
3. `Catalog::read` resolves hero includes and unit BaseClass. `add_map` adds active placements. Narrow raw Q48.16 map origins through `world_origin`. One map trigger exceeds Q16.16. The host selects the disclosed template and loadout. No gameplay inference.
4. Feed `Cosmetics::assemble(&install, template, selections, &mut plan)` to `plan.appearance`. The body, portrait, persona, equipment, bone maps and style-filtered modifiers are shared. Activate changes only from authorized facts. `Plan` also accepts individual models, materials, textures and original domain resources. `plan.particle` follows VPCF references, including snapshots, models, materials and textures with sprite sheets. Repeated child declarations remain in the original VPCF.
5. On a native `Cache::open(expected)` miss use `plan.cook`, then `cache.store`. The index is published after every shard passes validation. On web, open the index with `Pack::open`. `pack.key(link)` and `keys::<T>()` produce typed handles. `pack.closure(key,epoch)` lists the required shards.
6. Create `Assets::new(&pack, epoch)` per feed. A loader calls `cache.load` or fetches each request by digest and exact length for `pack.decode`. The host stamps the result. Call `publish` or `failed` at that event, with a fresh epoch after cancellation. `get` borrows Ready data, reports Pending or names a Missing reason. Suppress missing `surface` bindings.
7. Use `Model::levels` and `visible` with authored masks. Switch values have no verified camera-distance interpretation. Positions are Q16.16 inches and joint weights sum to 32768 over both sets. `Mesh::face` holds sparse deltas and checked flex programs. `Model::cloth` maps nodes to bones. Pass linked `SourceModel.bytes` to animation for full ASEQ and PHYS.
8. `Texture::upload().take(&mut byte_budget)` borrows whole rows. Respect storage vs display size, packing and transfer. BC passes through. ASTC uses 4×4 for UI and heroes, 6×6 for world. ETC2 RGBA retains alpha. Unsupported HDR mobile and volume inputs return errors.

## Evidence

Focused release tests with `--features cook` and DOTA_DIR exercised build 6997. No game files or generated packs are stored in this repository.

| Check | Result |
|---|---|
| VPK, NPC, map | 18,683 VMDLs, 127 enabled heroes, 194 distinct unit models, 3,119 placed models |
| Model and deformation | 531,687 / 335,170 default triangles, 1,112 attachments, 121 morph bodies, 9,362 PHYS nodes on 99 bodies |
| Appearance | 580 default wearable models in stock order. Axe default gear, style, rig swap, persona and portrait. Faceless Void complete default closure |
| Materials and textures | Axe BC bytes and upload chunks, independent mobile decode per channel, missing texture census |
| Effects | Hook, Chronosphere, Supernova egg, Duel ring and victory yielded 5, 22, 20, 23 and 6 distinct systems. All references in those closures resolved. |
| Format and cache | Deterministic order, truncation, corruption, mixed shards, late epoch, stale identity, atomic admission and repair |

`cargo run --release --features cook --example asset_cost -- 2 14 41 104 110` on schema 2 before particle closure expansion, Linux, 9950X3D, full BC, five default loadouts. Thread CPU time, 5 × 100,000 iterations. Median **440 ns/frame** (411–480 ns) for typed resident lookup and first-LOD triangle counts across 5 appearances and 31 models. No GPU or full frame measured.

| In-memory probe | Cost |
|---|---|
| Cook including install tables, excluding full install digest | 1.192 s CPU, 425 MiB peak process RSS |
| Index and two shards, 308 ready, zero missing | 14,802,177 bytes stored, 28,948,146 bytes raw |
| Decode and publish | 48.0 ms CPU, 29,297,155 bytes decoded including 17,284,632 texture bytes, excluding allocator and index |

Next checks cover pack misuse, complete integration and native/wasm acceptance. The host owns scheduling, graphics and device measurements.
