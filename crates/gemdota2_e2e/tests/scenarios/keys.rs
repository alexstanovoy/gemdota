use gemdota2_engine::api::{AbilityKeybind, Chord, Hotkey, KeyError, Keys};
use gemdota2_testkit::{Expected, Install, expect};

#[test]
fn the_installed_template_and_modifier_dependencies_define_each_chord() {
    let list = Install::open().read("cfg/dotakeys.lst").unwrap();
    let arrow = Keys::import(&list, "ARROW").unwrap();
    let wasd = Keys::import(&list, "WASD").unwrap();
    for (map, key, action) in [
        (&arrow, "q", Hotkey::Cast(AbilityKeybind::Slot(0))),
        (&arrow, "Alt+Q", Hotkey::Alternate(AbilityKeybind::Slot(0))),
        (&arrow, "R", Hotkey::Cast(AbilityKeybind::Ultimate)),
        (&wasd, "Alt+F", Hotkey::Alternate(AbilityKeybind::Ultimate)),
        (&arrow, "SHIFT+ENTER", Hotkey::AllChat),
        (&arrow, "A", Hotkey::Attack),
        (&wasd, "SPACE", Hotkey::Attack),
        (&arrow, "H", Hotkey::Hold),
        (&arrow, "S", Hotkey::Stop),
    ] {
        expect(
            map.lookup(key.parse().unwrap()),
            Expected::contract(
                "cfg/dotakeys.lst template and declared dependency",
                Some(action),
            ),
        );
    }
    expect(
        Keys::import(&list, "missing").err(),
        Expected::contract("no replacement template", Some(KeyError::Template)),
    );
}

#[test]
fn rebinding_an_ability_moves_its_derived_chord_and_rejects_ambiguous_input() {
    let data=br#""DOTAKeys"{
        "Templates"{"LOCAL"{"Keys"{"AbilityPrimary1"{"Key" "G"}"HeroStop"{"Key" "V"}}}}
        "Commands"{"Abilities"{"AbilityPrimary1AutoCast"{"Dependency" "AbilityPrimary1" "DependencyModifier" "ALT"}}}
    }"#;
    let map = Keys::import(data, "LOCAL").unwrap();
    expect(
        map.lookup("Alt+G".parse().unwrap()),
        Expected::contract(
            "current dependency",
            Some(Hotkey::Alternate(AbilityKeybind::Slot(0))),
        ),
    );
    expect(
        map.lookup("Alt+Q".parse().unwrap()),
        Expected::contract("previous chord unbound", None),
    );
    for text in ["Alt+Alt+Q", "Untrusted+Q", "Q\n", "Alt+", ""] {
        expect(
            text.parse::<Chord>(),
            Expected::contract(
                "one physical key with known modifiers",
                Err(KeyError::Chord),
            ),
        );
    }
    let conflict = br#""DOTAKeys"{"Templates"{"LOCAL"{"Keys"{"HeroMove" "K" "HeroAttack" "K"}}}}"#;
    expect(
        Keys::import(conflict, "LOCAL").err(),
        Expected::contract(
            "same physical input has two intents",
            Some(KeyError::Conflict),
        ),
    );
}

#[test]
fn a_literal_backslash_key_does_not_consume_the_next_binding() {
    let bytes = br#""DOTAKeys" { "Templates" { "TEST" { "Keys" {
        "HeroHold" {
            "Key" "\"
        }
        "HeroStop" { "Key" "S" }
    } } } }"#;
    let keys = Keys::import(bytes, "TEST").unwrap();
    expect(
        keys.lookup("\\".parse().unwrap()),
        Expected::contract("literal backslash binder", Some(Hotkey::Hold)),
    );
    expect(
        keys.lookup("S".parse().unwrap()),
        Expected::contract("independent next binder", Some(Hotkey::Stop)),
    );
}
