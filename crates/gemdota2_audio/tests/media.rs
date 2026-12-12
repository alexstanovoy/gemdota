use gemdota2_audio::Clip;

#[test]
fn incomplete_stereo_nonfinite_and_bad_inclusive_ranges_are_rejected() {
    assert_eq!(
        Clip::pcm(44100, 2, vec![0.]).unwrap_err(),
        "incomplete PCM frame"
    );
    assert_eq!(
        Clip::pcm(44100, 1, vec![f32::NAN]).unwrap_err(),
        "non-finite PCM"
    );
    let clip = Clip::pcm(44100, 2, vec![1., -1., 0., 0.]).unwrap();
    assert_eq!(clip.frames(), 2);
    assert_eq!(
        clip.clone().with_loop(1..3).unwrap_err(),
        "invalid loop bounds"
    );
    assert_eq!(clip.with_loop(1..2).unwrap().loop_range(), Some(1..2));
}
