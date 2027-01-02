//! What a spell or an item is heard to start, from an order on a real server to the samples.
use super::sounds::ear::{Ear, times as ear_times};
use dotaoss_proto::{
    AbilityId, AbilitySlot, ActionPhase, Cheat, CheatNeutralTier, EffectId, EventKind, Fixed,
    HeroId, Inflictor, ItemId, ItemSlot, SlotId, TalentSlot, Target, Team, UnitView, Vec2,
};
use gemdota_assets::{Cache, Pack};
use gemdota_audio::{
    Action, Audience, AudioEngine, AudioGains, AudioTime, Bindings, Catalog, Clip, Cooker, Cue,
    Decision, End, Epoch, Listener, Media, Perspective, Phonemes, Point, Rate, Request, Routing,
    SAMPLE_RATE, Sample, Seed, Sequel, SoundBank, Source, Time, Trigger,
};
use gemdota_engine::api::{Action as Order, Clock, Input, Phase, Soundtrack, TerrainGrid};
use gemdota_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota_testkit::{
    Client, Expected, Install, Manual, Server, expect, mix_offline, resolve_dota_dir,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

/// Sixty decibels below full scale. What is softer counts as silence.
const AUDIBLE: f32 = 1e-3;
/// How long one use is listened to, in ticks: long enough for it to start all it starts, and for
/// what it leaves behind to be over.
const BRIEFLY: u64 = 45;
const TO_THE_END: u64 = 400;
/// A minute, by when all that stock gives an end has ended.
const LATER: Sample = Sample(60 * 48_000);
/// Where the two heroes meet, away from every creep and tower.
const PLACE: [i32; 2] = [9216, 9216];

/// The stock sounds of every unit, read once.
pub(super) struct Stock {
    install: Install,
    cook: Cooker,
    pub(super) bindings: Bindings,
}

pub(super) fn stock() -> &'static Stock {
    static STOCK: OnceLock<Stock> = OnceLock::new();
    STOCK.get_or_init(|| {
        let install = Install::open();
        let mut read = |path: &str| install.read(path);
        let mut cook = Cooker::default();
        cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
            .expect("the sound manifest");
        let mut bindings = Bindings::read(&mut read).expect("the stock bindings");
        bindings.load_units(&mut cook, &mut read);
        bindings.resolve(&cook);
        Stock {
            install,
            cook,
            bindings,
        }
    })
}

impl Stock {
    /// A bank of all that these abilities and items may start, as a pack holds it, and its clips.
    pub(super) fn bank(&self, keys: &[&str]) -> (SoundBank, Media) {
        self.bank_with(keys, &[])
    }

    /// Like [`Self::bank`], also compiling any extra stock event names explicitly listened for.
    pub(super) fn bank_with(&self, keys: &[&str], extra: &[&str]) -> (SoundBank, Media) {
        let roles = || {
            Trigger::ABILITY
                .into_iter()
                .chain(Trigger::ITEM)
                .chain(Trigger::UNIT)
                .chain([Trigger::Interface])
        };
        let roles = || roles().chain(self.bindings.results());
        let events = keys
            .iter()
            .flat_map(|key| {
                let named = roles().map(|role| self.bindings.events(role, key));
                named.flatten()
            })
            .chain(extra.iter().copied());
        let mixers = self
            .install
            .read("scripts/soundmixers.txt")
            .expect("mixers");
        let routing = Routing::read(&mixers, None).expect("routing");
        let catalog = Catalog::compile(&self.cook.graph, routing, events).expect("a catalog");
        let bank = SoundBank {
            catalog: Arc::new(catalog),
            bindings: self.bindings.clone(),
            ambience: Default::default(),
            phonemes: Phonemes::default(),
        };
        let bank = SoundBank::decode(&bank.encode().expect("encode")).expect("decode");
        let mut media = Media::new(64 << 20);
        for clip in bank.catalog.clips() {
            let bytes = self.install.read(bank.catalog.path(clip)).expect("a clip");
            media
                .insert(clip, Clip::decode(&bytes).expect("decode a clip"))
                .expect("room for the clip");
        }
        (bank, media)
    }
}

/// Given as an order in place of an ability, it calls off what the hero does.
pub(super) const STOP: &str = "stop";
/// Given as an order in place of an ability, it orders a basic attack at the aimed target.
pub(super) const ATTACK: &str = "attack";

/// Whom a use is aimed at.
#[derive(Clone, Copy)]
pub(super) enum Aim {
    Nobody,
    Foe,
    Own,
    /// The ground between the two.
    Ground,
    /// The very spot where the hero stands.
    Feet,
    /// The very spot where the foe stands.
    There,
    /// A vector cast from one offset to another from seat 0's hero.
    Drag([i32; 2], [i32; 2]),
}

/// The names of the sounds that one use started, sorted, and whether they are loud enough to hear.
type Heard = (Vec<String>, bool);

/// `hero` stands before Pudge and uses each of these abilities and items in turn, with no mana or
/// cooldown to wait for. The seat numbered `listens` listens. Seat 1 is Pudge's.
fn uses(hero: HeroId, turns: &[(&str, Aim)], listens: usize) -> Vec<Heard> {
    let keys: Vec<&str> = turns.iter().map(|(key, _)| *key).collect();
    let mut duel = Duel::new(hero, &keys);
    let turns = turns.iter().map(|&(key, aim)| {
        duel.refresh();
        duel.listen(listens, BRIEFLY, &[(1, key, aim)]).0
    });
    turns.collect()
}

/// A hero before Pudge on a real server, with a bank of the sounds that its uses may start.
pub(super) struct Duel {
    bank: SoundBank,
    media: Media,
    clients: [Client; 2],
    _server: Server,
    /// So many ticks after the cast of this ability the seat that listens is connected anew, and
    /// what sounded until then is gone.
    pub(super) lost: Option<(AbilityId, u64)>,
}

impl Duel {
    /// Both know all their spells, and the hero holds those of `keys` that are items.
    pub(super) fn new(hero: HeroId, keys: &[&str]) -> Self {
        Self::with_sounds(hero, keys, &[])
    }

    /// Like [`Self::new`], also compiling any extra stock event names explicitly listened for.
    pub(super) fn with_sounds(hero: HeroId, keys: &[&str], extra: &[&str]) -> Self {
        let server = Server::solo_cheats();
        let clients = server.playing([hero, HeroId::PUDGE]);
        Self::between_with_sounds(clients, server, keys, extra)
    }

    /// The same between two who have just begun to play.
    pub(super) fn between(clients: [Client; 2], server: Server, keys: &[&str]) -> Self {
        Self::between_with_sounds(clients, server, keys, &[])
    }

    pub(super) fn between_with_sounds(
        clients: [Client; 2],
        server: Server,
        keys: &[&str],
        extra: &[&str],
    ) -> Self {
        let (bank, media) = stock().bank_with(keys, extra);
        let mut duel = Self {
            bank,
            media,
            clients,
            _server: server,
            lost: None,
        };
        duel.cheat(0, Cheat::CreepSpawning { on: false });
        duel.cheat(0, Cheat::Wtf { on: true });
        for (seat, x) in [0, 300].into_iter().enumerate() {
            duel.cheat(seat, Cheat::Levels { count: 29 });
            duel.cheat(seat, Cheat::MaxAbilities);
            let at = Vec2::from_ints(PLACE[0] + x, PLACE[1]);
            duel.cheat(seat, Cheat::Teleport { at });
        }
        for item in keys.iter().filter_map(|key| ItemId::from_key(key)) {
            duel.cheat(0, Cheat::Item { item });
        }
        duel.wait(30);
        duel
    }

    pub(super) fn summon_foe(&mut self, hero: HeroId, away: [i32; 2]) {
        let at = Vec2::from_ints(PLACE[0] + away[0], PLACE[1] + away[1]);
        self.cheat(
            0,
            Cheat::CreateHero {
                hero,
                enemy: true,
                at,
            },
        );
        self.wait(6);
    }

    pub(super) fn plant_tree(&mut self, away: [i32; 2]) {
        let at = Vec2::from_ints(PLACE[0] + away[0], PLACE[1] + away[1]);
        self.cheat(0, Cheat::PlantTree { at });
        self.wait(4);
    }

    pub(super) fn toggle_auto(&mut self, key: &str) {
        let frame = self.clients[0].frame();
        let own = frame
            .hero(SlotId::of::<0>())
            .expect("seat 0 hero")
            .observation();
        let ability = AbilityId::from_key(key).expect("a stock ability");
        let slot = own
            .abilities
            .iter()
            .position(|held| held.id == ability)
            .unwrap_or_else(|| panic!("the hero has no {key}"));
        self.give(
            0,
            Order::ToggleAuto(AbilitySlot::new(slot as u8).expect("valid slot")),
        );
        self.wait(4);
    }

    pub(super) fn teleport(&mut self, seat: usize, away: [i32; 2]) {
        let at = Vec2::from_ints(PLACE[0] + away[0], PLACE[1] + away[1]);
        self.cheat(seat, Cheat::Teleport { at });
        self.wait(4);
    }

    pub(super) fn set_wtf(&mut self, on: bool) {
        self.cheat(0, Cheat::Wtf { on });
        self.wait(2);
    }

    pub(super) fn all_vision(&mut self) {
        self.cheat(0, Cheat::AllVision { on: true });
        self.wait(4);
    }

    fn give(&mut self, seat: usize, order: Order) {
        let client = &mut self.clients[seat];
        let stamp = client.frame().presented();
        client.act(Input::Play(stamp, order));
    }

    fn cheat(&mut self, seat: usize, cheat: Cheat) {
        self.give(seat, Order::Setup(cheat));
    }

    /// Have the hero learn a talent.
    pub(super) fn learn(&mut self, talent: TalentSlot) {
        self.give(0, Order::LearnTalent(talent));
        self.wait(4);
    }

    /// Unified progression and bonus state of seat 0's hero on the current frame.
    pub(super) fn caster_growth(&mut self) -> gemdota_engine::api::Growth {
        let frame = self.clients[0].frame();
        let hero = frame
            .hero(SlotId::of::<0>())
            .expect("seat 0 hero is in view");
        frame.growth(hero.observation().id)
    }

    /// Leave, so that the match ends and its recording is whole.
    pub(super) fn finish(mut self) {
        let [left, right] = &mut self.clients;
        left.act(Input::Leave);
        right.act(Input::EndTurn);
        left.until("the end of the match", |app| {
            matches!(app.phase(), Phase::Ended(_))
        });
    }

    fn wait(&mut self, ticks: usize) {
        let [a, b] = &mut self.clients;
        for _ in 0..ticks {
            Client::step(a, b);
        }
    }

    pub(super) fn refresh(&mut self) {
        self.cheat(0, Cheat::Refresh);
        self.cheat(1, Cheat::Refresh);
        self.wait(4);
    }

    /// Have the hero use an ability or an item, or stop.
    fn order(&mut self, key: &str, aim: Aim) {
        if key == STOP {
            return self.give(0, Order::Stop);
        }
        let frame = self.clients[0].frame();
        let hero = |slot| {
            let hero = frame.hero(SlotId::new(slot).expect("valid slot"));
            hero.unwrap_or_else(|| panic!("{key}: hero {slot} is out of view"))
        };
        let own = hero(0).observation();
        let target = match aim {
            Aim::Nobody => Target::None,
            Aim::Foe => Target::Unit(hero(1).observation().id),
            Aim::Own => Target::Unit(own.id),
            Aim::Ground => Target::Pos(Vec2::from_ints(PLACE[0] + 150, PLACE[1])),
            Aim::Feet => Target::Pos(own.pos),
            Aim::There => Target::Pos(hero(1).observation().pos),
            Aim::Drag(start, end) => Target::Vector {
                start: own.pos + Vec2::from_ints(start[0], start[1]),
                end: own.pos + Vec2::from_ints(end[0], end[1]),
            },
        };
        let order = if key == ATTACK {
            Order::Attack(target)
        } else if let Some(item) = ItemId::from_key(key) {
            let mut held = own.items.iter();
            let slot = held
                .position(|held| held.is_some_and(|held| held.id == item))
                .map(|index| ItemSlot::new(index as u8).expect("valid slot"))
                .or_else(|| {
                    own.neutral
                        .as_ref()
                        .is_some_and(|neutral| neutral.artifact == Some(item))
                        .then_some(ItemSlot::NEUTRAL)
                })
                .expect("the item in the bag or neutral slot");
            Order::Use(slot, target)
        } else {
            let ability = AbilityId::from_key(key).expect("a stock ability");
            let slot = own.abilities.iter().position(|held| held.id == ability);
            let slot = slot.unwrap_or_else(|| panic!("the hero has no {key}"));
            Order::Cast(AbilitySlot::new(slot as u8).expect("valid slot"), target)
        };
        self.give(0, order);
    }

    /// Listen on the seat numbered `listens` for so many ticks, while each of `orders` is given on
    /// its tick, counted from one. Tells what was started, and what goes round and round still.
    pub(super) fn listen(
        &mut self,
        listens: usize,
        ticks: u64,
        orders: &[(u64, &str, Aim)],
    ) -> (Heard, Vec<String>) {
        let (track, end) = self.follow(listens, ticks, orders, |_, _, _| {});
        take(&self.bank, &self.media, &track, end)
    }

    /// Listen in the same way, and `watch` the seat and its soundtrack after each tick.
    pub(super) fn follow(
        &mut self,
        listens: usize,
        ticks: u64,
        orders: &[(u64, &str, Aim)],
        mut watch: impl FnMut(u64, &mut Soundtrack, &mut Client),
    ) -> (Soundtrack, Sample) {
        let rate = self.clients[listens].app().rate().expect("a rate");
        let seat = listens as u16;
        let at = PLACE.map(|v| v * 1000);
        let listener = Listener::new(Point([at[0], at[1], 0]), [1, 0, 0]).expect("a listener");
        let mut track = None;
        let mut end = Sample(0);
        let mut connects = None;
        for tick in 1..=ticks {
            for &(_, key, aim) in orders.iter().filter(|(at, ..)| *at == tick) {
                self.order(key, aim);
            }
            let [caster, foe] = &mut self.clients;
            let (listening, other) = match listens {
                0 => (caster, foe),
                _ => (foe, caster),
            };
            Client::step_observing(listening, other, |context| {
                let track = track.get_or_insert_with(|| {
                    let from = context.game_tick().expect("a match under way");
                    let who = Perspective::Player { seat, team: seat };
                    let seed = Seed {
                        match_id: 1,
                        perspective: u64::from(seat),
                    };
                    let catalog = self.bank.catalog.clone();
                    let mut track =
                        Soundtrack::new(catalog, Epoch::default(), who, seed, rate, from);
                    track.bind(&self.bank.bindings).expect("bind the bank");
                    track
                });
                if connects == Some(tick) {
                    connect_anew(track, end, context.game_tick().expect("a match under way"));
                }
                if let Some((spell, later)) = self.lost
                    && context.casts().any(|cast| cast.ability() == spell)
                {
                    connects = Some(tick + later);
                }
                let height = |_| Some(Fixed::ZERO);
                let ground = TerrainGrid::default();
                track
                    .project_tick(context, listener, &ground)
                    .expect("project the tick");
                track
                    .commits(context, Audience::Player(seat), 0, height)
                    .expect("commit the facts");
            });
            end = Sample(tick * 48_000 / u64::from(rate.per_second()));
            let track: &mut Soundtrack = track.as_mut().expect("a tick was observed");
            track
                .commit_until(end, &self.media)
                .expect("commit the samples");
            watch(tick, track, &mut self.clients[listens]);
        }
        (track.expect("a tick was observed"), end)
    }
}

/// Begin at `end` as after a lost connection, when all that is in view is new.
fn connect_anew(track: &mut Soundtrack, end: Sample, game_tick: i64) {
    let epoch = Epoch {
        playout: track.epoch().playout + 1,
        ..track.epoch()
    };
    let who = track.perspective();
    let Perspective::Player { seat, .. } = who else {
        panic!("a seat of the duel listens");
    };
    let seed = Seed {
        match_id: 1,
        perspective: u64::from(seat),
    };
    let reset = track.reset(epoch, who, seed, end, game_tick, End::Reset);
    reset.expect("reset the soundtrack");
}

/// What a soundtrack has started until `end`, and what of it goes on without one. What a sound of
/// the stock game starts from within itself is a part of that sound.
fn take(bank: &SoundBank, media: &Media, track: &Soundtrack, end: Sample) -> (Heard, Vec<String>) {
    let mut started: Vec<String> = Vec::new();
    for command in track.commands() {
        if let Action::Start(start) = command.action
            && start.parent.is_none()
        {
            started.push(bank.catalog.name(start.event).to_owned());
        }
    }
    started.sort_unstable();
    let mut output = vec![[0.0_f32; 2]; end.0 as usize];
    let block = 512.try_into().expect("a block");
    let (commands, epoch) = (track.commands(), Epoch::default());
    mix_offline(&bank.catalog, media, epoch, commands, &mut output, block)
        .expect("mix what was started");
    let loud = output.iter().flatten().any(|v| v.abs() > AUDIBLE);
    ((started, loud), going_round(bank, track))
}

/// What goes round and round, and has not been stopped.
fn going_round(bank: &SoundBank, track: &Soundtrack) -> Vec<String> {
    let mut endless = BTreeMap::new();
    for command in track.commands() {
        match command.action {
            Action::Start(start) if start.looping.is_some() => {
                endless.insert(start.id, bank.catalog.name(start.event).to_owned());
            }
            Action::Stop { id, .. } => {
                endless.remove(&id);
            }
            _ => {}
        }
    }
    endless.into_values().collect()
}

