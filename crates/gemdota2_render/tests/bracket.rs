use gemdota2_render::{DrawError, GameTime as T, Sample};

#[test]
fn samples_clamp_at_both_edges_and_cross_the_horn() {
    assert_eq!(
        Sample::at(T::from_micros(-11), T::from_micros(-10), T::from_micros(10)),
        Ok(Sample::START)
    );
    assert_eq!(
        Sample::at(T::from_micros(10), T::from_micros(-10), T::from_micros(10)),
        Ok(Sample::END)
    );
    assert_eq!(
        Sample::at(T::from_micros(0), T::from_micros(-10), T::from_micros(10)),
        Sample::at(
            T::from_micros(0),
            T::from_micros(i64::MIN),
            T::from_micros(i64::MAX)
        )
    );
    assert_eq!(
        Sample::at(T::from_micros(1), T::from_micros(1), T::from_micros(1)),
        Err(DrawError::Time)
    );
}
