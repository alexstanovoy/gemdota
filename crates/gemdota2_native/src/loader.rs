//! Persistent off-thread pack shard worker pool for the native desktop host.
//!
//! All native pack disk I/O and decompression (`Cache::open_descriptor` and `Cache::load`)
//! runs strictly inside this module so `WindowHost`'s event/render thread never blocks on
//! filesystem reads or decompression (enforced by Gate `G44`).
#![forbid(unsafe_code)]

use gemdota2_assets::{
    Cache, Completion, Descriptor, Epoch, Error as AssetError, JobId, JobOutcome, LoadJob, Loader,
    Pack, Priority, Request,
};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};

/// Result of one off-thread shard read + decode job.
pub enum ShardResult {
    Ready(Completion),
    Failed { request: Request, rejected: bool },
}

struct WorkItem {
    id: JobId,
    request: Request,
}

struct CompletedJob {
    id: JobId,
    outcome: JobOutcome,
}

/// Default worker count (`available_parallelism - 2`, clamped to `2..=8`) so decoding saturates
/// spare cores while leaving the UI/render thread and OS compositor uncontended.
#[must_use]
pub fn default_worker_count() -> usize {
    thread::available_parallelism()
        .map(|n| n.get().saturating_sub(2))
        .unwrap_or(4)
        .clamp(2, 8)
}

/// Persistent pure-`std::thread` worker pool driven by the deterministic `gemdota2_assets::Loader`.
pub struct NativePackLoader {
    pack: Arc<Pack>,
    loader: Option<Loader>,
    max_inflight: usize,
    worker_count: usize,
    job_tx: Option<mpsc::Sender<WorkItem>>,
    done_rx: mpsc::Receiver<CompletedJob>,
    workers: Vec<JoinHandle<()>>,
}

impl NativePackLoader {
    /// Open a pack directory and start the persistent off-thread worker pool.
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<(Self, Arc<Pack>, Descriptor)> {
        Self::with_worker_count(dir, default_worker_count())
    }

    /// Open a pack directory with an explicit worker count (clamped to `1..=8`).
    pub fn with_worker_count(
        dir: impl Into<PathBuf>,
        worker_count: usize,
    ) -> io::Result<(Self, Arc<Pack>, Descriptor)> {
        let dir = dir.into();
        let worker_count = worker_count.clamp(1, 8);
        let cache = Cache::new(&dir);
        let (desc, pack) = cache
            .open_descriptor()
            .map_err(|e| io::Error::other(format!("open pack {}: {e}", dir.display())))?;
        let pack = Arc::new(pack);
        let cache = Arc::new(cache);

        let (job_tx, job_rx) = mpsc::channel::<WorkItem>();
        let (done_tx, done_rx) = mpsc::channel::<CompletedJob>();
        let shared_rx = Arc::new(Mutex::new(job_rx));

        let mut workers = Vec::with_capacity(worker_count);
        for idx in 0..worker_count {
            let rx = Arc::clone(&shared_rx);
            let tx = done_tx.clone();
            let worker_cache = Arc::clone(&cache);
            let worker_pack = Arc::clone(&pack);
            let handle = thread::Builder::new()
                .name(format!("gemdota-pack-io-{idx}"))
                .spawn(move || {
                    loop {
                        let work = {
                            let Ok(guard) = rx.lock() else {
                                break;
                            };
                            match guard.recv() {
                                Ok(item) => item,
                                Err(_) => break,
                            }
                        };
                        let outcome = match worker_cache.load(&worker_pack, work.request) {
                            Ok(completion) => JobOutcome::Ready(completion),
                            Err(err) => {
                                let rejected = !matches!(err, AssetError::Io(_));
                                JobOutcome::Failed { rejected }
                            }
                        };
                        if tx
                            .send(CompletedJob {
                                id: work.id,
                                outcome,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })?;
            workers.push(handle);
        }

        Ok((
            Self {
                pack: Arc::clone(&pack),
                loader: None,
                max_inflight: worker_count.saturating_mul(2),
                worker_count,
                job_tx: Some(job_tx),
                done_rx,
                workers,
            },
            pack,
            desc,
        ))
    }

    /// Bind this worker pool's scheduler to the mounted `AssetEpoch`.
    pub fn bind_epoch(&mut self, epoch: Epoch) {
        self.loader = Some(Loader::new(&self.pack, epoch, self.max_inflight));
    }

    /// Enqueue deduplicated shard requests at `priority` and dispatch immediately up to capacity.
    pub fn submit(&mut self, priority: Priority, requests: &[Request]) {
        if requests.is_empty() {
            return;
        }
        let epoch = requests[0].epoch();
        if self.loader.as_ref().is_none_or(|l| l.epoch() != epoch) {
            self.loader = Some(Loader::new(&self.pack, epoch, self.max_inflight));
        }
        if let Some(loader) = &mut self.loader {
            loader.want(requests.iter().copied(), priority);
        }
        self.dispatch_pending();
    }

    /// Non-blockingly drain all shard loads completed by worker threads since the last call,
    /// advancing the deterministic `Loader` state machine and refilling idle workers.
    pub fn drain(&mut self) -> Vec<ShardResult> {
        let mut out = Vec::new();
        while let Ok(done) = self.done_rx.try_recv() {
            let Some(loader) = &mut self.loader else {
                continue;
            };
            let Some((request, outcome)) = loader.complete(done.id, done.outcome) else {
                continue;
            };
            match outcome {
                JobOutcome::Ready(completion) => out.push(ShardResult::Ready(completion)),
                JobOutcome::Failed { rejected } => {
                    out.push(ShardResult::Failed { request, rejected });
                }
            }
        }
        if !out.is_empty() {
            self.dispatch_pending();
        }
        out
    }

    fn dispatch_pending(&mut self) {
        let (Some(tx), Some(loader)) = (&self.job_tx, &mut self.loader) else {
            return;
        };
        let mut jobs: Vec<LoadJob> = Vec::new();
        loader.poll_jobs(&mut jobs);
        for job in jobs {
            if tx
                .send(WorkItem {
                    id: job.id,
                    request: job.request,
                })
                .is_err()
            {
                let _ = loader.complete(job.id, JobOutcome::Failed { rejected: false });
                break;
            }
        }
    }

    #[must_use]
    pub const fn worker_count(&self) -> usize {
        self.worker_count
    }

    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.loader.as_ref().map_or(0, Loader::in_flight_count)
    }

    #[must_use]
    pub fn queued(&self) -> usize {
        self.loader.as_ref().map_or(0, Loader::queued_count)
    }
}

impl Drop for NativePackLoader {
    fn drop(&mut self) {
        self.job_tx.take();
        for handle in self.workers.drain(..) {
            if handle.join().is_err() {
                tracing::warn!("pack I/O worker thread panicked during shutdown");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_worker_count_clamps_to_two_through_eight() {
        let count = default_worker_count();
        assert!((2..=8).contains(&count));
    }

    #[test]
    fn open_missing_directory_returns_specific_error() {
        let missing = std::env::temp_dir().join("gemdota2_nonexistent_pack_dir_p2_test");
        let err = NativePackLoader::open(&missing)
            .err()
            .expect("missing pack directory must fail");
        let msg = err.to_string();
        assert!(msg.contains("open pack"), "unexpected error: {msg}");
    }
}
