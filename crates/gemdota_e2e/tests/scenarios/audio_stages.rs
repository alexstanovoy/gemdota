//! Spells that are heard more than once: the warning, the blast, and what rolls on from there. When
//! each is heard, where, and by which side.
use super::audio_casts::{Aim, Duel, STOP, stock};
use dotaoss_proto::{
    AbilityId, Angle, DamageKind, EntityId, EventKind, Fixed, HeroId, Inflictor, ItemId,
    TalentSlot, Team, Tick,
};
use gemdota_audio::{
    Action, Audience, Epoch, Follow, Listener, Perspective, Point, Sample, Seed, Source, VoiceId,
};
use gemdota_engine::api::{Clock, Soundtrack, TerrainGrid};
use gemdota_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota_testkit::{Expected, Manual, Server, expect};
use std::collections::{BTreeMap, BTreeSet};

const TICKS_PER_SECOND: u64 = 30;
/// By how many ticks a blast may be heard before or after the match deals its damage.
const SLACK: u64 = 1;
pub(super) const CASTER: usize = 0;
const ENEMY: usize = 1;

/// One sound that was started, the tick it was started on and the one it was stopped on.
#[derive(Debug)]
struct Heard {
    name: String,
    began: u64,
    ended: Option<u64>,
    source: Source,
}

/// What one seat was told and heard of a duel, by the tick of each.
#[derive(Default)]
struct Account {
    heard: Vec<Heard>,
    /// When the spell was cast, and when it hurt someone.
    casts: Vec<u64>,
    blows: Vec<u64>,
    /// Which way the caster looked.
    facing: Option<Angle>,
    /// Where each source that moves was heard, on every tick.
    places: BTreeMap<Follow, Vec<(u64, Point)>>,
}

impl Account {
    /// How many ticks after the first cast each sound of this name was started.
    fn after_cast(&self, name: &str) -> Vec<u64> {
        let named = self.heard.iter().filter(|heard| heard.name == name);
        let cast = self.casts.first().copied().expect("the spell was cast");
        named
            .map(|heard| heard.began.saturating_sub(cast))
            .collect()
    }

    fn times(&self, name: &str) -> usize {
        self.after_cast(name).len()
    }

    /// How many ticks after the first cast the match first dealt its damage.
    fn blow(&self) -> Option<u64> {
        Some(self.blows.first()? - self.casts.first()?)
    }
}

/// What a hero is ordered to use, each with its tick and its aim.
pub(super) type Orders<'a> = &'a [(u64, &'a str, Aim)];

/// All that `orders` use.
pub(super) fn keys<'a>(orders: Orders<'a>) -> Vec<&'a str> {
    let keys = orders.iter().map(|(_, key, _)| *key);
    keys.filter(|key| *key != STOP).collect()
}

/// The spell that `orders` are about, which is the last of them.
pub(super) fn spell_of(orders: Orders<'_>) -> AbilityId {
    let spell = *keys(orders).last().expect("a spell");
    AbilityId::from_key(spell).expect("a stock ability")
}

fn account(hero: HeroId, listens: usize, ticks: u64, orders: Orders<'_>) -> Account {
    account_of(&mut Duel::new(hero, &keys(orders)), listens, ticks, orders)
}

fn account_sounds(
    hero: HeroId,
    listens: usize,
    ticks: u64,
    orders: Orders<'_>,
    extra: &[&str],
) -> Account {
    account_of(
        &mut Duel::with_sounds(hero, &keys(orders), extra),
        listens,
        ticks,
        orders,
    )
}

/// The same from so many ticks after the cast on, when the connection was lost and is there again.
fn account_after(later: u64, hero: HeroId, listens: usize, orders: Orders<'_>) -> Account {
    let mut duel = Duel::new(hero, &keys(orders));
    duel.lost = Some((spell_of(orders), later));
    account_of(&mut duel, listens, 420, orders)
}

fn account_of(duel: &mut Duel, listens: usize, ticks: u64, orders: Orders<'_>) -> Account {
    let spell = spell_of(orders);
    duel.refresh();
    let mut account = Account::default();
    let mut told = 0;
    let (track, _) = duel.follow(listens, ticks, orders, |tick, track, client| {
        for event in &client.events()[told..] {
            match event {
                EventKind::AbilityCast {
                    ability, facing, ..
                } if *ability == spell => {
                    account.casts.push(tick);
                    account.facing = *facing;
                }
                EventKind::Damaged { inflictor, .. }
                    if *inflictor == Some(Inflictor::Ability(spell)) =>
                {
                    account.blows.push(tick);
                }
                _ => {}
            }
        }
        told = client.events().len();
        let sources = track.commands().iter().filter_map(|c| match c.action {
            Action::Start(start) if start.parent.is_none() => match start.source {
                Source::Follow(follow) => Some(follow),
                _ => None,
            },
            _ => None,
        });
        for follow in sources.collect::<BTreeSet<_>>() {
            if let Some(at) = track.place(Source::Follow(follow)) {
                account.places.entry(follow).or_default().push((tick, at));
            }
        }
    });
    let on_tick = |at: u64| at.div_euclid(48_000 / TICKS_PER_SECOND) + 1;
    let mut going: BTreeMap<VoiceId, usize> = BTreeMap::new();
    for command in track.commands() {
        match command.action {
            Action::Start(start) if start.parent.is_none() => {
                going.insert(start.id, account.heard.len());
                account.heard.push(Heard {
                    name: track.catalog().name(start.event).to_owned(),
                    began: on_tick(command.header.at.0),
                    ended: None,
                    source: start.source,
                });
            }
            Action::Stop { id, .. } => {
                if let Some(index) = going.remove(&id) {
                    account.heard[index].ended = Some(on_tick(command.header.at.0));
                }
            }
            _ => {}
        }
    }
    account
}

/// Stock holds the impact of a meteor back by up to 0.15 s, by chance.
const HELD_BACK: u64 = 5;

/// By this tick the two see each other.
const IN_SIGHT: u64 = 45;

/// How an Invoker brings a spell out, before he casts it on this tick.
const INVOKED: u64 = 40;

