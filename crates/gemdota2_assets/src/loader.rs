//! Deterministic, I/O-free shard scheduling state machine shared by native
//! worker pools, browser fetch queues, and deterministic test hosts.
use std::collections::BTreeMap;

use crate::{Completion, Epoch, Pack, Request};

/// Relative scheduling priority for requested pack shards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Required to commit the current screen or active transition barrier.
    Blocking = 0,
    /// Warm next likely screen or hero off the critical path.
    Prefetch = 1,
    /// Low-priority background warming.
    Speculative = 2,
}

/// Monotonic handle identifying one dispatched host shard-load job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId(u64);

impl JobId {
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One deduplicated shard-load work item emitted by [`Loader::poll_jobs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadJob {
    pub id: JobId,
    pub request: Request,
    pub priority: Priority,
}

/// Completion outcome returned by a worker or browser fetch to [`Loader::complete`].
pub enum JobOutcome {
    Ready(Completion),
    Failed { rejected: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShardState {
    Idle,
    Queued {
        request: Request,
        priority: Priority,
    },
    InFlight {
        job: JobId,
        priority: Priority,
    },
    Ready,
    Failed {
        rejected: bool,
    },
}

/// Pure, deterministic shard scheduler (`#![forbid(unsafe_code)]`, `wasm32`-ready, zero I/O).
///
/// Tracks per-shard residency state for one `(Pack::graph(), Epoch)`, deduplicates concurrent
/// wants, promotes priorities deterministically, bounds in-flight worker concurrency, and breaks
/// ties strictly by `(Priority, Request::ordinal())`.
pub struct Loader {
    graph: [u8; 32],
    epoch: Epoch,
    max_in_flight: usize,
    next_job_id: u64,
    shards: Vec<ShardState>,
    in_flight: BTreeMap<JobId, (usize, Request)>,
}

impl Loader {
    /// Construct a fresh scheduler for `pack` and `epoch` allowing at most `max_in_flight`
    /// concurrent jobs (clamped to `>= 1`).
    #[must_use]
    pub fn new(pack: &Pack, epoch: Epoch, max_in_flight: usize) -> Self {
        let shard_count = pack.requests(epoch).len();
        Self {
            graph: pack.graph(),
            epoch,
            max_in_flight: max_in_flight.max(1),
            next_job_id: 1,
            shards: vec![ShardState::Idle; shard_count],
            in_flight: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn graph(&self) -> [u8; 32] {
        self.graph
    }

    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    #[must_use]
    pub fn queued_count(&self) -> usize {
        self.shards
            .iter()
            .filter(|s| matches!(s, ShardState::Queued { .. }))
            .count()
    }

    /// Record that `request` is already resident in `Assets` without scheduling I/O.
    pub fn mark_ready(&mut self, request: Request) {
        if !self.matches(request) {
            return;
        }
        let ord = request.ordinal();
        if let Some(slot) = self.shards.get_mut(ord) {
            if let ShardState::InFlight { job, .. } = *slot {
                self.in_flight.remove(&job);
            }
            *slot = ShardState::Ready;
        }
    }

    /// Record that `request` failed externally without scheduling further retries.
    pub fn mark_failed(&mut self, request: Request, rejected: bool) {
        if !self.matches(request) {
            return;
        }
        let ord = request.ordinal();
        if let Some(slot) = self.shards.get_mut(ord) {
            if let ShardState::InFlight { job, .. } = *slot {
                self.in_flight.remove(&job);
            }
            *slot = ShardState::Failed { rejected };
        }
    }

    /// Register interest in `requests` at `priority`.
    ///
    /// Deduplicates already queued/in-flight/ready/failed shards and promotes priority
    /// (`Blocking < Prefetch < Speculative`) if a higher-priority caller wants the same shard.
    pub fn want(&mut self, requests: impl IntoIterator<Item = Request>, priority: Priority) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            let Some(slot) = self.shards.get_mut(req.ordinal()) else {
                continue;
            };
            match slot {
                ShardState::Idle => {
                    *slot = ShardState::Queued {
                        request: req,
                        priority,
                    };
                }
                ShardState::Queued {
                    priority: existing, ..
                } => {
                    if priority < *existing {
                        *existing = priority;
                    }
                }
                ShardState::InFlight {
                    priority: existing, ..
                } => {
                    if priority < *existing {
                        *existing = priority;
                    }
                }
                ShardState::Ready | ShardState::Failed { .. } => {}
            }
        }
    }

    /// Drain up to remaining `max_in_flight` slots into `out`, ordered deterministically by
    /// `(Priority, ordinal)`. Returns the number of jobs appended to `out`.
    pub fn poll_jobs(&mut self, out: &mut Vec<LoadJob>) -> usize {
        let mut dispatched = 0usize;
        while self.in_flight.len() < self.max_in_flight {
            let next = self
                .shards
                .iter()
                .enumerate()
                .filter_map(|(ord, state)| match *state {
                    ShardState::Queued { request, priority } => Some((priority, ord, request)),
                    _ => None,
                })
                .min_by_key(|&(priority, ord, _)| (priority, ord));
            let Some((priority, ord, request)) = next else {
                break;
            };
            let id = JobId(self.next_job_id);
            self.next_job_id = self.next_job_id.saturating_add(1).max(1);
            self.shards[ord] = ShardState::InFlight { job: id, priority };
            self.in_flight.insert(id, (ord, request));
            out.push(LoadJob {
                id,
                request,
                priority,
            });
            dispatched += 1;
        }
        dispatched
    }

    /// Record completion of `job`. Stale or unknown jobs return `None`.
    pub fn complete(&mut self, job: JobId, outcome: JobOutcome) -> Option<(Request, JobOutcome)> {
        let (ord, request) = self.in_flight.remove(&job)?;
        let slot = self.shards.get_mut(ord)?;
        match &outcome {
            JobOutcome::Ready(completion) => {
                if completion.request() != request {
                    *slot = ShardState::Failed { rejected: true };
                    return Some((request, JobOutcome::Failed { rejected: true }));
                }
                *slot = ShardState::Ready;
            }
            JobOutcome::Failed { rejected } => {
                *slot = ShardState::Failed {
                    rejected: *rejected,
                };
            }
        }
        Some((request, outcome))
    }

    /// True if every request in `requests` (belonging to this pack/epoch) is `Ready`.
    #[must_use]
    pub fn ready(&self, requests: &[Request]) -> bool {
        requests.iter().all(|&req| {
            self.matches(req)
                && self
                    .shards
                    .get(req.ordinal())
                    .is_some_and(|s| matches!(s, ShardState::Ready))
        })
    }

    /// True if every request in `requests` has resolved (`Ready` or `Failed`, no longer pending).
    #[must_use]
    pub fn resolved(&self, requests: &[Request]) -> bool {
        requests.iter().all(|&req| {
            !self.matches(req)
                || self
                    .shards
                    .get(req.ordinal())
                    .is_none_or(|s| matches!(s, ShardState::Ready | ShardState::Failed { .. }))
        })
    }

    /// Count `(ready_or_resolved, total)` for `requests`.
    #[must_use]
    pub fn progress(&self, requests: &[Request]) -> (usize, usize) {
        let total = requests.len();
        let done = requests
            .iter()
            .filter(|&&req| {
                self.matches(req)
                    && self
                        .shards
                        .get(req.ordinal())
                        .is_some_and(|s| matches!(s, ShardState::Ready))
            })
            .count();
        (done, total)
    }

    fn matches(&self, request: Request) -> bool {
        request.graph == self.graph && request.epoch == self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Identity, Link, SourcePanorama, Tier, Writer};

    fn make_pack(shard_limit: usize, count: usize) -> (Pack, Vec<Vec<u8>>) {
        let identity = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(identity, shard_limit).expect("writer");
        for i in 0..count {
            let link = Link::<SourcePanorama>::panorama_file(&format!("panorama/test_{i:03}.txt"))
                .expect("link");
            let mut state = (i as u32).wrapping_mul(0x9e37_79b9).wrapping_add(1);
            let bytes: Vec<u8> = (0..1024)
                .map(|_| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    (state >> 24) as u8
                })
                .collect();
            let payload = SourcePanorama { bytes };
            writer.insert(link, &payload).expect("insert");
        }
        let encoded = writer.finish().expect("finish pack");
        let pack = Pack::open(&encoded.index, identity).expect("open pack");
        (pack, encoded.shards)
    }

    #[test]
    fn loader_prioritizes_deduplicates_promotes_and_respects_concurrency() {
        let (pack, shards) = make_pack(512, 5);
        let epoch = Epoch::new(7);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        assert!(reqs.len() >= 4);

        let mut loader = Loader::new(&pack, epoch, 2);
        // Queue req[2] as Speculative, req[1] as Prefetch, then promote req[2] to Blocking.
        loader.want([reqs[2], reqs[3]], Priority::Speculative);
        loader.want([reqs[1]], Priority::Prefetch);
        loader.want([reqs[2]], Priority::Blocking);
        // Duplicate want at lower priority must not downgrade or duplicate.
        loader.want([reqs[2]], Priority::Speculative);

        assert_eq!(loader.queued_count(), 3);
        assert!(!loader.ready(&reqs[1..=3]));

        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 2);
        // Blocking req[2] must be dispatched first, then Prefetch req[1].
        assert_eq!(jobs[0].request, reqs[2]);
        assert_eq!(jobs[0].priority, Priority::Blocking);
        assert_eq!(jobs[1].request, reqs[1]);
        assert_eq!(jobs[1].priority, Priority::Prefetch);
        assert_eq!(loader.in_flight_count(), 2);
        assert_eq!(loader.queued_count(), 1);

        // Concurrency cap prevents dispatching more while 2 are in flight.
        assert_eq!(loader.poll_jobs(&mut jobs), 0);

        // Complete job 0 -> frees one slot -> req[3] dispatches.
        let comp2 = pack
            .decode(reqs[2], &shards[reqs[2].ordinal()])
            .expect("decode");
        let done = loader
            .complete(jobs[0].id, JobOutcome::Ready(comp2))
            .expect("complete job 0");
        assert_eq!(done.0, reqs[2]);
        assert!(loader.ready(&[reqs[2]]));
        assert!(!loader.ready(&reqs[1..=3]));

        // Stale / already-completed job returns None.
        let comp2_dup = pack
            .decode(reqs[2], &shards[reqs[2].ordinal()])
            .expect("decode");
        assert!(
            loader
                .complete(jobs[0].id, JobOutcome::Ready(comp2_dup))
                .is_none()
        );

        let mut more = Vec::new();
        assert_eq!(loader.poll_jobs(&mut more), 1);
        assert_eq!(more[0].request, reqs[3]);
        assert_eq!(more[0].priority, Priority::Speculative);

        // Re-wanting an already-Ready or InFlight shard does not re-queue it.
        loader.want([reqs[2], reqs[1], reqs[3]], Priority::Blocking);
        assert_eq!(loader.queued_count(), 0);
    }

    #[test]
    fn loader_ignores_stale_epoch_and_tracks_failure_resolution() {
        let (pack, _) = make_pack(512, 3);
        let epoch = Epoch::new(2);
        let stale_epoch = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let stale_reqs: Vec<Request> = pack.requests(stale_epoch).collect();

        let mut loader = Loader::new(&pack, epoch, 4);
        loader.want(stale_reqs.iter().copied(), Priority::Blocking);
        assert_eq!(loader.queued_count(), 0);

        loader.want([reqs[0]], Priority::Blocking);
        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        let completed = loader
            .complete(jobs[0].id, JobOutcome::Failed { rejected: true })
            .expect("fail job");
        assert_eq!(completed.0, reqs[0]);
        assert!(!loader.ready(&[reqs[0]]));
        assert!(loader.resolved(&[reqs[0]]));
    }
}
