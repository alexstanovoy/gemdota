//! What goes round and round for as long as something lasts: whether it starts with that, where it
//! is heard, and whether it ends with that and with nothing else.
use super::{
    audio_casts::{Aim, Duel, stock},
    sounds::ear::{Ear, times as ear_times},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Angle, Cheat, EffectId, EffectView, EntityId, Fixed, GroundZoneView,
    HeroId, Inflictor, ItemId, ProjectileView, Target, Team, Tick, Ticks, Vec2, WorldView,
};
use gemdota_assets::Cache;
use gemdota_audio::{
    Action, Audience, AudioGains, Definition, End, Epoch, Listener, Media, Perspective, Point,
    Sample, Seed, SoundBank, Source, Trigger, VoiceId,
};
use gemdota_engine::api::{
    Action as Order, ClientApp, Clock, Duration, Instant, Soundtrack, TerrainGrid, TickRate,
};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_live_seat};
use gemdota_testkit::{Client, Expected, Manual, Server, expect, resolve_dota_dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

/// Where a loop is heard: so many map units east of the listener, or wherever this unit or missile
/// goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    East(i32),
    With(u32),
}
use Place::{East, With};

const SEED: Seed = Seed {
    match_id: 1,
    perspective: 0,
};

/// A match of which the scenario itself says what is in view.
struct Stage {
    bank: SoundBank,
    media: Media,
    track: Soundtrack,
    world: ClientApp<SyntheticSession>,
    now: Instant,
    rate: TickRate,
    tick: u32,
    /// The time of the match on that tick.
    game_tick: i64,
    listener: Listener,
    /// What is in view of its own: two heroes, and the buildings of their sides.
    plain: WorldView,
    own: EntityId,
    foe: EntityId,
}

impl Stage {
    /// `keys` are all that may be heard.
    fn new(keys: &[&str]) -> Self {
        let server = Server::demo();
        let [mut hero, _foe] = server.playing([HeroId::ABADDON, HeroId::PUDGE]);
        let plain = hero.frame().snapshot().clone();
        let [own, foe] = [Team::Radiant, Team::Dire].map(|team| {
            let mut units = plain.units.iter();
            units
                .find(|unit| unit.team == team && unit.hero.is_some())
                .expect("a hero of each side in view")
                .id
        });
        let at = plain.unit(own).expect("the own hero").pos;
        let place = [at.x, at.y].map(|v| v.to_int() * 1000);
        let listener = Listener::new(Point([place[0], place[1], 0]), [1, 0, 0]).expect("listener");
        let rate = hero.app().rate().expect("a rate");
        let (bank, media) = stock().bank(keys);
        let who = Perspective::Player { seat: 0, team: 0 };
        let catalog = bank.catalog.clone();
        let mut track = Soundtrack::new(catalog, Epoch::default(), who, SEED, rate, 0);
        track.bind(&bank.bindings).expect("bind the bank");
        let now = Clock::new(Manual::default()).now().expect("a clock");
        let world = start_live_seat(rate, Team::Radiant, 1, now);
        Self {
            bank,
            media,
            track,
            world,
            now,
            rate,
            tick: 0,
            game_tick: 0,
            listener,
            plain,
            own,
            foe,
        }
    }

    fn east(&self, by: i32) -> Vec2 {
        let at = self.plain.unit(self.own).expect("the own hero").pos;
        Vec2 {
            x: at.x + Fixed::from_int(by),
            y: at.y,
        }
    }

    /// Show the match for so many ticks as `change` leaves it, and tell what is heard at the end.
    fn show(&mut self, ticks: u32, change: impl Fn(&Self, &mut WorldView)) -> Vec<(String, Place)> {
        let mut view = self.plain.clone();
        change(self, &mut view);
        for _ in 0..ticks {
            self.tick += 1;
            view.tick = Tick::new(self.tick);
            view.clock.game = self.tick as i32 - 1;
            view.clock.day = Ticks::new(self.tick);
            let (track, listener) = (&mut self.track, self.listener);
            let game_tick = &mut self.game_tick;
            ingest_tick(
                &mut self.world,
                self.now,
                view.clone(),
                Vec::new(),
                |context| {
                    *game_tick = context.game_tick().expect("a match under way");
                    let ground = TerrainGrid::default();
                    track
                        .project_tick(&context, listener, &ground)
                        .expect("project the tick");
                    track
                        .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                        .expect("commit the facts");
                },
            )
            .expect("one tick");
            let end = Sample(u64::from(self.tick) * 48_000 / u64::from(self.rate.per_second()));
            self.track
                .commit_until(end, &self.media)
                .expect("commit the samples");
        }
        let mut lasting: Vec<_> = self.lasting().into_values().collect();
        lasting.sort();
        lasting
    }

    /// Go on from here as after a leap in a recording or a lost connection: all that is in view is
    /// new, and nothing sounds yet.
    fn leap(&mut self) {
        let hz = u64::from(self.rate.per_second());
        let at = Sample(u64::from(self.tick) * 48_000 / hz);
        let who = self.track.perspective();
        let epoch = Epoch {
            playout: self.track.epoch().playout + 1,
            ..self.track.epoch()
        };
        let reset = self
            .track
            .reset(epoch, who, SEED, at, self.game_tick, End::Reset);
        reset.expect("reset the soundtrack");
    }

    /// The same, so many ticks later in a recording.
    fn skip(&mut self, ticks: u32) {
        self.tick += ticks;
        self.game_tick += i64::from(ticks);
        self.leap();
    }

    /// Show the match in the same way while none of its clips has been fetched yet.
    fn show_unfetched(&mut self, ticks: u32, change: impl Fn(&Self, &mut WorldView)) {
        let clips = core::mem::replace(&mut self.media, Media::new(64 << 20));
        self.show(ticks, change);
        self.media = clips;
    }

    /// When each sound that lasts was started, in samples from the first of them.
    fn onsets(&self) -> Vec<u64> {
        let lasting = self.lasting();
        let commands = self.track.commands().iter();
        let onsets = commands.filter_map(|command| match command.action {
            Action::Start(start) if lasting.contains_key(&start.id) => Some(command.header.at.0),
            _ => None,
        });
        let onsets: Vec<u64> = onsets.collect();
        onsets.iter().map(|onset| onset - onsets[0]).collect()
    }

    /// Every sound that has started and is not over, without those that stock starts from within one
    /// and those that play once as an effect is put on or goes away.
    fn lasting(&self) -> BTreeMap<VoiceId, (String, Place)> {
        let turns = turns().iter();
        let once: BTreeSet<&str> = turns.flat_map(|(.., sounds)| sounds.concat()).collect();
        let mut going = BTreeMap::new();
        for command in self.track.commands() {
            match command.action {
                Action::Start(start)
                    if start.parent.is_none()
                        && !once.contains(self.bank.catalog.name(start.event)) =>
                {
                    let place = match start.source {
                        Source::WorldPoint(at) => {
                            East((at.0[0] - self.listener.position.0[0]) / 1000)
                        }
                        Source::Follow(follow) => With(follow.subject.name as u32),
                        Source::Listener => East(0),
                    };
                    let name = self.bank.catalog.name(start.event).to_owned();
                    going.insert(start.id, (name, place));
                }
                Action::Stop { id, .. } => {
                    going.remove(&id);
                }
                _ => {}
            }
        }
        going
    }