fn invoke(orbs: [&'static str; 3], spell: &'static str) -> Vec<(u64, &'static str, Aim)> {
    let orbs = orbs.into_iter().chain(["invoker_invoke"]).zip(1..);
    let orders = orbs.map(|(key, turn)| (turn * 6, key, Aim::Nobody));
    orders.chain([(INVOKED, spell, Aim::Ground)]).collect()
}

fn near(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= SLACK
}

/// When a meteor lands after its cast, in ticks.
const LANDING: u64 = 13 * TICKS_PER_SECOND / 10;
pub(super) const METEOR_LOOP: &str = "Hero_Invoker.ChaosMeteor.Loop";
const VORTEX_LOOP: &str = "Hero_Ancient_Apparition.IceVortex.lp";

pub(super) fn meteor() -> Vec<(u64, &'static str, Aim)> {
    invoke(
        ["invoker_exort", "invoker_exort", "invoker_wex"],
        "invoker_chaos_meteor",
    )
}

/// A whole number of the stock script, at a level counted from zero.
fn value(ability: &str, name: &str, level: usize) -> i32 {
    let data = dotaoss_core::ability_data(ability).expect("the stock numbers");
    data.find(name).expect("a stock value").at(level).int()
}

/// What moves with a meteor.
fn rolling(account: &Account) -> Follow {
    let mut heard = account.heard.iter();
    let rolling = heard.find(|heard| heard.name == METEOR_LOOP);
    match rolling.expect("the loop was heard").source {
        Source::Follow(meteor) => meteor,
        stays => panic!("the loop stays at {stays:?}"),
    }
}

/// How many ticks after the cast each sound of this name began and ended.
fn spans(account: &Account, name: &str) -> Vec<(u64, Option<u64>)> {
    let named = account.heard.iter().filter(|heard| heard.name == name);
    let since = |tick: u64| tick - account.casts[0];
    named
        .map(|heard| (since(heard.began), heard.ended.map(since)))
        .collect()
}

#[test]
fn a_chaos_meteor_is_cast_lands_and_rolls_on_until_it_is_spent() {
    let ours = account(HeroId::INVOKER, CASTER, 330, &meteor());
    let name = |stage: &str| format!("Hero_Invoker.ChaosMeteor.{stage}");
    expect(
        [name("Cast"), name("Loop")].map(|name| ours.after_cast(&name)),
        Expected::contract("it is heard from the cast on", [vec![0], vec![0]]),
    );
    let impact = ours.after_cast(&name("Impact"));
    let [impact] = impact[..] else {
        panic!("it landed {impact:?}");
    };
    expect(
        (LANDING..=LANDING + HELD_BACK).contains(&impact),
        Expected::contract("it is heard once more as it lands, 1.3 s later", true),
    );
    let cast = ours.casts[0];
    let places = &ours.places[&rolling(&ours)];
    let east = |tick: u64| {
        let at = places.iter().find(|(then, _)| *then == cast + tick);
        at.expect("a place while it rolls").1.0[0]
    };
    // The hero has the eighth level of every orb.
    let distance = value("invoker_chaos_meteor", "travel_distance", 7) as u64;
    let speed = value("invoker_chaos_meteor", "travel_speed", 0) as u64;
    let rolls = distance * TICKS_PER_SECOND / speed;
    expect(
        east(LANDING) - east(0),
        Expected::contract("until it lands it is heard where it was aimed", 0),
    );
    let second = east(LANDING + TICKS_PER_SECOND) - east(LANDING);
    expect(
        second.abs_diff(speed as i32 * 1000) < 100,
        Expected::contract("then it moves on as fast as the meteor rolls", true),
    );
    let [(_, Some(ended))] = spans(&ours, METEOR_LOOP)[..] else {
        panic!("the loop does not come to an end");
    };
    expect(
        ended.abs_diff(LANDING + rolls) <= 2 * SLACK,
        Expected::contract("and it ends when the meteor is spent", true),
    );
    expect(
        ours.times(&name("Damage")) >= 2,
        Expected::contract("whom it burns is heard again and again", true),
    );
}

/// In the game an enemy nearby hears the meteor roll as well. That it does not here is a gap in what
/// the server tells: neither the point of the cast nor, in any view, the meteor.
#[test]
fn an_enemy_hears_a_chaos_meteor_being_cast_and_strike_and_is_not_yet_told_where_it_rolls() {
    let theirs = account(HeroId::INVOKER, ENEMY, 200, &meteor());
    let times = |stage: &str| theirs.times(&format!("Hero_Invoker.ChaosMeteor.{stage}"));
    expect(
        ["Cast", "Impact"].map(times),
        Expected::contract("both are heard by an enemy too", [1, 1]),
    );
    expect(
        times("Loop"),
        Expected::self_check(
            "known gap: the server does not tell an enemy where a meteor rolls",
            0,
        ),
    );
}

/// A spell that warns its own side: whose it is, how it is cast, the warning and the blast.
type Warned = (
    HeroId,
    Vec<(u64, &'static str, Aim)>,
    &'static str,
    &'static str,
);

fn warned() -> Vec<Warned> {
    let ground = |spell| vec![(1, spell, Aim::Ground)];
    vec![
        (
            HeroId::LINA,
            ground("lina_light_strike_array"),
            "Ability.PreLightStrikeArray",
            "Ability.LightStrikeArray",
        ),
        (
            HeroId::KUNKKA,
            ground("kunkka_torrent"),
            "Ability.pre.Torrent",
            "Ability.Torrent",
        ),
        (
            HeroId::KUNKKA,
            ground("kunkka_ghostship"),
            "Ability.Ghostship.bell",
            "Ability.Ghostship.crash",
        ),
        (
            HeroId::PUGNA,
            ground("pugna_nether_blast"),
            "Hero_Pugna.NetherBlastPreCast",
            "Hero_Pugna.NetherBlast",
        ),
        (
            HeroId::INVOKER,
            invoke(["invoker_exort"; 3], "invoker_sun_strike"),
            "Hero_Invoker.SunStrike.Charge",
            "Hero_Invoker.SunStrike.Ignite",
        ),
        (
            HeroId::SLARK,
            vec![(2, "slark_dark_pact", Aim::Nobody)],
            "Hero_Slark.DarkPact.PreCast",
            "Hero_Slark.DarkPact.Cast",
        ),
    ]
}

#[test]
fn the_side_of_the_caster_hears_the_warning_and_the_blast() {
    for (hero, orders, warning, blast) in warned() {
        let ours = account(hero, CASTER, INVOKED + 130, &orders);
        expect(
            (ours.after_cast(warning), ours.times(blast)),
            Expected::contract(warning, (vec![0], 1)),
        );
    }
}

/// That the warning is kept from an enemy is how build 7029 plays it, and so it is to stay. A blast
/// that strikes nobody is heard by an enemy in the game, but is not told to one yet.
#[test]
fn an_enemy_hears_no_warning_as_in_the_game_and_the_blast_as_it_strikes() {
    for (hero, orders, warning, blast) in warned() {
        let theirs = account(hero, ENEMY, INVOKED + 130, &orders);
        expect(
            (warning, theirs.times(warning)),
            Expected::contract(
                "build 7029 warns the side of the caster alone",
                (warning, 0),
            ),
        );
        expect(
            (blast, theirs.times(blast)),
            Expected::contract("whom it strikes hears it", (blast, 1)),
        );
        let struck = theirs.blows[0] - theirs.casts[0];
        expect(
            theirs.after_cast(blast),
            Expected::contract("it is heard on the tick on which it strikes", vec![struck]),
        );
    }
}

/// What each side hears of a spell as it is wound up and cast: only that of the caster, both, and
/// only the other one. All of it was heard so from build 7029, on either side, and is to stay so.
#[test]
fn what_stock_plays_to_one_side_is_kept_from_the_other() {
    let (ground, nobody) = (Aim::Ground, Aim::Nobody);
    let nothing: &[&str] = &[];
    for (hero, spell, aim, allies, both, enemies) in [
        (
            HeroId::ABYSSAL_UNDERLORD,
            "abyssal_underlord_firestorm",
            ground,
            &[
                "Hero_AbyssalUnderlord.Firestorm.Start",
                "Hero_AbyssalUnderlord.Firestorm.Cast",
            ][..],
            nothing,
            nothing,
        ),
        (
            HeroId::ABYSSAL_UNDERLORD,
            "abyssal_underlord_pit_of_malice",
            ground,
            &["Hero_AbyssalUnderlord.PitOfMalice.Start"],
            &["Hero_AbyssalUnderlord.PitOfMalice"],
            nothing,
        ),
        (
            HeroId::SAND_KING,
            "sandking_epicenter",
            nobody,
            &["Ability.SandKing_Epicenter.spell"],
            nothing,
            nothing,
        ),
        (
            HeroId::WINDRUNNER,
            "windrunner_powershot",
            ground,
            &["Ability.PowershotPull"],
            &["Ability.Powershot"],
            nothing,
        ),
        (
            HeroId::SILENCER,
            "silencer_global_silence",
            nobody,
            &["Hero_Silencer.GlobalSilence.Cast"],
            nothing,
            &["Hero_Silencer.GlobalSilence.Effect"],
        ),
    ] {
        let heard = [CASTER, ENEMY].map(|listens| {
            let account = account(hero, listens, 160, &[(IN_SIGHT, spell, aim)]);
            let once = |cues: &[&str]| cues.iter().map(|cue| account.times(cue)).collect();
            (account.casts.len(), [allies, both, enemies].map(once))
        });
        let all = |cues: &[&str], times: usize| vec![times; cues.len()];
        expect(
            heard,
            Expected::contract(
                spell,
                [
                    (1, [all(allies, 1), all(both, 1), all(enemies, 0)]),
                    (1, [all(allies, 0), all(both, 1), all(enemies, 1)]),
                ],
            ),
        );
    }
}

/// Where a spell is aimed is told only once it is cast. Until then it is heard at its caster.
#[test]
fn a_cue_on_the_ground_is_heard_while_the_spell_is_wound_up() {
    let spell = [(2, "dark_willow_terrorize", Aim::Ground)];
    let ours = account(HeroId::DARK_WILLOW, CASTER, 60, &spell);
    let cues = ["Hero_DarkWillow.Fear.Cast", "Hero_DarkWillow.Fear.Location"];
    expect(
        cues.map(|cue| ours.times(cue)),
        Expected::contract("both cues of the wind-up are heard", [1, 1]),
    );
}

#[test]
fn whom_a_spell_strikes_is_heard_to_be_struck() {
    for (hero, orders, impact) in [
        (
            HeroId::MIRANA,
            vec![(2, "mirana_arrow", Aim::Ground)],
            "Hero_Mirana.ArrowImpact",
        ),
        (
            HeroId::TUSK,
            vec![
                (45, "tusk_launch_snowball", Aim::Nobody),
                (2, "tusk_snowball", Aim::Foe),
            ],
            "Hero_Tusk.Snowball.ProjectileHit",
        ),
        (
            HeroId::PANGOLIER,
            vec![(2, "pangolier_gyroshell", Aim::Nobody)],
            "Hero_Pangolier.Gyroshell.Stun",
        ),
        (
            HeroId::BLOODSEEKER,
            vec![(2, "bloodseeker_blood_bath", Aim::Ground)],
            "hero_bloodseeker.bloodRite.silence",
        ),
    ] {
        for listens in [CASTER, ENEMY] {
            let account = account(hero, listens, 200, &orders);
            let mut struck = account.heard.iter().filter(|heard| heard.name == impact);
            let first = struck.next().map(|heard| heard.began);
            let blow = account.blows.first().copied();
            expect(
                (first.is_some(), first),
                Expected::contract(impact, (true, blow)),
            );
        }
    }
}

/// What each spell is heard to do some time after its cast, by its values.
#[test]
fn a_blast_is_heard_as_the_match_deals_its_damage() {
    let once = |spell, aim| vec![(2, spell, aim)];
    let (ground, nobody) = (Aim::Ground, Aim::Nobody);
    for (hero, orders, blast) in [
        (
            HeroId::LINA,
            once("lina_light_strike_array", ground),
            "Ability.LightStrikeArray",
        ),
        (
            HeroId::KUNKKA,
            once("kunkka_torrent", ground),
            "Ability.Torrent",
        ),
        (
            HeroId::KUNKKA,
            once("kunkka_ghostship", ground),
            "Ability.Ghostship.crash",
        ),
        (
            HeroId::PUGNA,
            once("pugna_nether_blast", ground),
            "Hero_Pugna.NetherBlast",
        ),
        (
            HeroId::LESHRAC,
            once("leshrac_split_earth", ground),
            "Hero_Leshrac.Split_Earth",
        ),
        (
            HeroId::CENTAUR,
            once("centaur_hoof_stomp", nobody),
            "Hero_Centaur.HoofStomp",
        ),
        (
            HeroId::SLARK,
            once("slark_dark_pact", nobody),
            "Hero_Slark.DarkPact.Cast",
        ),
        (
            HeroId::INVOKER,
            invoke(["invoker_exort"; 3], "invoker_sun_strike"),
            "Hero_Invoker.SunStrike.Ignite",
        ),
        (
            HeroId::INVOKER,
            invoke(["invoker_wex"; 3], "invoker_emp"),
            "Hero_Invoker.EMP.Discharge",
        ),
    ] {
        let ours = account(hero, CASTER, INVOKED + 130, &orders);
        let heard = ours.after_cast(blast);
        let struck = ours
            .blow()
            .unwrap_or_else(|| panic!("{blast}: nobody was struck"));
        println!("{blast}: heard {heard:?}, struck {struck}");
        expect(
            (heard.len(), heard.iter().all(|&at| near(at, struck))),
            Expected::contract(blast, (1, true)),
        );
    }
}

#[test]
fn a_spell_that_strikes_several_times_is_heard_each_time() {
    let seconds = |number: u64, first: u64| {
        let ticks = (0..number).map(|beat| first + beat * TICKS_PER_SECOND);
        ticks.collect::<Vec<_>>()
    };
    let rockets = account(
        HeroId::GYROCOPTER,
        CASTER,
        130,
        &[(1, "gyrocopter_call_down", Aim::Ground)],
    );
    expect(
        rockets.after_cast("Hero_Gyrocopter.CallDown.Fire"),
        Expected::contract("three rockets leave a second apart", seconds(3, 0)),
    );
    let stomps = account(
        HeroId::LARGO,
        CASTER,
        300,
        &[(1, "largo_frogstomp", Aim::Ground)],
    );
    let data = dotaoss_core::ability_data("largo_frogstomp").expect("the stock numbers");
    let number = data.find("total_ticks").expect("a stock value").at(3).int() as u64;
    for sound in ["Hero_Largo.Frogstomp.Stomp", "Hero_Largo.Frogstomp.Splash"] {
        expect(
            stomps.after_cast(sound),
            Expected::contract("each stomp of the frog is heard", seconds(number, 15)),
        );
    }
}

/// Twice as many stomps, in half the time each.
const MORE_STOMPS: TalentSlot = TalentSlot::of::<6>();

/// How often a frog stomps at its highest level, without that talent and with it.
fn stomps() -> [(Option<TalentSlot>, usize); 2] {
    let data = dotaoss_core::ability_data("largo_frogstomp").expect("the stock numbers");
    let number = data.find("total_ticks").expect("a stock value").at(3).int() as usize;
    [(None, number), (Some(MORE_STOMPS), 2 * number)]
}

/// The other side is told neither how often a frog will stomp nor how fast.
#[test]
fn each_stomp_is_heard_as_it_strikes_by_either_side_and_with_the_talent_for_more() {
    for (talent, number) in stomps() {
        for listens in [CASTER, ENEMY] {
            let orders = [(1, "largo_frogstomp", Aim::Ground)];
            let mut duel = Duel::new(HeroId::LARGO, &keys(&orders));
            talent.into_iter().for_each(|talent| duel.learn(talent));
            let told = account_of(&mut duel, listens, 330, &orders);
            let struck: Vec<u64> = told.blows.iter().map(|blow| blow - told.casts[0]).collect();
            expect(
                struck.len(),
                Expected::self_check("the frog strikes as often as its values say", number),
            );
            for sound in ["Hero_Largo.Frogstomp.Stomp", "Hero_Largo.Frogstomp.Splash"] {
                let heard = told.after_cast(sound);
                println!("{talent:?}, seat {listens}, {sound}: {heard:?}, struck {struck:?}");
                let pairs = heard.iter().zip(&struck);
                let on_time = pairs.filter(|(heard, struck)| near(**heard, **struck));
                expect(
                    (heard.len(), on_time.count()),
                    Expected::contract("each stomp is heard, and as it strikes", (number, number)),
                );
            }
        }
    }
}

#[test]
fn talent_upgrade_updates_tooltip_and_audio_sequel_identically() {
    let orders = [(1, "largo_frogstomp", Aim::Ground)];
    let inspect = |duel: &mut Duel| {
        let growth = duel.caster_growth();
        let ctx = gemdota_engine::api::HeroBonusContext::of_growth(growth);
        let specials =
            gemdota_engine::api::ability_specials_from_core("largo_frogstomp", &ctx, &[], &[]);
        let val = |key: &str| {
            specials
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(key))
                .and_then(|s| s.levels.last().map(|v| v.to_string()))
                .expect("frogstomp special")
        };
        (val("total_ticks"), val("stomp_interval"))
    };

    let mut base = Duel::new(HeroId::LARGO, &keys(&orders));
    let (base_ticks, base_step) = inspect(&mut base);
    let base_audio = account_of(&mut base, CASTER, 330, &orders);

    let mut talented = Duel::new(HeroId::LARGO, &keys(&orders));
    talented.learn(MORE_STOMPS);
    let (tal_ticks, tal_step) = inspect(&mut talented);
    let tal_audio = account_of(&mut talented, CASTER, 330, &orders);

    expect(
        (
            base_ticks.as_str(),
            base_step.as_str(),
            base_audio.times("Hero_Largo.Frogstomp.Stomp"),
            tal_ticks.as_str(),
            tal_step.as_str(),
            tal_audio.times("Hero_Largo.Frogstomp.Stomp"),
        ),
        Expected::contract(
            "Frogstomp talent doubles stomp count and halves interval identically in tooltip and audio",
            ("7", "1", 7, "14", "0.5", 14),
        ),
    );
}

#[test]
fn a_stomp_that_is_called_off_is_not_heard() {
    let stomp = "centaur_hoof_stomp";
    let orders = [(6, STOP, Aim::Nobody), (1, stomp, Aim::Nobody)];
    let ours = account(HeroId::CENTAUR, CASTER, 60, &orders);
    expect(
        (
            ours.casts.len(),
            ours.blow(),
            ours.times("Hero_Centaur.HoofStomp"),
        ),
        Expected::contract("he winds up, stops, and nothing comes of it", (1, None, 0)),
    );
}

#[test]
fn an_ice_vortex_is_heard_where_it_lies_until_it_is_gone() {
    let vortex = "ancient_apparition_ice_vortex";
    let ours = account(
        HeroId::ANCIENT_APPARITION,
        CASTER,
        420,
        &[(1, vortex, Aim::Ground)],
    );
    let lies = value(vortex, "vortex_duration", 3) as u64;
    expect(
        spans(&ours, VORTEX_LOOP),
        Expected::contract(
            "it goes round for as long as the vortex drags",
            vec![(0, Some(lies * TICKS_PER_SECOND))],
        ),
    );
}

/// A meteor rolls the way from its caster to where it was aimed. Aimed at his own feet, it rolls the
/// way he looks.
#[test]
fn a_meteor_that_is_aimed_at_its_caster_rolls_the_way_he_looks() {
    let mut orders = meteor();
    orders.last_mut().expect("the cast").2 = Aim::Feet;
    let ours = account(HeroId::INVOKER, CASTER, 200, &orders);
    let places = &ours.places[&rolling(&ours)];
    let place = |tick: u64| {
        let at = places
            .iter()
            .find(|(then, _)| *then == ours.casts[0] + tick);
        at.expect("a place while it rolls").1.0
    };
    let [from, to] = [LANDING, LANDING + TICKS_PER_SECOND].map(place);
    let way = [0, 1].map(|axis| f64::from(to[axis] - from[axis]) / 1000.0);
    let heading = dotaoss_core::heading_of(ours.facing.expect("which way he looked"));
    let heading = [heading.x, heading.y].map(|v| f64::from(v.raw));
    let length = f64::hypot(heading[0], heading[1]);
    let speed = f64::from(value("invoker_chaos_meteor", "travel_speed", 0));
    let off = [0, 1].map(|axis| (way[axis] - heading[axis] / length * speed).abs());
    println!("{way:?} within a second, looking {heading:?}");
    expect(
        off.map(|off| off < 1.0),
        Expected::contract("it goes his way, as fast as any other", [true; 2]),
    );
}

/// No view shows a meteor or a vortex, so what is known of them has to outlast the connection.
#[test]
fn what_a_spell_has_sent_is_heard_on_from_where_it_is_once_the_connection_is_there_again() {
    const LOST: u64 = 70;
    let whole = account(HeroId::INVOKER, CASTER, 330, &meteor());
    let after = account_after(LOST, HeroId::INVOKER, CASTER, &meteor());
    let ended = spans(&whole, METEOR_LOOP)[0].1;
    expect(
        spans(&after, METEOR_LOOP),
        Expected::contract(
            "it rolls on, and ends when it would have",
            vec![(LOST, ended)],
        ),
    );
    let place = |account: &Account| {
        let mut places = account.places[&rolling(account)].iter();
        let then = account.casts[0] + LOST + 5;
        places.find(|(tick, _)| *tick == then).expect("a place").1
    };
    expect(
        place(&after),
        Expected::contract("it is where it would have been", place(&whole)),
    );
    let vortex = [(1, "ancient_apparition_ice_vortex", Aim::Ground)];
    let after = account_after(LOST, HeroId::ANCIENT_APPARITION, CASTER, &vortex);
    let lies = value("ancient_apparition_ice_vortex", "vortex_duration", 3) as u64;
    expect(
        spans(&after, VORTEX_LOOP),
        Expected::contract(
            "the vortex goes on for the rest of its time",
            vec![(LOST, Some(lies * TICKS_PER_SECOND))],
        ),
    );
}

#[test]
fn what_a_spell_has_yet_to_do_is_heard_on_its_moment_after_a_new_connection() {
    let stomps = (0..7).map(|beat| 15 + beat * TICKS_PER_SECOND);
    for (hero, spell, aim, later, sound, due) in [
        (
            HeroId::LINA,
            "lina_light_strike_array",
            Aim::Ground,
            8,
            "Ability.LightStrikeArray",
            vec![15],
        ),
        (
            HeroId::CENTAUR,
            "centaur_hoof_stomp",
            Aim::Nobody,
            8,
            "Hero_Centaur.HoofStomp",
            vec![15],
        ),
        (
            HeroId::LARGO,
            "largo_frogstomp",
            Aim::Ground,
            60,
            "Hero_Largo.Frogstomp.Stomp",
            stomps.filter(|&stomp| stomp >= 60).collect::<Vec<_>>(),
        ),
        // On the very tick of the strike, when nothing shows any more that he wound up.
        (
            HeroId::CENTAUR,
            "centaur_hoof_stomp",
            Aim::Nobody,
            15,
            "Hero_Centaur.HoofStomp",
            vec![15],
        ),
        // What has struck before is not heard once more.
        (
            HeroId::LINA,
            "lina_light_strike_array",
            Aim::Ground,
            30,
            "Ability.LightStrikeArray",
            Vec::new(),
        ),
    ] {
        let after = account_after(later, hero, CASTER, &[(1, spell, aim)]);
        expect(after.after_cast(sound), Expected::contract(sound, due));
    }
}

#[test]
fn a_stomp_that_was_called_off_is_not_heard_after_a_new_connection_either() {
    let stomp = "centaur_hoof_stomp";
    for (stopped, later) in [(3, 4), (6, 4), (10, 15)] {
        let orders = [(1 + stopped, STOP, Aim::Nobody), (1, stomp, Aim::Nobody)];
        let after = account_after(later, HeroId::CENTAUR, CASTER, &orders);
        println!("stopped {stopped} ticks after the cast, connected after {later}");
        expect(
            (after.casts.len(), after.times("Hero_Centaur.HoofStomp")),
            Expected::contract("he wound up, stopped, and nothing comes of it", (1, 0)),
        );
    }
}

/// Whom a meteor burns by then it has landed on already.
#[test]
fn an_enemy_hears_a_meteor_burn_after_a_new_connection_and_not_land_a_second_time() {
    let theirs = account_after(70, HeroId::INVOKER, ENEMY, &meteor());
    let times = |stage: &str| theirs.times(&format!("Hero_Invoker.ChaosMeteor.{stage}"));
    expect(
        (times("Damage") > 0, times("Impact")),
        Expected::contract("it burns on, and landed before", (true, 0)),
    );
    expect(
        times("Loop"),
        Expected::self_check(
            "known gap: the server does not tell an enemy where a meteor rolls",
            0,
        ),
    );
}

/// Every value that a row names is one of its ability, or the row would never be heard.
#[test]
fn what_comes_later_is_timed_by_values_that_the_ability_has() {
    let bindings = &stock().bindings;
    let named = bindings.sequels().flat_map(|(sequel, role)| {
        let abilities = bindings.subjects(role);
        abilities.flat_map(move |key| sequel.values().map(move |value| (key, value)))
    });
    let named: Vec<(&str, &str)> = named.collect();
    let unknown = named.iter().filter(|(key, value)| {
        let data = dotaoss_core::ability_data(key);
        data.and_then(|data| data.find(value)).is_none()
    });
    let unknown: Vec<_> = unknown.collect();
    expect(
        (named.is_empty(), unknown),
        Expected::contract("each value is there", (false, Vec::new())),
    );
    let bonuses = named.iter().flat_map(|(key, value)| {
        let value = dotaoss_core::ability_data(key).and_then(|data| data.find(value));
        let bonuses = value.into_iter().flat_map(|value| value.bonuses);
        bonuses.map(move |(bonus, _)| (*key, *bonus))
    });
    let is_talent = |bonus: &str| {
        let trees = dotaoss_core::HEROES.iter().map(|hero| hero.id);
        let mut trees = trees.filter_map(dotaoss_core::hero_talent_keys);
        trees.any(|keys| keys.contains(&bonus))
    };
    let (talents, others): (BTreeSet<_>, BTreeSet<_>) =
        bonuses.partition(|(_, bonus)| is_talent(bonus));
    println!("changed by talents: {talents:?}");
    expect(
        (talents.is_empty(), others),
        Expected::contract(
            "beyond its level only talents change one, which are taken into account",
            (false, BTreeSet::new()),
        ),
    );
}

/// Three items that no recorded match has used often enough to tell how they sound.
#[test]
fn the_shard_of_roshan_is_heard_by_whom_it_changes_and_his_scepter_and_the_rapier_by_nobody() {
    for (item, own) in [
        ("item_rapier", None),
        ("item_ultimate_scepter_roshan", None),
        ("item_aghanims_shard_roshan", Some("hud.equip.agh_shard")),
    ] {
        for (listens, expected) in [(CASTER, own), (ENEMY, None)] {
            let mut duel = Duel::new(HeroId::SVEN, &[item]);
            let id = ItemId::from_key(item).expect("a stock item");
            let mut used = false;
            let orders = [(1, item, Aim::Nobody)];
            let (track, _) = duel.follow(listens, 45, &orders, |_, _, client| {
                let mut told = client.events().iter();
                used |= told
                    .any(|event| matches!(event, EventKind::ItemUsed { item, .. } if *item == id));
            });
            let started = track.commands().iter().filter_map(|c| match c.action {
                Action::Start(start) if start.parent.is_none() => {
                    Some(track.catalog().name(start.event))
                }
                _ => None,
            });
            expect(
                (used, started.collect::<Vec<_>>()),
                Expected::contract(item, (true, expected.into_iter().collect())),
            );
        }
    }
}

/// Who a listener is to whoever casts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listens {
    Caster,
    Ally,
    Enemy,
    Spectator,
}

