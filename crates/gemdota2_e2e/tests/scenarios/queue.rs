use gemdota2_engine::api::{Clock, Duration, Queue, QueueError, Source};
use gemdota2_testkit::{Expected, Manual, expect};

#[test]
fn equal_timestamps_use_causal_rank_then_insertion_order() {
    let now = Clock::new(Manual::default()).now().unwrap();
    let later = now.after(Duration::from_nanos(1)).unwrap();
    let mut queue = Queue::<_, 6>::default();
    queue.push(later, Source::Control, 6).unwrap();
    queue.push(now, Source::Deadline, 5).unwrap();
    queue.push(now, Source::Input, 3).unwrap();
    queue.push(now, Source::Server, 2).unwrap();
    queue.push(now, Source::Control, 1).unwrap();
    queue.push(now, Source::Input, 4).unwrap();
    expect(
        queue.push(now, Source::Input, 7),
        Expected::contract("no silent replacement", Err(QueueError::Full)),
    );
    expect(
        queue.overflow_count(),
        Expected::contract("count discarded enqueue attempts", 1),
    );
    let mut observed = Vec::new();
    while let Some(event) = queue.pop_due(now).unwrap() {
        observed.push(event.into_payload());
    }
    expect(
        observed,
        Expected::contract(
            "cancel before marker, receipt before input, stable input ties",
            vec![1, 2, 3, 4, 5],
        ),
    );
    expect(
        queue.wakeup(),
        Expected::contract("wake for earliest pending work", Some(later)),
    );
    expect(
        queue.push(now, Source::Input, 9),
        Expected::contract(
            "cannot insert before a consumed edge",
            Err(QueueError::Late),
        ),
    );
    expect(
        queue.pop_due(later).unwrap().unwrap().into_payload(),
        Expected::contract("deadline is inclusive", 6),
    );
    expect(
        queue.push(now, Source::Control, 9),
        Expected::contract("late producer cannot rewind state", Err(QueueError::Late)),
    );
}