    /// How loud the only sound is by now, in millionths.
    fn gain(&self) -> u32 {
        let lasting = self.lasting();
        expect(
            lasting.len(),
            Expected::self_check("only one is heard while its loudness is asked for", 1),
        );
        let only = lasting.keys().next();
        let only = only.copied();
        let mut gains = self.track.commands().iter().filter_map(|c| match c.action {
            Action::Start(start) if Some(start.id) == only => Some(start.gain),
            Action::Change { id, gain, .. } if Some(id) == only => Some(gain),
            _ => None,
        });
        gains.next_back().expect("a gain").peak()
    }
}

fn heard<const N: usize>(loops: [(&str, Place); N]) -> Vec<(String, Place)> {
    loops.map(|(name, at)| (name.to_owned(), at)).into()
}

/// The zones of a snapshot, each carrying its stable viewer-local `GroundZoneView.id`.
fn zones(stage: &Stage, view: &mut WorldView, shown: &[(u32, &str, Team, i32)]) {
    let zones = shown.iter().map(|&(id, key, team, east)| GroundZoneView {
        id,
        inflictor: Inflictor::Ability(AbilityId::from_key(key).expect("a stock ability")),
        team,
        at: stage.east(east),
        shape: dotaoss_proto::ZoneShape::Circle { radius: 300 },
        host: None,
        remaining: Ticks::new(300),
        formation: Ticks::ZERO,
    });
    view.ground_zones = zones.collect();
}

/// Put an effect that `caster` lays with `key` on a unit.
fn lay(view: &mut WorldView, on: EntityId, id: EffectId, caster: EntityId, key: &str) {
    let ability = AbilityId::from_key(key).map(Inflictor::Ability);
    let inflictor = ability.or_else(|| ItemId::from_key(key).map(Inflictor::Item));
    let effect = EffectView {
        key: 0,
        id,
        time: Some(dotaoss_proto::CooldownView {
            left: Ticks::new(300),
            total: Ticks::new(300),
        }),
        stacks: None,
        caster: Some(caster),
        inflictor,
        effective_controls: 0,
    };
    let mut units = view.units.iter_mut();
    let bearer = units.find(|unit| unit.id == on).expect("the bearer");
    bearer.effects.push(effect);
}

#[test]
fn a_spark_wraith_that_is_spent_falls_silent_and_the_others_are_heard_where_they_wait() {
    let (wraith, hum) = ("arc_warden_spark_wraith", "Hero_ArcWarden.SparkWraith.Loop");
    let all = [(1u32, 100), (2, 400), (3, 700)];
    let mut stage = Stage::new(&[wraith]);
    for spent in 0..=all.len() {
        let waiting = &all[spent..];
        let shown: Vec<_> = waiting
            .iter()
            .map(|&(id, x)| (id, wraith, Team::Radiant, x))
            .collect();
        let lasting = stage.show(10, |stage, view| zones(stage, view, &shown));
        let expected = waiting.iter().map(|&(_, x)| (hum.to_owned(), East(x)));
        expect(
            lasting,
            Expected::contract(
                "each wraith that waits hums, and no other",
                expected.collect(),
            ),
        );
    }
}

#[test]
fn the_end_of_one_spell_on_the_ground_leaves_the_sound_of_another_alone() {
    let (acid, upheaval) = ("alchemist_acid_spray", "warlock_upheaval");
    let (own, foe) = (Team::Radiant, Team::Dire);
    let mut stage = Stage::new(&[acid, upheaval]);
    let both = [(1u32, acid, own, 100), (2, upheaval, own, 500)];
    let rule = "each spell on the ground is heard for as long as it lies there";
    let (hiss, rumble) = ("Hero_Alchemist.AcidSpray", "Hero_Warlock.Upheaval");
    expect(
        stage.show(10, |stage, view| zones(stage, view, &both)),
        Expected::contract(rule, heard([(hiss, East(100)), (rumble, East(500))])),
    );
    expect(
        stage.show(10, |stage, view| zones(stage, view, &both[1..])),
        Expected::contract(rule, heard([(rumble, East(500))])),
    );
    // Two of one side and one of the other come to lie on the very same spot, and end one by one.
    let mut stage = Stage::new(&[acid]);
    let same = [
        (1u32, acid, foe, 100),
        (2, acid, own, 100),
        (3, acid, own, 100),
    ];
    for lying in [1, 2, 3, 2, 1, 0] {
        let lasting = stage.show(20, |stage, view| zones(stage, view, &same[3 - lying..]));
        expect(
            lasting,
            Expected::contract(rule, vec![(hiss.to_owned(), East(100)); lying]),
        );
    }
}

#[test]
fn a_shield_that_breaks_falls_silent_and_the_one_on_another_ally_is_heard_on() {
    let (shield, hum) = ("abaddon_aphotic_shield", "Hero_Abaddon.AphoticShield.Loop");
    let mut stage = Stage::new(&[shield]);
    let own = stage.own;
    let units = stage.plain.units.iter();
    let ally = units.filter(|unit| unit.team == Team::Radiant && unit.id != own);
    let ally = ally.map(|unit| unit.id).next().expect("an ally in view");
    let mut shown = |bearers: &[EntityId]| {
        stage.show(10, |stage, view| {
            // Far enough apart for stock to hear two sounds in them.
            let mut units = view.units.iter_mut();
            let beside = units.find(|unit| unit.id == ally).expect("the ally");
            beside.pos = stage.east(700);
            for bearer in bearers {
                lay(view, *bearer, EffectId::APHOTIC_SHIELD, own, shield);
            }
        })
    };
    let rule = "each shield is heard on its bearer for as long as it holds";
    let on = |unit: EntityId| (hum, With(unit.index()));
    let mut both = heard([on(own), on(ally)]);
    both.sort();
    expect(shown(&[own, ally]), Expected::contract(rule, both));
    expect(shown(&[own]), Expected::contract(rule, heard([on(own)])));
    expect(shown(&[own, ally]).len(), Expected::contract(rule, 2));
    expect(shown(&[ally]), Expected::contract(rule, heard([on(ally)])));
    expect(shown(&[]), Expected::contract(rule, heard([])));
}

/// Stock takes two equal sounds that start at once and close together for one, and drops the second.
/// It never has that chance with what began at different times, but a client that has just come to a
/// match, or was taken to another moment of a recording, sees all of it begin on one tick.
#[test]
fn of_two_shields_that_come_into_view_at_once_and_side_by_side_each_is_heard() {
    let (shield, hum) = ("abaddon_aphotic_shield", "Hero_Abaddon.AphoticShield.Loop");
    let mut stage = Stage::new(&[shield]);
    let own = stage.own;
    let units = stage.plain.units.iter();
    let ally = units.filter(|unit| unit.team == Team::Radiant && unit.id != own);
    let ally = ally.map(|unit| unit.id).next().expect("an ally in view");
    let on = |unit: EntityId| (hum, With(unit.index()));
    let mut both = heard([on(own), on(ally)]);
    both.sort();
    for after in ["they come into view", "a leap to another moment"] {
        let mut shown = |ticks: u32, bearers: &[EntityId]| {
            stage.show(ticks, |stage, view| {
                let mut units = view.units.iter_mut();
                let beside = units.find(|unit| unit.id == ally).expect("the ally");
                beside.pos = stage.east(100);
                for bearer in bearers {
                    lay(view, *bearer, EffectId::APHOTIC_SHIELD, own, shield);
                }
            })
        };
        expect(
            shown(10, &[own, ally]),
            Expected::contract(after, both.clone()),
        );
        expect(
            shown(10, &[ally]),
            Expected::contract("each ends with its own shield", heard([on(ally)])),
        );
        expect(
            shown(10, &[]),
            Expected::contract("and no later", heard([])),
        );
        stage.leap();
    }
}