/// What a listener hears within three seconds. The server tells it of a cast on the ground, unless
/// that was out of its sight, and of the blow on a hero of the other side so many ticks later.
fn told(spell: &str, listens: Listens, in_sight: bool, blow: Option<u32>) -> Vec<String> {
    let server = Server::demo();
    let [mut hero, _foe] = server.playing([HeroId::LINA, HeroId::PUDGE]);
    let rate = hero.app().rate().expect("a rate");
    let mut view = hero.frame().snapshot().clone();
    let of = |team| {
        let mut heroes = view.units.iter().filter(|unit| unit.hero.is_some());
        heroes
            .find(|unit| unit.team == team)
            .expect("a hero in view")
    };
    let (own, foe) = (of(Team::Radiant).clone(), of(Team::Dire).id);
    let mut ally = own.clone();
    (ally.id, ally.owner) = (EntityId::new(4000, 0), None);
    let (caster, victim) = match listens {
        Listens::Caster | Listens::Spectator => (own.id, foe),
        Listens::Ally => (ally.id, foe),
        Listens::Enemy => (foe, own.id),
    };
    view.units.push(ally);
    let ability = AbilityId::from_key(spell).expect("a stock ability");
    // The server does not tell the other side where a spell is aimed or how far it has been learned.
    let aim = (listens != Listens::Enemy).then_some(own.pos);
    let cast = EventKind::AbilityCast {
        caster,
        ability,
        target: None,
        point: aim,
        aim_end: None,
        level: aim.map(|_| 1),
        facing: None,
        audience: None,
    };
    let struck = EventKind::Damaged {
        source: in_sight.then_some(caster),
        target: victim,
        amount: 100,
        kind: DamageKind::Pure,
        inflictor: Some(Inflictor::Ability(ability)),
        removal: false,
        critical: false,
    };
    let (bank, media) = stock().bank(&[spell]);
    let (who, audience) = match listens {
        Listens::Spectator => (Perspective::Spectator, Audience::Spectators),
        _ => (
            Perspective::Player { seat: 0, team: 0 },
            Audience::Player(0),
        ),
    };
    let seed = Seed {
        match_id: 1,
        perspective: 0,
    };
    let catalog = bank.catalog.clone();
    let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, 0);
    track.bind(&bank.bindings).expect("bind the bank");
    let [x, y] = [own.pos.x, own.pos.y].map(|v| v.to_int() * 1000);
    let listener = Listener::new(Point([x, y, 0]), [1, 0, 0]).expect("a listener");
    let now = Clock::new(Manual::default()).now().expect("a clock");
    let mut world = start_live_seat(rate, Team::Radiant, 1, now);
    for tick in 1..=90 {
        view.tick = Tick::new(tick);
        view.clock.game = tick as i32 - 1;
        view.clock.day = dotaoss_proto::Ticks::new(tick);
        let mut facts = Vec::new();
        facts.extend((tick == 1 && in_sight).then(|| cast.clone()));
        facts.extend((blow == Some(tick - 1)).then(|| struck.clone()));
        ingest_tick(&mut world, now, view.clone(), facts, |context| {
            let ground = TerrainGrid::default();
            let projected = track.project_tick(&context, listener, &ground);
            projected.expect("project the tick");
            let told = track.commits(&context, audience, 0, |_| Some(Fixed::ZERO));
            told.expect("commit the facts");
        })
        .expect("one tick");
        let end = Sample(u64::from(tick) * 48_000 / TICKS_PER_SECOND);
        track.commit_until(end, &media).expect("commit the samples");
    }
    let started = track.commands().iter().filter_map(|c| match c.action {
        Action::Start(start) if start.parent.is_none() => Some(start.event),
        _ => None,
    });
    started
        .map(|event| bank.catalog.name(event).to_owned())
        .collect()
}

