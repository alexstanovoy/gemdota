//! Source values read independently from build 6997 MRPH, VSND and phonemes.txt.
mod support;
use gemdota2_anim::PoseValue;
use gemdota2_anim::face::{FacePose, FaceRig, VoiceSample, VoiceTrack};
use heatel::{
    Budget, Resource,
    face::{PhonemeTable, Scene},
    sound::Lipsync,
};
use support::{Install, hero};

fn fixture() -> (&'static Install, &'static FaceRig) {
    static FIXTURE: std::sync::OnceLock<(Install, FaceRig)> = std::sync::OnceLock::new();
    let (install, rig) = FIXTURE.get_or_init(|| {
        let install = Install::open();
        let table = PhonemeTable::parse(&install.bytes("expressions/heroes/phonemes.txt")).unwrap();
        assert_eq!((table.keys.len(), table.phonemes.len()), (31, 48));
        let script = install.hero("axe");
        let name = hero(&script, "axe").get("Model").unwrap().as_str().unwrap();
        let bytes = install.bytes(&format!("{name}_c"));
        let rig = FaceRig::read(&Resource::parse(&bytes).unwrap(), &table)
            .unwrap()
            .unwrap();
        (install, rig)
    });
    (install, rig)
}

fn line(install: &Install, name: &str) -> Lipsync {
    Lipsync::parse(
        &install.bytes(&format!("sounds/vo/axe/{name}.vsnd_c")),
        &mut Budget::new(1 << 22),
    )
    .unwrap()
}

#[test]
fn audible_spawn_uses_ipa_settings_and_morph_keys_then_releases_on_voice_loss() {
    let (install, rig) = fixture();
    let raw = line(install, "axe_spawn_01");
    let track = VoiceTrack::compile(Some(&raw), None).unwrap();
    let mut face = FacePose::new(rig);
    assert_eq!((face.controllers().len(), face.weights().len()), (30, 45));
    // The line starts with ae [96,432) ms, then c [432,560), s [560,752).
    for (time, code, jaw) in [
        (0, None, 0),
        (16000, None, 0),
        (56000, None, 14745),
        (96000, Some(230), 29491),
        (392000, Some(230), 19988),
        (432000, Some(107), 10486),
        (560000, Some(115), 0),
        (752000, None, 0),
        (96000, Some(230), 29491),
    ] {
        let audible = VoiceSample {
            track: &track,
            micros: time,
            scene_micros: time,
        };
        face.sample(None, None, Some(audible)).unwrap();
        assert_eq!(track.phoneme(time), code);
        assert_eq!(face.controller("jawOpen"), Some(PoseValue(jaw)));
        assert_eq!(face.weights()[36], PoseValue(jaw));
    }
    face.sample(
        None,
        None,
        Some(VoiceSample {
            track: &track,
            micros: 100000,
            scene_micros: 100000,
        }),
    )
    .unwrap();
    // At 100 ms the baked outerBrowRaiser and browLowerer are 0.133279 and 0.234473.
    assert_eq!(face.weights()[1], PoseValue(8735));
    assert_eq!(face.controller("browLowerer"), Some(PoseValue(15366)));
    assert_eq!(face.controller("dimpler"), Some(PoseValue(41288)));
    face.sample(None, None, None).unwrap();
    assert!(face.weights().iter().all(|v| v.0 == 0));
}

#[test]
fn phoneme_only_track_and_vcd_expression_have_separate_cursors() {
    let (install, rig) = fixture();
    let raw = line(install, "auto_axe_spawn_01");
    assert!(raw.morph.is_none());
    let scene = Scene::parse(
        &install.bytes("scenes/axe/axe_axe_ability_berserk_02.vcd_c"),
        &mut Budget::new(1 << 22),
    )
    .unwrap();
    let track = VoiceTrack::compile(Some(&raw), Some(&scene)).unwrap();
    let mut face = FacePose::new(rig);
    face.sample(
        None,
        None,
        Some(VoiceSample {
            track: &track,
            micros: 0,
            scene_micros: 100000,
        }),
    )
    .unwrap();
    assert_eq!(face.controller("jawOpen"), Some(PoseValue(29491)));
    assert_eq!(face.controller("browLowerer"), Some(PoseValue(28213)));
    let pose = face.weights().to_vec();
    face.sample(
        None,
        None,
        Some(VoiceSample {
            track: &track,
            micros: 464000,
            scene_micros: 3_000_000,
        }),
    )
    .unwrap();
    assert_eq!(face.controller("browLowerer"), Some(PoseValue(0)));
    face.sample(
        None,
        None,
        Some(VoiceSample {
            track: &track,
            micros: 0,
            scene_micros: 100000,
        }),
    )
    .unwrap();
    assert_eq!(face.weights(), pose);
}

#[test]
fn absent_lips_never_restore_the_previous_speaker() {
    let (install, rig) = fixture();
    let raw = line(install, "auto_axe_rival_13");
    assert!(raw.is_empty());
    let track = VoiceTrack::compile(Some(&raw), None).unwrap();
    let mut face = FacePose::new(rig);
    let mut base = vec![PoseValue(0); 30];
    base[28] = PoseValue(8192);
    face.sample(
        Some(&base),
        None,
        Some(VoiceSample {
            track: &track,
            micros: 42,
            scene_micros: 42,
        }),
    )
    .unwrap();
    assert_eq!(face.weights()[36], PoseValue(8192));
    face.sample(None, None, None).unwrap();
    assert_eq!(face.weights()[36], PoseValue(0));
}
