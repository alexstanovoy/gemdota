//! Shared bounded parallel map helper for test harnesses.
use std::{
    env,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

fn parse_env_cap(name: &str) -> Option<usize> {
    env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
}

fn effective_workers(item_count: usize, max_workers: usize) -> usize {
    if item_count <= 1 || max_workers <= 1 {
        return 1;
    }
    let mut cap = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(max_workers);
    for var in ["RUST_TEST_THREADS", "HEAVY_THREADS", "CARGO_BUILD_JOBS"] {
        if let Some(limit) = parse_env_cap(var) {
            cap = cap.min(limit);
        }
    }
    cap.clamp(1, item_count)
}

/// Evaluate `f(index, item)` over `items` using at most `max_workers` scoped threads
/// (also bounded by `RUST_TEST_THREADS`, `HEAVY_THREADS`, `CARGO_BUILD_JOBS`, and host
/// parallelism) and return outputs in exact input index order.
pub fn par_map<T, R, F>(items: &[T], max_workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let workers = effective_workers(items.len(), max_workers);
    if workers <= 1 {
        return items
            .iter()
            .enumerate()
            .map(|(idx, item)| f(idx, item))
            .collect();
    }

    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    let f_ref = &f;
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= items.len() {
                        break;
                    }
                    let value = f_ref(idx, &items[idx]);
                    if let Ok(mut guard) = slots.lock() {
                        guard[idx] = Some(value);
                    }
                }
            });
        }
    });

    slots
        .into_inner()
        .expect("par_map results lock poisoned")
        .into_iter()
        .map(|slot| slot.expect("par_map worker panicked before filling slot"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn par_map_preserves_order_and_handles_edge_sizes() {
        let empty: Vec<usize> = par_map::<usize, _, _>(&[], 8, |i, &v| i + v);
        assert!(empty.is_empty());

        let single = par_map(&[42usize], 8, |i, &v| (i, v * 2));
        assert_eq!(single, vec![(0, 84)]);

        let input: Vec<usize> = (0..64).collect();
        let serial = par_map(&input, 1, |i, &v| i * 100 + v);
        let parallel = par_map(&input, 8, |i, &v| i * 100 + v);
        assert_eq!(parallel, serial);
    }
}
