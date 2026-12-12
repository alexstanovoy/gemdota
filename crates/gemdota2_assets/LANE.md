# Assets

The default build is the platform-independent reader. Enable `cook` for the native importer. The standalone manifest uses the pinned heatel and heatel_dota paths. Move these into workspace dependencies at integration.

- `cook::Install::open(DOTA_DIR)` mounts the main VPK. `mount` accepts another archive. `read` checks CRC. `resource` lends the compiled block table to a domain importer.
- `Identity::new(install_digest, recipe_digest, tier)` binds the full immutable install, cooker sources, Cargo inputs, compiler and texture tier. Hash once at install admission, off the engine thread. The recipe must cover all requested roots and options.
- `cook::Plan::new(tier, skip_top_mips)` takes material and texture roots, deduplicates the dependency graph and emits `Cooked` including absent paths. A material retains ordered parameters, attributes and dynamic bytecode. Resolve `pack.closure(key, epoch)` before a load and `assets.surface(&pack,key)` when handling completions. Suppress missing surfaces.
- `Writer` orders typed entries and emits a versioned index plus bounded raw/DEFLATE shards. `Pack::open(index, expected)` checks identity and graph without fetching payloads. Select the tier with `Compression::select` before fetching.
- Resolve `Link<T>` with `pack.key` or enumerate `pack.keys::<T>()`. Use `Assets::new(&pack, epoch)` for one feed. Fetch `pack.request(key, epoch)` by digest and exact length. A worker calls `pack.decode`, the host stamps the result and the engine calls `assets.publish` or `failed` at that event. `assets.get(key)` borrows Ready data, reports Pending or names a Missing reason. Supply a fresh epoch after cancellation.
- Original SourceModel, SourceSound, SourceParticle and SourcePanorama bytes stay intact for their domain readers. No simulator dependencies or game events.

- `cook::texture` accepts the tier, surface class, role and stock mip skip. Original BC blocks stay intact. ASTC 4×4 for UI and heroes, 6×6 for world, ETC2 RGBA for fallback. `Texture::upload().take(&mut byte_budget)` yields borrowed rows. Respect `storage`, `display`, packing and sRGB when sampling. HDR mobile and volume textures currently return errors.

Ran native release tests with `--features cook`, DOTA_DIR set. `pack`, `install`, `textures` `material` and `authored` pass. They check 18,683 VMDLs, ordering, truncations, stale identity/epoch, Pudge MDAT triangle counts, original Axe BC bytes, budgeted upload and per-channel mobile error. The material scenario loads Axe and checks an explicitly missing texture. Next are models, appearance, persistent cache, cost and final verification.