#[test]
fn of_three_wraiths_that_come_into_view_at_once_and_side_by_side_each_is_heard() {
    let (wraith, hum) = ("arc_warden_spark_wraith", "Hero_ArcWarden.SparkWraith.Loop");
    let all = [(1u32, 100), (2, 200), (3, 300)];
    let mut stage = Stage::new(&[wraith]);
    for after in ["they come into view", "a leap to another moment"] {
        for spent in 0..=all.len() {
            let waiting = &all[spent..];
            let shown: Vec<_> = waiting
                .iter()
                .map(|&(id, x)| (id, wraith, Team::Radiant, x))
                .collect();
            let lasting = stage.show(45, |stage, view| zones(stage, view, &shown));
            let expected = waiting.iter().map(|&(_, x)| (hum.to_owned(), East(x)));
            expect(lasting, Expected::contract(after, expected.collect()));
        }
        stage.leap();
    }
}

/// By how many ticks a clip may come late: not at all, within the time for which stock keeps an equal
/// sound from the ears, and after that.
const LATE: [u32; 8] = [0, 1, 2, 3, 4, 6, 10, 30];

/// What makes all that is in view new.
type Bring<'a> = &'a dyn Fn(&mut Stage);

/// Let equal loops start at once after each thing that may bring them about, with their clip late by
/// each of [`LATE`]. All must be heard, one as long after the other as if it had come in time.
fn check_late(
    stage: &mut Stage,
    group: &dyn Fn(&Stage, &mut WorldView),
    expected: &[(String, Place)],
) {
    let brought: [(&str, Bring<'_>); 3] = [
        ("they come into view", &|_| ()),
        ("a leap in a recording", &|stage| stage.skip(900)),
        ("a new connection", &Stage::leap),
    ];
    let mut in_time = None;
    for (by, bring) in brought {
        for late in LATE {
            expect(
                stage.show(10, |_, _| ()),
                Expected::self_check("nothing is heard before", Vec::new()),
            );
            bring(stage);
            stage.show_unfetched(late, group);
            println!("{by}, {late} ticks without a clip");
            expect(
                stage.show(45, group),
                Expected::contract("each of them is heard", expected.to_vec()),
            );
            let onsets = stage.onsets();
            let in_time = in_time.get_or_insert_with(|| onsets.clone());
            expect(
                onsets,
                Expected::contract("as far apart as with their clip at hand", in_time.clone()),
            );
        }
    }
}

/// No screen waits for a sound. After a leap, a new connection, or as a group comes into view, the
/// clip that all of it shares may still be on its way.
#[test]
fn two_equal_shields_are_each_heard_however_late_their_clip_comes() {
    let (shield, hum) = ("abaddon_aphotic_shield", "Hero_Abaddon.AphoticShield.Loop");
    let mut stage = Stage::new(&[shield]);
    let own = stage.own;
    let units = stage.plain.units.iter();
    let ally = units.filter(|unit| unit.team == Team::Radiant && unit.id != own);
    let ally = ally.map(|unit| unit.id).next().expect("an ally in view");
    let mut both = heard([own, ally].map(|unit| (hum, With(unit.index()))));
    both.sort();
    let group = move |stage: &Stage, view: &mut WorldView| {
        let mut units = view.units.iter_mut();
        let beside = units.find(|unit| unit.id == ally).expect("the ally");
        beside.pos = stage.east(100);
        for bearer in [own, ally] {
            lay(view, bearer, EffectId::APHOTIC_SHIELD, own, shield);
        }
    };
    check_late(&mut stage, &group, &both);
}

#[test]
fn three_equal_wraiths_are_each_heard_however_late_their_clip_comes() {
    let (wraith, hum) = ("arc_warden_spark_wraith", "Hero_ArcWarden.SparkWraith.Loop");
    let mut stage = Stage::new(&[wraith]);
    let all = [(1u32, 100), (2, 200), (3, 300)];
    let shown = all.map(|(id, x)| (id, wraith, Team::Radiant, x));
    let group = move |stage: &Stage, view: &mut WorldView| zones(stage, view, &shown);
    check_late(&mut stage, &group, &heard(all.map(|(_, x)| (hum, East(x)))));
}

#[test]
fn a_loop_that_ends_before_its_turn_to_be_heard_is_never_heard() {
    let (wraith, hum) = ("arc_warden_spark_wraith", "Hero_ArcWarden.SparkWraith.Loop");
    let mut stage = Stage::new(&[wraith]);
    let both = [
        (1u32, wraith, Team::Radiant, 100),
        (2, wraith, Team::Radiant, 200),
    ];
    stage.show(1, |stage, view| zones(stage, view, &both));
    expect(
        stage.show(45, |stage, view| zones(stage, view, &both[..1])),
        Expected::contract(
            "only the one that still waits hums",
            heard([(hum, East(100))]),
        ),
    );
}

#[test]
fn of_the_effects_of_one_spell_only_that_which_stock_gives_the_sound_has_it() {
    let (lasso, tazer) = ("batrider_flaming_lasso", "techies_reactive_tazer");
    let mut stage = Stage::new(&[lasso, tazer]);
    let (own, foe) = (stage.own, stage.foe);
    expect(
        stage.show(10, |_, view| {
            lay(view, own, EffectId::FLAMING_LASSO_SELF, own, lasso);
            lay(view, foe, EffectId::FLAMING_LASSO, own, lasso);
        }),
        Expected::contract(
            "the lasso is heard on whom it drags and not on who drags",
            heard([("Hero_Batrider.FlamingLasso.Loop", With(foe.index()))]),
        ),
    );
    expect(
        stage.show(10, |_, view| {
            lay(view, own, EffectId::REACTIVE_TAZER, own, tazer);
        }),
        Expected::contract(
            "the charge is heard on its bearer",
            heard([("Hero_Techies.ReactiveTazer.Loop", With(own.index()))]),
        ),
    );
    expect(
        stage.show(10, |_, view| {
            lay(view, foe, EffectId::REACTIVE_TAZER_DISARMED, own, tazer);
        }),
        Expected::contract("the blast ends it, whomever it has disarmed", heard([])),
    );
}

/// What the hero of a course cannot bring about, since it takes a brewling, a neutral creep, a
/// friend, another upgrade, a blow or luck: the spell, the effect that it lays, on whom, and the sound.
const STAGED: &str = "
brewmaster_storm_cyclone modifier_brewmaster_storm_cyclone foe Brewmaster_Storm.Cyclone
dark_troll_warlord_ensnare modifier_rooted foe n_creep_TrollWarlord.Ensnare
doom_bringer_doom modifier_doom_bringer_doom_aura_self own Hero_DoomBringer.Doom.Self
lone_druid_entangle modifier_lone_druid_spirit_bear_entangle_effect foe LoneDruid_SpiritBear.Entangle
lone_druid_spirit_bear_entangle modifier_lone_druid_spirit_bear_entangle_effect foe LoneDruid_SpiritBear.Entangle
lone_druid_spirit_bear_fetch modifier_lone_druid_spirit_bear_fetch foe LoneDruid_SpiritBear.Entangle
invoker_tornado modifier_invoker_tornado foe Hero_Invoker.Tornado.Target
item_radiance modifier_item_radiance_debuff foe DOTA_Item.Radiance.Target.Loop
muerta_the_calling modifier_muerta_the_calling_silence foe Hero_Muerta.Revenants.Silence
ringmaster_summon_unicycle modifier_ringmaster_unicycle_movement own Hero_Ringmaster.Unicycle.RidingLoop
shredder_flamethrower modifier_shredder_flamethrower_damage foe Hero_Shredder.Flamethrower.Target
wisp_relocate modifier_wisp_relocate_return own Hero_Wisp.ReturnCounter
wisp_tether modifier_wisp_tether own Hero_Wisp.Tether
";

fn staged() -> impl Iterator<Item = [&'static str; 4]> {
    STAGED.trim().lines().map(|line| {
        let words: Vec<&str> = line.split(' ').collect();
        words.try_into().expect("four words")
    })
}

#[test]
fn an_effect_is_heard_on_whom_it_lies_until_it_is_gone() {
    for [key, modifier, on, sound] in staged() {
        let mut effects = dotaoss_core::EFFECTS.iter();
        let effect = effects.find(|def| def.key == modifier).expect(modifier).id;
        let mut stage = Stage::new(&[key]);
        let (own, foe) = (stage.own, stage.foe);
        let bearer = if on == "own" { own } else { foe };
        expect(
            stage.show(10, |_, view| lay(view, bearer, effect, own, key)),
            Expected::contract(key, heard([(sound, With(bearer.index()))])),
        );
        expect(
            stage.show(10, |_, _| {}),
            Expected::contract(key, heard([])),
        );
    }
}

/// How often each of these sounds was started so far.
fn starts(stage: &Stage, sounds: &[&str]) -> Vec<usize> {
    let started: Vec<&str> = stage
        .track
        .commands()
        .iter()
        .filter_map(|command| match command.action {
            Action::Start(start) if start.parent.is_none() => {
                Some(stage.bank.catalog.name(start.event))
            }
            _ => None,
        })
        .collect();
    let times = |sound: &&str| {
        let named = |name: &&&str| name.eq_ignore_ascii_case(sound);
        started.iter().filter(named).count()
    };
    sounds.iter().map(times).collect()
}

/// An effect that is heard as it is put on or as it goes away, with the spell or the item that puts it
/// there and the sounds of both moments.
type Turn = (EffectId, &'static str, [Vec<&'static str>; 2]);

