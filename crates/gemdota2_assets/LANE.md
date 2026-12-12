# Assets

The default build is the platform-independent reader. Enable `cook` for the native importer. The standalone manifest uses the pinned heatel and heatel_dota paths. Move these into workspace dependencies at integration.

- `cook::Install::open(DOTA_DIR)` mounts the main VPK. `mount` accepts another archive. `read` checks CRC. `resource` lends the compiled block table to a domain importer.
- `Identity::new(install_digest, recipe_digest, tier)` binds the full immutable install, cooker sources, Cargo inputs, compiler and texture tier. Hash once at install admission, off the engine thread. The recipe must cover all requested roots and options.
- `Writer` orders typed entries and emits a versioned index plus bounded raw/DEFLATE shards. `Pack::open(index, expected)` checks identity and graph without fetching payloads. Select the tier with `Compression::select` before fetching.
- Resolve `Link<T>` with `pack.key` or enumerate `pack.keys::<T>()`. Use `Assets::new(&pack, epoch)` for one feed. Fetch `pack.request(key, epoch)` by digest and exact length. A worker calls `pack.decode`, the host stamps the result and the engine calls `assets.publish` or `failed` at that event. `assets.get(key)` borrows Ready data, reports Pending or names a Missing reason. Supply a fresh epoch after cancellation.
- Original SourceModel, SourceSound, SourceParticle and SourcePanorama bytes stay intact for their domain readers. No simulator dependencies or game events.

Ran `cargo test --release --features cook --test pack --test install` with DOTA_DIR set. Three pass, including 18,683 VMDLs, real resource blocks, ordering, truncations, stale identity and stale epoch. Pending work covers the model/material/texture graph, appearance, persistent cache, cost and final verification.
