//! The packs of the scenarios, which all of them share through one cache
//! (`gemdota2_cooker::pack_cache`), and what brings the shards of a pack to a client.
use gemdota2_assets::{Cache, Pack};
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
use gemdota2_assets::{Completion, Request};
use gemdota2_client::Client;
use gemdota2_cooker::{
    CookOptions,
    pack_cache::{Limits, PackCache, default_root},
};
use gemdota2_engine::api::Instant;
#[cfg(feature = "render")]
use gemdota2_present::{PresentError, Presenter};
use std::{path::PathBuf, sync::Arc};

/// Reuse the cached pack of `options` or cook it. It stays until the process ends.
pub(super) fn ensure_dual_pack(options: &CookOptions) -> PathBuf {
    let cache = PackCache::new(default_root(), Limits::scoped());
    cache.pack(options).unwrap_or_else(|e| panic!("{e}"))
}

/// Open the pack of `options` for native `Cache::load` and browser HTTP 200 (`current.json` /
/// `roots/` / `blobs/`) reads.
pub(super) fn open_cached_pack(options: &CookOptions) -> (PathBuf, Cache, Arc<Pack>) {
    let dir = ensure_dual_pack(options);
    let cache = Cache::new(&dir);
    let pack = cache.open_current().expect("open the cached pack");
    (dir, cache, Arc::new(pack))
}

/// Test-only helper pulling shards currently requested by `Client::desired_shard_requests`
/// across dependency waves (shared across `loader_barrier`, `local_demo`, `rts_playability`,
/// and `feed_needed_shards`).
pub(super) fn pump_client_needed(
    client: &mut Client,
    cache: &Cache,
    pack: &Pack,
    at: Instant,
) -> usize {
    let mut loaded = 0usize;
    for _ in 0..8 {
        let reqs = client.desired_shard_requests();
        if reqs.is_empty() {
            break;
        }
        for req in reqs {
            if let Ok(completion) = cache.load(pack, req) {
                client
                    .on_pack_ready(at, completion)
                    .expect("publish needed shard");
                loaded += 1;
            } else {
                client
                    .on_pack_failed(at, req, false)
                    .expect("mark shard failed");
            }
        }
        client.hydrate_pack(at);
    }
    loaded
}

/// Test-only helper pulling shards currently requested by `Presenter::desired_shard_requests`
/// across dependency waves (production hosts load shards off-thread via `NativePackLoader` /
/// `client.js`, never synchronously on the render path — Gate G44).
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
pub(super) fn feed_needed_shards(
    presenter: &mut Presenter,
    at: Instant,
    pack: &Pack,
    mut load_shard: impl FnMut(&Pack, Request) -> Result<Completion, gemdota2_assets::Error>,
) -> Result<usize, PresentError> {
    let mut loaded = 0usize;
    for _ in 0..8 {
        let reqs = presenter.desired_shard_requests();
        if reqs.is_empty() {
            break;
        }
        for req in reqs {
            match load_shard(pack, req) {
                Ok(completion) => {
                    presenter.on_pack_ready(at, completion)?;
                    loaded += 1;
                }
                Err(_) => {
                    presenter.on_pack_failed(at, req, false)?;
                }
            }
        }
        presenter.hydrate_pack(at);
    }
    Ok(loaded)
}