fn turns() -> &'static [Turn] {
    static TURNS: OnceLock<Vec<Turn>> = OnceLock::new();
    TURNS.get_or_init(|| {
        let bindings = &stock().bindings;
        let effects = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
        let turns = effects.flat_map(|def| {
            let roles = ["applied", "removed"].map(|turn| {
                let role = bindings.result(&format!("{turn}:{}", def.key));
                role.into_iter()
            });
            let subjects = roles.iter().flat_map(|role| role.clone());
            let subjects = subjects.flat_map(|role| bindings.subjects(role));
            let subjects: BTreeSet<&str> = subjects.collect();
            subjects.into_iter().map(move |key| {
                let sounds = roles.clone().map(|role| {
                    let sounds = role.flat_map(|role| bindings.events(role, key));
                    sounds.collect()
                });
                (def.id, key, sounds)
            })
        });
        turns.collect()
    })
}

/// Stock keeps some of these back for a while: the roots of an Overgrowth for a second and a half.
const LATE_ENOUGH: u32 = 60;

#[test]
fn an_effect_is_heard_once_as_it_is_put_on_and_once_as_it_goes_away() {
    let mut wrong = Vec::new();
    let turns = turns();
    for (effect, key, [applied, removed]) in turns {
        let mut stage = Stage::new(&[key]);
        let (own, foe) = (stage.own, stage.foe);
        let both: Vec<&str> = applied.iter().chain(removed).copied().collect();
        let lay = |_: &Stage, view: &mut WorldView| lay(view, foe, *effect, own, key);
        stage.show(5, |_, _| {});
        let before = starts(&stage, &both);
        stage.show(LATE_ENOUGH, lay);
        let borne = starts(&stage, &both);
        stage.show(LATE_ENOUGH, |_, _| {});
        let gone = starts(&stage, &both);
        let once = |here: usize, there: usize| {
            [vec![here; applied.len()], vec![there; removed.len()]].concat()
        };
        if [&before, &borne, &gone] != [&once(0, 0), &once(1, 0), &once(1, 1)] {
            wrong.push((*key, both, [before, borne, gone]));
        }
    }
    println!("{} effects", turns.len());
    expect(
        (turns.len() > 40, wrong),
        Expected::contract(
            "each sound at its own moment and at no other",
            (true, Vec::new()),
        ),
    );
}

#[test]
fn an_effect_that_ends_as_another_of_its_kind_is_put_on_is_heard_to_end_and_to_begin_anew() {
    let [key, effect] = ["slark_pounce", "modifier_slark_pounce_leash"];
    let sounds = ["Hero_Slark.Pounce.Leash", "Hero_Slark.Pounce.End"];
    let effect = EffectId::from_key(effect).expect("a stock effect");
    let mut stage = Stage::new(&[key]);
    let (own, foe) = (stage.own, stage.foe);
    let leashed = |number: u32| {
        move |_: &Stage, view: &mut WorldView| {
            lay(view, foe, effect, own, key);
            let mut units = view.units.iter_mut();
            let bearer = units.find(|unit| unit.id == foe).expect("the bearer");
            bearer.effects.last_mut().expect("the leash").key = number;
        }
    };
    stage.show(5, |_, _| {});
    let heard = [1, 2, 3].map(|number| {
        stage.show(LATE_ENOUGH, leashed(number));
        starts(&stage, &sounds)
    });
    expect(
        heard,
        Expected::contract(
            "one leash on each tick that puts one on, and the end of the one before with it",
            [[1, 0], [2, 1], [3, 2]].map(Vec::from),
        ),
    );
}

#[test]
fn an_effect_that_comes_out_of_the_fog_or_goes_into_it_is_not_heard_to_begin_or_to_end() {
    let [key, effect] = ["slark_pounce", "modifier_slark_pounce_leash"];
    let sounds = ["Hero_Slark.Pounce.Leash", "Hero_Slark.Pounce.End"];
    let effect = EffectId::from_key(effect).expect("a stock effect");
    let mut stage = Stage::new(&[key]);
    let (own, foe) = (stage.own, stage.foe);
    let hidden = |_: &Stage, view: &mut WorldView| view.units.retain(|unit| unit.id != foe);
    let leashed = |_: &Stage, view: &mut WorldView| lay(view, foe, effect, own, key);
    stage.show(5, hidden);
    stage.show(5, leashed);
    stage.show(5, hidden);
    expect(
        starts(&stage, &sounds),
        Expected::contract(
            "it began and it goes on where nobody here sees it",
            vec![0; 2],
        ),
    );
    stage.show(5, leashed);
    stage.show(5, |_, _| {});
    expect(
        starts(&stage, &sounds),
        Expected::contract("it is seen to end", vec![0, 1]),
    );
}

