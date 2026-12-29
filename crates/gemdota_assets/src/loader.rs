//! Deterministic, I/O-free bucket scheduling state machine shared by native
//! worker pools, browser OPFS/worker pools, and deterministic test hosts.
use std::collections::{BTreeMap, BTreeSet};

use crate::{Epoch, Request};

/// Maximum automatic retries for transient (`rejected == false`) bundle load failures.
pub const MAX_TRANSIENT_RETRIES: u8 = 2;
/// Initial host-time backoff (1 s) before automatically re-queuing a transiently exhausted
/// Blocking bucket (doubles per cycle up to [`BLOCKING_RETRY_MAX_NS`]).
pub const BLOCKING_RETRY_BASE_NS: u64 = 1_000_000_000;
/// Maximum host-time backoff (30 s) between automatic retry cycles on a Blocking bucket.
pub const BLOCKING_RETRY_MAX_NS: u64 = 30_000_000_000;

/// Relative scheduling priority for requested pack buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Required to commit the current screen or active transition barrier.
    Blocking = 0,
    /// Warm next likely screen or hero off the critical path.
    Prefetch = 1,
    /// Low-priority background warming.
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
    /// `0` for initial attempt; `1..=MAX_TRANSIENT_RETRIES` for automatic transient retries
    /// (hosts apply exponential backoff when `attempt > 0`).
    pub attempt: u8,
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
        backoff_step: u8,
    },
    InFlight {
        job: JobId,
        request: Request,
        priority: Priority,
        retries: u8,
        backoff_step: u8,
    },
    Ready,
    Failed {
        rejected: bool,
        /// Monotonic host timestamp (ns) after which a transiently exhausted Blocking bucket
        /// becomes eligible to re-queue automatically (1 s -> 30 s cap; `None` if permanently
        /// rejected or failed off the Blocking path).
        retry_at_ns: Option<u64>,
        backoff_step: u8,
    },
}