fn each<const N: usize>(names: [&[&str]; N]) -> Vec<Heard> {
    let heard = names.map(|names| {
        let names = names.iter().map(|name| (*name).to_owned());
        (names.collect(), true)
    });
    heard.into()
}

#[test]
fn each_of_the_three_shadowrazes_is_heard_by_its_caster_and_by_the_enemy() {
    let razes = [
        ("nevermore_shadowraze1", Aim::Nobody),
        ("nevermore_shadowraze2", Aim::Nobody),
        ("nevermore_shadowraze3", Aim::Nobody),
    ];
    for listens in [0, 1] {
        expect(
            uses(HeroId::SHADOW_FIEND, &razes, listens),
            Expected::contract(
                "the near, the medium and the far raze each start the stock raze once",
                each([&["Hero_Nevermore.Shadowraze"]; 3]),
            ),
        );
    }
}

#[test]
fn ink_swell_is_heard_as_ink_swell_and_not_as_astral_imprisonment() {
    let swell = [("grimstroke_spirit_walk", Aim::Own)];
    expect(
        uses(HeroId::GRIMSTROKE, &swell, 0),
        Expected::contract(
            "Grimstroke's own spell starts his own sound",
            each([&["Hero_Grimstroke.InkSwell.Cast"]]),
        ),
    );
}

#[test]
fn skypiercer_is_heard_on_whom_it_disarms() {
    let pierce = [("item_skypiercer", Aim::Foe)];
    expect(
        uses(HeroId::SVEN, &pierce, 0),
        Expected::contract(
            "Skypiercer starts the sound that stock gives it",
            each([&["DOTA_Item.HeavensHalberd.Activate"]]),
        ),
    );
}

#[test]
fn an_item_that_is_switched_sounds_different_going_on_and_going_off() {
    for (item, on, off) in [
        (
            "item_armlet",
            &["DOTA_Item.Armlet.Activate"][..],
            &["DOTA_Item.Armlet.DeActivate"][..],
        ),
        (
            "item_berserkers_sabatons",
            &["DOTA_Item.Armlet.Activate", "DOTA_Item.PhaseBoots.Activate"],
            &["DOTA_Item.Armlet.DeActivate"],
        ),
    ] {
        expect(
            uses(HeroId::SVEN, &[(item, Aim::Nobody); 2], 0),
            Expected::contract("stock has a sound for either", each([on, off])),
        );
    }
}

#[test]
fn a_spell_with_a_sound_of_its_own_does_not_start_the_clip_of_its_trivia_question_too() {
    let (nobody, ground) = (Aim::Nobody, Aim::Ground);
    for (hero, spell, aim, own) in [
        (
            HeroId::KUNKKA,
            "kunkka_torrent",
            ground,
            "Ability.pre.Torrent",
        ),
        (
            HeroId::RATTLETRAP,
            "rattletrap_overclocking",
            nobody,
            "Hero_Rattletrap.Overclock.Cast",
        ),
        (
            HeroId::ENCHANTRESS,
            "enchantress_bunny_hop",
            nobody,
            "Hero_Enchantress.Sproink",
        ),
        (
            HeroId::TUSK,
            "tusk_tag_team",
            nobody,
            "Hero_Tusk.TagTeam.Cast",
        ),
    ] {
        let upgrades = ["item_ultimate_scepter", "item_aghanims_shard"];
        let mut duel = Duel::new(hero, &[spell, upgrades[0], upgrades[1]]);
        let (heard, _) = duel.listen(0, BRIEFLY, &[(1, spell, aim)]);
        expect(
            vec![heard],
            Expected::contract("it starts what recorded casts start", each([&[own]])),
        );
    }
}

/// Spells with a key of their own for each slot, stance or part, where stock has one sound for all
/// or one for each.
#[test]
fn the_parts_of_a_spell_with_several_slots_are_each_heard() {
    let invoked = [
        ("invoker_cold_snap", Aim::Foe),
        ("invoker_tornado", Aim::Ground),
        ("invoker_alacrity", Aim::Own),
    ];
    let bound = invoked.map(|(key, _)| stock().bindings.events(Trigger::AbilityCast, key).count());
    expect(
        bound.iter().all(|count| *count > 0),
        Expected::contract("each invoked spell has a stock sound", true),
    );
    let puck = [
        ("puck_illusory_orb", Aim::Ground),
        ("puck_waning_rift", Aim::Ground),
        ("puck_dream_coil", Aim::Ground),
    ];
    for (hero, turns) in [
        (HeroId::PUCK, &puck[..]),
        (
            HeroId::MORPHLING,
            &[
                ("morphling_waveform", Aim::Ground),
                ("morphling_adaptive_strike_agi", Aim::Foe),
            ],
        ),
        (
            HeroId::DAWNBREAKER,
            &[
                ("dawnbreaker_fire_wreath", Aim::Ground),
                ("dawnbreaker_celestial_hammer", Aim::Ground),
            ],
        ),
    ] {
        let heard = uses(hero, turns, 0);
        for ((key, _), (started, loud)) in turns.iter().zip(heard) {
            let mut bound = stock().bindings.events(Trigger::AbilityCast, key);
            expect(
                (
                    *key,
                    bound.all(|event| started.iter().any(|s| s == event)),
                    loud,
                ),
                Expected::contract(
                    "the cast starts all that stock starts by it",
                    (*key, true, true),
                ),
            );
        }
    }
}

#[test]
fn a_spell_that_is_over_is_no_longer_heard() {
    let (ground, nobody, foe) = (Aim::Ground, Aim::Nobody, Aim::Foe);
    for (hero, spell, aim, goes_on) in [
        (
            HeroId::PUCK,
            "puck_illusory_orb",
            ground,
            "Hero_Puck.Illusory_Orb",
        ),
        (
            HeroId::STORM_SPIRIT,
            "storm_spirit_ball_lightning",
            ground,
            "Hero_StormSpirit.BallLightning.Loop",
        ),
        (
            HeroId::PUGNA,
            "pugna_life_drain",
            foe,
            "Hero_Pugna.LifeDrain.Loop",
        ),
        (
            HeroId::PANGOLIER,
            "pangolier_gyroshell",
            nobody,
            "Hero_Pangolier.Gyroshell.Loop",
        ),
        (
            HeroId::LICH,
            "lich_chain_frost",
            foe,
            "Hero_Lich.ChainFrostLoop",
        ),
    ] {
        let mut duel = Duel::new(hero, &[spell]);
        let ((started, _), endless) = duel.listen(0, TO_THE_END, &[(1, spell, aim)]);
        let times = started.iter().filter(|name| *name == goes_on).count();
        expect(
            (spell, times, endless),
            Expected::contract(
                "its loop starts once and ends with what it belongs to",
                (spell, 1, Vec::new()),
            ),
        );
    }
}

/// Active abilities and items where stock Dota genuinely has no cast sound of its own, each with
/// a checkable source from the stock scripts or data tables.
const NO_STOCK_CAST_SOUND: &[(&str, &str)] = &[
    (
        "brewmaster_primal_split_cancel",
        "hidden cancel sub-ability in npc_dota_hero_brewmaster.txt (no AbilitySound; Primal Split return belongs to brewmaster_primal_split)",
    ),
    (
        "broodmother_spin_web_destroy",
        "web-unit destroy command in npc_dota_hero_broodmother.txt (no AbilitySound; no web-destroy event in game_sounds_broodmother)",
    ),
    (
        "chaos_knight_armageddons_flank_end",
        "hidden immediate cancel sub-ability in npc_dota_hero_chaos_knight.txt (no AbilitySound; no cancel event in game_sounds_chaos_knight)",
    ),
    (
        "chen_anoint",
        "immediate innate toggle in npc_dota_hero_chen.txt (no AbilitySound; no Anoint event in game_sounds_chen)",
    ),
    (
        "courier_autodeliver",
        "courier toggle command in scripts/npc/npc_abilities.txt (no AbilitySound; no sound event in game_sounds)",
    ),
    (
        "courier_burst",
        "courier speed-burst command in scripts/npc/npc_abilities.txt (no AbilitySound; no burst sound event in game_sounds)",
    ),
    (
        "courier_go_to_secretshop",
        "courier move command in scripts/npc/npc_abilities.txt (no AbilitySound; silent movement order)",
    ),
    (
        "courier_return_stash_items",
        "courier stash command in scripts/npc/npc_abilities.txt (no AbilitySound; sibling courier_take_stash_and_transfer_items quiet 0/74499 in edges.tsv)",
    ),
    (
        "courier_return_to_base",
        "courier move command in scripts/npc/npc_abilities.txt (no AbilitySound; silent movement order)",
    ),
    (
        "courier_shield",
        "courier shield command in scripts/npc/npc_abilities.txt (no AbilitySound; no shield sound event in game_sounds)",
    ),
    (
        "courier_take_stash_items",
        "courier stash command in scripts/npc/npc_abilities.txt (no AbilitySound; sibling courier_take_stash_and_transfer_items quiet 0/74499 in edges.tsv)",
    ),
    (
        "courier_transfer_items_to_other_player",
        "courier delivery command in scripts/npc/npc_abilities.txt (no AbilitySound; sibling courier_take_stash_and_transfer_items quiet 0/74499 in edges.tsv)",
    ),
    (
        "crystal_maiden_freezing_field_stop",
        "hidden immediate stop sub-ability in npc_dota_hero_crystal_maiden.txt (no AbilitySound; no stop event in game_sounds_crystalmaiden)",
    ),
    (
        "dawnbreaker_land",
        "hidden early-landing trigger in npc_dota_hero_dawnbreaker.txt (no AbilitySound; landing impact bound on removed:modifier_dawnbreaker_solar_guardian_air_time in edges.tsv)",
    ),
    (
        "elder_titan_echo_stomp_spirit",
        "Astral Spirit mirror in npc_dota_hero_elder_titan.txt (no AbilitySound; channel sound bound on elder_titan_echo_stomp in edges.tsv)",
    ),
    (
        "fel_beast_haunt",
        "neutral creep ability with no sound event in game_sounds_creeps or sound_events.tsv",
    ),
    (
        "giant_wolf_intimidate",
        "neutral creep howl with no sound event in game_sounds_creeps or sound_events.tsv",
    ),
    (
        "harpy_scout_take_off",
        "neutral creep flight toggle with no sound event in game_sounds_creeps or sound_events.tsv",
    ),
    (
        "phantom_lancer_juxtapose",
        "passive ultimate in npc_dota_hero_phantom_lancer.txt (DOTA_ABILITY_BEHAVIOR_PASSIVE, no AbilitySound; Shard invis has no event in sound_events.tsv)",
    ),
    (
        "rattletrap_jetpack_toggle",
        "hidden movement toggle in npc_dota_hero_rattletrap.txt (no AbilitySound; Jetpack cast and stop bound on rattletrap_jetpack in edges.tsv)",
    ),
    (
        "roshan_revengeroar",
        "boss roar bound via bindings.tsv boss row (Roshan.RevengeRoar on Trigger::BossRoared) rather than AbilityCast",
    ),
    (
        "spectre_dispersion",
        "passive in npc_dota_hero_spectre.txt (DOTA_ABILITY_BEHAVIOR_PASSIVE, no AbilitySound; Shard active has no event in sound_events.tsv)",
    ),
    (
        "weaver_geminate_attack",
        "autocast attack modifier in npc_dota_hero_weaver.txt (no AbilitySound; extra shot uses Hero_Weaver.Attack, no Geminate event in sound_events.tsv)",
    ),
    (
        "windrunner_focusfire_cancel",
        "hidden toggle sub-ability in npc_dota_hero_windrunner.txt (no AbilitySound; no cancel event in game_sounds_windrunner)",
    ),
];

/// Active abilities and items whose stock sound is currently missing (unbound silent defect),
/// naming the expected stock sound event(s) and their `sound_events.tsv` or table status.
const OWED_CAST_SOUND: &[(&str, &str)] = &[
    (
        "centaur_work_horse",
        "Hero_Centaur.Stampede.Movement (npc_dota_hero_centaur.txt AbilitySound Hero_Centaur.Stampede; currently bound only on centaur_stampede in edges.tsv)",
    ),
    (
        "leshrac_greater_lightning_storm",
        "Hero_Leshrac.Nihilism.Cast and Hero_Leshrac.Nihilism.Target (open in sound_events.tsv)",
    ),
    (
        "mirana_celestial_quiver",
        "Hero_Mirana.CelestialQuiver (open in sound_events.tsv)",
    ),
    (
        "muerta_gunslinger",
        "Hero_Muerta.Attack.DoubleShot (open in sound_events.tsv)",
    ),
    (
        "naga_siren_reel_in_ad",
        "Hero_NagaSiren.ReelIn.Cast (BaseClass naga_siren_reel_in in npc_dota_hero_naga_siren.txt; currently bound only on naga_siren_reel_in in replay_events.tsv)",
    ),
    (
        "naga_siren_song_of_the_siren_cancel",
        "Hero_NagaSiren.SongOfTheSiren.Cancel (replay_events.tsv binds only SongOfTheSiren start on naga_siren_song_of_the_siren)",
    ),
    (
        "omniknight_hammer_of_purity",
        "Hero_Omniknight.HammerOfPurity.Target (open in sound_events.tsv)",
    ),
    (
        "slark_saltwater_shiv",
        "Hero_Slark.SaltwaterShiv.PreAttack and Hero_Slark.SaltwaterShiv.Target (open in sound_events.tsv)",
    ),
    (
        "spawnlord_master_freeze",
        "n_creep_Spawnlord.Freeze (open in sound_events.tsv)",
    ),
    (
        "templar_assassin_trap_teleport",
        "Hero_TemplarAssassin.Trap.Explode on Psionic Projection arrival and Hero_TemplarAssassin.HiddenReach.Cast (open in sound_events.tsv)",
    ),
    (
        "terrorblade_terror_wave",
        "Hero_Terrorblade.Metamorphosis.Scepter (needed in sound_events.tsv under terrorblade_metamorphosis) and Hero_Terrorblade.Metamorphosis",
    ),
    (
        "visage_gravekeepers_cloak_stone_form",
        "Visage_Familar.StoneForm.Stun on Shard self-cast Stone Form (edges_disclosed.tsv binds only visage_summon_familiars_stone_form; edges.tsv quiet row is for visage_stone_form_self_cast)",
    ),
    (
        "zuus_lightning_hands",
        "Hero_Zuus.LightningHands.Cast (open) and Hero_Zuus.LightningHands.Target (needed in sound_events.tsv)",
    ),
];

/// Subjects explicitly tracked in the cooker's sound ledger (`sound_events.tsv`).
fn ledger_subjects() -> BTreeSet<&'static str> {
    const LEDGER: &str = include_str!("../../../gemdota_cooker/coverage/sound_events.tsv");
    let mut subjects = BTreeSet::new();
    for line in LEDGER.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.splitn(3, '\t');
        let (Some(_event), Some(status), Some(reason)) = (cols.next(), cols.next(), cols.next())
        else {
            continue;
        };
        if matches!(status, "needed" | "silent" | "retired") {
            for clause in reason.split(';') {
                let subject = clause.split(',').next().unwrap_or("").trim();
                if !subject.is_empty() {
                    subjects.insert(subject);
                }
            }
        }
    }
    subjects
}

/// How many times `sequel` fires for `key` within `[cast_sample, end_sample)`, matching
/// `gemdota_engine::sound::desk::Later::waits` for both literal numbers and ability values.
fn sequel_beats_within(key: &str, sequel: Sequel<'_>, cast_sample: u64, end_sample: u64) -> usize {
    const MAX_BEATS: usize = 16;
    let amount_ms = |part: &str| -> Option<u64> {
        if let Ok(seconds) = part.parse::<u16>() {
            return Some(u64::from(seconds) * 1000);
        }
        dotaoss_core::ability_data(key)?
            .find(part)
            .map(|value| u64::from(value.at(0).secs().0))
    };
    let amount_count = |part: &str| -> Option<usize> {
        if let Ok(count) = part.parse::<u16>() {
            return Some(usize::from(count));
        }
        dotaoss_core::ability_data(key)?
            .find(part)
            .map(|value| value.at(0).trunc().max(0) as usize)
    };
    match sequel {
        Sequel::Rolls { .. } => usize::from(cast_sample < end_sample),
        Sequel::After { wait, again } => {
            let Some(first) = amount_ms(wait) else {
                return 0;
            };
            let (every, count) = match again {
                Some([every, count]) => {
                    let (Some(every), Some(count)) = (amount_ms(every), amount_count(count)) else {
                        return 0;
                    };
                    (every, count.min(MAX_BEATS))
                }
                None => (0, 1),
            };
            (0..count)
                .filter(|&beat| {
                    let wait_ms = first.saturating_add(beat as u64 * every);
                    let at = cast_sample.saturating_add(wait_ms * u64::from(SAMPLE_RATE) / 1000);
                    at < end_sample
                })
                .count()
        }
    }
}

