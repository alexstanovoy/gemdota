# Assets · runtime schema, pack and cache

Offline VPK coverage evidence (`coverage/*.tsv`, `ABSENT.tsv`, `tools/verify_absence.py`) and offline cooker probes live in [gemdota2_cooker/LANE.md](../gemdota2_cooker/LANE.md).

## Integration

- `gemdota2_assets` is the pure-Rust (`#![forbid(unsafe_code)]`) runtime reader shared by native and `wasm32`. Enable `cache` for native disk CAS storage; offline cooking lives in `gemdota2_cooker`.
- Select `Compression::tier` or `Cache::open_for_compression` from the GPU adapter's advertised texture formats before fetching a root (`bc` on desktop, `astc`/`etc2` on mobile). `Texture` stores all mip levels contiguously (`mip0 || mip1 || ...`) in 16-byte-aligned `AlignedBuf` memory; `Texture::upload().take(&mut byte_budget)` borrows block rows directly.
- Pack v13 uses one unified Content-Addressed Store (`store/current.json`, immutable `roots/<b3>.gd2m`, immutable logical bundles `blobs/<b3>.gd2b`) for both native disk and static HTTP/OPFS delivery. Manifest open checks `FORMAT_VERSION`, `SCHEMA_VERSION`, and recursive structural `SCHEMA_SHAPE` before body decode.
- Native opens `Cache` and loads bundles off-thread via `Cache::load`; browser hosts fetch immutable `blobs/<b3>.gd2b` in a Web Worker pool with OPFS caching and hand decoded `GD2FLAT` buffers to `Pack::decode_parts` / `Pack::decode_flat`.
- Resolve `pack.key(link)` or enumerate `keys::<T>()` / `keys_in::<T>(range)`. Publish completions via `Assets::publish` (or report failures via `Assets::failed`) on the host thread, driven by `Loader` (`sync_wants`, `poll_jobs`, `complete_for_epoch`). `Assets::get` borrows `Ready`, reports `Pending`, or names a `MissingReason`.
- `Model::levels` and `visible` use authored masks. Model positions retain 16 fractional bits in compact or wide storage (`positions.get(i)` / `position_q16(i)`). Weights sum to 32768 across both sets. `Mesh::face` holds sparse deltas and checked flex programs. `Model::cloth` maps PHYS controllers. Pass linked `SourceModel.bytes` to animation.

## Verification

- Run `cargo test --profile test-release -p gemdota2_assets --all-features` for runtime ABI (`G47`), codec, fuzz, cache, and loader tests, and `cargo test --profile test-release -p gemdota2_cooker --all-features` with `DOTA_DIR` for install-backed cooking and `G45` bucket budget audits. No generated packs or game files are tracked.
- Historical build-6997 delivery sizing notes live in [DELIVERY.md](DELIVERY.md) and [PIXEL.md](PIXEL.md).
