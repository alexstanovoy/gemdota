# Match delivery · build 6997

```sh
# Run from the crate in the queue with DOTA_DIR, GEMDOTA_REPLAYS, Chromium and wasm-bindgen 0.2.130
tools/measure.sh target/delivery
```

The fixture reads all ordinary and sign-on packets of replay 9107999222. Only the file working set enters this probe. The client receives no demo decisions. Included inputs are the ten default loadouts, every unit model in the catalog, all active map nodes, prop and terrain dependencies, grass, map emitters, observed and precached effects, referenced sound event candidates, hero voice and game banks, stacks, and stock HUD layouts, styles and images. This covers the whole recording with a conservative HUD and unit set. It does not simulate visibility, audio playback, trigger selection or peak simultaneous GPU usage.

## Historical schema-5/6 baseline measurements on the development machine

*(Historical reference measured on legacy schema 5/6 HTTP range delivery before Pack v13 unified CAS logical bundles; see workspace transition benchmarks `tools/bench_transitions.py` for current Pack v13 native Vulkan and browser WebGPU timings.)*

Measured on schema 5. Schema 6 adds a position-width tag to vertex buffers and supports three additional off-map effect models. The current replay audit still finds 7,629 logical textures and the same single missing sound. See the [Pixel 10 memory plan](PIXEL.md) for the retained and transient allocations.

A fresh wasm worker per tier fetched exact HTTP 206 ranges from a loopback server with no HTTP cache, up to two in flight. Loads include the host pin fetch (215 bytes when measured on schema 5; currently 247 bytes after prefixing the 32-byte cooker fingerprint), range validation, unpacking and publication. File sizes exclude the pin. The 8-resource first-frame pack includes the stock default loading layout, styles, its own three images and regular font. Shared style imagery waits for the HUD. Admission limits are 1 MiB transferred, 2 MiB decoded and 4 ranges. All boot tiers used 3 ranges and 587,508 resident bytes on wasm.

| Pack | Boot file B | Boot ready ms | Match file MiB | Ranges | Match ready s | wasm resident MiB | Texture blocks MiB |
|---|---:|---:|---:|---:|---:|---:|---:|
| BC | 230,979 | 23.9 | 874.94 | 126 | 8.475 | 1,643.65 | 974.50 |
| ASTC 4×4 / 6×6 | 252,177 | 10.5 | 824.07 | 119 | 5.429 | 1,446.36 | 777.21 |
| ETC2 RGB / RGBA | 232,593 | 16.8 | 833.00 | 119 | 7.105 | 1,638.84 | 969.68 |

Desktop Chromium forced each tier for transfer and CPU decode. No physical phone, external network, GPU upload or presentation was measured. Wasm initialization took 9.0 / 1.6 / 5.2 ms respectively before the boot fetch. Resident bytes count decoded allocations and slot storage, including texture bytes, excluding allocator overhead, index, browser copies and GPU objects. Texture sizes are actual encoded lengths over 7,629 logical textures with all mips. Native match decode used 3.60 / 3.25 / 3.39 s of scheduled CPU respectively.

One sample per tier. The first ETC2 run (RGBA throughout) used 1,200.04 MiB of texture blocks. An ETC2-only rerun with `tools/measure.sh target/delivery-opaque etc2` saved 230.36 MiB by omitting the independent EAC alpha blocks only for fully opaque mip chains, including every face and slice. It kept the colour blocks intact. There was no measured load-time improvement. BC and ASTC measurements use the original run.

| Authored LOD bit | Models carrying it | Default triangles | Decoded vertex and index arrays MiB |
|---|---:|---:|---:|
| 0 | 1,310 | 2,287,426 | 160.90 |
| 1 | 1,310 | 2,093,517 | 150.72 |
| 2 through 7, each | 1,199 | 1,836,292 | 134.16 |

Mask alternatives overlap. Count each model once per bit, without multiplying by placements or passes. No camera-distance inference.

## Unresolved inputs

Each load admitted 19,594 resources, one explicitly missing `sounds/weapons/hero/sven/taunt2024.vsnd_c` and zero pending. The offline lookup resolved 191/191 particle root IDs across 8,251 creates and 214/219 sound hashes across 29,096/29,274 starts. Unresolved hashes and start counts are `14e570f2` (81), `534ee464` (2), `6753f9f9` (31), `8ae641dd` (61) and `8efbc484` (3). The absent file belongs to an included bank. No claim that a particular start selected it.
