use super::*;
use dotaoss_proto::Ticks;
use gemdota_assets::{BodyLimit, Scale};

const RATE: u32 = 30;
const TICK: i64 = 1_000_000 / RATE as i64;
/// Effects by their number, as each of these does to a body what the table of a test has it do. This one
/// is like a Black King Bar, and like a Minotaur Horn from the other of its two sources.
const BAR: usize = 0;
const LUST: usize = 1;
const TONIC: usize = 2;
const WARPATH: usize = 3;
const BLIND: usize = 4;

fn key(modifier: usize) -> &'static str {
    crate::forms::tests::effect(modifier).key
}

/// What a modifier that two things put on is from.
fn sources() -> [&'static str; 2] {
    let known = dotaoss_core::ABILITIES.iter().map(|def| def.key);
    let mut known = known.filter(|key| !key.is_empty());
    [(); 2].map(|()| known.next().expect("many abilities"))
}

/// Who only gets so large.
fn limited() -> &'static str {
    dotaoss_core::HEROES[0].key
}

fn row(modifier: usize, percent: i32) -> BodyChange {
    BodyChange {
        modifier: key(modifier).into(),
        size_bp: percent * 100,
        ..BodyChange::default()
    }
}

/// The rows of the game that these tests are about.
fn changes() -> BodyChanges {
    let desc = MatchDescriptor {
        body_changes: vec![
            row(BAR, 30),
            BodyChange {
                source: Some(sources()[1].into()),
                ..row(BAR, 40)
            },
            BodyChange {
                size_bp_per_stack: 500,
                word: Some("raging".into()),
                ..row(WARPATH, 1)
            },
            row(LUST, 25),
            BodyChange {
                millis: Some(100),
                full_millis: Some(4_000),
                ..row(TONIC, 30)
            },
            BodyChange {
                takes_scepter: true,
                ..row(BLIND, -15)
            },
        ],
        body_limits: vec![BodyLimit {
            unit: limited().into(),
            most: Scale::from_q16(79_954).expect("a scale"),
        }],
        ..MatchDescriptor::default()
    };
    BodyChanges::read(&desc)
}

fn worn(modifier: usize, stacks: Option<u32>, by: Option<Inflictor>) -> EffectView {
    EffectView {
        key: 0,
        id: crate::forms::tests::effect(modifier).id,
        time: None,
        stacks,
        caster: Some(EntityId::new(7, 0)),
        inflictor: by,
        effective_controls: 0,
    }
}

fn assert_close(size: f32, wanted: f32) {
    assert!((size - wanted).abs() < 1e-5, "{size}, not {wanted}");
}

/// It came at one time or went at one.
fn told(effect: &EffectView, before: Option<u32>, after: Option<u32>) -> EffectChange {
    EffectChange {
        effect: effect.id,
        inflictor: effect.inflictor,
        caster: effect.caster,
        before,
        after,
        time: effect.time,
    }
}

fn size(effects: &[EffectView], changed: &[(EffectChange, i64)], now: i64) -> f32 {
    size_of(None, 1.0, effects, changed, now)
}

fn size_of(
    unit: Option<&str>,
    form: f32,
    effects: &[EffectView],
    changed: &[(EffectChange, i64)],
    now: i64,
) -> f32 {
    changes().size(&Body {
        template: unit.map(|unit| UnitTemplateId::from_key(unit).expect("a unit")),
        effects,
        changed,
        form,
        now,
        since_told: 0.0,
        ticks_per_second: RATE as f32,
        has_scepter: &|_| false,
    })
}