/// Tell the engine of one use of each spell and item there is, as a server would, and hear what
/// it starts. Driven from the roster and the sound ledger so no active spell or item without a row
/// is silently skipped.
#[test]
fn every_spell_and_item_of_the_roster_starts_its_stock_sounds_aloud_and_no_other() {
    let server = Server::demo();
    let [mut hero, _foe] = server.playing([HeroId::SHADOW_FIEND, HeroId::PUDGE]);
    let mut view = hero.frame().snapshot().clone();
    view.tick = dotaoss_proto::Tick::new(1);
    view.clock.game = 0;
    view.clock.day = dotaoss_proto::Ticks::new(1);
    let rate = hero.app().rate().expect("a rate");
    let own = view
        .player(SlotId::of::<0>())
        .and_then(|player| player.unit);
    let own = own.expect("the hero of the seat");
    let at = view.unit(own).expect("the hero in view").pos;
    let place = [at.x, at.y].map(|v| (v.raw >> 16) * 1000);
    let abilities = dotaoss_core::ABILITIES.iter().filter(|def| !def.retired);
    let cast_of = |key| {
        let mut roles = Trigger::ACTIVATION.into_iter();
        roles.find(|role| stock().bindings.events(*role, key).next().is_some())
    };
    let abilities = abilities.map(|def| {
        let cast = EventKind::AbilityCast {
            caster: own,
            ability: def.id,
            target: Some(Box::new(own)),
            point: Some(at),
            aim_end: None,
            level: Some(1),
            facing: None,
            audience: None,
        };
        let is_active = !def.passive
            && !def.key.starts_with("special_bonus_")
            && !def.key.starts_with("attribute_")
            && def.key != "generic_hidden";
        (
            def.key,
            cast_of(def.key).unwrap_or(Trigger::AbilityCast),
            cast,
            is_active,
        )
    });
    let items = dotaoss_core::ITEMS.iter().filter(|def| !def.retired);
    let use_of = |key| {
        let mut roles = Trigger::USE.into_iter();
        roles.find(|role| stock().bindings.events(*role, key).next().is_some())
    };
    let items = items.map(|def| {
        let used = EventKind::ItemUsed {
            caster: Some(own),
            item: def.id,
            at: Some(at),
            target: Some(own),
        };
        let is_active = def.aim.is_some() && !def.key.starts_with("item_recipe_");
        (
            def.key,
            use_of(def.key).unwrap_or(Trigger::ItemUsed),
            used,
            is_active,
        )
    });
    let result = |label| stock().bindings.result(label);
    let cast_sample = u64::from(SAMPLE_RATE) / u64::from(rate.per_second());
    let end = Sample(48_000);
    let all_sequels: Vec<(Sequel<'_>, Trigger)> = stock().bindings.sequels().collect();
    let gameplay_triggers: Vec<Trigger> = stock()
        .bindings
        .coverage()
        .into_keys()
        .filter(|trigger| {
            !matches!(
                trigger,
                Trigger::ItemPickup | Trigger::ItemDrop | Trigger::WorldDrop
            )
        })
        .collect();
    let in_ledger = ledger_subjects();
    let no_stock: BTreeMap<&str, &str> = NO_STOCK_CAST_SOUND.iter().copied().collect();
    let owed: BTreeMap<&str, &str> = OWED_CAST_SOUND.iter().copied().collect();
    let mut bad_reasons = Vec::new();
    for &(key, reason) in NO_STOCK_CAST_SOUND {
        let trimmed = reason.trim();
        if trimmed.len() < 16 || trimmed.contains("no binding row") || owed.contains_key(key) {
            bad_reasons.push(key);
        }
    }
    for &(key, reason) in OWED_CAST_SOUND {
        let trimmed = reason.trim();
        if trimmed.len() < 16 || trimmed.contains("no binding row") || !trimmed.contains('.') {
            bad_reasons.push(key);
        }
    }
    let mut used_no_stock = BTreeSet::new();
    let mut used_owed = BTreeSet::new();
    let mut unexplained_silent = Vec::new();
    let mut skipped_other_trigger = 0usize;
    let mut skipped_quiet = 0usize;
    let mut skipped_ledger = 0usize;
    let (mut told, mut wrong) = ([0; 2], Vec::new());
    for (key, role, fact, is_active) in abilities.chain(items) {
        let item = matches!(fact, EventKind::ItemUsed { .. });
        // It is used on the user itself, a hero of the Radiant, on whom no toggle is on.
        let mut roles = vec![role, Trigger::ItemAlly];
        let results = ["radiant", "hero", "allies", "own"];
        roles.extend(results.into_iter().filter_map(result));
        if item {
            roles.push(Trigger::ItemOutcome);
            roles.extend(result("off"));
        }
        let named = |role: Trigger| stock().bindings.events(role, key);
        let immediate: BTreeSet<&str> = roles.into_iter().flat_map(named).collect();
        let mut bound: Vec<&str> = immediate.into_iter().collect();
        for &(sequel, sequel_role) in &all_sequels {
            let events: Vec<&str> = named(sequel_role).collect();
            if events.is_empty() {
                continue;
            }
            let beats = sequel_beats_within(key, sequel, cast_sample, end.0);
            for _ in 0..beats {
                bound.extend(events.iter().copied());
            }
        }
        if bound.is_empty() {
            if is_active {
                let has_other_row = gameplay_triggers
                    .iter()
                    .any(|&other| stock().bindings.events(other, key).next().is_some());
                if has_other_row {
                    skipped_other_trigger += 1;
                    continue;
                }
                if stock().bindings.is_quiet(key) {
                    skipped_quiet += 1;
                    continue;
                }
                if in_ledger.contains(key) {
                    skipped_ledger += 1;
                    continue;
                }
                if no_stock.contains_key(key) {
                    used_no_stock.insert(key);
                } else if owed.contains_key(key) {
                    used_owed.insert(key);
                } else {
                    unexplained_silent.push(key);
                }
            }
            continue;
        }
        told[usize::from(item)] += 1;
        let (bank, media) = stock().bank(&[key]);
        let who = Perspective::Player { seat: 0, team: 0 };
        let seed = Seed {
            match_id: 1,
            perspective: 0,
        };
        let catalog = bank.catalog.clone();
        let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, 0);
        track.bind(&bank.bindings).expect("bind the bank");
        let listener = Listener::new(Point([place[0], place[1], 0]), [1, 0, 0]).expect("listener");
        let now = Clock::new(Manual::default()).now().expect("a clock");
        let mut world = start_live_seat(rate, Team::Radiant, 1, now);
        ingest_tick(&mut world, now, view.clone(), vec![fact], |context| {
            let ground = TerrainGrid::default();
            track
                .project_tick(&context, listener, &ground)
                .expect("project the tick");
            track
                .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commit the fact");
        })
        .expect("one tick");
        track.commit_until(end, &media).expect("commit the samples");
        let ((started, loud), mut endless) = take(&bank, &media, &track, end);
        // What rolls on ends with a later tick, and only one is told here.
        let rolls = stock().bindings.sequels();
        let rolls = rolls.filter(|(sequel, _)| matches!(sequel, Sequel::Rolls { .. }));
        let rolls: Vec<&str> = rolls.flat_map(|(_, role)| named(role)).collect();
        if endless.iter().any(|name| !rolls.contains(&name.as_str())) {
            // Some go round for a time that stock has set.
            track.commit_until(LATER, &media).expect("commit the rest");
            endless = going_round(&bank, &track);
        }
        endless.retain(|name| !rolls.contains(&name.as_str()));
        let silent = |event: &str| {
            let known = bank.catalog.event(event);
            known.is_none_or(|id| bank.catalog.silent(id))
        };
        let mut heard: Vec<&str> = bound.into_iter().filter(|event| !silent(event)).collect();
        heard.sort_unstable();
        if started != heard || !endless.is_empty() || loud == heard.is_empty() {
            wrong.push((key, heard, started, endless, loud));
        }
    }
    let stale_excuses: Vec<&str> = no_stock
        .keys()
        .copied()
        .filter(|key| !used_no_stock.contains(key))
        .chain(owed.keys().copied().filter(|key| !used_owed.contains(key)))
        .collect();
    println!(
        "{} abilities and {} items were told; active skips: {} other-trigger, {} quiet, {} ledger, {} no-stock, {} owed; {} unexplained silent, {} stale excuses",
        told[0],
        told[1],
        skipped_other_trigger,
        skipped_quiet,
        skipped_ledger,
        used_no_stock.len(),
        used_owed.len(),
        unexplained_silent.len(),
        stale_excuses.len()
    );
    expect(
        (bad_reasons, unexplained_silent, stale_excuses, wrong),
        Expected::contract(
            "each starts its stock sounds aloud with none endless, and every active spell or item without a row has an explicit reason or ledger entry",
            (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
        ),
    );
}

#[test]
fn roster_sequel_timing_parses_numeric_waits_and_counts_repeats() {
    let cast_sample = u64::from(SAMPLE_RATE) / 30;
    let window = u64::from(SAMPLE_RATE);
    let dual_breath = Sequel::parse("after:0:fire_delay:2").expect("dual breath sequel");
    let maledict = Sequel::parse("after:4:4:3").expect("maledict sequel");
    let call_down = Sequel::parse("after:0:strike_delay:total_strikes").expect("call down sequel");
    expect(
        (
            sequel_beats_within("jakiro_dual_breath", dual_breath, cast_sample, window),
            sequel_beats_within("witch_doctor_maledict", maledict, cast_sample, window),
            sequel_beats_within("gyrocopter_call_down", call_down, cast_sample, window),
        ),
        Expected::contract(
            "sequel timing counts repeated beats inside the 1s window and skips multi-second literal waits",
            (2, 0, 1),
        ),
    );
}

#[test]
fn snapfire_cookie_landing_and_lil_shredder_buff_attacks_are_audible() {
    let mut duel = Duel::new(
        HeroId::SNAPFIRE,
        &["snapfire_firesnap_cookie", "snapfire_lil_shredder"],
    );
    let ((cookie_started, cookie_audible), cookie_endless) =
        duel.listen(0, 90, &[(1, "snapfire_firesnap_cookie", Aim::Own)]);
    duel.refresh();
    // Cast Lil' Shredder then auto-attack Pudge through all buffed shots (including final stack).
    let ((shred_started, shred_audible), shred_endless) = duel.listen(
        0,
        150,
        &[
            (1, "snapfire_lil_shredder", Aim::Nobody),
            (3, ATTACK, Aim::Foe),
        ],
    );
    let buff_attacks = shred_started
        .iter()
        .filter(|s| s.as_str() == "Hero_Snapfire.ExplosiveShellsBuff.Attack")
        .count();
    let buff_targets = shred_started
        .iter()
        .filter(|s| s.as_str() == "Hero_Snapfire.ExplosiveShellsBuff.Target")
        .count();
    // Snapfire E (`snapfire_lil_shredder`) grants 5 buffed attacks (no L15 +2 talent in Duel).
    // Checking exact `== 5` proves all 5 shots (including the consumed final stack) play their
    // buffed Attack and Target cues while the debuffed enemy's retaliations contribute zero.
    expect(
        (
            cookie_started
                .iter()
                .any(|s| s == "Hero_Snapfire.FeedCookie.Cast"),
            cookie_started
                .iter()
                .any(|s| s == "Hero_Snapfire.FeedCookie.Impact"),
            cookie_audible,
            cookie_endless,
            shred_started
                .iter()
                .any(|s| s == "Hero_Snapfire.ExplosiveShells.Cast"),
            buff_attacks,
            buff_targets,
            shred_audible,
            shred_endless,
        ),
        Expected::contract(
            "Snapfire W plays Cast and Landed Impact, and Snapfire E plays Cast plus exactly 5 buffed Attack and Target cues (all audible, none endless)",
            (
                true,
                true,
                true,
                Vec::<String>::new(),
                true,
                5,
                5,
                true,
                Vec::<String>::new(),
            ),
        ),
    );
}

#[test]
fn sibling_delayed_impacts_and_melee_buff_attacks_are_audible() {
    let mut bat = Duel::new(HeroId::BATRIDER, &["batrider_flamebreak"]);
    let ((bat_started, bat_audible), bat_endless) =
        bat.listen(0, 90, &[(1, "batrider_flamebreak", Aim::Ground)]);

    let mut es = Duel::new(HeroId::EARTHSHAKER, &["earthshaker_enchant_totem"]);
    let ((es_started, es_audible), es_endless) = es.listen(
        0,
        90,
        &[
            (1, "earthshaker_enchant_totem", Aim::Nobody),
            (8, ATTACK, Aim::Foe),
        ],
    );
    expect(
        (
            bat_started
                .iter()
                .any(|s| s == "Hero_Batrider.Flamebreak.Impact"),
            bat_audible,
            bat_endless,
            es_started.iter().any(|s| s == "Hero_EarthShaker.Totem"),
            es_started
                .iter()
                .any(|s| s == "Hero_EarthShaker.Totem.Attack"),
            es_audible,
            es_endless,
        ),
        Expected::contract(
            "Batrider Flamebreak plays its delayed landing impact and Earthshaker Enchant Totem plays its consumed melee buff attack cue",
            (
                true,
                true,
                Vec::<String>::new(),
                true,
                true,
                true,
                Vec::<String>::new(),
            ),
        ),
    );
}

#[test]
fn aghanim_scepter_and_shard_acquisition_and_consumption_are_audible() {
    let mut duel = Duel::new(HeroId::SNAPFIRE, &["agh_scepter", "agh_shard"]);
    let scepter_item = ItemId::from_key("item_ultimate_scepter").expect("scepter item");
    // Step 1: Acquire Aghanim's Scepter -> scepter_active flips false -> true -> hud.equip.agh_scepter.
    let (track_scep, end_scep) = duel.follow(0, 20, &[], |tick, _, client| {
        if tick == 4 {
            let stamp = client.frame().presented();
            client.act(Input::Play(
                stamp,
                Order::Setup(Cheat::Item { item: scepter_item }),
            ));
        }
    });
    let ((scep_started, scep_audible), scep_endless) =
        take(&duel.bank, &duel.media, &track_scep, end_scep);

    // Step 2: Consume Aghanim's Blessing -> scepter_blessing flips false -> true -> hud.equip.agh_scepter.
    let (track_bless, end_bless) = duel.follow(0, 20, &[], |tick, _, client| {
        if tick == 4 {
            let stamp = client.frame().presented();
            client.act(Input::Play(
                stamp,
                Order::Setup(Cheat::ToggleUpgrade { scepter: true }),
            ));
        }
    });
    let ((bless_started, bless_audible), bless_endless) =
        take(&duel.bank, &duel.media, &track_bless, end_bless);

    // Step 3: Acquire / consume Aghanim's Shard -> upgrades.shard flips false -> true -> hud.equip.agh_shard.
    let (track_shard, end_shard) = duel.follow(0, 20, &[], |tick, _, client| {
        if tick == 4 {
            let stamp = client.frame().presented();
            client.act(Input::Play(
                stamp,
                Order::Setup(Cheat::ToggleUpgrade { scepter: false }),
            ));
        }
    });
    let ((shard_started, shard_audible), shard_endless) =
        take(&duel.bank, &duel.media, &track_shard, end_shard);

    expect(
        (
            scep_started,
            scep_audible,
            scep_endless,
            bless_started,
            bless_audible,
            bless_endless,
            shard_started,
            shard_audible,
            shard_endless,
        ),
        Expected::contract(
            "acquiring Aghanim's Scepter, consuming Blessing, and acquiring/consuming Shard each emit their exact audible interface cue once",
            (
                vec!["hud.equip.agh_scepter".to_owned()],
                true,
                Vec::<String>::new(),
                vec!["hud.equip.agh_scepter".to_owned()],
                true,
                Vec::<String>::new(),
                vec!["hud.equip.agh_shard".to_owned()],
                true,
                Vec::<String>::new(),
            ),
        ),
    );
}

#[test]
fn debuffed_victim_never_plays_attackers_buff_attack_sound() {
    // Build a bank carrying BOTH Snapfire's Lil' Shredder buff-attack cues AND Pudge's own attack
    // sounds so we can prove a debuffed Pudge attacking back plays Pudge's own attack cue and
    // never triggers Snapfire's buff-attack sound.
    let stock = stock();
    let roles = || {
        Trigger::ABILITY
            .into_iter()
            .chain(Trigger::ITEM)
            .chain(Trigger::UNIT)
            .chain([Trigger::Interface])
            .chain(stock.bindings.results())
    };
    let events = ["snapfire_lil_shredder", "npc_dota_hero_pudge"]
        .into_iter()
        .flat_map(|key| roles().flat_map(move |role| stock.bindings.events(role, key)));
    let mixers = stock
        .install
        .read("scripts/soundmixers.txt")
        .expect("mixers");
    let routing = Routing::read(&mixers, None).expect("routing");
    let catalog = Catalog::compile(&stock.cook.graph, routing, events).expect("a catalog");
    let bank = SoundBank {
        catalog: Arc::new(catalog),
        bindings: stock.bindings.clone(),
        ambience: Default::default(),
        phonemes: Phonemes::default(),
    };
    let bank = SoundBank::decode(&bank.encode().expect("encode")).expect("decode");
    let mut media = Media::new(64 << 20);
    for clip in bank.catalog.clips() {
        let bytes = stock.install.read(bank.catalog.path(clip)).expect("a clip");
        media
            .insert(clip, Clip::decode(&bytes).expect("decode a clip"))
            .expect("room for the clip");
    }

    let server = Server::solo_cheats();
    let clients = server.playing([HeroId::SNAPFIRE, HeroId::PUDGE]);
    let mut duel = Duel {
        bank,
        media,
        clients,
        _server: server,
        lost: None,
    };
    duel.cheat(0, Cheat::CreepSpawning { on: false });
    duel.cheat(0, Cheat::Wtf { on: true });
    for (seat, x) in [0, 140].into_iter().enumerate() {
        duel.cheat(seat, Cheat::Levels { count: 29 });
        duel.cheat(seat, Cheat::MaxAbilities);
        duel.cheat(
            seat,
            Cheat::Teleport {
                at: Vec2::from_ints(PLACE[0] + x, PLACE[1]),
            },
        );
    }
    duel.wait(12);

    // 1. Snapfire casts Lil' Shredder and spends all 6 buff shots on Pudge so Snapfire's
    //    `modifier_snapfire_lil_shredder_buff` expires while Pudge still carries the
    //    `modifier_snapfire_lil_shredder_debuff` armor-reduction debuff (`caster == Some(snapfire)`).
    duel.order("snapfire_lil_shredder", Aim::Nobody);
    duel.wait(4);
    duel.order(ATTACK, Aim::Foe);
    let buff_id =
        dotaoss_proto::EffectId::from_key("modifier_snapfire_lil_shredder_buff").expect("buff");
    let debuff_id =
        dotaoss_proto::EffectId::from_key("modifier_snapfire_lil_shredder_debuff").expect("debuff");
    let mut debuffed = false;
    for _ in 0..90 {
        duel.wait(1);
        let snap_has_buff = duel.clients[0]
            .frame()
            .hero(SlotId::of::<0>())
            .expect("snapfire")
            .observation()
            .effects
            .iter()
            .any(|e| e.id == buff_id);
        let pudge_has_debuff = duel.clients[1]
            .frame()
            .hero(SlotId::of::<1>())
            .expect("pudge")
            .observation()
            .effects
            .iter()
            .any(|e| e.id == debuff_id);
        if pudge_has_debuff && !snap_has_buff {
            debuffed = true;
            break;
        }
    }
    // 2. Wait for the final Lil' Shredder projectile to land so Snapfire is completely unbuffed
    //    while Pudge still carries Snapfire's debuff, then listen strictly as Pudge attacks back.
    duel.wait(14);
    let snap_has_buff = duel.clients[0]
        .frame()
        .hero(SlotId::of::<0>())
        .expect("snapfire")
        .observation()
        .effects
        .iter()
        .any(|e| e.id == buff_id);
    let still_debuffed = duel.clients[1]
        .frame()
        .hero(SlotId::of::<1>())
        .expect("pudge")
        .observation()
        .effects
        .iter()
        .any(|e| e.id == debuff_id);
    let snap_id = duel.clients[1]
        .frame()
        .hero(SlotId::of::<0>())
        .expect("snapfire")
        .observation()
        .id;
    let (track, end) = duel.follow(1, 55, &[], |tick, _, pudge_client| {
        if tick == 2 {
            let stamp = pudge_client.frame().presented();
            pudge_client.act(Input::Play(stamp, Order::Attack(Target::Unit(snap_id))));
        }
    });
    let ((started, audible), _) = take(&duel.bank, &duel.media, &track, end);
    let played_snapfire_buff = started.iter().any(|s| s.contains("ExplosiveShellsBuff"));
    let played_pudge_attack = started.iter().any(|s| s.starts_with("Hero_Pudge.Attack"));

    expect(
        (
            debuffed,
            !snap_has_buff && still_debuffed,
            played_snapfire_buff,
            played_pudge_attack,
            audible,
        ),
        Expected::contract(
            "a debuffed Pudge attacking Snapfire plays Pudge's own attack sound and never triggers Snapfire's ExplosiveShellsBuff attack/target sounds",
            (true, true, false, true, true),
        ),
    );
}

/// Starts recorded by `track`, in chronological order as `(event_name, sample_time, source)`.
fn started_timeline(
    bank: &SoundBank,
    track: &Soundtrack,
) -> Vec<(String, u64, gemdota_audio::Source)> {
    track
        .commands()
        .iter()
        .filter_map(|command| match command.action {
            Action::Start(start) if start.parent.is_none() => Some((
                bank.catalog.name(start.event).to_owned(),
                command.header.at.0,
                start.source,
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn ethereal_blade_and_sibling_homing_items_sound_at_cast_silence_in_flight_and_impact_on_target() {
    let items = [
        "item_ethereal_blade",
        "item_rod_of_atos",
        "item_gungir",
        "item_nullifier",
        "item_harpoon",
    ];
    let mut duel = Duel::new(HeroId::SVEN, &items);
    // Give Pudge Blink Dagger for the disjoint test and place Sven/Pudge 500 units apart on
    // open ground with Hold orders so neither drifts into trees during projectile flight.
    duel.cheat(0, Cheat::AllVision { on: true });
    duel.cheat(
        1,
        Cheat::Item {
            item: ItemId::from_key("item_blink").expect("blink"),
        },
    );
    let reset_positions = |duel: &mut Duel| {
        duel.refresh();
        duel.cheat(
            0,
            Cheat::Teleport {
                at: Vec2::from_ints(PLACE[0], PLACE[1]),
            },
        );
        duel.cheat(
            1,
            Cheat::Teleport {
                at: Vec2::from_ints(PLACE[0] + 500, PLACE[1]),
            },
        );
        duel.give(0, Order::Hold);
        duel.give(1, Order::Hold);
        duel.wait(6);
    };

    for (key, aim, cast_event, impact_event) in [
        (
            "item_ethereal_blade",
            Aim::Foe,
            "DOTA_Item.EtherealBlade.Activate",
            "DOTA_Item.EtherealBlade.Target",
        ),
        (
            "item_rod_of_atos",
            Aim::Foe,
            "DOTA_Item.RodOfAtos.Cast",
            "DOTA_Item.RodOfAtos.Target",
        ),
        (
            "item_gungir",
            Aim::Ground,
            "Item.Gleipnir.Cast",
            "Item.Gleipnir.Target",
        ),
        (
            "item_nullifier",
            Aim::Foe,
            "DOTA_Item.Nullifier.Cast",
            "DOTA_Item.Nullifier.Target",
        ),
        (
            "item_harpoon",
            Aim::Foe,
            "Item.Harpoon.Cast",
            "Item.Harpoon.Target",
        ),
    ] {
        reset_positions(&mut duel);
        let (track, end) = duel.follow(0, 60, &[(2, key, aim)], |_, _, _| {});
        let timeline = started_timeline(&duel.bank, &track);
        let ((_, loud), endless) = take(&duel.bank, &duel.media, &track, end);
        let names: Vec<&str> = timeline.iter().map(|(n, _, _)| n.as_str()).collect();
        let flight_gap = if timeline.len() == 2 {
            timeline[1].1.saturating_sub(timeline[0].1)
        } else {
            0
        };
        let distinct_sources = timeline.len() == 2 && timeline[0].2 != timeline[1].2;
        expect(
            (
                key,
                names,
                flight_gap >= 4 * 1600,
                distinct_sources,
                loud,
                endless,
            ),
            Expected::contract(
                "homing item plays cast once, stays silent in flight, and plays target impact on the target strictly after flight",
                (
                    key,
                    vec![cast_event, impact_event],
                    true,
                    true,
                    true,
                    Vec::<String>::new(),
                ),
            ),
        );
    }

    // Self-cast Ethereal Blade: same-tick launch+impact plays cast once and target once (never doubled).
    reset_positions(&mut duel);
    let (self_track, self_end) =
        duel.follow(0, 30, &[(2, "item_ethereal_blade", Aim::Own)], |_, _, _| {});
    let self_names: Vec<String> = started_timeline(&duel.bank, &self_track)
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    let ((_, self_loud), self_endless) = take(&duel.bank, &duel.media, &self_track, self_end);
    expect(
        (self_names, self_loud, self_endless),
        Expected::contract(
            "self-cast Ethereal Blade plays Activate once and Target once without doubling",
            (
                vec![
                    "DOTA_Item.EtherealBlade.Activate".to_owned(),
                    "DOTA_Item.EtherealBlade.Target".to_owned(),
                ],
                true,
                Vec::<String>::new(),
            ),
        ),
    );

    // Disjointed Ethereal Blade: Pudge blinks mid-flight so Target never plays.
    reset_positions(&mut duel);
    let blink_item = ItemId::from_key("item_blink").expect("blink");
    let (disjoint_track, disjoint_end) = duel.follow(
        1,
        60,
        &[(2, "item_ethereal_blade", Aim::Foe)],
        |tick, _, pudge_client| {
            if tick == 5 {
                let (blink_slot, stamp) = {
                    let frame = pudge_client.frame();
                    let pudge = frame.hero(SlotId::of::<1>()).expect("pudge").observation();
                    let slot = pudge
                        .items
                        .iter()
                        .position(|held| held.is_some_and(|held| held.id == blink_item))
                        .expect("pudge blink");
                    (slot, frame.presented())
                };
                let blink_to = Vec2::from_ints(PLACE[0] + 900, PLACE[1]);
                pudge_client.act(Input::Play(
                    stamp,
                    Order::Use(
                        ItemSlot::new(blink_slot as u8).expect("slot"),
                        Target::Pos(blink_to),
                    ),
                ));
            }
        },
    );
    let disjoint_names: Vec<String> = started_timeline(&duel.bank, &disjoint_track)
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    let ((_, disjoint_loud), disjoint_endless) =
        take(&duel.bank, &duel.media, &disjoint_track, disjoint_end);
    expect(
        (disjoint_names, disjoint_loud, disjoint_endless),
        Expected::contract(
            "disjointed Ethereal Blade plays only Activate and never Target",
            (
                vec!["DOTA_Item.EtherealBlade.Activate".to_owned()],
                true,
                Vec::<String>::new(),
            ),
        ),
    );
}

#[test]
fn homing_item_impact_into_fog_of_war_follows_server_disclosure() {
    let mut duel = Duel::new(HeroId::SVEN, &["item_harpoon"]);
    duel.cheat(0, Cheat::AllVision { on: false });
    // Night vision (800u hero / 800u T1 tower) keeps Radiant mid T1 at (7982, 7984) well outside
    // the river fight (1744u away), while Sven at (8716, 9216) and Pudge at PLACE (9216, 9216)
    // share flat river elevation 500u apart. Harpoon hides fogged targets on impact, so the
    // server withholds `EventKind::Landed` and redacts `ProjectileEnded.target` once Pudge enters
    // fog, keeping `Item.Harpoon.Target` silent for the caster's side.
    duel.cheat(0, Cheat::TimeOfDay { night: true });
    let radiant_base = Vec2::from_ints(2648, 2664);
    let pudge_start = Vec2::from_ints(PLACE[0], PLACE[1]);
    duel.cheat(
        0,
        Cheat::Teleport {
            at: Vec2::from_ints(8716, 9216),
        },
    );
    duel.cheat(1, Cheat::Teleport { at: pudge_start });
    duel.give(0, Order::Hold);
    duel.give(1, Order::Hold);
    duel.wait(8);

    // Sven casts Harpoon on Pudge, then teleports back to Radiant base as soon as the missile
    // launches (so it still lands on Pudge in fog while Radiant loses vision of Pudge).
    let mut teleported = false;
    let mut pudge_hidden_during_flight = false;
    let (track, end) = duel.follow(
        0,
        45,
        &[(1, "item_harpoon", Aim::Foe)],
        |_tick, _, sven_client| {
            let (has_proj, pudge_vis, stamp) = {
                let frame = sven_client.frame();
                let snap = frame.snapshot();
                (
                    !snap.projectiles.is_empty(),
                    snap.units.iter().any(|u| u.hero == Some(HeroId::PUDGE)),
                    frame.presented(),
                )
            };
            if !teleported && has_proj {
                sven_client.act(Input::Play(
                    stamp,
                    Order::Setup(Cheat::Teleport { at: radiant_base }),
                ));
                teleported = true;
            }
            if teleported && !pudge_vis {
                pudge_hidden_during_flight = true;
            }
        },
    );
    let pudge_hit_by_harpoon = duel.clients[1]
        .frame()
        .hero(SlotId::of::<1>())
        .is_some_and(|pudge| pudge.observation().pos != pudge_start);
    let names: Vec<String> = started_timeline(&duel.bank, &track)
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    let ((_, loud), endless) = take(&duel.bank, &duel.media, &track, end);
    expect(
        (
            pudge_hidden_during_flight,
            pudge_hit_by_harpoon,
            names,
            loud,
            endless,
        ),
        Expected::contract(
            "caster's team losing vision of a fog-hiding Harpoon target mid-flight hears only Cast and never leaks Target impact in fog",
            (
                true,
                true,
                vec!["Item.Harpoon.Cast".to_owned()],
                true,
                Vec::<String>::new(),
            ),
        ),
    );

    // Ethereal Blade's impact IS disclosed through fog by server rules, so losing vision mid-flight
    // still hears both Activate and Target impact once the missile lands on the fogged target.
    let mut eblade = Duel::new(HeroId::SVEN, &["item_ethereal_blade"]);
    eblade.cheat(0, Cheat::AllVision { on: false });
    eblade.cheat(0, Cheat::TimeOfDay { night: true });
    eblade.cheat(
        0,
        Cheat::Teleport {
            at: Vec2::from_ints(8716, 9216),
        },
    );
    eblade.cheat(1, Cheat::Teleport { at: pudge_start });
    eblade.give(0, Order::Hold);
    eblade.give(1, Order::Hold);
    eblade.wait(8);

    let mut eb_teleported = false;
    let mut eb_pudge_hidden = false;
    let (eb_track, eb_end) = eblade.follow(
        0,
        45,
        &[(1, "item_ethereal_blade", Aim::Foe)],
        |_tick, _, sven_client| {
            let (has_proj, pudge_vis, stamp) = {
                let frame = sven_client.frame();
                let snap = frame.snapshot();
                (
                    !snap.projectiles.is_empty(),
                    snap.units.iter().any(|u| u.hero == Some(HeroId::PUDGE)),
                    frame.presented(),
                )
            };
            if !eb_teleported && has_proj {
                sven_client.act(Input::Play(
                    stamp,
                    Order::Setup(Cheat::Teleport { at: radiant_base }),
                ));
                eb_teleported = true;
            }
            if eb_teleported && !pudge_vis {
                eb_pudge_hidden = true;
            }
        },
    );
    let pudge_took_ethereal_hit = eblade.clients[1]
        .frame()
        .hero(SlotId::of::<1>())
        .is_some_and(|pudge| pudge.observation().hp < pudge.observation().max_hp);
    let eb_names: Vec<String> = started_timeline(&eblade.bank, &eb_track)
        .into_iter()
        .map(|(n, _, _)| n)
        .collect();
    let ((_, eb_loud), eb_endless) = take(&eblade.bank, &eblade.media, &eb_track, eb_end);
    expect(
        (
            eb_pudge_hidden,
            pudge_took_ethereal_hit,
            eb_names,
            eb_loud,
            eb_endless,
        ),
        Expected::contract(
            "caster's team losing vision of a server-disclosed Ethereal Blade target mid-flight hears both Activate and Target impact",
            (
                true,
                true,
                vec![
                    "DOTA_Item.EtherealBlade.Activate".to_owned(),
                    "DOTA_Item.EtherealBlade.Target".to_owned(),
                ],
                true,
                Vec::<String>::new(),
            ),
        ),
    );
}

#[test]
fn sibling_active_and_proc_items_match_stock_ally_enemy_and_proc_cues() {
    let mut duel = Duel::new(
        HeroId::LION,
        &[
            "item_hurricane_pike",
            "item_spirit_vessel",
            "item_phylactery",
            "lion_finger_of_death",
        ],
    );
    duel.cheat(0, Cheat::AllVision { on: true });
    duel.give(0, Order::Hold);
    duel.give(1, Order::Hold);
    duel.wait(4);
    let ((pike_ally, pike_ally_loud), pike_ally_endless) =
        duel.listen(0, BRIEFLY, &[(2, "item_hurricane_pike", Aim::Own)]);
    duel.refresh();
    duel.cheat(
        0,
        Cheat::Teleport {
            at: Vec2::from_ints(PLACE[0], PLACE[1]),
        },
    );
    duel.cheat(
        1,
        Cheat::Teleport {
            at: Vec2::from_ints(PLACE[0] + 300, PLACE[1]),
        },
    );
    duel.give(0, Order::Hold);
    duel.give(1, Order::Hold);
    duel.wait(6);
    let ((pike_enemy, pike_enemy_loud), pike_enemy_endless) =
        duel.listen(0, BRIEFLY, &[(2, "item_hurricane_pike", Aim::Foe)]);

    duel.refresh();
    duel.cheat(
        0,
        Cheat::Teleport {
            at: Vec2::from_ints(PLACE[0], PLACE[1]),
        },
    );
    duel.cheat(
        1,
        Cheat::Teleport {
            at: Vec2::from_ints(PLACE[0] + 300, PLACE[1]),
        },
    );
    duel.give(0, Order::Hold);
    duel.give(1, Order::Hold);
    duel.wait(6);
    // Spawn a level-1 enemy hero nearby and defeat it to grant Spirit Vessel 2 charges.
    duel.cheat(
        0,
        Cheat::CreateHero {
            hero: HeroId::CRYSTAL_MAIDEN,
            enemy: true,
            at: Vec2::from_ints(PLACE[0] + 120, PLACE[1]),
        },
    );
    duel.wait(4);
    let dummy_id = duel.clients[0]
        .frame()
        .snapshot()
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::CRYSTAL_MAIDEN) && u.team == Team::Dire)
        .expect("spawned enemy hero")
        .id;
    duel.cheat(
        0,
        Cheat::Damage {
            target: Target::Unit(dummy_id),
            amount: dotaoss_proto::CheatDamage::new(1000).expect("1000 dmg"),
            kind: dotaoss_proto::DamageKind::Pure,
        },
    );
    duel.wait(6);
    let ((vessel_ally, vessel_ally_loud), vessel_ally_endless) =
        duel.listen(0, BRIEFLY, &[(2, "item_spirit_vessel", Aim::Own)]);
    duel.refresh();
    let ((vessel_enemy, vessel_enemy_loud), vessel_enemy_endless) =
        duel.listen(0, BRIEFLY, &[(2, "item_spirit_vessel", Aim::Foe)]);

    duel.refresh();
    let ((finger_with_phylactery, phyl_loud), phyl_endless) =
        duel.listen(0, BRIEFLY, &[(2, "lion_finger_of_death", Aim::Foe)]);

    expect(
        (
            pike_ally,
            pike_ally_loud,
            pike_ally_endless,
            pike_enemy,
            pike_enemy_loud,
            pike_enemy_endless,
        ),
        Expected::contract(
            "Hurricane Pike plays ForceStaff on ally/self and HurricanePike on enemy",
            (
                vec!["DOTA_Item.ForceStaff.Activate".to_owned()],
                true,
                Vec::<String>::new(),
                vec!["DOTA_Item.HurricanePike.Activate".to_owned()],
                true,
                Vec::<String>::new(),
            ),
        ),
    );
    expect(
        (
            vessel_ally,
            vessel_ally_loud,
            vessel_ally_endless,
            vessel_enemy,
            vessel_enemy_loud,
            vessel_enemy_endless,
            finger_with_phylactery
                .iter()
                .any(|s| s == "Item.Phylactery.Target"),
            finger_with_phylactery
                .iter()
                .any(|s| s == "Hero_Lion.FingerOfDeath"),
            phyl_loud,
            phyl_endless,
        ),
        Expected::contract(
            "Spirit Vessel plays Cast + Ally/Enemy Target, and Phylactery + Finger of Death play their stock proc and cast sounds",
            (
                vec![
                    "DOTA_Item.SpiritVessel.Cast".to_owned(),
                    "DOTA_Item.SpiritVessel.Target.Ally".to_owned(),
                ],
                true,
                Vec::<String>::new(),
                vec![
                    "DOTA_Item.SpiritVessel.Cast".to_owned(),
                    "DOTA_Item.SpiritVessel.Target.Enemy".to_owned(),
                ],
                true,
                Vec::<String>::new(),
                true,
                true,
                true,
                Vec::<String>::new(),
            ),
        ),
    );
}

#[test]
fn ranged_attack_impact_without_target_or_landed_still_sounds() {
    use dotaoss_proto::{Angle, EntityId, FlightEnd, ProjectileView};

    let server = Server::demo();
    let [mut hero, _foe] = server.playing([HeroId::DROW_RANGER, HeroId::PUDGE]);
    let view = hero.frame().snapshot().clone();
    let rate = hero.app().rate().expect("a rate");
    let own = view
        .player(SlotId::of::<0>())
        .and_then(|player| player.unit)
        .expect("the hero of the seat");
    let at = view.unit(own).expect("the hero in view").pos;
    let place = [at.x, at.y].map(|v| (v.raw >> 16) * 1000);
    let unit_key = "npc_dota_hero_drow_ranger";
    let impact_events: Vec<&str> = stock()
        .bindings
        .events(Trigger::ProjectileImpact, unit_key)
        .collect();
    expect(
        !impact_events.is_empty(),
        Expected::contract("Drow Ranger has a stock ProjectileImpact cue", true),
    );

    let mixers = stock()
        .install
        .read("scripts/soundmixers.txt")
        .expect("mixers");
    let routing = Routing::read(&mixers, None).expect("routing");
    let catalog = Catalog::compile(&stock().cook.graph, routing, impact_events.iter().copied())
        .expect("a catalog");
    let bank = SoundBank {
        catalog: Arc::new(catalog),
        bindings: stock().bindings.clone(),
        ambience: Default::default(),
        phonemes: Phonemes::default(),
    };
    let bank = SoundBank::decode(&bank.encode().expect("encode")).expect("decode");
    let mut media = Media::new(16 << 20);
    for clip in bank.catalog.clips() {
        let bytes = stock()
            .install
            .read(bank.catalog.path(clip))
            .expect("a clip");
        media
            .insert(clip, Clip::decode(&bytes).expect("decode a clip"))
            .expect("room for the clip");
    }

    let orb_inflictor = Some(dotaoss_proto::Inflictor::Ability(AbilityId::FROST_ARROWS));
    let expected: Vec<String> = impact_events.into_iter().map(str::to_owned).collect();

    for (label, inflictor, with_attack_launched, expected_sounds, expected_loud) in [
        ("ordinary", None, false, expected.clone(), true),
        ("orb", orb_inflictor, true, expected.clone(), true),
        (
            "hypothermia_non_attack",
            orb_inflictor,
            false,
            Vec::new(),
            false,
        ),
    ] {
        let who = Perspective::Player { seat: 0, team: 0 };
        let seed = Seed {
            match_id: 1,
            perspective: 0,
        };
        let mut track = Soundtrack::new(bank.catalog.clone(), Epoch::default(), who, seed, rate, 0);
        track.bind(&bank.bindings).expect("bind the bank");
        let listener = Listener::new(Point([place[0], place[1], 0]), [1, 0, 0]).expect("listener");
        let now = Clock::new(Manual::default()).now().expect("a clock");
        let mut world = start_live_seat(rate, Team::Radiant, 1, now);
        let missile = EntityId::new(900_001, 1);

        let mut tick1_view = view.clone();
        tick1_view.tick = dotaoss_proto::Tick::new(1);
        tick1_view.projectiles.push(ProjectileView {
            id: missile,
            pos: at,
            facing: Angle::default(),
            team: Team::Radiant,
            source: Some(own),
            target: None,
            inflictor,
            seen_by: None,
            model: None,
            disjointable: true,
            homing: true,
        });
        let mut tick1_events = Vec::new();
        if with_attack_launched {
            tick1_events.push(EventKind::AttackLaunched {
                attacker: own,
                target: None,
            });
        }
        tick1_events.push(EventKind::ProjectileLaunched {
            missile,
            team: Team::Radiant,
            source: Some(Box::new(own)),
            target: None,
            inflictor,
            from: at,
            facing: Angle::default(),
            speed: Fixed::from_int(1250),
            audience: None,
        });
        ingest_tick(&mut world, now, tick1_view, tick1_events, |context| {
            let ground = TerrainGrid::default();
            track
                .project_tick(&context, listener, &ground)
                .expect("project launch tick");
            track
                .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commit launch tick");
        })
        .expect("launch tick");

        let mut tick2_view = view.clone();
        tick2_view.tick = dotaoss_proto::Tick::new(2);
        let ended = EventKind::ProjectileEnded {
            missile,
            team: Team::Radiant,
            at,
            target: if with_attack_launched || inflictor.is_none() {
                None
            } else {
                Some(own)
            },
            reason: FlightEnd::Impact,
            audience: None,
        };
        ingest_tick(&mut world, now, tick2_view, vec![ended], |context| {
            let ground = TerrainGrid::default();
            track
                .project_tick(&context, listener, &ground)
                .expect("project impact tick");
            track
                .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commit impact tick");
        })
        .expect("impact tick");

        let end = Sample(48_000);
        track.commit_until(end, &media).expect("commit the samples");
        let ((started, loud), endless) = take(&bank, &media, &track, end);
        expect(
            (label, started, loud, endless),
            Expected::contract(
                "ordinary and orb ranged attacks play ProjectileImpact while non-attack missiles of ATTACK abilities do not",
                (label, expected_sounds, expected_loud, Vec::<String>::new()),
            ),
        );
    }

    // Same-tick replay burst alongside a plain attack missile: the plain attack accounts for
    // `AttackLaunched`, so impacting on separate ticks plays ProjectileImpact once (for the plain
    // attack) and never a second time for the Hypothermia burst.
    let foe_id = view
        .player(SlotId::of::<1>())
        .and_then(|player| player.unit)
        .expect("enemy hero");
    let who = Perspective::Player { seat: 0, team: 0 };
    let seed = Seed {
        match_id: 2,
        perspective: 0,
    };
    let mut track = Soundtrack::new(bank.catalog.clone(), Epoch::default(), who, seed, rate, 0);
    track.bind(&bank.bindings).expect("bind the bank");
    let listener = Listener::new(Point([place[0], place[1], 0]), [1, 0, 0]).expect("listener");
    let now = Clock::new(Manual::default()).now().expect("a clock");
    let mut world = start_live_seat(rate, Team::Radiant, 2, now);
    let plain_missile = EntityId::new(900_010, 1);
    let hypo_missile = EntityId::new(900_011, 1);

    let mut tick1_view = view.clone();
    tick1_view.tick = dotaoss_proto::Tick::new(1);
    for (id, inflictor) in [(plain_missile, None), (hypo_missile, orb_inflictor)] {
        tick1_view.projectiles.push(ProjectileView {
            id,
            pos: at,
            facing: Angle::default(),
            team: Team::Radiant,
            source: Some(own),
            target: Some(foe_id),
            inflictor,
            seen_by: None,
            model: None,
            disjointable: true,
            homing: true,
        });
    }
    let tick1_events = vec![
        EventKind::AttackLaunched {
            attacker: own,
            target: Some(foe_id),
        },
        EventKind::ProjectileLaunched {
            missile: plain_missile,
            team: Team::Radiant,
            source: Some(Box::new(own)),
            target: Some(Box::new(foe_id)),
            inflictor: None,
            from: at,
            facing: Angle::default(),
            speed: Fixed::from_int(1250),
            audience: None,
        },
        EventKind::ProjectileLaunched {
            missile: hypo_missile,
            team: Team::Radiant,
            source: Some(Box::new(own)),
            target: Some(Box::new(foe_id)),
            inflictor: orb_inflictor,
            from: at,
            facing: Angle::default(),
            speed: Fixed::from_int(1250),
            audience: None,
        },
    ];
    ingest_tick(&mut world, now, tick1_view, tick1_events, |context| {
        let ground = TerrainGrid::default();
        track
            .project_tick(&context, listener, &ground)
            .expect("project launch tick");
        track
            .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
            .expect("commit launch tick");
    })
    .expect("launch tick");

    // Impact plain missile on tick 2 and Hypothermia on tick 15 (0.43s apart so same-tick voice
    // limiting cannot mask an unintended second ProjectileImpact).
    for (tick, ended_missile) in [(2_u32, Some(plain_missile)), (15_u32, Some(hypo_missile))] {
        let mut tv = view.clone();
        tv.tick = dotaoss_proto::Tick::new(tick);
        let events = ended_missile
            .map(|missile| {
                vec![EventKind::ProjectileEnded {
                    missile,
                    team: Team::Radiant,
                    at,
                    target: Some(foe_id),
                    reason: FlightEnd::Impact,
                    audience: None,
                }]
            })
            .unwrap_or_default();
        ingest_tick(&mut world, now, tv, events, |context| {
            let ground = TerrainGrid::default();
            track
                .project_tick(&context, listener, &ground)
                .expect("project impact tick");
            track
                .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commit impact tick");
        })
        .expect("impact tick");
    }
    let end = Sample(96_000);
    track.commit_until(end, &media).expect("commit the samples");
    let ((started, loud), endless) = take(&bank, &media, &track, end);
    expect(
        (started, loud, endless),
        Expected::contract(
            "same-tick plain attack and Hypothermia burst play ProjectileImpact only once for the plain attack",
            (expected, true, Vec::<String>::new()),
        ),
    );
}

#[test]
fn silencer_bounced_glaive_without_attack_launched_plays_impact_sound() {
    use dotaoss_proto::{Angle, EntityId, FlightEnd, ProjectileView};

    let server = Server::demo();
    let [mut hero, _foe] = server.playing([HeroId::SILENCER, HeroId::PUDGE]);
    let view = hero.frame().snapshot().clone();
    let rate = hero.app().rate().expect("a rate");
    let own = view
        .player(SlotId::of::<0>())
        .and_then(|player| player.unit)
        .expect("the hero of the seat");
    let foe_id = view
        .player(SlotId::of::<1>())
        .and_then(|player| player.unit)
        .expect("enemy hero");
    let at = view.unit(own).expect("the hero in view").pos;
    let place = [at.x, at.y].map(|v| (v.raw >> 16) * 1000);
    let unit_key = "npc_dota_hero_silencer";
    let impact_events: Vec<&str> = stock()
        .bindings
        .events(Trigger::ProjectileImpact, unit_key)
        .collect();
    expect(
        !impact_events.is_empty(),
        Expected::contract("Silencer has a stock ProjectileImpact cue", true),
    );

    let mixers = stock()
        .install
        .read("scripts/soundmixers.txt")
        .expect("mixers");
    let routing = Routing::read(&mixers, None).expect("routing");
    let catalog = Catalog::compile(&stock().cook.graph, routing, impact_events.iter().copied())
        .expect("a catalog");
    let bank = SoundBank {
        catalog: Arc::new(catalog),
        bindings: stock().bindings.clone(),
        ambience: Default::default(),
        phonemes: Phonemes::default(),
    };
    let bank = SoundBank::decode(&bank.encode().expect("encode")).expect("decode");
    let mut media = Media::new(16 << 20);
    for clip in bank.catalog.clips() {
        let bytes = stock()
            .install
            .read(bank.catalog.path(clip))
            .expect("a clip");
        media
            .insert(clip, Clip::decode(&bytes).expect("decode a clip"))
            .expect("room for the clip");
    }

    let glaives = Some(dotaoss_proto::Inflictor::Ability(
        AbilityId::GLAIVES_OF_WISDOM,
    ));
    let expected: Vec<String> = impact_events.into_iter().map(str::to_owned).collect();

    let who = Perspective::Player { seat: 0, team: 0 };
    let seed = Seed {
        match_id: 3,
        perspective: 0,
    };
    let mut track = Soundtrack::new(bank.catalog.clone(), Epoch::default(), who, seed, rate, 0);
    track.bind(&bank.bindings).expect("bind the bank");
    let listener = Listener::new(Point([place[0], place[1], 0]), [1, 0, 0]).expect("listener");
    let now = Clock::new(Manual::default()).now().expect("a clock");
    let mut world = start_live_seat(rate, Team::Radiant, 3, now);
    let missile = EntityId::new(900_020, 1);

    // Bounced glaive: `ProjectileLaunched` carries `GLAIVES_OF_WISDOM` with NO `AttackLaunched`.
    let mut tick1_view = view.clone();
    tick1_view.tick = dotaoss_proto::Tick::new(1);
    tick1_view.projectiles.push(ProjectileView {
        id: missile,
        pos: at,
        facing: Angle::default(),
        team: Team::Radiant,
        source: Some(own),
        target: Some(foe_id),
        inflictor: glaives,
        seen_by: None,
        model: None,
        disjointable: true,
        homing: true,
    });
    let launched = EventKind::ProjectileLaunched {
        missile,
        team: Team::Radiant,
        source: Some(Box::new(own)),
        target: Some(Box::new(foe_id)),
        inflictor: glaives,
        from: at,
        facing: Angle::default(),
        speed: Fixed::from_int(1000),
        audience: None,
    };
    ingest_tick(&mut world, now, tick1_view, vec![launched], |context| {
        let ground = TerrainGrid::default();
        track
            .project_tick(&context, listener, &ground)
            .expect("project bounce launch tick");
        track
            .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
            .expect("commit bounce launch tick");
    })
    .expect("bounce launch tick");

    let mut tick2_view = view.clone();
    tick2_view.tick = dotaoss_proto::Tick::new(2);
    let ended = EventKind::ProjectileEnded {
        missile,
        team: Team::Radiant,
        at,
        target: Some(foe_id),
        reason: FlightEnd::Impact,
        audience: None,
    };
    ingest_tick(&mut world, now, tick2_view, vec![ended], |context| {
        let ground = TerrainGrid::default();
        track
            .project_tick(&context, listener, &ground)
            .expect("project bounce impact tick");
        track
            .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
            .expect("commit bounce impact tick");
    })
    .expect("bounce impact tick");

    let end = Sample(48_000);
    track.commit_until(end, &media).expect("commit the samples");
    let ((started, loud), endless) = take(&bank, &media, &track, end);
    expect(
        (started, loud, endless),
        Expected::contract(
            "Silencer bounced glaive launched without AttackLaunched still plays ProjectileImpact",
            (expected, true, Vec::<String>::new()),
        ),
    );
}

#[test]
fn pudge_meat_hook_plays_impact_on_exact_latch_tick_retract_during_return_and_stop_at_end() {
    use dotaoss_proto::Inflictor;
    use gemdota_client::{
        cast::{ActorPoses, Cast},
        effects::{
            EffectHydrationScope, EffectStage, EffectSyncContext, MapView, SelectionRingInputs,
        },
        fog::FogGrid,
        hydrate::Hydrated,
    };
    use gemdota_engine::api::GameTime;

    let server = Server::solo_cheats();
    let [pudge, axe] = server.playing([HeroId::PUDGE, HeroId::AXE]);
    let mut duel = Duel::between([pudge, axe], server, &["pudge_meat_hook"]);
    let pudge_unit = duel.clients[0]
        .frame()
        .hero(SlotId::of::<0>())
        .expect("pudge in view")
        .observation()
        .clone();
    let axe_unit = duel.clients[0]
        .frame()
        .hero(SlotId::of::<1>())
        .expect("axe in view")
        .observation()
        .clone();
    let pudge_at = pudge_unit.pos;
    let axe_at = axe_unit.pos;
    let pudge_id = pudge_unit.id;
    let axe_id = axe_unit.id;

    // Prepare a real EffectStage loaded with the pudge_meat_hook impact cue to verify VFX timing too.
    let native = super::deterministic_capture::native_harness();
    let mut fx_options = gemdota_cooker::CookOptions::for_map(
        gemdota_testkit::resolve_dota_dir(),
        gemdota_cooker::MapChoice::Demo,
        gemdota_cooker::HeroSelection::List(vec!["npc_dota_hero_pudge".to_owned()]),
    );
    fx_options.tier = native.asset_tier();
    fx_options.include_world = false;
    fx_options.include_hud = false;
    fx_options.include_audio = false;
    fx_options.include_all_units = false;
    let pack_dir = super::pack_cache::ensure_dual_pack(&fx_options);
    let now = Clock::new(Manual::default()).now().unwrap();
    let mut fx_client =
        gemdota_client::Client::new(gemdota_feed::Match::network(), now, [640, 360]);
    native
        .mount_pack_cached(&mut fx_client, now, &pack_dir)
        .expect("mount pudge fx pack");
    let mut hydrated = Hydrated::default();
    let mut fx_stage = EffectStage::default();
    {
        let app = fx_client.session().app();
        let pack = app.pack().expect("pack");
        let assets = app.assets().expect("assets");
        let desc = app.match_descriptor().expect("match_descriptor");
        fx_stage.hydrate_scoped(
            pack,
            assets,
            desc,
            EffectHydrationScope::default(),
            &mut hydrated,
        );
    }

    // 1. Hit case: Pudge hooks Axe at 650 range.
    let mut latch_tick: Option<u64> = None;
    let mut end_tick: Option<u64> = None;
    let mut saw_returning = false;
    let mut fx_impact_tick: Option<u64> = None;
    let terrain = TerrainGrid::default();
    let fog = FogGrid::new(4);
    let cast = Cast::default();
    let combat_meta = BTreeMap::new();
    let mut seen_events: Vec<(u64, String, gemdota_audio::Source)> = Vec::new();
    let mut prev_count = 0usize;

    let rate = duel.clients[0].app().rate().expect("rate");
    let at_mm = PLACE.map(|v| v * 1000);
    let listener = Listener::new(Point([at_mm[0], at_mm[1], 0]), [1, 0, 0]).expect("listener");
    let mut track: Option<Soundtrack> = None;
    let mut end = Sample(0);
    for tick in 1..=90_u64 {
        if tick == 1 {
            let stamp = duel.clients[0].frame().presented();
            let slot = duel.clients[0]
                .frame()
                .hero(SlotId::of::<0>())
                .expect("pudge in view")
                .observation()
                .abilities
                .iter()
                .position(|a| a.id == AbilityId::MEAT_HOOK)
                .expect("pudge has meat hook");
            duel.clients[0].act(Input::Play(
                stamp,
                Order::Cast(AbilitySlot::new(slot as u8).unwrap(), Target::Pos(axe_at)),
            ));
        }
        let [caster, foe] = &mut duel.clients;
        Client::step_observing(caster, foe, |context| {
            let t = track.get_or_insert_with(|| {
                let from = context.game_tick().expect("game tick");
                let who = Perspective::Player { seat: 0, team: 0 };
                let seed = Seed {
                    match_id: 1,
                    perspective: 0,
                };
                let mut st = Soundtrack::new(
                    duel.bank.catalog.clone(),
                    Epoch::default(),
                    who,
                    seed,
                    rate,
                    from,
                );
                st.bind(&duel.bank.bindings).expect("bind");
                st
            });
            t.project_tick(context, listener, &terrain)
                .expect("project");
            t.commits(context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commits");
            fx_stage.observe_tick(&terrain, context);
            if let Some(view) = context.view() {
                let returning_caught = view.tethers.iter().any(|te| {
                    te.inflictor == Inflictor::Ability(AbilityId::MEAT_HOOK)
                        && te.head.is_some_and(|h| h.returning && h.caught.is_some())
                });
                if returning_caught && latch_tick.is_none() {
                    latch_tick = Some(tick);
                    saw_returning = true;
                }
                let any_hook = view
                    .tethers
                    .iter()
                    .any(|te| te.inflictor == Inflictor::Ability(AbilityId::MEAT_HOOK));
                if saw_returning && !any_hook && end_tick.is_none() {
                    end_tick = Some(tick);
                }
            }
        });
        end = Sample(tick * 48_000 / u64::from(rate.per_second()));
        let t = track.as_mut().expect("track");
        t.commit_until(end, &duel.media).expect("commit samples");
        let timeline = started_timeline(&duel.bank, t);
        for (name, _, source) in timeline.iter().skip(prev_count) {
            seen_events.push((tick, name.clone(), *source));
        }
        prev_count = timeline.len();

        let frame = duel.clients[0].frame();
        let gm = frame.game_time().micros();
        let poses = ActorPoses::new(&cast, GameTime::from_micros(gm));
        let _ = fx_stage.sync_frame(EffectSyncContext {
            frame: Some(&frame),
            terrain: &terrain,
            game_micros: gm,
            selection: SelectionRingInputs {
                seat: Some(SlotId::of::<0>()),
                viewer_team: Some(Team::Radiant),
                primary_unit: None,
                selected_units: &[],
                hovered_unit: None,
                combat_meta: &combat_meta,
            },
            cast_range: None,
            cast_aims: Vec::new(),
            poses: &poses,
            cues: Vec::new(),
            markers: Vec::new(),
            world_props: Vec::new(),
            view: MapView {
                focus: pudge_at,
                fog: &fog,
                bounds: None,
            },
            falls: Vec::new(),
            pings: Vec::new(),
        });
        if fx_impact_tick.is_none()
            && fx_stage.live_effects().any(|e| {
                e.tree
                    .definition
                    .path
                    .ends_with("pudge_meathook_impact.vpcf")
            })
        {
            fx_impact_tick = Some(tick);
        }
    }
    let track = track.expect("track");
    let ((_, loud), endless) = take(&duel.bank, &duel.media, &track, end);
    let ticks_of = |ev: &str| -> Vec<u64> {
        seen_events
            .iter()
            .filter(|(_, n, _)| n == ev)
            .map(|(tk, _, _)| *tk)
            .collect()
    };
    let source_is_at = |source: gemdota_audio::Source,
                        expected_id: Option<dotaoss_proto::EntityId>,
                        expected_pos: Vec2,
                        caster_id: dotaoss_proto::EntityId|
     -> bool {
        match source {
            gemdota_audio::Source::Follow(follow) => {
                follow != Soundtrack::emitter(caster_id, 0)
                    && expected_id.is_some_and(|id| follow == Soundtrack::emitter(id, 0))
            }
            gemdota_audio::Source::WorldPoint(pt) => {
                let dx = (pt.0[0] as f64 / 1000.0) - (expected_pos.x.raw as f64 / 65536.0);
                let dy = (pt.0[1] as f64 / 1000.0) - (expected_pos.y.raw as f64 / 65536.0);
                dx.hypot(dy) < 120.0
            }
            gemdota_audio::Source::Listener => false,
        }
    };
    let extend_ticks = ticks_of("Hero_Pudge.AttackHookExtend");
    let impact_ticks = ticks_of("Hero_Pudge.AttackHookImpact");
    let impact_sources: Vec<_> = seen_events
        .iter()
        .filter(|(_, n, _)| n == "Hero_Pudge.AttackHookImpact")
        .map(|(_, _, src)| *src)
        .collect();
    let impact_at_victim = impact_sources.len() == 1
        && source_is_at(impact_sources[0], Some(axe_id), axe_at, pudge_id);
    let retract_ticks = ticks_of("Hero_Pudge.AttackHookRetract");
    let stop_ticks = ticks_of("Hero_Pudge.AttackHookRetractStop");
    let latch = latch_tick.expect("Meat Hook must latch onto Axe");
    let finished = end_tick.expect("Meat Hook must finish retracting");
    expect(
        (
            finished >= latch + 2,
            extend_ticks.len(),
            impact_ticks == vec![latch],
            impact_at_victim,
            retract_ticks == vec![latch],
            stop_ticks == vec![finished],
            fx_impact_tick == Some(latch),
            loud,
            endless,
        ),
        Expected::contract(
            "Pudge Meat Hook plays AttackHookImpact once at the victim's position and spawns pudge_meathook_impact.vpcf on the exact latch tick, starts AttackHookRetract on return, and plays AttackHookRetractStop cleanly at end",
            (
                true,
                1,
                true,
                true,
                true,
                true,
                true,
                true,
                Vec::<String>::new(),
            ),
        ),
    );

    // 2. Miss case: Pudge casts west away from Axe and retracts empty from max range.
    duel.refresh();
    duel.cheat(0, Cheat::Teleport { at: pudge_at });
    duel.cheat(1, Cheat::Teleport { at: axe_at });
    duel.wait(4);
    let miss_target = Vec2::from_ints(PLACE[0] - 900, PLACE[1]);
    let mut miss_return_tick: Option<u64> = None;
    let mut miss_end_tick: Option<u64> = None;
    let mut miss_saw_ret = false;
    let mut miss_events: Vec<(u64, String)> = Vec::new();
    let mut miss_prev = 0usize;
    let mut miss_track: Option<Soundtrack> = None;
    let mut miss_end = Sample(0);
    for tick in 1..=90_u64 {
        if tick == 1 {
            let stamp = duel.clients[0].frame().presented();
            let slot = duel.clients[0]
                .frame()
                .hero(SlotId::of::<0>())
                .unwrap()
                .observation()
                .abilities
                .iter()
                .position(|a| a.id == AbilityId::MEAT_HOOK)
                .unwrap();
            duel.clients[0].act(Input::Play(
                stamp,
                Order::Cast(
                    AbilitySlot::new(slot as u8).unwrap(),
                    Target::Pos(miss_target),
                ),
            ));
        }
        let [caster, foe] = &mut duel.clients;
        Client::step_observing(caster, foe, |context| {
            let t = miss_track.get_or_insert_with(|| {
                let from = context.game_tick().expect("game tick");
                let who = Perspective::Player { seat: 0, team: 0 };
                let seed = Seed {
                    match_id: 2,
                    perspective: 0,
                };
                let mut st = Soundtrack::new(
                    duel.bank.catalog.clone(),
                    Epoch::default(),
                    who,
                    seed,
                    rate,
                    from,
                );
                st.bind(&duel.bank.bindings).expect("bind");
                st
            });
            t.project_tick(context, listener, &terrain)
                .expect("project");
            t.commits(context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commits");
            if let Some(view) = context.view() {
                let returning_empty = view.tethers.iter().any(|te| {
                    te.inflictor == Inflictor::Ability(AbilityId::MEAT_HOOK)
                        && te.head.is_some_and(|h| h.returning && h.caught.is_none())
                });
                if returning_empty && miss_return_tick.is_none() {
                    miss_return_tick = Some(tick);
                    miss_saw_ret = true;
                }
                let any_hook = view
                    .tethers
                    .iter()
                    .any(|te| te.inflictor == Inflictor::Ability(AbilityId::MEAT_HOOK));
                if miss_saw_ret && !any_hook && miss_end_tick.is_none() {
                    miss_end_tick = Some(tick);
                }
            }
        });
        miss_end = Sample(tick * 48_000 / u64::from(rate.per_second()));
        let t = miss_track.as_mut().expect("miss_track");
        t.commit_until(miss_end, &duel.media).expect("commit");
        let timeline = started_timeline(&duel.bank, t);
        for (name, _, _) in timeline.iter().skip(miss_prev) {
            miss_events.push((tick, name.clone()));
        }
        miss_prev = timeline.len();
    }
    let miss_track = miss_track.expect("miss_track");
    let ((_, miss_loud), miss_endless) = take(&duel.bank, &duel.media, &miss_track, miss_end);
    let miss_ticks_of = |ev: &str| -> Vec<u64> {
        miss_events
            .iter()
            .filter(|(_, n)| n == ev)
            .map(|(tk, _)| *tk)
            .collect()
    };
    let miss_ret = miss_return_tick.expect("missed Meat Hook must begin returning at max range");
    let miss_done = miss_end_tick.expect("missed Meat Hook must finish retracting");
    expect(
        (
            miss_ticks_of("Hero_Pudge.AttackHookExtend").len(),
            miss_ticks_of("Hero_Pudge.AttackHookImpact"),
            miss_ticks_of("Hero_Pudge.AttackHookRetract") == vec![miss_ret],
            miss_ticks_of("Hero_Pudge.AttackHookRetractStop") == vec![miss_done],
            miss_loud,
            miss_endless,
        ),
        Expected::contract(
            "missed Meat Hook plays Extend, never plays Impact, starts Retract at max range, and stops cleanly with RetractStop",
            (1, Vec::<u64>::new(), true, true, true, Vec::<String>::new()),
        ),
    );

    // 3. Executed lane creep case: Meat Hook kills an enemy lane creep via HP removal (no Damaged
    //    event, caught == None); both AttackHookImpact (at creep position) and
    //    pudge_meathook_impact.vpcf must fire on the exact hit tick.
    duel.refresh();
    duel.cheat(0, Cheat::Teleport { at: pudge_at });
    duel.cheat(
        1,
        Cheat::Teleport {
            at: Vec2::from_ints(PLACE[0] - 900, PLACE[1]),
        },
    );
    let creep_spawn_at = Vec2::from_ints(PLACE[0] + 450, PLACE[1]);
    duel.cheat(
        0,
        Cheat::SpawnUnit {
            unit: dotaoss_proto::DemoUnit::LaneCreep {
                kind: dotaoss_proto::LaneCreepKind::MELEE,
                tier: dotaoss_proto::CreepTier::Normal,
            },
            team: Team::Dire,
            at: creep_spawn_at,
        },
    );
    duel.wait(4);
    let creep = duel.clients[0]
        .frame()
        .units()
        .find(|u| {
            let obs = u.observation();
            obs.team == Team::Dire && obs.kind == dotaoss_proto::UnitKind::CreepMelee && obs.hp > 0
        })
        .expect("spawned enemy lane creep")
        .observation()
        .clone();
    let creep_id = creep.id;
    let creep_at = creep.pos;
    let mut creep_fx_stage = EffectStage::default();
    {
        let app = fx_client.session().app();
        let pack = app.pack().expect("pack");
        let assets = app.assets().expect("assets");
        let desc = app.match_descriptor().expect("match_descriptor");
        creep_fx_stage.hydrate_scoped(
            pack,
            assets,
            desc,
            EffectHydrationScope::default(),
            &mut hydrated,
        );
    }
    let mut creep_hit_tick: Option<u64> = None;
    let mut creep_fx_tick: Option<u64> = None;
    let mut creep_events: Vec<(u64, String, gemdota_audio::Source)> = Vec::new();
    let mut creep_prev = 0usize;
    let mut creep_track: Option<Soundtrack> = None;
    for tick in 1..=70_u64 {
        if tick == 1 {
            let stamp = duel.clients[0].frame().presented();
            let slot = duel.clients[0]
                .frame()
                .hero(SlotId::of::<0>())
                .unwrap()
                .observation()
                .abilities
                .iter()
                .position(|a| a.id == AbilityId::MEAT_HOOK)
                .unwrap();
            duel.clients[0].act(Input::Play(
                stamp,
                Order::Cast(AbilitySlot::new(slot as u8).unwrap(), Target::Pos(creep_at)),
            ));
        }
        let [caster, foe] = &mut duel.clients;
        Client::step_observing(caster, foe, |context| {
            let t = creep_track.get_or_insert_with(|| {
                let from = context.game_tick().expect("game tick");
                let who = Perspective::Player { seat: 0, team: 0 };
                let seed = Seed {
                    match_id: 3,
                    perspective: 0,
                };
                let mut st = Soundtrack::new(
                    duel.bank.catalog.clone(),
                    Epoch::default(),
                    who,
                    seed,
                    rate,
                    from,
                );
                st.bind(&duel.bank.bindings).expect("bind");
                st
            });
            t.project_tick(context, listener, &terrain)
                .expect("project");
            t.commits(context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commits");
            creep_fx_stage.observe_tick(&terrain, context);
            if creep_hit_tick.is_none()
                && context.facts().any(|f| {
                    matches!(
                        f.event(),
                        EventKind::Landed {
                            inflictor: Inflictor::Ability(AbilityId::MEAT_HOOK),
                            ..
                        }
                    )
                })
            {
                creep_hit_tick = Some(tick);
            }
        });
        let creep_end = Sample(tick * 48_000 / u64::from(rate.per_second()));
        let t = creep_track.as_mut().expect("creep_track");
        t.commit_until(creep_end, &duel.media).expect("commit");
        let timeline = started_timeline(&duel.bank, t);
        for (name, _, source) in timeline.iter().skip(creep_prev) {
            creep_events.push((tick, name.clone(), *source));
        }
        creep_prev = timeline.len();

        let frame = duel.clients[0].frame();
        let gm = frame.game_time().micros();
        let poses = ActorPoses::new(&cast, GameTime::from_micros(gm));
        let _ = creep_fx_stage.sync_frame(EffectSyncContext {
            frame: Some(&frame),
            terrain: &terrain,
            game_micros: gm,
            selection: SelectionRingInputs {
                seat: Some(SlotId::of::<0>()),
                viewer_team: Some(Team::Radiant),
                primary_unit: None,
                selected_units: &[],
                hovered_unit: None,
                combat_meta: &combat_meta,
            },
            cast_range: None,
            cast_aims: Vec::new(),
            poses: &poses,
            cues: Vec::new(),
            markers: Vec::new(),
            world_props: Vec::new(),
            view: MapView {
                focus: pudge_at,
                fog: &fog,
                bounds: None,
            },
            falls: Vec::new(),
            pings: Vec::new(),
        });
        if creep_fx_tick.is_none()
            && creep_fx_stage.live_effects().any(|e| {
                e.tree
                    .definition
                    .path
                    .ends_with("pudge_meathook_impact.vpcf")
            })
        {
            creep_fx_tick = Some(tick);
        }
    }
    let creep_executed = duel.clients[0].frame().unit(creep_id).is_none();
    let creep_hit = creep_hit_tick.expect("Meat Hook must execute the lane creep");
    let creep_impacts: Vec<_> = creep_events
        .iter()
        .filter(|(_, n, _)| n == "Hero_Pudge.AttackHookImpact")
        .collect();
    let creep_impact_at_creep = creep_impacts.len() == 1
        && creep_impacts[0].0 == creep_hit
        && source_is_at(creep_impacts[0].2, Some(creep_id), creep_at, pudge_id);
    expect(
        (
            creep_executed,
            creep_impact_at_creep,
            creep_fx_tick == Some(creep_hit),
        ),
        Expected::contract(
            "executing an enemy lane creep with Meat Hook plays AttackHookImpact once at the creep and spawns pudge_meathook_impact.vpcf on the exact hit tick",
            (true, true, true),
        ),
    );
    duel.finish();
}

#[test]
fn phantom_assassin_stifling_dagger_and_audited_homing_spells_play_impact_audio() {
    let cases: &[(HeroId, &str, Aim, u64, &str, &str)] = &[
        (
            HeroId::PHANTOM_ASSASSIN,
            "phantom_assassin_stifling_dagger",
            Aim::Foe,
            60,
            "Hero_PhantomAssassin.Dagger.Cast",
            "Hero_PhantomAssassin.Dagger.Target",
        ),
        (
            HeroId::VENGEFUL_SPIRIT,
            "vengefulspirit_magic_missile",
            Aim::Foe,
            60,
            "Hero_VengefulSpirit.MagicMissile",
            "Hero_VengefulSpirit.MagicMissileImpact",
        ),
        (
            HeroId::CHAOS_KNIGHT,
            "chaos_knight_chaos_bolt",
            Aim::Foe,
            60,
            "Hero_ChaosKnight.ChaosBolt.Cast",
            "Hero_ChaosKnight.ChaosBolt.Impact",
        ),
        (
            HeroId::ABADDON,
            "abaddon_death_coil",
            Aim::Foe,
            60,
            "Hero_Abaddon.DeathCoil.Cast",
            "Hero_Abaddon.DeathCoil.Target",
        ),
        (
            HeroId::BOUNTY_HUNTER,
            "bounty_hunter_shuriken_toss",
            Aim::Foe,
            60,
            "Hero_BountyHunter.Shuriken",
            "Hero_BountyHunter.Shuriken.Impact",
        ),
        (
            HeroId::BRISTLEBACK,
            "bristleback_viscous_nasal_goo",
            Aim::Foe,
            60,
            "Hero_Bristleback.ViscousGoo.Cast",
            "Hero_Bristleback.ViscousGoo.Target",
        ),
        (
            HeroId::CHEN,
            "chen_penitence",
            Aim::Foe,
            60,
            "Hero_Chen.PenitenceCast",
            "Hero_Chen.PenitenceImpact",
        ),
        (
            HeroId::MEDUSA,
            "medusa_mystic_snake",
            Aim::Foe,
            90,
            "Hero_Medusa.MysticSnake.Cast",
            "Hero_Medusa.MysticSnake.Target",
        ),
        (
            HeroId::NAGA_SIREN,
            "naga_siren_ensnare",
            Aim::Foe,
            60,
            "Hero_NagaSiren.Ensnare.Cast",
            "Hero_NagaSiren.Ensnare.Target",
        ),
        (
            HeroId::OGRE_MAGI,
            "ogre_magi_ignite",
            Aim::Foe,
            60,
            "Hero_OgreMagi.Ignite.Cast",
            "Hero_OgreMagi.Ignite.Target",
        ),
        (
            HeroId::PHANTOM_LANCER,
            "phantom_lancer_spirit_lance",
            Aim::Foe,
            60,
            "Hero_PhantomLancer.SpiritLance.Throw",
            "Hero_PhantomLancer.SpiritLance.Impact",
        ),
        (
            HeroId::WRAITH_KING,
            "skeleton_king_hellfire_blast",
            Aim::Foe,
            60,
            "Hero_SkeletonKing.Hellfire_Blast",
            "Hero_SkeletonKing.Hellfire_BlastImpact",
        ),
        (
            HeroId::SKYWRATH_MAGE,
            "skywrath_mage_arcane_bolt",
            Aim::Foe,
            60,
            "Hero_SkywrathMage.ArcaneBolt.Cast",
            "Hero_SkywrathMage.ArcaneBolt.Impact",
        ),
        (
            HeroId::SKYWRATH_MAGE,
            "skywrath_mage_concussive_shot",
            Aim::Nobody,
            60,
            "Hero_SkywrathMage.ConcussiveShot.Cast",
            "Hero_SkywrathMage.ConcussiveShot.Target",
        ),
        (
            HeroId::SNIPER,
            "sniper_assassinate",
            Aim::Foe,
            110,
            "Ability.Assassinate",
            "Hero_Sniper.AssassinateDamage",
        ),
        (
            HeroId::SPECTRE,
            "spectre_spectral_dagger",
            Aim::Foe,
            60,
            "Hero_Spectre.DaggerCast",
            "Hero_Spectre.DaggerImpact",
        ),
        (
            HeroId::TIDEHUNTER,
            "tidehunter_gush",
            Aim::Foe,
            60,
            "Ability.GushCast",
            "Ability.GushImpact",
        ),
        (
            HeroId::VENOMANCER,
            "venomancer_noxious_plague",
            Aim::Foe,
            60,
            "Hero_Venomancer.NoxiousPlague.Cast",
            "Hero_Venomancer.NoxiousPlague.Target",
        ),
        (
            HeroId::WINTER_WYVERN,
            "winter_wyvern_splinter_blast",
            Aim::Foe,
            90,
            "Hero_Winter_Wyvern.SplinterBlast.Cast",
            "Hero_Winter_Wyvern.SplinterBlast.Target",
        ),
    ];
    let mut results = Vec::new();
    for &(hero, ability, aim, ticks, expected_cast, expected_impact) in cases {
        let mut duel = Duel::new(hero, &[ability]);
        let caster_id = duel.clients[0]
            .frame()
            .hero(SlotId::of::<0>())
            .expect("caster in view")
            .observation()
            .id;
        let foe_obs = duel.clients[0]
            .frame()
            .hero(SlotId::of::<1>())
            .expect("foe in view")
            .observation()
            .clone();
        let foe_id = foe_obs.id;
        let foe_pos = foe_obs.pos;
        let (track, end) = duel.follow(0, ticks, &[(1, ability, aim)], |_, _, _| {});
        let timeline = started_timeline(&duel.bank, &track);
        let ((_, loud), endless) = take(&duel.bank, &duel.media, &track, end);
        let cast_at = timeline
            .iter()
            .find(|(n, _, _)| n == expected_cast)
            .map(|(_, at, _)| *at);
        let impacts: Vec<_> = timeline
            .iter()
            .filter(|(n, _, _)| n == expected_impact)
            .collect();
        let distinct_samples: BTreeSet<u64> = impacts.iter().map(|(_, at, _)| *at).collect();
        // Level-29 Ogre Magi triggers Multicast on Ignite, sending multiple missiles that land at
        // distinct ticks; every other ability lands once, and no missile may ever double-fire on
        // the same sample or sound from the caster.
        let single_per_missile = if ability == "ogre_magi_ignite" {
            !impacts.is_empty() && impacts.len() == distinct_samples.len()
        } else {
            impacts.len() == 1
        };
        let all_impacts_at_target = !impacts.is_empty()
            && impacts.iter().all(|(_, _, source)| match *source {
                gemdota_audio::Source::Follow(follow) => {
                    follow == Soundtrack::emitter(foe_id, 0)
                        && follow != Soundtrack::emitter(caster_id, 0)
                }
                gemdota_audio::Source::WorldPoint(pt) => {
                    let dx = (pt.0[0] as f64 / 1000.0) - (foe_pos.x.raw as f64 / 65536.0);
                    let dy = (pt.0[1] as f64 / 1000.0) - (foe_pos.y.raw as f64 / 65536.0);
                    dx.hypot(dy) < 120.0
                }
                gemdota_audio::Source::Listener => false,
            });
        let after_cast = cast_at
            .zip(impacts.first().map(|(_, at, _)| *at))
            .is_some_and(|(c, i)| i > c);
        results.push((
            ability,
            cast_at.is_some(),
            single_per_missile,
            all_impacts_at_target,
            after_cast,
            loud,
            endless,
        ));
        duel.finish();
    }
    let expected: Vec<_> = cases
        .iter()
        .map(|&(_, ability, ..)| (ability, true, true, true, true, true, Vec::<String>::new()))
        .collect();
    expect(
        results,
        Expected::contract(
            "every audited homing spell plays its cast sound and exactly one impact sound per missile strictly later at the target's position (never doubled at caster)",
            expected,
        ),
    );
    // Also verify dead/duplicate bindings were removed cleanly.
    let stock_bindings = &stock().bindings;
    expect(
        (
            stock_bindings
                .events(Trigger::Contact, "mud_golem_hurl_boulder")
                .next()
                .is_none(),
            stock_bindings
                .events(Trigger::Damaged, "mud_golem_hurl_boulder")
                .count(),
            stock_bindings
                .events(Trigger::Contact, "queenofpain_shadow_strike")
                .next()
                .is_none(),
        ),
        Expected::contract(
            "mud_golem_hurl_boulder stays bound only on damage (never duplicated on contact) and silent dota_null_start queenofpain_shadow_strike contact row is absent",
            (true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-010: Elder Dragon Form attacks still play sword sounds instead of dragon shots"]
fn a_dragon_does_not_sound_like_a_sword() {
    let sword = [
        "Hero_DragonKnight.Attack",
        "Hero_DragonKnight.Attack.Impact",
        "Hero_DragonKnight.Attack.Post",
        "Damage_Melee.Gore",
    ];
    let shot = "Hero_DragonKnight.ElderDragonShoot3.Attack";
    let mut duel = Duel::with_sounds(
        HeroId::DRAGON_KNIGHT,
        &[
            "dragon_knight_elder_dragon_form",
            "npc_dota_hero_dragon_knight",
        ],
        &[shot, sword[0], sword[1], sword[2], sword[3]],
    );
    duel.listen(
        0,
        45,
        &[(1, "dragon_knight_elder_dragon_form", Aim::Nobody)],
    );
    let ((started, loud), _) = duel.listen(0, 90, &[(1, ATTACK, Aim::Foe)]);
    let count = |name: &str| started.iter().filter(|s| s.as_str() == name).count();
    expect(
        (sword.map(count), count(shot) > 0, loud),
        Expected::contract(
            "level-3 dragon form plays its dragon shot aloud and no sword sounds",
            ([0; 4], true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-008: sound stack operators such as calc_distant_dsp are reported unsupported"]
fn a_dragon_roars_with_all_that_its_script_asks_for() {
    let stock = stock();
    let roles = Trigger::ABILITY
        .into_iter()
        .chain(Trigger::ITEM)
        .chain(Trigger::UNIT)
        .chain([Trigger::Interface])
        .chain(stock.bindings.results());
    let mut names = BTreeSet::new();
    names.insert("Hero_DragonKnight.ElderDragonForm");
    for role in roles {
        for subject in stock.bindings.subjects(role) {
            names.extend(stock.bindings.events(role, subject));
        }
    }
    let mixers = stock
        .install
        .read("scripts/soundmixers.txt")
        .expect("mixers");
    let routing = Routing::read(&mixers, None).expect("routing");
    let catalog = Arc::new(
        Catalog::compile(&stock.cook.graph, routing, names.iter().copied()).expect("catalog"),
    );
    let mut media = Media::new(64 << 20);
    for clip in catalog.clips() {
        media
            .insert(
                clip,
                Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 480]).expect("pcm"),
            )
            .expect("media room");
    }
    let mut engine = AudioEngine::new(
        Arc::clone(&catalog),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 0,
        },
        Sample(0),
        AudioTime::default(),
    );
    let mut absent = Vec::new();
    let mut errors = Vec::new();
    let mut unsupported = BTreeSet::new();
    let mut at = 0u64;
    for (index, name) in names.into_iter().enumerate() {
        let Some(event) = catalog.event(name) else {
            absent.push(name);
            continue;
        };
        let req = Request {
            epoch: Epoch::default(),
            key: gemdota_audio::Key {
                occurrence: index as u64 + 1,
                ..Default::default()
            },
            at: Time::Game(engine.clock().game_at(Sample(at))),
            audience: Audience::Public,
            source: Some(Source::WorldPoint(Point([0, 0, 0]))),
        };
        if let Err(err) = engine.submit(Cue {
            request: req,
            event,
        }) {
            errors.push(format!("submit {name}: {err:?}"));
        }
        at += 480;
        if let Err(err) = engine.advance(Sample(at), &media) {
            errors.push(format!("advance {name}: {err:?}"));
        }
        for receipt in engine.drain_receipts() {
            if let Decision::Unsupported(op) = receipt.decision {
                unsupported.insert(op.to_string());
            }
        }
    }
    expect(
        (absent, errors, unsupported.into_iter().collect::<Vec<_>>()),
        Expected::contract(
            "every bound roster sound compiles, submits, advances, and reports zero unsupported stack operators",
            (Vec::new(), Vec::new(), Vec::<String>::new()),
        ),
    );
}

const NEUTRAL_LOUD_FLOOR: f32 = 0.05;

fn roster_pack() -> &'static (Cache, Arc<Pack>) {
    static ROSTER: OnceLock<(Cache, Arc<Pack>)> = OnceLock::new();
    ROSTER.get_or_init(|| {
        let roster =
            gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes");
        let cache = Cache::new(&roster.directory);
        let pack = Arc::new(cache.open_current().expect("open the roster pack"));
        (cache, pack)
    })
}

/// Headless Hero Demo on the shared roster pack with music muted, where neutral crafting is active.
struct NeutralDemo {
    ear: Ear,
    cache: &'static Cache,
    pack: &'static Arc<Pack>,
}

impl NeutralDemo {
    fn open(hero: HeroId) -> Self {
        let (cache, pack) = roster_pack();
        let mut ear = Ear::before(Arc::clone(pack));
        ear.client.set_audio_gains(AudioGains {
            music: 0,
            ..AudioGains::UNITY
        });
        let at = ear.now();
        ear.client.launch_demo(at, hero).expect("launch demo");
        let mut demo = Self { ear, cache, pack };
        for _ in 0..300 {
            demo.step(1);
            if demo.ear.client.phase() == Phase::Playing {
                break;
            }
        }
        demo.cheat(Cheat::CreepSpawning { on: false });
        demo.cheat(Cheat::Levels { count: 29 });
        demo.cheat(Cheat::MaxAbilities);
        demo.cheat(Cheat::Wtf { on: true });
        demo.step(10);
        demo
    }

    fn step(&mut self, frames: usize) {
        for _ in 0..frames {
            let at = self.ear.now();
            let (blocking, prefetch) = self.ear.client.desired_shard_requests_prioritized();
            if !blocking.is_empty() || !prefetch.is_empty() {
                for request in blocking.into_iter().chain(prefetch) {
                    let bundle = self.cache.load(self.pack, request).expect("load bundle");
                    self.ear
                        .client
                        .on_pack_ready(at, bundle)
                        .expect("publish bundle");
                }
                self.ear.client.hydrate_pack(at);
            }
            self.ear.frame();
        }
    }

    fn cheat(&mut self, cheat: Cheat) {
        self.ear.order(Order::Setup(cheat));
        self.step(4);
    }

    fn equip_neutral(&mut self, tier: Option<u8>, key: &str) {
        let artifact = ItemId::from_key(key).expect("a stock neutral artifact");
        self.cheat(Cheat::EquipNeutral {
            tier: tier.map(|t| CheatNeutralTier::new(t).expect("valid neutral tier")),
            artifact: Some(artifact),
            enchantment: None,
            curio_boost: false,
        });
        self.step(8);
    }

    fn units(&mut self) -> Vec<UnitView> {
        let at = self.ear.now();
        self.ear
            .client
            .world_view(at)
            .map(|view| view.units.clone())
            .unwrap_or_default()
    }

    fn spawn_foe(&mut self, hero: HeroId, offset: [i32; 2]) -> UnitView {
        let before: BTreeSet<_> = self.units().into_iter().map(|u| u.id).collect();
        let at = self.ear.hero().pos + Vec2::from_ints(offset[0], offset[1]);
        self.cheat(Cheat::CreateHero {
            hero,
            enemy: true,
            at,
        });
        self.cheat(Cheat::LevelBots { count: 29 });
        self.step(10);
        self.units()
            .into_iter()
            .find(|u| u.hero == Some(hero) && !before.contains(&u.id))
            .expect("spawned foe")
    }
}

#[test]
#[ignore = "red: GD-G07-016: Stonefeather Satchel is marked quiet instead of playing armor and speed sounds"]
fn a_stonefeather_satchel_is_seen_and_heard() {
    let mut demo = NeutralDemo::open(HeroId::SVEN);
    demo.equip_neutral(None, "item_stonefeather_satchel");
    demo.ear.forget();
    demo.ear.order(Order::Use(ItemSlot::NEUTRAL, Target::None));
    demo.step(20);
    let loud_first = demo.ear.peak > NEUTRAL_LOUD_FLOOR;
    demo.ear.order(Order::Use(ItemSlot::NEUTRAL, Target::None));
    demo.step(20);
    let armor = ear_times(&demo.ear.heard, "item_stonefeather.armor");
    let speed = ear_times(&demo.ear.heard, "item_stonefeather.speed");
    expect(
        (
            armor > 0,
            speed > 0,
            loud_first && demo.ear.peak > NEUTRAL_LOUD_FLOOR,
        ),
        Expected::contract(
            "both modes of Stonefeather Satchel play their stock sounds aloud",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-030: Flak Cannon suppresses Gyrocopter's own attack sound"]
fn gyrocopter_flak_is_heard_over_his_gun() {
    let mut duel = Duel::with_sounds(
        HeroId::GYROCOPTER,
        &["gyrocopter_flak_cannon", "npc_dota_hero_gyrocopter"],
        &["Hero_Gyrocopter.Attack", "Hero_Gyrocopter.FlackCannon"],
    );
    let (track, end) = duel.follow(
        0,
        120,
        &[
            (1, "gyrocopter_flak_cannon", Aim::Nobody),
            (10, ATTACK, Aim::Foe),
        ],
        |_, _, _| {},
    );
    let timeline = started_timeline(&duel.bank, &track);
    let ((_, loud), _) = take(&duel.bank, &duel.media, &track, end);
    let at = |event: &str| -> Vec<u64> {
        timeline
            .iter()
            .filter(|(name, _, _)| name == event)
            .map(|(_, sample, _)| *sample)
            .collect()
    };
    let flak = at("Hero_Gyrocopter.FlackCannon");
    let gun = at("Hero_Gyrocopter.Attack");
    expect(
        (flak.len() >= 2, loud, gun == flak),
        Expected::contract(
            "Gyrocopter's gun and Flak Cannon sound together on every attack",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-004: Time Lock procs without playing TimeLockImpact"]
fn faceless_void_time_lock_is_heard_with_its_bash() {
    let lock = AbilityId::from_key("faceless_void_time_lock").expect("time lock");
    let mut duel = Duel::with_sounds(
        HeroId::FACELESS_VOID,
        &["faceless_void_time_lock", "npc_dota_hero_faceless_void"],
        &["Hero_FacelessVoid.TimeLockImpact"],
    );
    let mut told = 0usize;
    let mut bashes = 0usize;
    let (track, end) = duel.follow(0, 400, &[(1, ATTACK, Aim::Foe)], |_, _, client| {
        for event in &client.events()[told..] {
            if matches!(
                event,
                EventKind::Damaged {
                    inflictor: Some(Inflictor::Ability(ability)),
                    ..
                } if *ability == lock
            ) {
                bashes += 1;
            }
        }
        told = client.events().len();
    });
    let ((started, loud), _) = take(&duel.bank, &duel.media, &track, end);
    let heard = started
        .iter()
        .filter(|name| name.as_str() == "Hero_FacelessVoid.TimeLockImpact")
        .count();
    expect(
        (bashes > 0, loud, heard >= bashes),
        Expected::contract("every Time Lock bash is heard aloud", (true, true, true)),
    );
}

#[test]
#[ignore = "red: GD-G08-002c: Teleportation plays Grow once at caster and omits destination Grow, Disappear, and Appear"]
fn furion_teleportation_is_heard_at_both_ends() {
    let sounds = [
        "Hero_Furion.Teleport_Grow",
        "Hero_Furion.Teleport_Disappear",
        "Hero_Furion.Teleport_Appear",
    ];
    let mut duel = Duel::with_sounds(HeroId::FURION, &["furion_teleportation"], &sounds);
    let mut caster_id = None;
    let mut pos_by_tick = BTreeMap::new();
    let mut windup_start = None;
    let mut windup_end = None;
    let (track, end) = duel.follow(
        0,
        150,
        &[(1, "furion_teleportation", Aim::Ground)],
        |tick, _, client| {
            let frame = client.frame();
            let hero = frame
                .hero(SlotId::of::<0>())
                .expect("Furion in view")
                .observation();
            caster_id.get_or_insert(hero.id);
            pos_by_tick.insert(tick, [hero.pos.x.to_int(), hero.pos.y.to_int()]);
            if hero
                .action
                .is_some_and(|act| act.phase == ActionPhase::CastPoint)
            {
                windup_start.get_or_insert(tick);
                windup_end = Some(tick);
            }
        },
    );
    let caster = caster_id.expect("Furion id");
    let origin = *pos_by_tick.get(&1).expect("origin position");
    let dest = *pos_by_tick.get(&150).expect("destination position");
    let moved = origin != dest;
    let windup_ticks = windup_start
        .zip(windup_end)
        .map_or(0, |(start, finish)| finish.saturating_sub(start) + 1);
    let windup_samples = windup_ticks * u64::from(SAMPLE_RATE) / 30;
    let caster_subject = Soundtrack::emitter(caster, 0).subject;
    let resolve = |at: u64, source: Source| -> Option<[i32; 2]> {
        match source {
            Source::WorldPoint(Point([x, y, _])) => Some([x / 1000, y / 1000]),
            Source::Follow(follow) if follow.subject == caster_subject => {
                let tick = (at * 30 / u64::from(SAMPLE_RATE) + 1).clamp(1, 150);
                pos_by_tick.get(&tick).copied()
            }
            _ => None,
        }
    };
    let near = |a: [i32; 2], b: [i32; 2]| {
        let dx = i64::from(a[0] - b[0]);
        let dy = i64::from(a[1] - b[1]);
        dx * dx + dy * dy <= 40 * 40
    };
    let mut stops = BTreeMap::new();
    for command in track.commands() {
        if let Action::Stop { id, .. } = command.action {
            stops.entry(id).or_insert(command.header.at.0);
        }
    }
    let mut grows = Vec::new();
    let mut disappear = None;
    let mut appear = None;
    for command in track.commands() {
        let Action::Start(start) = command.action else {
            continue;
        };
        if start.parent.is_some() {
            continue;
        }
        let at = command.header.at.0;
        let place = resolve(at, start.source);
        match duel.bank.catalog.name(start.event) {
            "Hero_Furion.Teleport_Grow" => {
                let stop_at = stops.get(&start.id).copied();
                let end_at = if start.looping.is_some() {
                    stop_at
                } else {
                    let natural = duel
                        .media
                        .get(start.clip)
                        .and_then(|clip| start.until_end(start.cursor, Rate::NORMAL, clip.frames()))
                        .map(|len| at.saturating_add(len));
                    match (stop_at, natural) {
                        (Some(s), Some(n)) => Some(s.min(n)),
                        (Some(s), None) => Some(s),
                        (None, n) => n,
                    }
                };
                grows.push((place, end_at.map(|finish| finish.saturating_sub(at))));
            }
            "Hero_Furion.Teleport_Disappear" => {
                let ends = stops.get(&start.id).copied().unwrap_or(end.0);
                disappear.get_or_insert(resolve(ends, start.source));
            }
            "Hero_Furion.Teleport_Appear" => {
                appear.get_or_insert(place);
            }
            _ => {}
        }
    }
    let ((started, loud), endless) = take(&duel.bank, &duel.media, &track, end);
    let counts = sounds.map(|event| started.iter().filter(|s| s.as_str() == event).count());
    let grow_at_both_ends = grows.len() == 2
        && grows
            .iter()
            .any(|(place, _)| place.is_some_and(|p| near(p, origin)))
        && grows
            .iter()
            .any(|(place, _)| place.is_some_and(|p| near(p, dest)));
    let tolerance = u64::from(SAMPLE_RATE) / 2;
    let grow_lasts_windup = windup_samples > 0
        && grows.len() == 2
        && grows.iter().all(|(_, duration)| {
            duration.is_some_and(|dur| {
                dur >= windup_samples.saturating_sub(tolerance)
                    && dur <= windup_samples.saturating_add(tolerance)
            })
        });
    let disappear_at_origin = disappear.flatten().is_some_and(|p| near(p, origin));
    let appear_at_dest = appear.flatten().is_some_and(|p| near(p, dest));
    expect(
        (
            moved,
            counts,
            grow_at_both_ends,
            grow_lasts_windup,
            disappear_at_origin,
            appear_at_dest,
            loud,
            endless,
        ),
        Expected::contract(
            "roots grow at both ends for the windup, disappear at origin, appear at destination, and stop cleanly",
            (true, [2, 1, 1], true, true, true, true, true, Vec::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-024a: Fallen Sky landing plays no MeteorHammer.Impact sound"]
fn fallen_sky_is_heard_to_land() {
    let mut demo = NeutralDemo::open(HeroId::SVEN);
    let foe = demo.spawn_foe(HeroId::AXE, [280, 0]);
    demo.equip_neutral(Some(4), "item_fallen_sky");
    demo.ear.forget();
    demo.ear
        .order(Order::Use(ItemSlot::NEUTRAL, Target::Pos(foe.pos)));
    demo.step(90);
    let cast = ear_times(&demo.ear.heard, "DOTA_Item.MeteorHammer.Cast");
    let impact = ear_times(&demo.ear.heard, "DOTA_Item.MeteorHammer.Impact");
    expect(
        (cast, impact, demo.ear.peak > NEUTRAL_LOUD_FLOOR),
        Expected::contract(
            "Fallen Sky sounds on cast and on impact aloud",
            (1, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-034: Stormcrafter passive lightning strikes in silence"]
fn stormcrafter_lightning_is_heard() {
    let slow = EffectId::from_key("modifier_item_stormcrafter_slow").expect("stormcrafter slow");
    let mut demo = NeutralDemo::open(HeroId::SVEN);
    demo.cheat(Cheat::Wtf { on: false });
    demo.equip_neutral(Some(3), "item_stormcrafter");
    // Spawn outside Stormcrafter's 700-unit range so every strike happens inside the listening window.
    let foe = demo.spawn_foe(HeroId::AXE, [1000, 0]);
    demo.ear.forget();
    demo.ear.order(Order::Setup(Cheat::Teleport {
        at: foe.pos + Vec2::from_ints(-150, 0),
    }));
    demo.ear.order(Order::Attack(Target::Unit(foe.id)));
    let mut strikes = 0usize;
    let mut was_slowed = false;
    for _ in 0..240 {
        demo.step(1);
        let slowed = demo
            .units()
            .into_iter()
            .find(|u| u.id == foe.id)
            .is_some_and(|u| u.effects.iter().any(|e| e.id == slow));
        if slowed && !was_slowed {
            strikes += 1;
        }
        was_slowed = slowed;
    }
    let lightning = ear_times(&demo.ear.heard, "Item.Stormcrafter.Lightning");
    expect(
        (strikes > 0, lightning, demo.ear.peak > NEUTRAL_LOUD_FLOOR),
        Expected::contract(
            "every Stormcrafter passive lightning strike plays Item.Stormcrafter.Lightning aloud",
            (true, strikes, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-005: Bushwhack omits its Impact and Target sounds when binding to a tree"]
fn hoodwink_bushwhack_is_heard_as_it_lands_and_as_it_catches() {
    let sounds = [
        "Hero_Hoodwink.Bushwhack.Cast",
        "Hero_Hoodwink.Bushwhack.Impact",
        "Hero_Hoodwink.Bushwhack.Target",
    ];
    let mut duel = Duel::with_sounds(HeroId::HOODWINK, &["hoodwink_bushwhack"], &sounds);
    duel.plant_tree([380, 0]);
    let ((started, loud), _) = duel.listen(0, 90, &[(1, "hoodwink_bushwhack", Aim::There)]);
    let counts = sounds.map(|event| started.iter().filter(|s| s.as_str() == event).count());
    expect(
        (counts, loud),
        Expected::contract(
            "Bushwhack sounds on cast, on landing, and as it catches the foe on a tree",
            ([1, 1, 1], true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-028: auto-cast Burning Spear plays neither its Cast per throw nor its burn loop"]
fn huskar_burning_spear_is_heard_as_it_leaves_and_as_it_strikes() {
    let mut duel = Duel::with_sounds(
        HeroId::HUSKAR,
        &["huskar_burning_spear", "npc_dota_hero_huskar"],
        &[
            "Hero_Huskar.Burning_Spear.Cast",
            "Hero_Huskar.Burning_Spear",
            "Hero_Huskar.ProjectileImpact",
        ],
    );
    duel.toggle_auto("huskar_burning_spear");
    let ((started, loud), endless) =
        duel.listen(0, 420, &[(1, ATTACK, Aim::Foe), (80, STOP, Aim::Nobody)]);
    let count = |name: &str| started.iter().filter(|s| s.as_str() == name).count();
    let impacts = count("Hero_Huskar.ProjectileImpact");
    expect(
        (
            impacts > 1,
            count("Hero_Huskar.Burning_Spear.Cast") >= impacts,
            count("Hero_Huskar.Burning_Spear") == 1,
            loud,
            endless,
        ),
        Expected::contract(
            "each auto-cast spear plays Burning_Spear.Cast and the burn sound lasts once until it ends",
            (true, true, true, true, Vec::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-015: auto-cast Liquid Fire is not heard as its shot leaves"]
fn jakiro_liquid_fire_is_heard_as_it_bursts() {
    let mut duel = Duel::with_sounds(
        HeroId::JAKIRO,
        &["jakiro_liquid_fire", "npc_dota_hero_jakiro"],
        &["Hero_Jakiro.LiquidFire", "hero_jakiro.projectileImpact"],
    );
    duel.toggle_auto("jakiro_liquid_fire");
    let (track, end) = duel.follow(0, 90, &[(1, ATTACK, Aim::Foe)], |_, _, _| {});
    let timeline = started_timeline(&duel.bank, &track);
    let ((_, loud), _) = take(&duel.bank, &duel.media, &track, end);
    let first = |event: &str| {
        timeline
            .iter()
            .find(|(name, _, _)| name == event)
            .map(|(_, at, _)| *at)
    };
    let fire = first("Hero_Jakiro.LiquidFire");
    let impact = first("hero_jakiro.projectileImpact");
    expect(
        (
            impact.is_some(),
            fire.is_some(),
            fire.zip(impact).is_some_and(|(shot, hit)| shot < hit),
            loud,
        ),
        Expected::contract(
            "auto-cast Liquid Fire plays Hero_Jakiro.LiquidFire strictly before the first impact, as the shot leaves",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-029: auto-cast Liquid Frost is not heard once per shot as it leaves"]
fn jakiro_liquid_ice_is_heard_as_it_leaves_and_as_it_bursts() {
    let ice = AbilityId::from_key("jakiro_liquid_ice").expect("liquid ice");
    let mut duel = Duel::with_sounds(
        HeroId::JAKIRO,
        &["jakiro_liquid_ice", "npc_dota_hero_jakiro"],
        &["Hero_Jakiro.LiquidFrost"],
    );
    duel.set_wtf(false);
    duel.toggle_auto("jakiro_liquid_ice");
    let mut told = 0usize;
    let mut hits = 0usize;
    let (track, end) = duel.follow(0, 90, &[(1, ATTACK, Aim::Foe)], |_, _, client| {
        for event in &client.events()[told..] {
            if matches!(
                event,
                EventKind::Damaged {
                    inflictor: Some(Inflictor::Ability(ability)),
                    ..
                } if *ability == ice
            ) {
                hits += 1;
            }
        }
        told = client.events().len();
    });
    let ((started, loud), _) = take(&duel.bank, &duel.media, &track, end);
    let frost = started
        .iter()
        .filter(|s| s.as_str() == "Hero_Jakiro.LiquidFrost")
        .count();
    expect(
        (hits > 0, loud, frost),
        Expected::contract(
            "Liquid Frost plays once as the shot leaves",
            (true, true, 1),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-030: Jakiro's second head launches its missile without an attack sound"]
fn jakiro_is_heard_to_spit_with_both_heads() {
    let mut duel = Duel::with_sounds(
        HeroId::JAKIRO,
        &["npc_dota_hero_jakiro"],
        &["hero_jakiro.attack", "hero_jakiro.projectileImpact"],
    );
    let mut told = 0usize;
    let mut missiles = 0usize;
    let mut jakiro = None;
    let (track, end) = duel.follow(0, 130, &[(1, ATTACK, Aim::Foe)], |_, _, client| {
        let own = *jakiro.get_or_insert_with(|| {
            client
                .frame()
                .hero(SlotId::of::<0>())
                .expect("Jakiro in view")
                .observation()
                .id
        });
        for event in &client.events()[told..] {
            if matches!(
                event,
                EventKind::ProjectileLaunched {
                    source: Some(source),
                    ..
                } if **source == own
            ) {
                missiles += 1;
            }
        }
        told = client.events().len();
    });
    let ((started, loud), _) = take(&duel.bank, &duel.media, &track, end);
    let spat = started
        .iter()
        .filter(|s| s.as_str() == "hero_jakiro.attack")
        .count();
    expect(
        (missiles > 3, loud, spat),
        Expected::contract(
            "both heads of Jakiro play hero_jakiro.attack for every missile launched",
            (true, true, missiles),
        ),
    );
}

#[test]
#[ignore = "red: GD-G10-006: an ordered Tidebringer strikes at once without swinging first"]
fn an_ordered_tidebringer_swings_before_it_strikes() {
    let mut duel = Duel::with_sounds(
        HeroId::KUNKKA,
        &["kunkka_tidebringer", "npc_dota_hero_kunkka"],
        &["Hero_Kunkka.PreAttack", "Hero_Kunkka.Tidebringer.Attack"],
    );
    duel.set_wtf(false);
    duel.refresh();
    duel.teleport(1, [150, 0]);
    let (track, end) = duel.follow(0, 60, &[(1, "kunkka_tidebringer", Aim::Foe)], |_, _, _| {});
    let timeline = started_timeline(&duel.bank, &track);
    let ((_, loud), _) = take(&duel.bank, &duel.media, &track, end);
    let first = |event: &str| {
        timeline
            .iter()
            .find(|(name, _, _)| name == event)
            .map(|(_, at, _)| *at)
    };
    let swing = first("Hero_Kunkka.PreAttack");
    let blow = first("Hero_Kunkka.Tidebringer.Attack");
    expect(
        (
            loud,
            swing.is_some(),
            blow.is_some(),
            swing.zip(blow).is_some_and(|(s, b)| s < b),
        ),
        Expected::contract(
            "Tidebringer plays its PreAttack swing strictly before Tidebringer.Attack",
            (true, true, true, true),
        ),
    );
}