/// Some effects have a sound that plays once as they are laid. Where stock drops the second of two
/// such, it must not come as an echo of the first.
#[test]
fn what_an_effect_plays_once_is_heard_as_it_is_laid_on_two_at_once_and_not_after_that() {
    let mut late = Vec::new();
    let mut once = 0;
    for [key, modifier, on, sound] in staged() {
        let mut effects = dotaoss_core::EFFECTS.iter();
        let effect = effects.find(|def| def.key == modifier).expect(modifier).id;
        let mut stage = Stage::new(&[key]);
        let own = stage.own;
        let mut allies = stage.plain.units.iter().filter(|unit| unit.id != own);
        let ally = allies.find(|unit| unit.team == Team::Radiant);
        let ally = ally.expect("an ally in view").id;
        stage.show(60, |stage, view| {
            let mut units = view.units.iter_mut();
            let beside = units.find(|unit| unit.id == ally).expect("the ally");
            beside.pos = stage.east(50);
            for bearer in [own, ally] {
                let caster = if on == "own" { bearer } else { own };
                lay(view, bearer, effect, caster, key);
            }
        });
        let started = stage.track.commands().iter();
        let started = started.filter_map(|command| match command.action {
            Action::Start(start) if start.parent.is_none() && start.looping.is_none() => {
                Some(command.header.at.0)
            }
            _ => None,
        });
        let started: Vec<u64> = started.collect();
        once += usize::from(!started.is_empty());
        if started.iter().any(|at| *at != started[0]) {
            late.push((sound, started));
        }
    }
    expect(
        (once > 0, late),
        Expected::contract("either is heard at once or not at all", (true, Vec::new())),
    );
}

#[test]
fn a_sound_goes_on_from_one_effect_of_a_spell_to_the_next() {
    let (charge, sound) = (
        "chaos_knight_armageddon",
        "Hero_ChaosKnight.Armageddon.Stampede",
    );
    let mut stage = Stage::new(&[charge]);
    let own = stage.own;
    let mut worn = |effect: EffectId| {
        let heard_then = stage.show(10, |_, view| lay(view, own, effect, own, charge));
        expect(
            heard_then,
            Expected::contract("the charge is heard", heard([(sound, With(own.index()))])),
        );
        stage.lasting().into_keys().next()
    };
    let (windup, ride) = (
        worn(EffectId::ARMAGEDDON_WINDUP),
        worn(EffectId::ARMAGEDDON_CHARGE),
    );
    expect(
        windup,
        Expected::contract("and does not start anew as the wind-up ends", ride),
    );
}

#[test]
fn a_missile_is_heard_where_it_flies_and_not_where_it_was_launched() {
    let orb = "puck_illusory_orb";
    let mut stage = Stage::new(&[orb]);
    let missile = EntityId::new(4000, 0);
    let mut flight = |east: i32| {
        let lasting = stage.show(3, |stage, view| {
            view.projectiles = vec![ProjectileView {
                id: missile,
                pos: stage.east(east),
                facing: Angle::default(),
                team: Team::Radiant,
                source: Some(stage.own),
                target: None,
                inflictor: AbilityId::from_key(orb).map(Inflictor::Ability),
                seen_by: None,
                model: None,
                disjointable: false,
                homing: false,
            }];
        });
        expect(
            lasting,
            Expected::contract(
                "one missile has one loop, which goes with it",
                heard([("Hero_Puck.Illusory_Orb", With(missile.index()))]),
            ),
        );
        stage.gain()
    };
    let (far, near, past) = (flight(-2400), flight(0), flight(2400));
    expect(
        near > far && near > past,
        Expected::contract("it is loudest as it passes the listener", true),
    );
    expect(
        stage.show(1, |_, _| {}),
        Expected::contract("and ends with its flight", heard([])),
    );
}

#[test]
fn between_two_ticks_a_missile_is_heard_where_the_frame_draws_it() {
    let orb = "puck_illusory_orb";
    let mut duel = Duel::new(HeroId::PUCK, &[orb]);
    duel.refresh();
    let half = Duration::from_nanos(1_000_000_000 / 30 / 2);
    let mut seen = 0;
    let mut elsewhere = Vec::new();
    duel.follow(0, 40, &[(1, orb, Aim::Ground)], |_, track, client| {
        let listener = Listener::new(Point([0; 3]), [1, 0, 0]).expect("a listener");
        let ground = TerrainGrid::default();
        let mut places = |client: &mut Client| {
            let frame = client.frame();
            let shot = frame.projectiles().first()?;
            let id: EntityId = shot.id;
            let next = frame.projectile_next(id)?.0;
            track
                .project_frame(&frame, &ground, listener)
                .expect("project the frame");
            let emitter = Soundtrack::emitter(id, 0);
            let heard = track.place(Source::Follow(emitter))?.0[0];
            let part = frame.since_snapshot_q16();
            let [from, to] = [shot.pos, next].map(|at| ((i64::from(at.x.raw) * 1000) >> 16) as i32);
            Some((part, from, heard, to))
        };
        let at_first = places(client);
        client.elapse(half);
        let later = places(client);
        for (part, from, heard, to) in at_first.into_iter().chain(later) {
            let way = (i64::from(to - from) * i64::from(part.min(1 << 16))) >> 16;
            let drawn = i64::from(from) + way;
            if (i64::from(heard) - drawn).abs() > 100 {
                elsewhere.push((from, to, drawn, heard));
            }
            seen += usize::from(part % (1 << 16) != 0 && from != to);
        }
    });
    expect(
        (seen >= 5, elsewhere),
        Expected::contract(
            "looked at between its ticks, the orb is heard where it is drawn",
            (true, Vec::new()),
        ),
    );
}

/// How each hero, with what it must hold for that, is brought to start what lasts, and to end it
/// where it does not end by itself: the orders, each with its tick and its aim, and the loops that
/// they start.
const COURSES: &str = "
abaddon: 1 abaddon_aphotic_shield own: Hero_Abaddon.AphoticShield.Loop
alchemist: 1 alchemist_acid_spray ground: Hero_Alchemist.AcidSpray
ancient_apparition: 1 ancient_apparition_ice_vortex ground: Hero_Ancient_Apparition.IceVortex.lp
arc_warden: 1 arc_warden_spark_wraith ground: Hero_ArcWarden.SparkWraith.Loop
bane: 1 bane_nightmare foe: Hero_Bane.Nightmare.Loop
bane: 1 bane_fiends_grip foe: Hero_Bane.FiendsGrip Hero_Bane.FiendsGrip.Cast
batrider: 1 batrider_firefly nobody: Hero_Batrider.Firefly.loop
batrider: 1 batrider_flaming_lasso foe: Hero_Batrider.FlamingLasso.Loop
bex: 1 bex_howling_mass nobody: Hero_Bex.HowlingMass.Loop
broodmother: 1 broodmother_insatiable_hunger nobody: Hero_Broodmother.InsatiableHunger
doom_bringer: 1 doom_bringer_doom foe: Hero_DoomBringer.Doom
doom_bringer: 1 doom_bringer_scorched_earth nobody: Hero_DoomBringer.ScorchedEarthAura
earth_spirit: 1 earth_spirit_rolling_boulder ground: Hero_EarthSpirit.RollingBoulder.Loop
ember_spirit: 1 ember_spirit_searing_chains nobody: Hero_EmberSpirit.SearingChains.Burn Hero_EmberSpirit.SearingChains.Target
ember_spirit: 1 ember_spirit_fire_remnant ground, 60 ember_spirit_activate_fire_remnant ground: Hero_EmberSpirit.FireRemnant.Activate
enigma: 1 enigma_black_hole ground: Hero_Enigma.Black_Hole
invoker: 6 invoker_exort nobody, 12 invoker_exort nobody, 18 invoker_wex nobody, \
    24 invoker_invoke nobody, 40 invoker_chaos_meteor ground: Hero_Invoker.ChaosMeteor.Loop