/// `GetModelScale` of Axe on ticks of the live game, by seconds since a Black King Bar was used. He is
/// 1.12 times as large as his model.
#[test]
fn a_body_grows_as_in_the_live_game() {
    const LIVE: [(f32, f32); 8] = [
        (0.2, 1.17537),
        (0.4, 1.22953),
        (0.7, 1.29001),
        (1.0, 1.33441),
        (1.4, 1.37801),
        (1.8, 1.41020),
        (2.2, 1.43494),
        (2.5, 1.45004),
    ];
    let bar = worn(BAR, None, None);
    let came = [(told(&bar, None, Some(0)), 0)];
    for (seconds, live) in LIVE {
        // What the server tells of is seen a tick later.
        let now = (seconds * 1e6) as i64 - TICK;
        let ours = 1.12 * size(std::slice::from_ref(&bar), &came, now);
        assert!((ours - live).abs() < 0.007, "{seconds}: {ours}, not {live}");
    }
    assert_close(size(&[bar], &came, 9_000_000), 1.3);
}

#[test]
fn a_body_whose_changes_are_long_past_is_of_its_full_size_at_once() {
    assert_close(size(&[worn(BAR, None, None)], &[], 0), 1.3);
    assert_close(size(&[], &[], 0), 1.0);
}

/// Live: 1.12 to 1.736 with both, and to 1.4 once the first is over.
#[test]
fn sizes_add_up_and_one_that_goes_leaves_the_others() {
    let [bar, lust] = [BAR, LUST].map(|modifier| worn(modifier, None, None));
    assert_close(size(&[bar, lust], &[], 0), 1.55);
    let gone = [(told(&bar, Some(0), None), 0)];
    let at = |now| size(std::slice::from_ref(&lust), &gone, now);
    assert_close(at(0), 1.55);
    let halfway = at(1_250_000);
    assert!((halfway - (1.55 - 0.3 * 0.75)).abs() < 1e-4, "{halfway}");
    assert_close(at(2_500_000), 1.25);
}

#[test]
fn another_change_sets_out_from_the_size_that_is_seen() {
    let bar = worn(BAR, None, None);
    let came = (told(&bar, None, Some(0)), 0);
    let went = (told(&bar, Some(0), None), 500_000);
    let seen = size(std::slice::from_ref(&bar), &[came], 500_000);
    assert!((1.05..1.25).contains(&seen), "{seen}");
    assert_eq!(size(&[], &[came, went], 500_000), seen);
    assert_close(size(&[], &[came, went], 3_000_000), 1.0);
}

/// Ogre Magi and Primal Beast have MaxModelScaleMultiplier.
#[test]
fn a_unit_gets_no_larger_than_its_limit() {
    let both = [BAR, LUST].map(|modifier| worn(modifier, None, None));
    let ogre = size_of(Some(limited()), 1.0, &both, &[], 0);
    assert!((ogre - 1.22).abs() < 1e-4, "{ogre}");
}

/// A dragon is 1.3 times as large by its form, and three tenths of the hero more.
#[test]
fn what_a_form_adds_is_no_reason_to_add_more() {
    let dragon = size_of(None, 1.3, &[worn(BAR, None, None)], &[], 0);
    assert!((dragon * 1.3 - 1.6).abs() < 1e-5, "{dragon}");
}

#[test]
fn the_source_of_a_modifier_tells_by_how_much() {
    let [usual, other] = sources().map(|name| AbilityId::from_key(name).map(Inflictor::Ability));
    let horn = worn(BAR, None, other);
    assert_close(size(&[horn], &[], 0), 1.4);
    let bar = worn(BAR, None, usual);
    assert_close(size(&[bar], &[], 0), 1.3);
}

#[test]
fn each_stack_makes_a_body_larger() {
    let paths = |stacks| worn(WARPATH, Some(stacks), None);
    assert_close(size(&[paths(4)], &[], 0), 1.21);
    let more = [(told(&paths(4), Some(1), Some(4)), 0)];
    assert_close(size(&[paths(4)], &more, 0), 1.06);
}

