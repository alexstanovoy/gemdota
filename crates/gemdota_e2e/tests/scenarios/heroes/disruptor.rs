//! What Disruptor shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, EntityId, Fixed, HeroId, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn changed_world_pixels(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> usize {
    let (x0, x1) = (width / 6, width * 99 / 100);
    let (y0, y1) = (height / 18, height * 3 / 4);
    before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
        .filter(|&(index, (a, b))| {
            let (x, y) = (index as u32 % width, index as u32 / width);
            (x0..x1).contains(&x)
                && (y0..y1).contains(&y)
                && (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum::<u32>() > 60
        })
        .count()
}

fn status_words(duel: &Duel) -> Vec<String> {
    let overlay = duel.screen.presenter.client().world_overlay();
    let Some(bars) = overlay.bars() else {
        return Vec::new();
    };
    let ui = bars.ui();
    let Ok(rows) = ui.descendants(ui.root()) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref().map(str::trim))
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn rest(duel: &mut Duel) {
    duel.cheat(Cheat::Refresh);
    if let Some(foe) = duel.foe {
        let max_hp = duel.read(foe, |unit| unit.max_hp);
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(CheatHp::new(max_hp).expect("valid hp")),
        });
    }
    duel.ticks(45);
    duel.screen.forget();
}

fn push_away() -> (Duel, EntityId, Vec2) {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [300, 200]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.give("item_force_staff");
    let toward = duel.read(duel.own(), |unit| unit.pos) + Vec2::from_ints(300, -900);
    duel.cheat(Cheat::SetFacing {
        target: Target::Unit(foe),
        toward,
    });
    rest(&mut duel);
    duel.ticks(150);
    let stood = duel.read(foe, |unit| unit.pos);
    duel.cast("item_force_staff", Aim::Foe);
    duel.ticks(45);
    duel.screen.forget();
    (duel, foe, stood)
}

#[test]
fn disruptor_casts_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [450, 0]);
    duel.screen.order(Action::Hold);

    let casts = [
        (
            "disruptor_thunder_strike",
            Aim::Foe,
            "disruptor_thunder_strike_bolt",
            "Hero_Disruptor.ThunderStrike.Target",
        ),
        (
            "disruptor_kinetic_field",
            Aim::UnderFoe,
            "disruptor_kineticfield",
            "Hero_Disruptor.KineticField",
        ),
        (
            "disruptor_static_storm",
            Aim::UnderFoe,
            "disruptor_static_storm",
            "Hero_Disruptor.StaticStorm",
        ),
    ];
    for (ability, aim, system, sound) in casts {
        rest(&mut duel);
        let before = duel.screen.picture();
        duel.cast(ability, aim);
        let mut peak_drawn = 0;
        let mut peak_changed = 0;
        for tick in 1..=90 {
            duel.ticks(1);
            peak_drawn = peak_drawn.max(duel.screen.drawn(system));
            if [4, 8, 16, 45, 90].contains(&tick) {
                let now = duel.screen.picture();
                peak_changed =
                    peak_changed.max(changed_world_pixels(&before, &now, duel.screen.size));
            }
        }
        expect(
            (ability, peak_drawn > 50, peak_changed > 2_000),
            Expected::contract(
                "the spell draws its system visibly on screen",
                (ability, true, true),
            ),
        );
        duel.expect_heard(&[(sound, 1)]);
        duel.ticks(150);
    }
}

