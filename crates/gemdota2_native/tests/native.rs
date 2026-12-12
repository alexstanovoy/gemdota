#![cfg(target_os = "linux")]
use gemdota2_audio::*;
use gemdota2_native::NativeDevice;
use std::{process::Command as Process, sync::Arc};

#[test]
#[ignore = "requires CPAL with Linux ALSA null plugin"]
fn isolated_alsa_null_output_can_reopen_without_reusing_a_generation() {
    let config = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/null.conf");
    // Use a fresh ALSA cache. Never change the desktop audio service or open a
    // physical output, even when this test is selected from a workspace run.
    if std::env::var_os("ALSA_CONFIG_PATH").as_deref() != Some(config.as_os_str()) {
        let status = Process::new(std::env::current_exe().unwrap())
            .env("ALSA_CONFIG_PATH", config)
            .args([
                "--ignored",
                "--exact",
                "isolated_alsa_null_output_can_reopen_without_reusing_a_generation",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert_eq!(
        std::fs::read_to_string(config).unwrap(),
        "pcm.!default {\n    type null\n}\n"
    );
    let mut s = DeviceSupervisor::new(
        Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0)),
        2048,
    )
    .unwrap();
    let mut output = NativeDevice::open(&mut s).unwrap();
    assert_eq!(output.config().channels(), 2);
    assert_eq!(output.config().sample_rate(), SAMPLE_RATE);
    s.produce(&Media::new(0), &[], Sample(512)).unwrap();
    output.play().unwrap();
    let first = output.generation();
    s.detach();
    assert!(output.recover(&mut s).unwrap());
    assert!(output.generation() > first);
    assert!(!output.recover(&mut s).unwrap());
    s.detach();
}