lich: 1 lich_chain_frost foe: Hero_Lich.ChainFrostLoop
lich: 1 lich_sinister_gaze foe: Hero_Lich.SinisterGaze.Cast Hero_Lich.SinisterGaze.Target
lion: 1 lion_mana_drain foe: Hero_Lion.ManaDrain
morphling: 1 morphling_morph_agi nobody, 60 morphling_morph_agi nobody: Hero_Morphling.MorphAgility
morphling: 1 morphling_morph_str nobody, 60 morphling_morph_str nobody: Hero_Morphling.MorphStrengh
pangolier: 1 pangolier_gyroshell nobody: Hero_Pangolier.Gyroshell.Layer Hero_Pangolier.Gyroshell.Loop
phoenix: 1 phoenix_fire_spirits nobody: Hero_Phoenix.FireSpirits.Loop
phoenix: 1 phoenix_sun_ray ground: Hero_Phoenix.SunRay.Loop
puck: 1 puck_illusory_orb ground: Hero_Puck.Illusory_Orb
pudge: 1 pudge_rot nobody, 60 pudge_rot nobody: Hero_Pudge.Rot
pugna: 1 pugna_life_drain foe: Hero_Pugna.LifeDrain.Loop
rattletrap+item_aghanims_shard: 1 rattletrap_jetpack nobody: Hero_Rattletrap.JetPack.Cast
rattletrap: 1 rattletrap_rocket_flare ground: Hero_Rattletrap.Rocket_Flare.Travel
sand_king: 1 sandking_sand_storm nobody: Ability.SandKing_SandStorm.loop
shadow_shaman: 1 shadow_shaman_shackles foe: Hero_ShadowShaman.Shackles.Cast
shredder: 1 shredder_chakram ground, 90 shredder_return_chakram nobody: Hero_Shredder.Chakram
snapfire: 1 snapfire_lil_shredder nobody: Hero_Snapfire.ExplosiveShells.Cast
sven: 1 item_mjollnir own: DOTA_Item.Mjollnir.Loop
sniper: 1 sniper_shrapnel ground: Hero_Sniper.ShrapnelShatter
storm_spirit: 1 storm_spirit_ball_lightning ground: Hero_StormSpirit.BallLightning.Loop
techies: 1 techies_reactive_tazer own: Hero_Techies.ReactiveTazer.Loop
tusk: 40 tusk_snowball foe: Hero_Tusk.Snowball.Loop
warlock: 1 warlock_upheaval ground: Hero_Warlock.Upheaval
wisp: 1 wisp_overcharge nobody: Hero_Wisp.Overcharge
wisp: 1 wisp_spirits nobody: Hero_Wisp.Spirits.Loop
";

/// Each is a server with two clients, which mostly wait for one another.
const DUELS_AT_ONCE: usize = 8;
/// Longer than the longest of them lasts at the highest level.
const TO_THE_END: u64 = 1200;

pub(super) struct Course {
    hero: HeroId,
    holds: Vec<&'static str>,
    orders: Vec<(u64, &'static str, Aim)>,
    sounds: Vec<&'static str>,
}

/// Read each line of a table like [`COURSES`].
pub(super) fn courses(table: &'static str) -> impl Iterator<Item = Course> {
    table.trim().lines().map(|line| {
        let parts: Vec<&str> = line.split(": ").collect();
        let [hero, orders, sounds] = parts[..] else {
            panic!("{line}")
        };
        let mut hero_parts = hero.split('+');
        let hero = hero_parts.next().expect("a hero");
        let holds: Vec<&'static str> = hero_parts.collect();
        let key = format!("npc_dota_hero_{hero}");
        let order = |order: &'static str| {
            let words: Vec<&str> = order.split(' ').collect();
            let [at, key, aim] = words[..] else {
                panic!("{order}")
            };
            let aim = match aim {
                "nobody" => Aim::Nobody,
                "foe" => Aim::Foe,
                "own" => Aim::Own,
                "ground" => Aim::Ground,
                "feet" => Aim::Feet,
                "there" => Aim::There,
                _ => panic!("{order}"),
            };
            (at.parse().expect("a tick"), key, aim)
        };
        Course {
            hero: HeroId::from_key(&key).expect("a hero"),
            holds,
            orders: orders.split(", ").map(order).collect(),
            sounds: sounds.split(' ').collect(),
        }
    })
}

/// How often each sound of a course was started in so many ticks for the seat numbered `listens`, and
/// what went on at the end.
pub(super) fn run(
    course: &Course,
    listens: usize,
    ticks: u64,
) -> (Vec<(&'static str, usize)>, Vec<String>) {
    let keys = course.orders.iter().map(|(_, key, _)| *key);
    let keys: Vec<&str> = keys.chain(course.holds.iter().copied()).collect();
    let mut duel = Duel::with_sounds(course.hero, &keys, &course.sounds);
    let ((started, _), endless) = duel.listen(listens, ticks, &course.orders);
    let times = |name: &str| started.iter().filter(|started| *started == name).count();
    let sounds = course.sounds.iter().map(|name| (*name, times(name)));
    println!("{keys:?} is over");
    (sounds.collect(), endless)
}

/// Try each of these, some of them at the same time, and collect what `wrong` has to say.
pub(super) fn try_each<T: Sync, W: Send>(
    all: &[T],
    wrong: impl Fn(&T) -> Option<W> + Sync,
) -> Vec<W> {
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..DUELS_AT_ONCE {
            scope.spawn(|| {
                while let Some(one) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Some(wrong) = wrong(one) {
                        found.lock().expect("the list").push(wrong);
                    }
                }
            });
        }
    });
    found.into_inner().expect("the list")
}

#[test]
fn whatever_lasts_is_heard_once_and_ends_with_what_it_belongs_to() {
    let courses: Vec<Course> = courses(COURSES).collect();
    let wrong = try_each(&courses, |course| {
        let (times, endless) = run(course, 0, TO_THE_END);
        let once = times.iter().all(|(_, times)| *times == 1);
        (!once || !endless.is_empty()).then_some((times, endless))
    });
    expect(
        wrong,
        Expected::contract(
            "each starts once, and nothing goes on at the end",
            Vec::new(),
        ),
    );
}

