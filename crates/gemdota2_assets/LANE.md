# Assets · runtime schema, pack and cache

Offline VPK coverage evidence (`coverage/*.tsv`, `ABSENT.tsv`, `tools/verify_absence.py`) and offline cooker probes live in [gemdota2_cooker/LANE.md](../gemdota2_cooker/LANE.md).

## Integration

- The default reader supports native and wasm. Enable `cache` for native disk storage; offline cooking and the replay probe (`match_assets`) live in `gemdota2_cooker`, while the wasm browser range probe (`web_load`, behind `web-probe`) stays in `gemdota2_assets` as a target-specific development dependency. Keep workspace dependency and lint tables at integration.
- Select `Compression::tier` before requesting a device or URL. Desktop requires BC. Mobile prefers ASTC and then ETC2. The latter uses RGB only when every retained mip, layer and face is opaque. `Texture::upload().take(&mut byte_budget)` borrows block rows. Respect packing, sRGB, storage vs display size, volume slices and sprite rectangles. BC6H needs an HDR-capable tier.
- Open `gemdota2_cooker::Install`, set `with_core` for shared resources and `overlay` for the map. Read-only VPK reads check CRC. Fingerprint each immutable installation root once off-thread with `install_digest`. `Plan::identity` also covers cooker sources, Cargo inputs, compiler, mounts, selected roots, mip skip and tier.
- Use `Catalog::read` and `add_map` for templates. Narrow map origins via `world_origin`. The host supplies the disclosed form and equipment. Pass `Cosmetics::assemble` to `plan.appearance` for one shared body, portrait, bone map and ordered visual changes. `plan.world`, `particle` and `layouts` follow authored dependencies. Particle order and repetitions remain in the VPCF.
- On a native `Cache::open` miss, `plan.cook` then `cache.store` publish the index after shard validation. On web, `Encoded::write_web` produces a file and manifest. Pin the manifest and identity. Fetch the index, then `pack.closure(key,epoch)` ranges. Check HTTP 206 headers and length before reading bodies. Serve identity-encoded bytes.
- Resolve `pack.key(link)` or enumerate `keys::<T>()`. A worker calls `cache.load` or `WebPack::decode`. Stamp the result on the host and call `publish` or `failed` at that event. Use a fresh epoch after cancellation. `get` borrows Ready, reports Pending or names a Missing reason. Suppress missing `surface` bindings.
- `Model::levels` and `visible` use authored masks. Do not assume switch values are camera distances. Model positions retain 16 fractional bits in compact or wide storage. Use `positions.get(i)` for wide coordinates and `position_q16(i)` for checked render conversion. Weights sum to 32768 across both sets. `Mesh::face` holds sparse deltas and checked flex programs, including the five-input N-way ramp. `Model::cloth` maps PHYS controllers. Pass linked `SourceModel.bytes` to animation. Older PHYS can omit the first position-driven node.

## Verification and costs

[Pixel 10 plan](PIXEL.md) proposes a 2,048 MiB ceiling. Expected live allocations are 1,753 MiB ASTC and 1,946 MiB ETC2 after dropping uploaded CPU texture copies and streaming the measured 360 MiB audio set. These steps still require host and renderer work and physical-device validation.

- Run `cargo test --release -p gemdota2_assets -p gemdota2_cooker --all-features` with `DOTA_DIR` for the full runtime + install-backed cooker test suite. No generated packs or game files are tracked.
- [Full match delivery](DELIVERY.md) covers the ten-player replay, per-tier memory, LOD chains, boot budget and measured HTTP range loads. Full texture blocks were 974.50 MiB BC, 777.21 MiB ASTC and 969.68 MiB ETC2. Chromium ran on the workstation.
- Earlier five-hero CPU probe `cargo run --release -p gemdota2_cooker --example asset_cost -- 2 14 41 104 110` took 439 ns/frame median for resident key lookups and first-LOD triangle counts across 31 models. It excluded rendering.
- Next verify on a physical Pixel with GPU uploads and actual presentation, and reconcile the listed unresolved inputs with domain readers. No fabricated replacements.
