use gemdota2_engine::api::{Clock, ClockError};
use gemdota2_testkit::{Expected, Manual, expect};

#[test]
fn regressing_port_never_rewinds_the_clock() {
    let mut clock = Clock::new(Manual::default());
    let start = clock.now().unwrap();
    clock.port_mut().nanos = 99;
    let next = clock.now().unwrap();
    expect(
        next.since(start).unwrap().nanos(),
        Expected::owner("integer nanoseconds", 99),
    );
    clock.port_mut().nanos = 20;
    expect(
        clock.now(),
        Expected::owner("monotonic stamps", Err(ClockError::Regression)),
    );
    clock.port_mut().nanos = 99;
    expect(
        clock.now(),
        Expected::owner("equal instants are legal", Ok(next)),
    );
}