#[test]
fn no_lasting_sound_of_a_hero_is_left_untried() {
    let bindings = &stock().bindings;
    let lasting = [
        Trigger::EffectStart,
        Trigger::ZoneStart,
        Trigger::ChannelStart,
    ];
    let subjects = lasting.into_iter().flat_map(|role| bindings.subjects(role));
    let heroes: BTreeSet<&str> = bindings.definitions(Definition::Ability).collect();
    let live = |key: &&str| {
        let def = AbilityId::from_key(key).and_then(dotaoss_core::ability_def);
        def.is_some_and(|def| !def.retired)
    };
    let bound = subjects.filter(|key| heroes.contains(key)).filter(live);
    let tried: BTreeSet<&str> = courses(COURSES)
        .flat_map(|course| course.orders)
        .map(|(_, key, _)| key)
        .chain(staged().map(|[key, ..]| key))
        .chain(["chaos_knight_armageddon"])
        .collect();
    let untried: BTreeSet<&str> = bound.filter(|key| !tried.contains(key)).collect();
    expect(
        untried,
        Expected::contract("each is tried", BTreeSet::new()),
    );
}

#[test]
fn a_fog_clipped_wall_shifting_with_stable_zone_id_does_not_restart_its_loop() {
    let (acid, hiss) = ("alchemist_acid_spray", "Hero_Alchemist.AcidSpray");
    let ability = AbilityId::from_key(acid).expect("acid spray");
    let mut stage = Stage::new(&[acid]);
    let wall = |stage: &Stage, id: u32, start_east: i32, end_east: i32| GroundZoneView {
        id,
        inflictor: Inflictor::Ability(ability),
        team: Team::Dire,
        at: stage.east(start_east),
        shape: dotaoss_proto::ZoneShape::Wall {
            end: stage.east(end_east),
            half_width: 250,
        },
        host: None,
        remaining: Ticks::ZERO,
        formation: Ticks::ZERO,
    };

    let count_events = |stage: &Stage| -> (usize, usize) {
        let mut starts = 0usize;
        let mut stops = 0usize;
        for command in stage.track.commands() {
            match command.action {
                Action::Start(start)
                    if start.parent.is_none() && stage.bank.catalog.name(start.event) == hiss =>
                {
                    starts += 1;
                }
                Action::Stop { .. } => stops += 1,
                _ => {}
            }
        }
        (starts, stops)
    };

    // Wall enters sight with viewer-local stable zone.id = 7.
    let lasting = stage.show(10, |stage, view| {
        view.ground_zones = vec![wall(stage, 7, 100, 500)];
    });
    expect(
        lasting,
        Expected::contract(
            "wall zone starts one ambient loop at its midpoint",
            heard([(hiss, East(300))]),
        ),
    );
    let (starts_before, stops_before) = count_events(&stage);
    expect(
        starts_before,
        Expected::contract("first wall starts once", 1),
    );

    // Viewer moves and fog-clipped wall endpoints shift across subsequent ticks while id stays 7.
    for (x0, x1) in [(200, 700), (350, 950), (500, 1200)] {
        let lasting = stage.show(5, |stage, view| {
            view.ground_zones = vec![wall(stage, 7, x0, x1)];
        });
        expect(
            (lasting.len(), count_events(&stage)),
            Expected::contract(
                "shifting a wall with stable zone.id must not stop or restart its ambient loop",
                (1, (starts_before, stops_before)),
            ),
        );
    }

    // A second wall (zone.id = 8) joins cleanly without restarting zone 7.
    let lasting = stage.show(5, |stage, view| {
        view.ground_zones = vec![wall(stage, 7, 500, 1200), wall(stage, 8, 100, 300)];
    });
    expect(
        (lasting.len(), count_events(&stage)),
        Expected::contract(
            "adding a second wall starts one new loop without stopping the first",
            (2, (starts_before + 1, stops_before)),
        ),
    );

    // Wall 7 disappears; only wall 8 continues sounding.
    let lasting = stage.show(5, |stage, view| {
        view.ground_zones = vec![wall(stage, 8, 100, 300)];
    });
    expect(
        lasting,
        Expected::contract(
            "removing wall 7 leaves wall 8 sounding cleanly",
            heard([(hiss, East(200))]),
        ),
    );
}

#[test]
fn enigma_black_hole_channel_loop_and_stop_are_audible() {
    let mut duel = Duel::new(HeroId::ENIGMA, &["enigma_black_hole"]);
    let ((started, audible), endless) =
        duel.listen(0, TO_THE_END, &[(1, "enigma_black_hole", Aim::Ground)]);
    expect(
        (
            started.iter().any(|s| s == "Hero_Enigma.Black_Hole"),
            started.iter().any(|s| s == "Hero_Enigma.Black_Hole.Stop"),
            audible,
            endless,
        ),
        Expected::contract(
            "Black Hole plays its audible channel loop and its stop cue when channeling ends",
            (true, true, true, Vec::<String>::new()),
        ),
    );
}