#[test]
fn a_change_for_a_scepter_takes_one() {
    let blind = worn(BLIND, None, None);
    assert_close(size(std::slice::from_ref(&blind), &[], 0), 1.0);
    let seen = |has_scepter: &dyn Fn(EntityId) -> bool| {
        changes().size(&Body {
            template: None,
            effects: std::slice::from_ref(&blind),
            changed: &[],
            form: 1.0,
            now: 0,
            since_told: 0.0,
            ticks_per_second: 30.0,
            has_scepter,
        })
    };
    assert_close(seen(&|caster| caster == EntityId::new(7, 0)), 0.85);
}

/// The tonic lasts for eight seconds and is of its full strength for four.
#[test]
fn a_strength_that_fades_is_gone_by_the_end() {
    let left = |seconds: u32| {
        let tonic = EffectView {
            time: Some(CooldownView {
                left: Ticks::new(seconds * RATE),
                total: Ticks::new(8 * RATE),
            }),
            ..worn(TONIC, None, None)
        };
        size(&[tonic], &[], 0)
    };
    for seconds in [8, 5, 4] {
        assert_close(left(seconds), 1.3);
    }
    assert!((left(2) - 1.15).abs() < 1e-4);
    assert_close(left(0), 1.0);
}

#[test]
fn a_model_moves_by_the_first_word_it_knows() {
    let paths = worn(WARPATH, Some(1), None);
    let effects = vec![worn(BAR, None, None), paths];
    let unit = crate::forms::tests::unit(1, effects, Vec::new());
    let known = |word: &str| (word == "raging").then_some(5);
    assert_eq!(changes().word(&unit, known), Some(5));
    assert_eq!(changes().word(&unit, |_| None::<u8>), None);
}

/// The log tells of the bar once, however often he was out of sight, and of none that he has lost there.
#[test]
fn who_comes_out_of_the_fog_is_as_large_as_what_he_wears_makes_him() {
    let bar = worn(BAR, None, None);
    let came = [(told(&bar, None, Some(0)), 0)];
    let watched = size(std::slice::from_ref(&bar), &came, 1_100_000);
    assert!((1.2..1.3).contains(&watched), "{watched}");
    assert_close(size(&[], &[], 1_100_000), 1.0);
}

/// All that he wore is gone from him with his death.
#[test]
fn who_falls_lies_there_as_large_as_he_was_and_shrinks_from_that() {
    let bar = worn(BAR, None, None);
    let [came, fell] = [
        (told(&bar, None, Some(0)), 0),
        (told(&bar, Some(0), None), 1_000_000),
    ];
    let stood = size(std::slice::from_ref(&bar), &[came], 1_000_000);
    let lies = |now| size(&[], &[came, fell], now);
    assert_close(lies(1_000_000), stood);
    assert!((1.0..stood).contains(&lies(1_500_000)));
    assert_close(lies(3_500_000), 1.0);
    // The bar came too long ago for the log to tell of that.
    let long_ago = |now| size(&[], &[fell], now);
    assert_close(long_ago(1_000_000), 1.3);
    assert_close(long_ago(3_500_000), 1.0);
}

/// What is taken away before its time goes from what was left of it.
#[test]
fn a_strength_that_fades_shrinks_a_body_from_what_was_left_of_it() {
    let left = |ticks| EffectView {
        time: Some(CooldownView {
            left: Ticks::new(ticks),
            total: Ticks::new(8 * RATE),
        }),
        ..worn(TONIC, None, None)
    };
    let gone = |ticks: u32, now| {
        let at = i64::from(8 * RATE - ticks) * TICK;
        let came = (told(&left(8 * RATE), None, Some(0)), 0);
        let went = (told(&left(ticks), Some(0), None), at);
        size(&[], &[came, went], at + now)
    };
    assert_close(gone(6 * RATE, 0), 1.3);
    assert_close(gone(6 * RATE, 100_000), 1.0);
    let faded = gone(2 * RATE, 0);
    assert!((faded - 1.15).abs() < 1e-4, "{faded}");
    assert_close(gone(0, 0), 1.0);
}
