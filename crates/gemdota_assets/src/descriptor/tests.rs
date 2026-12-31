//! What a pack may not say of the bodies of a match, whoever has made it.
use super::*;
use crate::{
    GestureCause, GestureMoment, PoseCue,
    wire::{Reader, Wire},
};

/// What `from_q16` never makes, but the bytes of a pack may.
fn scale(q16: i32) -> Scale {
    Scale::read(&mut Reader::new(&q16.to_le_bytes(), 0)).expect("four bytes")
}

fn form(name: &str) -> FormBinding {
    FormBinding {
        cause: FormCause::Modifier,
        name: name.into(),
        level: 1,
        side: None,
        scale: Scale::ONE,
        roll: Some(130),
        poses: Vec::new(),
        outlasts_death: false,
        shows_own_face: false,
        appearance: Link::from_digest([1; 16]),
    }
}

fn gesture(name: &str) -> GestureBinding {
    GestureBinding {
        cause: GestureCause::Modifier,
        name: name.into(),
        moment: GestureMoment::Gained,
        is_of_caster: false,
        activity: "ACT_SAMPLE".into(),
    }
}

fn change(modifier: &str) -> BodyChange {
    BodyChange {
        modifier: modifier.into(),
        size_bp: 3_000,
        ..BodyChange::default()
    }
}

fn limit(unit: &str) -> BodyLimit {
    BodyLimit {
        unit: unit.into(),
        most: Scale::ONE,
    }
}

fn sound() -> MatchDescriptor {
    MatchDescriptor {
        forms: ["a", "b"].map(form).into(),
        gestures: ["a", "b"].map(gesture).into(),
        body_changes: ["a", "b"].map(change).into(),
        body_limits: ["a", "b"].map(limit).into(),
        ..MatchDescriptor::default()
    }
}

/// Why this is refused.
fn refusal(spoil: impl FnOnce(&mut MatchDescriptor)) -> String {
    let mut desc = sound();
    desc.validate(Tier::Bc).expect("as it should be");
    spoil(&mut desc);
    let refused = desc.validate(Tier::Bc).expect_err("spoilt");
    refused.to_string()
}

#[test]
fn a_form_of_no_size_or_a_ball_of_no_radius_is_refused() {
    for q16 in [0, -65_536] {
        let refused = refusal(|desc| desc.forms[1].scale = scale(q16));
        assert!(refused.contains("size of a form"), "{refused}");
    }
    let refused = refusal(|desc| desc.forms[0].roll = Some(0));
    assert!(refused.contains("size of a form"), "{refused}");
}

#[test]
fn a_form_with_too_many_poses_is_refused() {
    let pose = PoseCue {
        parameter: String::new(),
        modifier: String::new(),
        value_bp: 0,
    };
    let refused = refusal(|desc| desc.forms[0].poses = vec![pose; MAX_TABLE + 1]);
    assert!(refused.contains("poses of a form"), "{refused}");
}

#[test]
fn a_unit_that_may_only_be_of_no_size_and_a_change_that_takes_no_time_are_refused() {
    let refused = refusal(|desc| desc.body_limits[1].most = scale(0));
    assert!(refused.contains("size of a body"), "{refused}");
    let refused = refusal(|desc| desc.body_changes[1].millis = Some(0));
    assert!(refused.contains("size of a body"), "{refused}");
}

#[test]
fn what_is_out_of_order_or_told_twice_is_refused() {
    type Spoil = fn(&mut MatchDescriptor);
    let spoilt: [(Spoil, Spoil, &str); 4] = [
        (
            |desc| desc.forms.reverse(),
            |desc| desc.forms[1] = form("a"),
            "form order",
        ),
        (
            |desc| desc.gestures.reverse(),
            |desc| desc.gestures[1] = gesture("a"),
            "gesture order",
        ),
        (
            |desc| desc.body_changes.reverse(),
            |desc| desc.body_changes[1] = change("a"),
            "body change order",
        ),
        (
            |desc| desc.body_limits.reverse(),
            |desc| desc.body_limits[1] = limit("a"),
            "body limit order",
        ),
    ];
    for (reversed, twice, reason) in spoilt {
        for spoil in [reversed, twice] {
            let refused = refusal(spoil);
            assert!(refused.contains(reason), "{refused}");
        }
    }
}