/// A line of [`COURSES`] that is a test of its own, for it has a mark of its own.
#[track_caller]
fn course(line: &'static str) {
    let parsed = courses(line).next().expect(line);
    let (times, endless) = run(&parsed, 0, TO_THE_END);
    let expected: Vec<(&'static str, usize)> = parsed.sounds.iter().map(|s| (*s, 1)).collect();
    expect(
        (times, endless),
        Expected::contract(
            "each starts once, and nothing goes on at the end",
            (expected, Vec::new()),
        ),
    );
}

/// Like [`course`], when a spell starts both once-only loops/stops and repeated blows/ticks.
#[track_caller]
fn course_with_ticks(line: &'static str, repeated: &[&'static str]) {
    let parsed = courses(line).next().expect(line);
    let keys: Vec<&str> = parsed
        .orders
        .iter()
        .map(|(_, key, _)| *key)
        .chain(parsed.holds.iter().copied())
        .collect();
    let extra: Vec<&str> = parsed
        .sounds
        .iter()
        .copied()
        .chain(repeated.iter().copied())
        .collect();
    let mut duel = Duel::with_sounds(parsed.hero, &keys, &extra);
    let ((started, _), endless) = duel.listen(0, TO_THE_END, &parsed.orders);
    let count = |name: &str| started.iter().filter(|s| s.as_str() == name).count();
    let once: Vec<(&str, usize)> = parsed.sounds.iter().map(|s| (*s, count(s))).collect();
    let ticks: Vec<(&str, bool)> = repeated.iter().map(|s| (*s, count(s) >= 1)).collect();
    expect(
        (once, ticks, endless),
        Expected::contract(
            "the loop starts once and ends cleanly, and each repeated sound fires",
            (
                parsed.sounds.iter().map(|s| (*s, 1)).collect(),
                repeated.iter().map(|s| (*s, true)).collect(),
                Vec::new(),
            ),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-016: animation sound markers on form models such as Elder Dragon wings are not bound"]
fn a_dragon_is_heard_to_beat_its_wings() {
    static ROSTER: OnceLock<gemdota_cooker::pack_cache::Roster> = OnceLock::new();
    let roster = ROSTER.get_or_init(|| {
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes")
    });
    let cache = Cache::new(&roster.directory);
    let pack = Arc::new(cache.open_current().expect("open the roster pack"));
    let mut ear = Ear::before(Arc::clone(&pack));
    ear.client.set_audio_gains(AudioGains {
        music: 0,
        ..AudioGains::UNITY
    });
    let at = ear.now();
    ear.client
        .launch_demo(at, HeroId::DRAGON_KNIGHT)
        .expect("launch the demo");
    ear.fetch(&cache, &pack);
    ear.cheat(Cheat::Levels { count: 29 });
    ear.cheat(Cheat::MaxAbilities);
    ear.cheat(Cheat::Wtf { on: true });
    let form = AbilityId::from_key("dragon_knight_elder_dragon_form").expect("form");
    let hero = ear.hero();
    let slot = hero
        .abilities
        .iter()
        .position(|a| a.id == form)
        .expect("has elder dragon form");
    ear.order(Order::Cast(
        AbilitySlot::new(slot as u8).expect("slot"),
        Target::None,
    ));
    ear.fetch(&cache, &pack);
    ear.frames(60);
    ear.forget();
    for _ in 0..120 {
        ear.fetch(&cache, &pack);
        ear.frame();
    }
    let wings = ear_times(&ear.heard, "Hero_DragonKnight.Wings");
    expect(
        (wings > 1, ear.peak > 0.05),
        Expected::contract(
            "the dragon beats its wings aloud while idling",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-019: Ancestral Spirit omits its Loop, Damage, and Buff sounds"]
fn the_ancestral_spirit_is_heard_all_the_while() {
    course_with_ticks(
        "elder_titan: 1 elder_titan_ancestral_spirit there, 90 elder_titan_return_spirit nobody: Hero_ElderTitan.AncestralSpirit.Loop Hero_ElderTitan.AncestralSpirit.Buff",
        &["Hero_ElderTitan.AncestralSpirit.Damage"],
    );
}

#[test]
#[ignore = "red: GD-G07-003: Flame Guard plays no crackling loop while burning"]
fn a_flame_guard_crackles_for_as_long_as_it_burns() {
    course("ember_spirit: 1 ember_spirit_flame_guard nobody: Hero_EmberSpirit.FlameGuard.Loop");
}

#[test]
#[ignore = "red: GD-G09-001: Blade Fury omits its BladeFuryStart loop and BladeFuryStop end sound"]
fn juggernaut_blade_fury_hums_while_he_spins_and_ends_with_its_own_sound() {
    course(
        "juggernaut: 1 juggernaut_blade_fury nobody: Hero_Juggernaut.BladeFuryStart Hero_Juggernaut.BladeFuryStop",
    );
}

#[test]
#[ignore = "red: GD-G09-035: Healing Ward omits its Loop and Stop sounds"]
fn juggernaut_healing_ward_hums_while_it_stands_and_ends_with_its_own_sound() {
    course(
        "juggernaut: 1 juggernaut_healing_ward ground: Hero_Juggernaut.HealingWard.Loop Hero_Juggernaut.HealingWard.Stop",
    );
}

#[test]
#[ignore = "red: GD-G17-003: Battery Assault omits its loop and repeated launch and impact sounds"]
fn rattletrap_battery_assault_is_heard_as_long_as_it_fires() {
    course_with_ticks(
        "rattletrap: 1 rattletrap_battery_assault nobody: Hero_Rattletrap.Battery_Assault",
        &[
            "Hero_Rattletrap.Battery_Assault_Launch",
            "Hero_Rattletrap.Battery_Assault_Impact",
        ],
    );
}

#[test]
#[ignore = "red: GD-G18-003: Static Link omits its loop and end sound"]
fn razor_static_link_hums_for_as_long_as_it_holds() {
    course("razor: 1 razor_static_link foe: Ability.static.loop Ability.static.end");
}

#[test]
#[ignore = "red: GD-G18-004: Eye of the Storm omits its loop, lightning cracks, and end sound"]
fn razor_eye_of_the_storm_rumbles_and_its_lightning_cracks() {
    course_with_ticks(
        "razor: 1 razor_eye_of_the_storm nobody: Hero_Razor.Storm.Loop Hero_Razor.StormEnd",
        &["Hero_razor.lightning"],
    );
}

#[test]
#[ignore = "red: GD-G19-001: Shackles plays no loop while holding its victim"]
fn shackles_hum_for_as_long_as_they_hold() {
    course("shadow_shaman: 1 shadow_shaman_shackles foe: Hero_ShadowShaman.Shackles");
}

#[test]
#[ignore = "red: GD-G21-009: Electric Vortex plays no loop while pulling"]
fn electric_vortex_is_heard_for_as_long_as_it_pulls() {
    course("storm_spirit: 1 storm_spirit_electric_vortex foe: Hero_StormSpirit.ElectricVortex");
}

#[test]
#[ignore = "red: GD-G22-012: Dead in the Water plays no drag loop"]
fn dragged_anchor_is_heard() {
    course(
        "tidehunter+item_aghanims_shard: 1 tidehunter_dead_in_the_water foe: Hero_Tidehunter.DeadInTheWater.Drag",
    );
}

#[test]
#[ignore = "red: GD-G24-037: Aether Remnant plays no spawn loop and Resonant Pulse plays no hit sound"]
fn the_remnant_hums_and_the_pulse_is_heard_to_hit() {
    let mut duel = Duel::with_sounds(
        HeroId::VOID_SPIRIT,
        &["void_spirit_resonant_pulse", "void_spirit_aether_remnant"],
        &[
            "Hero_VoidSpirit.Pulse.Target",
            "Hero_VoidSpirit.AetherRemnant.Spawn_lp",
        ],
    );
    let ((started, loud), endless) = duel.listen(
        0,
        700,
        &[
            (1, "void_spirit_resonant_pulse", Aim::Nobody),
            (
                30,
                "void_spirit_aether_remnant",
                Aim::Drag([-200, -100], [-500, -100]),
            ),
        ],
    );
    let count = |name: &str| started.iter().filter(|s| s.as_str() == name).count();
    expect(
        (
            count("Hero_VoidSpirit.Pulse.Target") >= 1,
            count("Hero_VoidSpirit.AetherRemnant.Spawn_lp"),
            loud,
            endless,
        ),
        Expected::contract(
            "Resonant Pulse strikes aloud and Aether Remnant hums once until it ends",
            (true, 1, true, Vec::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-038: Shadow Word plays no lasting whisper loop"]
fn shadow_word_whispers_for_as_long_as_it_lasts() {
    course("warlock: 1 warlock_shadow_word foe: Hero_Warlock.ShadowWord");
}

#[test]
#[ignore = "red: GD-G25-009a: Maledict plays neither its loop nor its periodic burst ticks"]
fn a_maledict_hums_on_its_victim_and_is_heard_as_it_bursts() {
    course_with_ticks(
        "witch_doctor: 1 witch_doctor_maledict there: Hero_WitchDoctor.Maledict_Loop",
        &["Hero_WitchDoctor.Maledict_Tick"],
    );
}

#[test]
#[ignore = "red: GD-G25-009b: Voodoo Restoration plays no loop while toggled on"]
fn voodoo_restoration_hums_while_it_is_on() {
    course(
        "witch_doctor: 1 witch_doctor_voodoo_restoration nobody, 60 witch_doctor_voodoo_restoration nobody: Hero_WitchDoctor.Voodoo_Restoration.Loop",
    );
}
