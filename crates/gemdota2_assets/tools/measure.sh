#!/usr/bin/env bash
# Run inside the resource queue, with DOTA_DIR and GEMDOTA_REPLAYS set.
set -euo pipefail
cd "$(dirname "$0")/.."
output="${1:?choose a new output directory under target}"
tier="${2:-all}"
demo="${GEMDOTA_REPLAYS:?}/9107999222_1170877168.dem.zst"
cargo build --manifest-path Cargo.toml --release --locked --offline --target wasm32-unknown-unknown --example web_load --features web-probe
target="$(cargo metadata --offline --locked --format-version 1 --no-deps | python3 -c 'import sys,json;print(json.load(sys.stdin)["target_directory"])')"
mkdir -p target
mkdir "$output"
wasm-bindgen --target no-modules --out-dir "$output" "$target/wasm32-unknown-unknown/release/examples/web_load.wasm"
cargo run --manifest-path Cargo.toml --release --locked --offline --example match_assets --features match-data -- "$demo" "$output" "$tier" | tee "$output/native.log"
python3 tools/range_probe.py "$output" "$tier" | tee "$output/load.json"