/// As in build 7029, where no enemy hears one.
#[test]
fn an_ally_and_a_spectator_hear_the_warning_that_an_enemy_does_not() {
    for (_, orders, warning, _) in warned() {
        let (_, spell, _) = orders.last().expect("a spell");
        let heard = [
            Listens::Caster,
            Listens::Ally,
            Listens::Spectator,
            Listens::Enemy,
        ];
        let heard = heard.map(|listens| {
            let sounds = told(spell, listens, true, None);
            sounds.iter().filter(|name| *name == warning).count()
        });
        expect(heard, Expected::contract(warning, [1, 1, 1, 0]));
    }
}

#[test]
fn a_blast_out_of_the_fog_is_heard_by_whom_it_strikes() {
    expect(
        told("invoker_sun_strike", Listens::Enemy, false, Some(51)),
        Expected::contract(
            "nobody saw the cast, and the strike is heard as it hits",
            vec!["Hero_Invoker.SunStrike.Ignite".to_owned()],
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-024: only the first strike of Thunder Strike is heard"]
fn every_thunder_strike_is_heard() {
    let sound = "Hero_Disruptor.ThunderStrike.Target";
    let ours = account_sounds(
        HeroId::DISRUPTOR,
        CASTER,
        240,
        &[(1, "disruptor_thunder_strike", Aim::Foe)],
        &[sound],
    );
    let struck: Vec<u64> = ours.blows.iter().map(|b| b - ours.casts[0]).collect();
    let heard = ours.after_cast(sound);
    let on_time = heard
        .iter()
        .zip(&struck)
        .filter(|(heard, struck)| near(**heard, **struck))
        .count();
    expect(
        (struck.len() >= 4, heard.len(), on_time),
        Expected::contract(
            "every Thunder Strike bolt sounds at its strike interval",
            (true, struck.len(), struck.len()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-034: Multishot arrows leave without playing Multishot.Attack"]
fn every_arrow_of_a_multishot_is_heard() {
    let multishot = AbilityId::from_key("drow_ranger_multishot").expect("multishot");
    let sound = "Hero_DrowRanger.Multishot.Attack";
    let mut duel = Duel::with_sounds(HeroId::DROW_RANGER, &["drow_ranger_multishot"], &[sound]);
    let mut arrows = BTreeSet::new();
    let (track, _) = duel.follow(
        CASTER,
        90,
        &[(1, "drow_ranger_multishot", Aim::Ground)],
        |_, _, client| {
            for missile in client.frame().projectiles() {
                if missile.inflictor == Some(Inflictor::Ability(multishot)) {
                    arrows.insert(missile.id);
                }
            }
        },
    );
    let heard = track
        .commands()
        .iter()
        .filter(|c| {
            matches!(
                c.action,
                Action::Start(start)
                    if start.parent.is_none() && track.catalog().name(start.event) == sound
            )
        })
        .count();
    expect(
        (arrows.len() > 5, heard),
        Expected::contract(
            "every Multishot arrow plays Hero_DrowRanger.Multishot.Attack",
            (true, arrows.len()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-021: Echo Slam always plays EchoSlam instead of choosing Small, Single, or EchoSlam plus EchoSlamEcho"]
fn an_echo_slam_that_strikes_one_hero_sounds_like_that() {
    let cues = [
        "Hero_EarthShaker.EchoSlamSmall",
        "Hero_EarthShaker.EchoSlam.Single",
        "Hero_EarthShaker.EchoSlam",
        "Hero_EarthShaker.EchoSlamEcho",
    ];
    let slam = |foes: usize| {
        let mut duel = Duel::with_sounds(HeroId::EARTHSHAKER, &["earthshaker_echo_slam"], &cues);
        if foes == 0 {
            duel.teleport(1, [2000, 0]);
        } else if foes >= 2 {
            duel.summon_foe(HeroId::AXE, [250, 120]);
        }
        let ours = account_of(
            &mut duel,
            CASTER,
            60,
            &[(1, "earthshaker_echo_slam", Aim::Nobody)],
        );
        cues.map(|cue| ours.times(cue))
    };
    let [none, one, two] = [slam(0), slam(1), slam(2)];
    expect(
        (
            [none[0], none[1], none[2], none[3]],
            [one[0], one[1], one[2]],
            one[3] >= 1,
            [two[0], two[1], two[2]],
            two[3] >= 2,
        ),
        Expected::contract(
            "Echo Slam selects Small for 0 heroes, Single for 1, EchoSlam for 2+, and plays EchoSlamEcho per echo",
            ([1, 0, 0, 0], [0, 1, 0], true, [0, 0, 1], true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-028b: Rocket Barrage omits per-rocket Launch and Impact sounds"]
fn gyrocopter_rockets_are_each_heard() {
    let launch = "Hero_Gyrocopter.Rocket_Barrage.Launch";
    let impact = "Hero_Gyrocopter.Rocket_Barrage.Impact";
    let ours = account_sounds(
        HeroId::GYROCOPTER,
        CASTER,
        120,
        &[(1, "gyrocopter_rocket_barrage", Aim::Nobody)],
        &[launch, impact],
    );
    let hits = ours.blows.len();
    expect(
        (hits > 5, ours.times(launch), ours.times(impact)),
        Expected::contract(
            "every Rocket Barrage missile plays Launch and Impact",
            (true, hits, hits),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-003: MaleficeTick only fires on the cast instead of every stun"]
fn enigma_malefice_is_heard_with_every_stun() {
    let tick = "Hero_Enigma.MaleficeTick";
    let ours = account_sounds(
        HeroId::ENIGMA,
        CASTER,
        180,
        &[(1, "enigma_malefice", Aim::Foe)],
        &[tick],
    );
    let struck: Vec<u64> = ours.blows.iter().map(|b| b - ours.casts[0]).collect();
    let heard = ours.after_cast(tick);
    let on_time = heard
        .iter()
        .zip(&struck)
        .filter(|(heard, struck)| near(**heard, **struck))
        .count();
    expect(
        (struck.len(), heard.len(), on_time),
        Expected::contract("Malefice plays MaleficeTick on every stun", (3, 3, 3)),
    );
}

#[test]
#[ignore = "red: GD-G09-038: Dual Breath only plays Cast once instead of once for ice and once for fire"]
fn jakiro_is_heard_to_breathe_ice_and_then_fire() {
    let cast = "Hero_Jakiro.DualBreath.Cast";
    let ours = account_sounds(
        HeroId::JAKIRO,
        CASTER,
        90,
        &[(1, "jakiro_dual_breath", Aim::There)],
        &[cast],
    );
    let heard = ours.after_cast(cast);
    let delay_ms = dotaoss_core::ability_data("jakiro_dual_breath")
        .expect("dual breath data")
        .find("fire_delay")
        .expect("fire_delay")
        .at(0)
        .secs()
        .0;
    let delay_ticks = u64::from(delay_ms) * TICKS_PER_SECOND / 1000;
    let spaced = heard.len() == 2 && near(heard[1] - heard[0], delay_ticks);
    expect(
        (heard.len(), spaced),
        Expected::contract(
            "Dual Breath plays Cast twice, separated by fire_delay",
            (2, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-003: Omnislash does not play Hero_Juggernaut.OmniSlash on every slash"]
fn juggernaut_omni_slash_sounds_with_every_slash() {
    let sound = "Hero_Juggernaut.OmniSlash";
    let mut duel = Duel::with_sounds(HeroId::JUGGERNAUT, &["juggernaut_omni_slash"], &[sound]);
    let mut told = 0usize;
    let mut slashes = 0usize;
    let (track, _) = duel.follow(
        CASTER,
        140,
        &[(1, "juggernaut_omni_slash", Aim::Foe)],
        |_, _, client| {
            for event in &client.events()[told..] {
                if matches!(event, EventKind::AttackLaunched { .. }) {
                    slashes += 1;
                }
            }
            told = client.events().len();
        },
    );
    let heard = track
        .commands()
        .iter()
        .filter(|c| {
            matches!(
                c.action,
                Action::Start(start)
                    if start.parent.is_none() && track.catalog().name(start.event) == sound
            )
        })
        .count();
    expect(
        (slashes > 4, heard >= slashes),
        Expected::contract(
            "every Omnislash strike plays Hero_Juggernaut.OmniSlash",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-039a: Pulverize slams without playing Pulverize.Impact"]
fn pulverize_is_heard_to_strike_the_ground() {
    let impact = "Hero_PrimalBeast.Pulverize.Impact";
    let ours = account_sounds(
        HeroId::PRIMAL_BEAST,
        CASTER,
        120,
        &[(1, "primal_beast_pulverize", Aim::Foe)],
        &[impact],
    );
    let hits = ours.blows.len();
    expect(
        (hits >= 3, ours.times(impact)),
        Expected::contract(
            "each Pulverize slam plays Hero_PrimalBeast.Pulverize.Impact",
            (true, hits),
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-023: only the first Mortimer Kisses blob plays Launch, Projectile, and Grunt"]
fn every_blob_of_mortimer_is_heard_to_be_spat() {
    let cues = [
        "Hero_Snapfire.MortimerBlob.Impact",
        "Hero_Snapfire.MortimerBlob.Launch",
        "Hero_Snapfire.MortimerBlob.Projectile",
        "Hero_Snapfire.MortimerGrunt",
    ];
    let mut duel = Duel::with_sounds(HeroId::SNAPFIRE, &["snapfire_mortimer_kisses"], &cues);
    duel.all_vision();
    duel.teleport(1, [900, 0]);
    let ours = account_of(
        &mut duel,
        CASTER,
        260,
        &[(1, "snapfire_mortimer_kisses", Aim::There)],
    );
    let landed = ours.times(cues[0]);
    let spat = [
        ours.times(cues[1]),
        ours.times(cues[2]),
        ours.times(cues[3]),
    ];
    expect(
        (landed >= 7, spat.iter().all(|&times| times >= landed)),
        Expected::contract(
            "every spat Mortimer blob plays Launch, Projectile, and MortimerGrunt",
            (true, true),
        ),
    );
}
