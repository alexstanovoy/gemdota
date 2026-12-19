#[cfg(not(target_arch = "wasm32"))]
#[path = "match_assets/workload.rs"]
mod workload;
#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    workload::run()
}

#[cfg(target_arch = "wasm32")]
fn main() {}
