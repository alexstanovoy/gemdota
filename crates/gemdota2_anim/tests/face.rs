//! The audio boundary emits ordered controller tokens and signed millionths.
mod support;
use gemdota2_anim::{
    PoseValue,
    face::{Channel, FacePose, FaceRig, Flex},
};
use heatel::{Resource, face::PhonemeTable, sound::token};
use support::{Install, hero};

fn fixture() -> (&'static Install, &'static FaceRig) {
    static FIXTURE: std::sync::OnceLock<(Install, FaceRig)> = std::sync::OnceLock::new();
    let (install, rig) = FIXTURE.get_or_init(|| {
        let install = Install::open();
        let script = install.hero("axe");
        let name = hero(&script, "axe").get("Model").unwrap().as_str().unwrap();
        let bytes = install.bytes(&format!("{name}_c"));
        let rig = FaceRig::read(&Resource::parse(&bytes).unwrap())
            .unwrap()
            .unwrap();
        (install, rig)
    });
    (install, rig)
}

fn flex(name: &str, channel: Channel, value: i64, weight: i64) -> Flex {
    Flex {
        channel,
        controller: token(name),
        value_millionths: value,
        weight_millionths: weight,
    }
}

#[test]
fn spawn_ae_controller_drives_the_installed_jaw_rule_and_phoneme_bmp_attenuates_it() {
    let (install, rig) = fixture();
    let table = PhonemeTable::parse(&install.bytes("expressions/heroes/phonemes.txt")).unwrap();
    let ae = table.phonemes.iter().find(|p| p.code == 230).unwrap();
    assert_eq!(
        ae.settings[table.keys.iter().position(|k| k == "jawOpen").unwrap()],
        0.45
    );
    let mut face = FacePose::new(rig);
    assert_eq!((face.controllers().len(), face.weights().len()), (30, 45));
    assert_eq!(rig.descriptions()[36], "jawOpen");
    // Build 6997 MRPH rule 36 = max(0, jawOpen * (1 - phonemeFV - phonemeBMP)).
    for (bmp, expected) in [(0, 29491), (500000, 14746), (1_000_000, 0), (0, 29491)] {
        face.sample(None, |emit| {
            emit(flex("jawOpen", Channel::Viseme, 450_000, 1_000_000));
            emit(flex("phonemeBMP", Channel::Viseme, 1_000_000, bmp));
        })
        .unwrap();
        assert_eq!(face.controller("jawOpen"), Some(PoseValue(29491)));
        assert_eq!(face.weights()[36], PoseValue(expected));
    }
}

#[test]
fn expression_order_precedes_additive_controls_and_signed_morph_ranges() {
    let (_, rig) = fixture();
    let mut face = FacePose::new(rig);
    face.sample(None, |emit| {
        emit(flex("jawOpen", Channel::Expression, 500_000, 1_000_000));
        emit(flex("jawOpen", Channel::Expression, 250_000, 500_000));
        emit(flex("jawOpen", Channel::Viseme, 500_000, 250_000));
        emit(flex(
            "eyeClosedAndLidRaiser",
            Channel::Morph,
            250_000,
            500_000,
        ));
        emit(flex("outerBrowRaiser", Channel::Morph, 133279, 1_000_000));
        emit(flex("unbound", Channel::Viseme, 1_000_000, 1_000_000));
    })
    .unwrap();
    assert_eq!(face.weights()[36], PoseValue(32768));
    assert_eq!(face.weights()[1], PoseValue(8735));
    assert_eq!(
        face.controller("eyeClosedAndLidRaiser"),
        Some(PoseValue(-16384))
    );
    face.sample(None, |_| {}).unwrap();
    assert!(face.weights().iter().all(|v| v.0 == 0));
}

#[test]
fn silent_or_stolen_voice_only_leaves_the_local_animation() {
    let (_, rig) = fixture();
    let mut face = FacePose::new(rig);
    let mut base = vec![PoseValue(0); 30];
    base[28] = PoseValue(8192);
    face.sample(Some(&base), |emit| {
        emit(flex("jawOpen", Channel::Viseme, 1_000_000, 1_000_000))
    })
    .unwrap();
    assert_eq!(face.weights()[36], PoseValue(65536));
    face.sample(Some(&base), |_| {}).unwrap();
    assert_eq!(face.weights()[36], PoseValue(8192));
    face.sample(None, |_| {}).unwrap();
    assert_eq!(face.weights()[36], PoseValue(0));
}

#[test]
fn face_programs_preserve_all_embedded_controller_rules_on_the_enabled_roster() {
    let (install, _) = fixture();
    let mut rigs = 0;
    for entry in install
        .pak
        .entries()
        .filter(|e| e.dir() == "scripts/npc/heroes" && e.ext() == "txt")
    {
        let path = entry.path();
        let key = path.rsplit_once('/').unwrap().1.trim_end_matches(".txt");
        let file = install.script(&path);
        let Some(unit) = file.get("DOTAHeroes").and_then(|r| r.get(key)) else {
            continue;
        };
        if unit.get("Enabled").and_then(heatel::keyvalues::Kv::as_str) != Some("1") {
            continue;
        }
        let model = unit.get("Model").unwrap().as_str().unwrap();
        let bytes = install.bytes(&format!("{model}_c"));
        let resource = Resource::parse(&bytes).unwrap();
        let Some(rig) = FaceRig::read(&resource).unwrap_or_else(|e| panic!("{model} {e}")) else {
            continue;
        };
        let mut face = FacePose::new(&rig);
        face.sample(None, |emit| {
            emit(flex("jawOpen", Channel::Viseme, 450_000, 1_000_000))
        })
        .unwrap();
        assert_eq!(face.weights().len(), rig.descriptions().len());
        rigs += 1;
    }
    assert_eq!(rigs, 121);
}
