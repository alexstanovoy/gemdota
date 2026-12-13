use gemdota2_render::{DrawError, GameMicros as T, Sample};

#[test]
fn samples_clamp_at_both_edges_and_cross_the_horn() {
    assert_eq!(
        Sample::at(T::new(-11), T::new(-10), T::new(10)),
        Ok(Sample::START)
    );
    assert_eq!(
        Sample::at(T::new(10), T::new(-10), T::new(10)),
        Ok(Sample::END)
    );
    assert_eq!(
        Sample::at(T::new(0), T::new(-10), T::new(10)),
        Sample::at(T::new(0), T::new(i64::MIN), T::new(i64::MAX))
    );
    assert_eq!(
        Sample::at(T::new(1), T::new(1), T::new(1)),
        Err(DrawError::Time)
    );
}