/// Pure, deterministic bucket scheduler (`#![forbid(unsafe_code)]`, `wasm32`-ready, zero I/O).
pub struct Loader {
    graph: [u8; 32],
    epoch: Epoch,
    max_in_flight: usize,
    next_job_id: u64,
    last_now_ns: u64,
    buckets: Vec<BucketState>,
    /// The place of each wanted bucket in the lists of the last [`Self::sync_wants`].
    ranks: Vec<u32>,
    in_flight: BTreeMap<JobId, (usize, Request)>,
    pending_cancels: Vec<JobId>,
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
            last_now_ns: 0,
            buckets: vec![BucketState::Idle; bucket_count],
            ranks: vec![u32::MAX; bucket_count],
            in_flight: BTreeMap::new(),
            pending_cancels: Vec::new(),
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
    pub const fn max_in_flight(&self) -> usize {
        self.max_in_flight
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

    /// Earliest host timestamp (ns) at which a backed-off Blocking bucket becomes eligible to
    /// re-queue (lets hosts wake/re-poll strictly when backoff expires without busy polling).
    #[must_use]
    pub fn next_retry_at_ns(&self) -> Option<u64> {
        self.buckets
            .iter()
            .filter_map(|s| match *s {
                BucketState::Failed {
                    rejected: false,
                    retry_at_ns: Some(at),
                    ..
                } => Some(at),
                _ => None,
            })
            .min()
    }

    /// Drain in-flight [`JobId`]s cancelled by retargeting or `Blocking` preemption so hosts
    /// can abort outstanding fetches immediately (`AbortController` / worker drop).
    pub fn take_cancelled(&mut self) -> Vec<JobId> {
        std::mem::take(&mut self.pending_cancels)
    }

    /// Return all currently in-flight [`JobId`]s so a host switching epochs can mark stale
    /// jobs cancelled in its worker pool without starving the new epoch.
    #[must_use]
    pub fn in_flight_job_ids(&self) -> Vec<JobId> {
        self.in_flight.keys().copied().collect()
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

    /// Reset an evicted bucket back to `Idle` so a subsequent `sync_wants` / `want` cleanly
    /// re-fetches it from disk or OPFS. Cancels any in-flight job on that ordinal.
    pub fn mark_evicted(&mut self, ordinal: usize) {
        if let Some(slot) = self.buckets.get_mut(ordinal) {
            if let BucketState::InFlight { job, .. } = *slot {
                self.in_flight.remove(&job);
                self.pending_cancels.push(job);
            }
            *slot = BucketState::Idle;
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
            match *slot {
                BucketState::Idle => {
                    *slot = BucketState::Queued {
                        request: req,
                        priority,
                        retries: 0,
                        backoff_step: 0,
                    };
                }
                BucketState::Queued {
                    priority: existing, ..
                }
                | BucketState::InFlight {
                    priority: existing, ..
                } => {
                    if priority < existing {
                        match slot {
                            BucketState::Queued { priority: p, .. }
                            | BucketState::InFlight { priority: p, .. } => *p = priority,
                            _ => {}
                        }
                    }
                }
                BucketState::Failed {
                    rejected: false,
                    retry_at_ns: None,
                    ..
                } if priority == Priority::Blocking => {
                    // Re-queue a previously transient prefetch/speculative failure with a fresh
                    // retry budget once promoted to Blocking.
                    *slot = BucketState::Queued {
                        request: req,
                        priority: Priority::Blocking,
                        retries: 0,
                        backoff_step: 0,
                    };
                }
                BucketState::Failed {
                    rejected: false,
                    retry_at_ns: Some(ready_at),
                    backoff_step,
                } if priority == Priority::Blocking && self.last_now_ns >= ready_at => {
                    // Backoff window expired on a Blocking bucket -> re-queue cleanly.
                    *slot = BucketState::Queued {
                        request: req,
                        priority: Priority::Blocking,
                        retries: 0,
                        backoff_step,
                    };
                }
                BucketState::Ready | BucketState::Failed { .. } => {}
            }
        }
    }

    /// Synchronize active `blocking` and `prefetch` sets at host monotonic time `now_ns`:
    /// - cancels queued and abandoned in-flight work no longer wanted (recording cancelled
    ///   in-flight `JobId`s for [`Self::take_cancelled`]),
    /// - re-queues transiently exhausted `Blocking` buckets once host time passes their
    ///   exponential `retry_at_ns` backoff (`1 s -> 30 s` cap),
    /// - resets backoff once a failed bucket leaves `Blocking`, and
    /// - enqueues/promotes active `blocking` and `prefetch` requests, to go out in the order they
    ///   are listed.
    pub fn sync_wants(&mut self, now_ns: u64, blocking: &[Request], prefetch: &[Request]) {
        self.last_now_ns = self.last_now_ns.max(now_ns);
        self.ranks.fill(u32::MAX);
        for (idx, req) in blocking.iter().chain(prefetch).enumerate() {
            if self.matches(*req)
                && let Some(slot) = self.ranks.get_mut(req.ordinal())
            {
                *slot = (*slot).min(idx as u32);
            }
        }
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
            match *slot {
                BucketState::Queued { .. } => match desired {
                    Some(p) => {
                        if let BucketState::Queued { priority, .. } = slot {
                            *priority = p;
                        }
                    }
                    None => *slot = BucketState::Idle,
                },
                BucketState::InFlight { job, .. } => match desired {
                    Some(p) => {
                        if let BucketState::InFlight { priority, .. } = slot {
                            *priority = p;
                        }
                    }
                    None => {
                        self.in_flight.remove(&job);
                        self.pending_cancels.push(job);
                        *slot = BucketState::Idle;
                    }
                },
                BucketState::Failed {
                    rejected: false,
                    retry_at_ns: Some(_),
                    ..
                } if desired != Some(Priority::Blocking) => {
                    *slot = BucketState::Failed {
                        rejected: false,
                        retry_at_ns: None,
                        backoff_step: 0,
                    };
                }
                _ => {}
            }
        }
        self.want(blocking.iter().copied(), Priority::Blocking);
        self.want(prefetch.iter().copied(), Priority::Prefetch);
    }

    /// Preempt lower-priority in-flight jobs (`Speculative`, then `Prefetch`, the last listed
    /// first) so queued `Blocking` work never stalls behind warm-up fetches.
    fn preempt_for_blocking(&mut self) {
        let mut waiting_blocking = self
            .buckets
            .iter()
            .filter(|s| {
                matches!(
                    s,
                    BucketState::Queued {
                        priority: Priority::Blocking,
                        ..
                    }
                )
            })
            .count();
        while waiting_blocking > 0 && self.in_flight.len() >= self.max_in_flight {
            let victim = self
                .buckets
                .iter()
                .enumerate()
                .filter_map(|(ord, state)| match *state {
                    BucketState::InFlight {
                        job,
                        request,
                        priority,
                        retries,
                        backoff_step,
                    } if priority > Priority::Blocking => {
                        Some((priority, ord, job, request, retries, backoff_step))
                    }
                    _ => None,
                })
                .max_by_key(|&(priority, ord, ..)| (priority, self.ranks[ord], ord));
            let Some((priority, ord, job, request, retries, backoff_step)) = victim else {
                break;
            };
            self.in_flight.remove(&job);
            self.pending_cancels.push(job);
            self.buckets[ord] = if priority == Priority::Speculative {
                BucketState::Idle
            } else {
                BucketState::Queued {
                    request,
                    priority,
                    retries,
                    backoff_step,
                }
            };
            waiting_blocking -= 1;
        }
    }

    pub fn poll_jobs(&mut self, out: &mut Vec<LoadJob>) -> usize {
        self.preempt_for_blocking();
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
                        backoff_step,
                    } => {
                        let rank = self.ranks.get(ord).copied().unwrap_or(u32::MAX);
                        Some((priority, rank, ord, request, retries, backoff_step))
                    }
                    _ => None,
                })
                .min_by_key(|&(priority, rank, ord, _, _, _)| (priority, rank, ord));
            let Some((priority, _rank, ord, request, retries, backoff_step)) = next else {
                break;
            };
            let id = JobId(self.next_job_id);
            self.next_job_id = self.next_job_id.saturating_add(1).max(1);
            self.buckets[ord] = BucketState::InFlight {
                job: id,
                request,
                priority,
                retries,
                backoff_step,
            };
            self.in_flight.insert(id, (ord, request));
            out.push(LoadJob {
                id,
                request,
                priority,
                attempt: retries,
            });
            dispatched += 1;
        }
        dispatched
    }

    /// Validate `epoch` AND `job` before applying `outcome` at host monotonic time `now_ns`
    /// (prevents stale worker completions across mounts, retargets, or preemptions from ever
    /// mutating the active epoch, and anchors retry backoff to actual failure time).
    pub fn complete_for_epoch(
        &mut self,
        epoch: Epoch,
        job: JobId,
        now_ns: u64,
        outcome: JobOutcome,
    ) -> Option<CompleteOutcome> {
        if epoch != self.epoch {
            return None;
        }
        self.complete(job, now_ns, outcome)
    }

    pub fn complete(
        &mut self,
        job: JobId,
        now_ns: u64,
        outcome: JobOutcome,
    ) -> Option<CompleteOutcome> {
        self.last_now_ns = self.last_now_ns.max(now_ns);
        let (ord, request) = self.in_flight.remove(&job)?;
        let slot = self.buckets.get_mut(ord)?;
        let (priority, retries, backoff_step) = match *slot {
            BucketState::InFlight {
                priority,
                retries,
                backoff_step,
                ..
            } => (priority, retries, backoff_step),
            _ => (Priority::Blocking, MAX_TRANSIENT_RETRIES, 0),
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
                        backoff_step,
                    };
                    Some(CompleteOutcome::Retrying {
                        request,
                        attempt: next_attempt,
                    })
                } else if !rejected && priority == Priority::Blocking {
                    let shift = u32::from(backoff_step.min(5));
                    let delay = BLOCKING_RETRY_BASE_NS
                        .saturating_mul(1_u64 << shift)
                        .min(BLOCKING_RETRY_MAX_NS);
                    *slot = BucketState::Failed {
                        rejected: false,
                        retry_at_ns: Some(self.last_now_ns.saturating_add(delay)),
                        backoff_step: backoff_step.saturating_add(1).min(5),
                    };
                    Some(CompleteOutcome::Failed {
                        request,
                        rejected: false,
                    })
                } else {
                    *slot = BucketState::Failed {
                        rejected,
                        retry_at_ns: None,
                        backoff_step: 0,
                    };
                    Some(CompleteOutcome::Failed { request, rejected })
                }
            }
        }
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

        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 2);
        assert_eq!(jobs[0].request, reqs[2]);
        assert_eq!(jobs[0].priority, Priority::Blocking);
        assert_eq!(jobs[0].attempt, 0);
        assert_eq!(jobs[1].request, reqs[1]);
        assert_eq!(jobs[1].priority, Priority::Prefetch);
        assert_eq!(loader.in_flight_count(), 2);
        assert_eq!(loader.queued_count(), 1);
        assert_eq!(loader.job_for_ordinal(reqs[2].ordinal()), Some(jobs[0].id));
        assert_eq!(loader.poll_jobs(&mut jobs), 0);

        let done = loader
            .complete(jobs[0].id, 0, JobOutcome::Ready)
            .expect("complete job 0");
        assert_eq!(done, CompleteOutcome::Ready(reqs[2]));
        assert!(loader.complete(jobs[0].id, 0, JobOutcome::Ready).is_none());

        let mut more = Vec::new();
        assert_eq!(loader.poll_jobs(&mut more), 1);
        assert_eq!(more[0].request, reqs[3]);
        assert_eq!(more[0].priority, Priority::Speculative);

        loader.want([reqs[2], reqs[1], reqs[3]], Priority::Blocking);
        assert_eq!(loader.queued_count(), 0);
    }

    #[test]
    fn loader_ignores_stale_epoch_and_tracks_permanent_failure() {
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
                .complete_for_epoch(stale_epoch, jobs[0].id, 0, JobOutcome::Ready)
                .is_none()
        );
        let completed = loader
            .complete_for_epoch(epoch, jobs[0].id, 0, JobOutcome::Failed { rejected: true })
            .expect("fail job");
        assert_eq!(
            completed,
            CompleteOutcome::Failed {
                request: reqs[0],
                rejected: true,
            }
        );
        // Permanent rejection never re-queues even after leaving and re-entering Blocking.
        loader.sync_wants(0, &[], &[]);
        loader.sync_wants(BLOCKING_RETRY_MAX_NS, &[reqs[0]], &[]);
        assert_eq!(loader.queued_count(), 0);
        assert_eq!(loader.next_retry_at_ns(), None);
    }

    #[test]
    fn sync_wants_cancels_abandoned_and_blocking_preempts_prefetch() {
        let pack = make_pack(512, 5);
        let epoch = Epoch::new(3);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 2);

        // Fill both slots with Prefetch work [0, 1].
        loader.sync_wants(0, &[], &[reqs[0], reqs[1]]);
        let mut prefetch_jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut prefetch_jobs), 2);
        assert_eq!(loader.in_flight_count(), 2);

        // Blocking job [2] arrives while [0, 1] are still wanted as Prefetch: preempts [1]!
        loader.sync_wants(10_000_000, &[reqs[2]], &[reqs[0], reqs[1]]);
        let mut blocking_jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut blocking_jobs), 1);
        assert_eq!(blocking_jobs[0].request, reqs[2]);
        assert_eq!(blocking_jobs[0].priority, Priority::Blocking);
        assert_eq!(loader.take_cancelled(), vec![prefetch_jobs[1].id]);
        // Preempted [1] stays queued as Prefetch (resumes after [2] completes), and stale
        // completion for the cancelled job id is ignored.
        assert_eq!(loader.queued_count(), 1);
        assert!(
            loader
                .complete(prefetch_jobs[1].id, 10_000_000, JobOutcome::Ready)
                .is_none()
        );

        // Retarget to [3] only: abandoned in-flight [0, 2] are immediately cancelled!
        loader.sync_wants(20_000_000, &[reqs[3]], &[]);
        let cancelled = loader.take_cancelled();
        assert_eq!(cancelled.len(), 2);
        assert!(cancelled.contains(&prefetch_jobs[0].id));
        assert!(cancelled.contains(&blocking_jobs[0].id));
        assert_eq!(loader.in_flight_count(), 0);

        let mut next = Vec::new();
        assert_eq!(loader.poll_jobs(&mut next), 1);
        assert_eq!(next[0].request, reqs[3]);
        assert_eq!(next[0].priority, Priority::Blocking);
    }

    #[test]
    fn background_work_goes_out_as_it_is_listed_and_the_last_listed_yields_to_a_screen() {
        let pack = make_pack(512, 5);
        let epoch = Epoch::new(3);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let background = [4, 1, 3, 0].map(|at: usize| reqs[at]);
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 3);
        let mut jobs = Vec::new();
        let sent = |jobs: &[LoadJob]| -> Vec<usize> {
            let requests = jobs.iter().map(|job| job.request.ordinal());
            requests.collect()
        };
        loader.sync_wants(0, &[], &background);
        loader.poll_jobs(&mut jobs);
        assert_eq!(sent(&jobs), [4, 1, 3]);

        loader.sync_wants(0, &[reqs[2]], &background);
        loader.poll_jobs(&mut jobs);
        assert_eq!(loader.take_cancelled(), [jobs[2].id]);
        for job in jobs.clone() {
            loader.complete(job.id, 0, JobOutcome::Ready);
        }
        loader.poll_jobs(&mut jobs);
        assert_eq!(sent(&jobs[3..]), [2, 3, 0]);
    }

    #[test]
    fn transient_backoff_recovers_while_staying_blocking() {
        let pack = make_pack(512, 2);
        let epoch = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 2);

        // 1. Exhaust all retries while Prefetch.
        loader.sync_wants(0, &[], &[reqs[0]]);
        for attempt in 1..=MAX_TRANSIENT_RETRIES {
            let mut jobs = Vec::new();
            assert_eq!(loader.poll_jobs(&mut jobs), 1);
            assert_eq!(jobs[0].attempt, attempt - 1);
            let outcome = loader
                .complete(jobs[0].id, 0, JobOutcome::Failed { rejected: false })
                .expect("retry outcome");
            assert_eq!(
                outcome,
                CompleteOutcome::Retrying {
                    request: reqs[0],
                    attempt,
                }
            );
        }
        let mut jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut jobs), 1);
        assert_eq!(jobs[0].attempt, MAX_TRANSIENT_RETRIES);
        let failed = loader
            .complete(jobs[0].id, 0, JobOutcome::Failed { rejected: false })
            .expect("prefetch failure");
        assert_eq!(
            failed,
            CompleteOutcome::Failed {
                request: reqs[0],
                rejected: false,
            }
        );
        assert_eq!(loader.queued_count(), 0);

        // 2. Promoting to Blocking MUST re-queue immediately with fresh attempt 0.
        let mut now_ns = 100_000_000_u64;
        loader.sync_wants(now_ns, &[reqs[0]], &[]);
        assert_eq!(loader.queued_count(), 1);
        let mut retry_jobs = Vec::new();
        assert_eq!(loader.poll_jobs(&mut retry_jobs), 1);
        assert_eq!(retry_jobs[0].attempt, 0);

        // 3. Exhausting retries while Blocking schedules 1s -> 2s -> ... -> 30s backoff
        //    so it NEVER busy-loops AND recovers automatically while remaining Blocking!
        for expected_delay in [
            BLOCKING_RETRY_BASE_NS,
            BLOCKING_RETRY_BASE_NS * 2,
            BLOCKING_RETRY_BASE_NS * 4,
            BLOCKING_RETRY_BASE_NS * 8,
            BLOCKING_RETRY_BASE_NS * 16,
            BLOCKING_RETRY_MAX_NS,
            BLOCKING_RETRY_MAX_NS,
        ] {
            for _ in 0..=MAX_TRANSIENT_RETRIES {
                let id = retry_jobs.pop().unwrap().id;
                let _ = loader.complete(id, now_ns, JobOutcome::Failed { rejected: false });
                loader.poll_jobs(&mut retry_jobs);
            }
            assert!(retry_jobs.is_empty());
            let want_retry_at = now_ns + expected_delay;
            assert_eq!(loader.next_retry_at_ns(), Some(want_retry_at));

            // Before backoff elapses, repeated sync_wants must NOT busy-loop.
            loader.sync_wants(want_retry_at - 1, &[reqs[0]], &[]);
            assert_eq!(loader.queued_count(), 0);

            // At/after retry_at, sync_wants automatically re-queues while STILL Blocking!
            now_ns = want_retry_at;
            loader.sync_wants(now_ns, &[reqs[0]], &[]);
            assert_eq!(loader.queued_count(), 1);
            assert_eq!(loader.poll_jobs(&mut retry_jobs), 1);
            assert_eq!(retry_jobs[0].priority, Priority::Blocking);
            assert_eq!(retry_jobs[0].attempt, 0);
        }

        // Finally recover cleanly.
        assert_eq!(
            loader.complete(retry_jobs[0].id, now_ns, JobOutcome::Ready),
            Some(CompleteOutcome::Ready(reqs[0]))
        );
        assert_eq!(loader.next_retry_at_ns(), None);
    }

    #[test]
    fn mark_evicted_resets_ready_bucket_so_sync_wants_refetches() {
        let pack = make_pack(512, 2);
        let epoch = Epoch::new(1);
        let reqs: Vec<Request> = pack.requests(epoch).collect();
        let mut loader = Loader::new(pack.graph(), epoch, reqs.len(), 2);

        loader.sync_wants(0, &[reqs[0]], &[]);
        let mut jobs = Vec::new();
        loader.poll_jobs(&mut jobs);
        assert_eq!(jobs.len(), 1);
        assert!(matches!(
            loader.complete(jobs[0].id, 1, JobOutcome::Ready),
            Some(CompleteOutcome::Ready(_))
        ));

        loader.sync_wants(2, &[reqs[0]], &[]);
        jobs.clear();
        loader.poll_jobs(&mut jobs);
        assert!(jobs.is_empty());

        loader.mark_evicted(0);
        loader.sync_wants(3, &[reqs[0]], &[]);
        loader.poll_jobs(&mut jobs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].request.ordinal(), 0);
    }
}
