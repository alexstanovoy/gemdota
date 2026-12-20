//! Deterministic, I/O-free shard scheduling state machine shared by native
//! worker pools, browser fetch queues, and deterministic test hosts.
use std::collections::BTreeMap;

use crate::{Epoch, Request};

/// Maximum automatic retries for transient (`rejected == false`) shard load failures.
pub const MAX_TRANSIENT_RETRIES: u8 = 2;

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

/// One deduplicated shard-load work item emitted by [`Loader::poll_jobs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadJob {
    pub id: JobId,
    pub request: Request,
    pub priority: Priority,
}

/// Payload-free completion signal returned by a worker or browser fetch to [`Loader::complete`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobOutcome {
    Ready,
    Failed { rejected: bool },
}

/// Result of applying a [`JobOutcome`] to [`Loader`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompleteOutcome {
    /// Shard decoded cleanly and is now `Ready`.
    Ready(Request),
    /// Transient failure was re-queued automatically (`attempt` is 1..=MAX_TRANSIENT_RETRIES).
    Retrying { request: Request, attempt: u8 },
    /// Permanent or retry-exhausted failure.
    Failed { request: Request, rejected: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShardState {
    Idle,
    Queued {
        request: Request,
        priority: Priority,
        retries: u8,
    },
    InFlight {
        job: JobId,
        priority: Priority,
        retries: u8,
    },
    Ready,
    Failed {
        rejected: bool,
    },
}

/// Pure, deterministic shard scheduler (`#![forbid(unsafe_code)]`, `wasm32`-ready, zero I/O).
///
/// Decoupled from pack storage and decoded payloads: tracks per-shard residency state for one
/// `(graph, Epoch)` with monotonic `JobId`s across rebinds, deduplicates concurrent wants,
/// promotes/demotes priorities deterministically, retries transient failures up to
/// [`MAX_TRANSIENT_RETRIES`] times, bounds in-flight worker concurrency, and breaks ties
/// strictly by `(Priority, Request::ordinal())`.
pub struct Loader {
    graph: [u8; 32],
    epoch: Epoch,
    max_in_flight: usize,
    next_job_id: u64,
    shards: Vec<ShardState>,
    in_flight: BTreeMap<JobId, (usize, Request)>,
}

impl Loader {
    /// Construct a fresh scheduler for `(graph, epoch, shard_count)` allowing at most
    /// `max_in_flight` concurrent jobs (clamped to `>= 1`).
    #[must_use]
    pub fn new(graph: [u8; 32], epoch: Epoch, shard_count: usize, max_in_flight: usize) -> Self {
        Self::with_first_job_id(graph, epoch, shard_count, max_in_flight, 1)
    }

    /// Construct a scheduler starting its monotonic [`JobId`] sequence at `first_job_id` so
    /// hosts that rebind across epochs never reuse an in-flight worker `JobId`.
    #[must_use]
    pub fn with_first_job_id(
        graph: [u8; 32],
        epoch: Epoch,
        shard_count: usize,
        max_in_flight: usize,
        first_job_id: u64,
    ) -> Self {
        Self {
            graph,
            epoch,
            max_in_flight: max_in_flight.max(1),
            next_job_id: first_job_id.max(1),
            shards: vec![ShardState::Idle; shard_count],
            in_flight: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Next monotonic raw job identifier to pass into [`Self::with_first_job_id`] on rebind.
    #[must_use]
    pub const fn next_job_id(&self) -> u64 {
        self.next_job_id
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

    /// Look up the active [`JobId`] for an in-flight shard ordinal, if any.
    #[must_use]
    pub fn job_for_ordinal(&self, ordinal: usize) -> Option<JobId> {
        match self.shards.get(ordinal).copied()? {
            ShardState::InFlight { job, .. } => Some(job),
            _ => None,
        }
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
                        retries: 0,
                    };
                }
                ShardState::Queued {
                    priority: existing, ..
                }
                | ShardState::InFlight {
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

    /// Cancel queued (not yet dispatched) requests, returning them to `Idle`.
    pub fn cancel(&mut self, requests: impl IntoIterator<Item = Request>) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            if let Some(slot) = self.shards.get_mut(req.ordinal())
                && matches!(*slot, ShardState::Queued { .. })
            {
                *slot = ShardState::Idle;
            }
        }
    }

    /// Lower priority of queued or in-flight requests to `priority` when currently higher
    /// (for example when an active transition is retargeted or cancelled).
    pub fn demote(&mut self, requests: impl IntoIterator<Item = Request>, priority: Priority) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            if let Some(slot) = self.shards.get_mut(req.ordinal()) {
                match slot {
                    ShardState::Queued {
                        priority: existing, ..
                    }
                    | ShardState::InFlight {
                        priority: existing, ..
                    } if *existing < priority => {
                        *existing = priority;
                    }
                    _ => {}
                }
            }
        }
    }

    /// Forget previously `Ready` shards (`Ready -> Idle`) so future eviction passes can reload them.
    pub fn forget(&mut self, requests: impl IntoIterator<Item = Request>) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            if let Some(slot) = self.shards.get_mut(req.ordinal())
                && matches!(*slot, ShardState::Ready)
            {
                *slot = ShardState::Idle;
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
                    ShardState::Queued {
                        request,
                        priority,
                        retries,
                    } => Some((priority, ord, request, retries)),
                    _ => None,
                })
                .min_by_key(|&(priority, ord, _, _)| (priority, ord));
            let Some((priority, ord, request, retries)) = next else {
                break;
            };
            let id = JobId(self.next_job_id);
            self.next_job_id = self.next_job_id.saturating_add(1).max(1);
            self.shards[ord] = ShardState::InFlight {
                job: id,
                priority,
                retries,
            };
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
    ///
    /// Transient failures (`rejected == false`) automatically re-queue up to
    /// [`MAX_TRANSIENT_RETRIES`] times before terminating as [`CompleteOutcome::Failed`].
    pub fn complete(&mut self, job: JobId, outcome: JobOutcome) -> Option<CompleteOutcome> {
        let (ord, request) = self.in_flight.remove(&job)?;
        let slot = self.shards.get_mut(ord)?;
        let (priority, retries) = match *slot {
            ShardState::InFlight {
                priority, retries, ..
            } => (priority, retries),
            _ => (Priority::Blocking, MAX_TRANSIENT_RETRIES),
        };
        match outcome {
            JobOutcome::Ready => {
                *slot = ShardState::Ready;
                Some(CompleteOutcome::Ready(request))
            }
            JobOutcome::Failed { rejected } => {
                if !rejected && retries < MAX_TRANSIENT_RETRIES {
                    let next_attempt = retries + 1;
                    *slot = ShardState::Queued {
                        request,
                        priority,
                        retries: next_attempt,
                    };
                    Some(CompleteOutcome::Retrying {
                        request,
                        attempt: next_attempt,
                    })
                } else {
                    *slot = ShardState::Failed { rejected };
                    Some(CompleteOutcome::Failed { request, rejected })
                }
            }
        }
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

    /// Count `(ready, total)` for `requests`.
    #[must_use]
    pub fn progress(&self, requests: &[Request]) -> (usize, usize) {
        let total = requests.len();
        let ready = requests
            .iter()
            .filter(|&&req| {
                self.matches(req)
                    && self
                        .shards
                        .get(req.ordinal())
                        .is_some_and(|s| matches!(s, ShardState::Ready))
            })
            .count();
        (ready, total)
    }

    fn matches(&self, request: Request) -> bool {
        request.graph == self.graph && request.epoch == self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Identity, Link, Pack, SourcePanorama, Tier, Writer};

    fn make_pack(shard_limit: usize, count: usize) -> Pack {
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
        Pack::open(&encoded.index, identity).expect("open pack")
    }

    #[test]
    fn loader_prioritizes_deduplicates_promotes_and_respects_concurrency() {
        let pack = make_pack(512, 5);
        let epoch = Epoch::new(7);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        assert!(reqs.len() >= 4);

        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 2);
        loader.want([reqs[2], reqs[3]], Priority::Speculative);
        loader.want([reqs[1]], Priority::Prefetch);
        loader.want([reqs[2]], Priority::Blocking);
        loader.want([reqs[2]], Priority::Speculative);

        assert_eq!(loader.queued_count(), 3);
        assert!(!loader.ready(&reqs[1..=3]));

        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 2);
        assert_eq!(jobs[0].request, reqs[2]);
        assert_eq!(jobs[0].priority, Priority::Blocking);
        assert_eq!(jobs[1].request, reqs[1]);
        assert_eq!(jobs[1].priority, Priority::Prefetch);
        assert_eq!(loader.in_flight_count(), 2);
        assert_eq!(loader.queued_count(), 1);
        assert_eq!(loader.job_for_ordinal(reqs[2].ordinal()), Some(jobs[0].id));
        assert_eq!(loader.poll_jobs(&mut jobs), 0);

        let done = loader
            .complete(jobs[0].id, JobOutcome::Ready)
            .expect("complete job 0");
        assert_eq!(done, CompleteOutcome::Ready(reqs[2]));
        assert!(loader.ready(&[reqs[2]]));
        assert!(!loader.ready(&reqs[1..=3]));
        assert_eq!(loader.progress(&reqs[1..=3]), (1, 3));
        assert!(loader.complete(jobs[0].id, JobOutcome::Ready).is_none());

        let mut more = Vec::new();
        assert_eq!(loader.poll_jobs(&mut more), 1);
        assert_eq!(more[0].request, reqs[3]);
        assert_eq!(more[0].priority, Priority::Speculative);

        loader.want([reqs[2], reqs[1], reqs[3]], Priority::Blocking);
        assert_eq!(loader.queued_count(), 0);
    }

    #[test]
    fn loader_ignores_stale_epoch_and_tracks_failure_resolution() {
        let pack = make_pack(512, 3);
        let epoch = Epoch::new(2);
        let stale_epoch = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let stale_reqs: Vec<Request> = pack.requests(stale_epoch).collect();

        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 4);
        loader.want(stale_reqs.iter().copied(), Priority::Blocking);
        assert_eq!(loader.queued_count(), 0);

        loader.want([reqs[0]], Priority::Blocking);
        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        let completed = loader
            .complete(jobs[0].id, JobOutcome::Failed { rejected: true })
            .expect("fail job");
        assert_eq!(
            completed,
            CompleteOutcome::Failed {
                request: reqs[0],
                rejected: true,
            }
        );
        assert!(!loader.ready(&[reqs[0]]));
        assert_eq!(loader.queued_count(), 0);
    }

    #[test]
    fn stale_completion_after_epoch_rebind_cannot_poison_new_epoch() {
        let pack = make_pack(512, 3);
        let epoch1 = Epoch::new(1);
        let epoch2 = Epoch::new(2);
        let reqs1: Vec<Request> = pack.requests(epoch1).collect();
        let reqs2: Vec<Request> = pack.requests(epoch2).collect();

        let mut loader1 = Loader::new(pack.graph(), epoch1, reqs1.len(), 4);
        loader1.want([reqs1[0]], Priority::Blocking);
        let mut jobs1 = Vec::new();
        assert_eq!(loader1.poll_jobs(&mut jobs1), 1);
        let stale_job_id = jobs1[0].id;

        // Rebind to epoch 2 carrying the monotonic job-id cursor so JobIds never collide.
        let mut loader2 =
            Loader::with_first_job_id(pack.graph(), epoch2, reqs2.len(), 4, loader1.next_job_id());
        loader2.want([reqs2[0]], Priority::Blocking);
        let mut jobs2 = Vec::new();
        assert_eq!(loader2.poll_jobs(&mut jobs2), 1);
        assert_ne!(jobs2[0].id, stale_job_id);

        assert!(loader2.complete(stale_job_id, JobOutcome::Ready).is_none());
        assert_eq!(loader2.in_flight_count(), 1);
        assert_eq!(
            loader2.complete(jobs2[0].id, JobOutcome::Ready),
            Some(CompleteOutcome::Ready(reqs2[0]))
        );
    }

    #[test]
    fn transient_failure_retries_bounded_then_terminates() {
        let pack = make_pack(512, 2);
        let epoch = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 2);
        loader.want([reqs[0]], Priority::Blocking);

        for attempt in 1..=MAX_TRANSIENT_RETRIES {
            let mut jobs = Vec::new();
            assert_eq!(loader.poll_jobs(&mut jobs), 1);
            let outcome = loader
                .complete(jobs[0].id, JobOutcome::Failed { rejected: false })
                .expect("retry outcome");
            assert_eq!(
                outcome,
                CompleteOutcome::Retrying {
                    request: reqs[0],
                    attempt,
                }
            );
            assert_eq!(loader.queued_count(), 1);
        }

        // Final attempt fails terminally.
        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        let final_outcome = loader
            .complete(jobs[0].id, JobOutcome::Failed { rejected: false })
            .expect("terminal failure");
        assert_eq!(
            final_outcome,
            CompleteOutcome::Failed {
                request: reqs[0],
                rejected: false,
            }
        );
        assert_eq!(loader.queued_count(), 0);
        assert_eq!(loader.in_flight_count(), 0);
    }

    #[test]
    fn cancel_demote_and_forget_update_shard_states() {
        let pack = make_pack(512, 4);
        let epoch = Epoch::new(3);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 1);

        loader.want([reqs[0], reqs[1], reqs[2]], Priority::Blocking);
        loader.cancel([reqs[0]]);
        loader.demote([reqs[1]], Priority::Speculative);
        assert_eq!(loader.queued_count(), 2);

        // reqs[2] stays Blocking so it dispatches ahead of demoted reqs[1].
        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        assert_eq!(jobs[0].request, reqs[2]);
        assert_eq!(
            loader.complete(jobs[0].id, JobOutcome::Ready),
            Some(CompleteOutcome::Ready(reqs[2]))
        );
        assert!(loader.ready(&[reqs[2]]));

        // forget transitions Ready -> Idle so it can be re-requested cleanly.
        loader.forget([reqs[2]]);
        assert!(!loader.ready(&[reqs[2]]));
        loader.want([reqs[2]], Priority::Blocking);
        assert_eq!(loader.queued_count(), 2);
    }
}
