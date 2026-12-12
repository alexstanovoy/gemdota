use gemdota2_render::{Error, GameMicros as T, Sample};

#[test]
fn samples_clamp_at_both_edges_and_cross_the_horn() {
    assert_eq!(Sample::at(T(-11), T(-10), T(10)), Ok(Sample::START));
    assert_eq!(Sample::at(T(10), T(-10), T(10)), Ok(Sample::END));
    assert_eq!(Sample::at(T(0), T(-10), T(10)), Sample::at(T(0), T(i64::MIN), T(i64::MAX)));
    assert_eq!(Sample::at(T(1), T(1), T(1)), Err(Error::Time));
}
