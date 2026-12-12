# DotaOSS client

| Implemented | Check |
|---|---|
| Rust 2024 workspace, monotonic clock ports, shared scene keys, sourced scenario expectations | Targeted Clippy and `regressing_port_never_rewinds_the_clock` passed. |

Next up are playout, ordered event ingress, the real server scenario and the scene/audio boundaries. See [integration](INTEGRATION.md) and [simulator needs](BOTA-NEEDS.md).

No lane commits merged yet. No rendered frames or device measurements. Both 240 fps here with deterministic-render and 15 fps in Pixel 10 Chrome remain unverified.

**Owner decision** During a stall, target the last displayed binding and reject changed or revoked targets on issue. Recommended until measured against the reference client.

Run `tools/precheck` after sourcing the unit environment for final acceptance. It checks sources, resolved graphs, formatting, Clippy, scenarios, wasm and product guards.
