//! Deterministic, I/O-free bucket scheduling state machine shared by native
//! worker pools, browser OPFS/worker pools, and deterministic test hosts.
use std::collections::{BTreeMap, BTreeSet};

use crate::{Epoch, Request};

/// Maximum automatic retries for transient (`rejected == false`) bundle load failures.
pub const MAX_TRANSIENT_RETRIES: u8 = 2;

/// Relative scheduling priority for requested pack buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Required to commit the current screen or active transition barrier.
    Blocking = 0,
    /// Warm next likely screen or hero off the critical path.
    Prefetch = 1,
    /// Low-priority background warming (or demoted abandoned transition work).
    Speculative = 2,
}

/// Monotonic handle identifying one dispatched host bundle-load job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId(u64);

impl JobId {
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }

    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

/// One deduplicated bundle-load work item emitted by [`Loader::poll_jobs`].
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
    /// Bundle decoded cleanly and is now `Ready`.
    Ready(Request),
    /// Transient failure was re-queued automatically (`attempt` is 1..=MAX_TRANSIENT_RETRIES).
    Retrying { request: Request, attempt: u8 },
    /// Permanent or retry-exhausted failure.
    Failed { request: Request, rejected: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BucketState {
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

/// Pure, deterministic bucket scheduler (`#![forbid(unsafe_code)]`, `wasm32`-ready, zero I/O).
pub struct Loader {
    graph: [u8; 32],
    epoch: Epoch,
    max_in_flight: usize,
    next_job_id: u64,
    buckets: Vec<BucketState>,
    in_flight: BTreeMap<JobId, (usize, Request)>,
}

impl Loader {
    #[must_use]
    pub fn new(graph: [u8; 32], epoch: Epoch, bucket_count: usize, max_in_flight: usize) -> Self {
        Self::with_first_job_id(graph, epoch, bucket_count, max_in_flight, 1)
    }

    #[must_use]
    pub fn with_first_job_id(
        graph: [u8; 32],
        epoch: Epoch,
        bucket_count: usize,
        max_in_flight: usize,
        first_job_id: u64,
    ) -> Self {
        Self {
            graph,
            epoch,
            max_in_flight: max_in_flight.max(1),
            next_job_id: first_job_id.max(1),
            buckets: vec![BucketState::Idle; bucket_count],
            in_flight: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }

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
        self.buckets
            .iter()
            .filter(|s| matches!(s, BucketState::Queued { .. }))
            .count()
    }

    #[must_use]
    pub fn job_for_ordinal(&self, ordinal: usize) -> Option<JobId> {
        match self.buckets.get(ordinal).copied()? {
            BucketState::InFlight { job, .. } => Some(job),
            _ => None,
        }
    }

    pub fn mark_ready(&mut self, request: Request) {
        if !self.matches(request) {
            return;
        }
        let ord = request.ordinal();
        if let Some(slot) = self.buckets.get_mut(ord) {
            if let BucketState::InFlight { job, .. } = *slot {
                self.in_flight.remove(&job);
            }
            *slot = BucketState::Ready;
        }
    }

    pub fn mark_failed(&mut self, request: Request, rejected: bool) {
        if !self.matches(request) {
            return;
        }
        let ord = request.ordinal();
        if let Some(slot) = self.buckets.get_mut(ord) {
            if let BucketState::InFlight { job, .. } = *slot {
                self.in_flight.remove(&job);
            }
            *slot = BucketState::Failed { rejected };
        }
    }

    pub fn want(&mut self, requests: impl IntoIterator<Item = Request>, priority: Priority) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            let Some(slot) = self.buckets.get_mut(req.ordinal()) else {
                continue;
            };
            match slot {
                BucketState::Idle => {
                    *slot = BucketState::Queued {
                        request: req,
                        priority,
                        retries: 0,
                    };
                }
                BucketState::Queued {
                    priority: existing, ..
                }
                | BucketState::InFlight {
                    priority: existing, ..
                } => {
                    if priority < *existing {
                        *existing = priority;
                    }
                }
                BucketState::Ready | BucketState::Failed { .. } => {}
            }
        }
    }

    /// Synchronize active `blocking` and `prefetch` sets: cancels queued requests no longer
    /// wanted, demotes in-flight abandoned requests to `Speculative` (or `Prefetch`), and
    /// enqueues/promotes active `blocking` and `prefetch` requests.
    pub fn sync_wants(&mut self, blocking: &[Request], prefetch: &[Request]) {
        let blocking_ords: BTreeSet<usize> = blocking
            .iter()
            .filter(|&&r| self.matches(r))
            .map(|r| r.ordinal())
            .collect();
        let prefetch_ords: BTreeSet<usize> = prefetch
            .iter()
            .filter(|&&r| self.matches(r))
            .map(|r| r.ordinal())
            .collect();
        for (ord, slot) in self.buckets.iter_mut().enumerate() {
            let desired = if blocking_ords.contains(&ord) {
                Some(Priority::Blocking)
            } else if prefetch_ords.contains(&ord) {
                Some(Priority::Prefetch)
            } else {
                None
            };
            match slot {
                BucketState::Queued { priority, .. } => match desired {
                    Some(p) => *priority = p,
                    None => *slot = BucketState::Idle,
                },
                BucketState::InFlight { priority, .. } => {
                    *priority = desired.unwrap_or(Priority::Speculative);
                }
                _ => {}
            }
        }
        self.want(blocking.iter().copied(), Priority::Blocking);
        self.want(prefetch.iter().copied(), Priority::Prefetch);
    }

    /// Cancel queued (not yet dispatched) requests, returning them to `Idle`.
    pub fn cancel(&mut self, requests: impl IntoIterator<Item = Request>) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            if let Some(slot) = self.buckets.get_mut(req.ordinal())
                && matches!(*slot, BucketState::Queued { .. })
            {
                *slot = BucketState::Idle;
            }
        }
    }

    /// Lower priority of queued or in-flight requests to `priority` when currently higher.
    pub fn demote(&mut self, requests: impl IntoIterator<Item = Request>, priority: Priority) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            if let Some(slot) = self.buckets.get_mut(req.ordinal()) {
                match slot {
                    BucketState::Queued {
                        priority: existing, ..
                    }
                    | BucketState::InFlight {
                        priority: existing, ..
                    } if *existing < priority => {
                        *existing = priority;
                    }
                    _ => {}
                }
            }
        }
    }

    /// Forget previously `Ready` buckets (`Ready -> Idle`) after eviction so they can reload.
    pub fn forget(&mut self, requests: impl IntoIterator<Item = Request>) {
        for req in requests {
            if !self.matches(req) {
                continue;
            }
            if let Some(slot) = self.buckets.get_mut(req.ordinal())
                && matches!(*slot, BucketState::Ready)
            {
                *slot = BucketState::Idle;
            }
        }
    }

    pub fn poll_jobs(&mut self, out: &mut Vec<LoadJob>) -> usize {
        let mut dispatched = 0usize;
        while self.in_flight.len() < self.max_in_flight {
            let next = self
                .buckets
                .iter()
                .enumerate()
                .filter_map(|(ord, state)| match *state {
                    BucketState::Queued {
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
            self.buckets[ord] = BucketState::InFlight {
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

    /// Validate `epoch` AND `job` before applying `outcome` (prevents stale worker completions
    /// across mounts or retargets from ever mutating the active epoch).
    pub fn complete_for_epoch(
        &mut self,
        epoch: Epoch,
        job: JobId,
        outcome: JobOutcome,
    ) -> Option<CompleteOutcome> {
        if epoch != self.epoch {
            return None;
        }
        self.complete(job, outcome)
    }

    pub fn complete(&mut self, job: JobId, outcome: JobOutcome) -> Option<CompleteOutcome> {
        let (ord, request) = self.in_flight.remove(&job)?;
        let slot = self.buckets.get_mut(ord)?;
        let (priority, retries) = match *slot {
            BucketState::InFlight {
                priority, retries, ..
            } => (priority, retries),
            _ => (Priority::Blocking, MAX_TRANSIENT_RETRIES),
        };
        match outcome {
            JobOutcome::Ready => {
                *slot = BucketState::Ready;
                Some(CompleteOutcome::Ready(request))
            }
            JobOutcome::Failed { rejected } => {
                if !rejected && retries < MAX_TRANSIENT_RETRIES {
                    let next_attempt = retries + 1;
                    *slot = BucketState::Queued {
                        request,
                        priority,
                        retries: next_attempt,
                    };
                    Some(CompleteOutcome::Retrying {
                        request,
                        attempt: next_attempt,
                    })
                } else {
                    *slot = BucketState::Failed { rejected };
                    Some(CompleteOutcome::Failed { request, rejected })
                }
            }
        }
    }

    #[must_use]
    pub fn ready(&self, requests: &[Request]) -> bool {
        requests.iter().all(|&req| {
            self.matches(req)
                && self
                    .buckets
                    .get(req.ordinal())
                    .is_some_and(|s| matches!(s, BucketState::Ready))
        })
    }

    #[must_use]
    pub fn progress(&self, requests: &[Request]) -> (usize, usize) {
        let total = requests.len();
        let ready = requests
            .iter()
            .filter(|&&req| {
                self.matches(req)
                    && self
                        .buckets
                        .get(req.ordinal())
                        .is_some_and(|s| matches!(s, BucketState::Ready))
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

    fn make_pack(bucket_limit: usize, count: usize) -> Pack {
        let identity = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(identity, bucket_limit).expect("writer");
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
            let payload = SourcePanorama {
                bytes: bytes.into(),
            };
            writer.insert(link, &payload).expect("insert");
        }
        let encoded = writer.finish().expect("finish pack");
        Pack::open(&encoded.manifest, identity).expect("open pack")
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
        assert!(
            loader
                .complete_for_epoch(stale_epoch, jobs[0].id, JobOutcome::Ready)
                .is_none()
        );
        let completed = loader
            .complete_for_epoch(epoch, jobs[0].id, JobOutcome::Failed { rejected: true })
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
    fn sync_wants_cancels_abandoned_queued_work_and_promotes_new_target() {
        let pack = make_pack(512, 5);
        let epoch = Epoch::new(3);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 1);

        // Start loading abandoned plan [0, 1, 2].
        loader.sync_wants(&[reqs[0], reqs[1], reqs[2]], &[]);
        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        assert_eq!(jobs[0].request, reqs[0]);
        assert_eq!(loader.queued_count(), 2);

        // Retarget to [3] Blocking and [1] Prefetch: [2] is cancelled, [1] demoted, [3] queued Blocking.
        loader.sync_wants(&[reqs[3]], &[reqs[1]]);
        assert_eq!(loader.queued_count(), 2);
        assert_eq!(
            loader.complete(jobs[0].id, JobOutcome::Ready),
            Some(CompleteOutcome::Ready(reqs[0]))
        );
        let mut next = Vec::new();
        assert_eq!(loader.poll_jobs(&mut next), 1);
        assert_eq!(next[0].request, reqs[3]);
        assert_eq!(next[0].priority, Priority::Blocking);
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
    fn cancel_demote_and_forget_update_bucket_states() {
        let pack = make_pack(512, 4);
        let epoch = Epoch::new(3);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 1);

        loader.want([reqs[0], reqs[1], reqs[2]], Priority::Blocking);
        loader.cancel([reqs[0]]);
        loader.demote([reqs[1]], Priority::Speculative);
        assert_eq!(loader.queued_count(), 2);

        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        assert_eq!(jobs[0].request, reqs[2]);
        assert_eq!(
            loader.complete(jobs[0].id, JobOutcome::Ready),
            Some(CompleteOutcome::Ready(reqs[2]))
        );
        assert!(loader.ready(&[reqs[2]]));

        loader.forget([reqs[2]]);
        assert!(!loader.ready(&[reqs[2]]));
        loader.want([reqs[2]], Priority::Blocking);
        assert_eq!(loader.queued_count(), 2);
    }
}