#[test]
#[ignore = "red: GD-G06-007: Glimpse effects linger for 20 seconds after the foe returns and Glimpse.End is silent"]
fn a_glimpse_is_over_when_the_foe_is_back() {
    let (mut duel, foe, stood) = push_away();
    duel.cast("disruptor_glimpse", Aim::Foe);

    let mut travel = 0;
    for _ in 0..180 {
        duel.ticks(1);
        travel = travel.max(duel.screen.drawn("disruptor_glimpse_travel"));
    }

    let is_back = duel
        .read(foe, |unit| unit.pos)
        .within(stood, Fixed::from_int(64));
    let left: Vec<_> = duel
        .screen
        .effects("glimpse")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.root)
        .collect();
    expect(
        (
            is_back,
            travel > 0,
            left,
            duel.screen.heard("Hero_Disruptor.Glimpse.Target"),
            duel.screen.heard("Hero_Disruptor.Glimpse.End"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "the foe returns, travel drew, no Glimpse effect remains four seconds later, and Target and End both sound once",
            (true, true, Vec::<String>::new(), 1, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-026: Glimpse destination is not told, so the end marker draws on the foe instead of where it goes"]
fn a_glimpse_shows_the_way_back() {
    let (mut duel, _, stood) = push_away();
    duel.cast("disruptor_glimpse", Aim::Foe);

    let mut marked = Vec::new();
    for _ in 0..16 {
        duel.ticks(1);
        for effect in duel.screen.effects("disruptor_glimpse_targetend") {
            if effect_drawn(&effect) > 0 {
                marked.push(effect.points[0]);
            }
        }
    }

    let farthest = marked
        .iter()
        .map(|&[x, y, _]| (x - stood.x.to_f32()).hypot(y - stood.y.to_f32()))
        .reduce(f32::max);
    expect(
        (
            farthest.is_some_and(|gap| gap < 64.0),
            duel.screen.heard("Hero_Disruptor.Glimpse.Destination"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "the Glimpse destination mark draws where Axe stood and Glimpse.Destination sounds once",
            (true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-023: Thunder Strike slow uses a non-stock modifier name and shows no slow or frost effects"]
fn a_thunder_strike_slows_in_sight() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.cast("disruptor_thunder_strike", Aim::Foe);

    let mut slow_drawn = 0;
    let mut frost_live = false;
    let mut stock_slow_mod = false;
    for _ in 0..24 {
        duel.ticks(1);
        slow_drawn = slow_drawn.max(duel.screen.drawn("generic_slowed_cold"));
        frost_live |= !duel.screen.effects("status_effect_frost").is_empty();
        stock_slow_mod |= duel.read(foe, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_disruptor_thunderstrike_slow")
            })
        });
    }

    let struck = duel.read(foe, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_disruptor_thunder_strike")
        })
    });
    expect(
        (
            struck,
            stock_slow_mod,
            slow_drawn > 0,
            frost_live,
            duel.screen.heard("Hero_Disruptor.ThunderStrike.Target"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "struck, stock slow modifier applied, generic_slowed_cold drawn, frost status active, and heard once",
            (true, true, true, true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-021: Kinetic Field lays no modifier_disruptor_kinetic_field and does not tint trapped foes"]
fn a_kinetic_field_marks_whom_it_holds() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.cast("disruptor_kinetic_field", Aim::UnderFoe);

    let mut field_drawn = 0;
    let mut held_mod = false;
    let mut tint_live = false;
    for _ in 0..75 {
        duel.ticks(1);
        field_drawn = field_drawn.max(duel.screen.drawn("disruptor_kineticfield"));
        held_mod |= duel.read(foe, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_disruptor_kinetic_field")
            })
        });
        tint_live |= !duel
            .screen
            .effects("status_effect_disruptor_kinetic_fieldslow")
            .is_empty();
    }

    expect(
        (
            field_drawn > 0,
            held_mod,
            tint_live,
            duel.screen.heard("Hero_Disruptor.KineticField"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "the field draws, Axe wears modifier_disruptor_kinetic_field and its tint, and KineticField sounds once",
            (true, true, true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-022: Aghanim's Scepter Static Storm shows neither generic_muted nor overhead MUTED"]
fn a_scepter_storm_mutes_in_sight() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.screen.order(Action::Hold);
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("disruptor_static_storm", Aim::UnderFoe);
    let mut silenced = 0;
    let mut muted = 0;
    let mut saw_muted_word = false;
    for _ in 0..60 {
        duel.ticks(1);
        silenced = silenced.max(duel.screen.drawn("generic_silenced"));
        muted = muted.max(duel.screen.drawn("generic_muted"));
        if status_words(&duel).iter().any(|word| word == "muted") {
            saw_muted_word = true;
        }
    }

    let in_storm = duel.read(foe, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_disruptor_static_storm")
        })
    });
    expect(
        (
            in_storm,
            silenced > 0,
            muted > 0,
            saw_muted_word,
            duel.screen.heard("Hero_Disruptor.StaticStorm"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "held by Static Storm, silenced and muted in sight with overhead MUTED, and heard once",
            (true, true, true, true, 1, true),
        ),
    );
}
