//! What heroes say by their own stock rules, for facts told one tick at a time. A test cooks the
//! voices of its few heroes from the install, and every clip has a short stand-in.
use super::{
    audio::spoken,
    sounds::ear::{Ear, times},
};
use dotaoss_proto::{
    AbilityId, Cheat, DamageKind, EffectId, EffectView, EntityId, EventKind, Fixed, HeroId,
    Inflictor, ItemId, PlayerView, RulePreset, SlotId, Target, Team, Tick, Ticks, UnitView, Vec2,
    WorldView,
};
use gemdota_assets::{Cache, Pack};
use gemdota_audio::{
    Action, Audience, AudioGains, Catalog, Clip, Cooker, Epoch, Error, Listener, Media,
    Perspective, Point, Routing, SAMPLE_RATE, Sample, Seed, Speech, VoiceBank,
};
use gemdota_engine::api::{
    Action as Order, ClientApp, Clock, Phase, Soundtrack, TerrainGrid, TickRate, VoiceOrder,
};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
use gemdota_testkit::{Expected, Install, Manual, Server, expect, resolve_dota_dir};
use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
};

const HERTZ: u32 = 30;
/// Seconds before the horn that a match opens.
const PREGAME: u32 = 10;
const PLAYER: usize = 0;

/// The class of a hero and what the files of its voice are called.
type Hero = (&'static str, &'static str);
const AXE: Hero = ("npc_dota_hero_axe", "axe");
const BEX: Hero = ("npc_dota_hero_bex", "bex_bogg");
const CRYSTAL_MAIDEN: Hero = ("npc_dota_hero_crystal_maiden", "crystalmaiden");
const GYROCOPTER: Hero = ("npc_dota_hero_gyrocopter", "gyrocopter");
const KEZ: Hero = ("npc_dota_hero_kez", "kez");
const LARGO: Hero = ("npc_dota_hero_largo", "largo");
const LINA: Hero = ("npc_dota_hero_lina", "lina");
const LYCAN: Hero = ("npc_dota_hero_lycan", "lycan");
const MARS: Hero = ("npc_dota_hero_mars", "mars");
const ORACLE: Hero = ("npc_dota_hero_oracle", "oracle");
const PUCK: Hero = ("npc_dota_hero_puck", "puck");
const RAZOR: Hero = ("npc_dota_hero_razor", "razor");
const RINGMASTER: Hero = ("npc_dota_hero_ringmaster", "ringmaster");
const RUBICK: Hero = ("npc_dota_hero_rubick", "rubick");
const INVOKER: Hero = ("npc_dota_hero_invoker", "invoker");
const SHADOW_FIEND: Hero = ("npc_dota_hero_nevermore", "nevermore");
const SNIPER: Hero = ("npc_dota_hero_sniper", "sniper");
const TIDEHUNTER: Hero = ("npc_dota_hero_tidehunter", "tidehunter");
const UNDYING: Hero = ("npc_dota_hero_undying", "undying");
const WINDRANGER: Hero = ("npc_dota_hero_windrunner", "windrunner");
const ZEUS: Hero = ("npc_dota_hero_zuus", "zuus");

struct Stage {
    track: Soundtrack,
    app: ClientApp<SyntheticSession>,
    clock: Clock<Manual>,
    media: Media,
    view: WorldView,
    voices: Vec<VoiceBank>,
    heard_to: u64,
    said: Vec<String>,
    /// The rule and the line that each of those was.
    speech: Vec<Speech>,
}

/// A running match with one hero in sight, to make others from.
fn template() -> &'static (WorldView, UnitView, PlayerView) {
    static TEMPLATE: OnceLock<(WorldView, UnitView, PlayerView)> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let [mut axe, _pudge] = Server::demo().playing([HeroId::AXE, HeroId::PUDGE]);
        let mut view = axe.frame().snapshot().clone();
        let hero = view.units.iter().find(|unit| unit.hero.is_some());
        let hero = hero.expect("a hero in sight").clone();
        let seat = view.players[0].clone();
        view.units.clear();
        view.players.clear();
        (view, hero, seat)
    })
}

fn id(hero: usize) -> EntityId {
    EntityId::side(hero as u32 + 1)
}

impl Stage {
    /// The first of these heroes is the player's and the others are against it. All stand in sight
    /// of each other, so many seconds into the match.
    fn with(heroes: &[Hero], seconds: i32) -> Self {
        Self::by_rules(RulePreset::Default, heroes, seconds)
    }

    fn by_rules(preset: RulePreset, heroes: &[Hero], seconds: i32) -> Self {
        let mut cook = Cooker::default();
        let install = Install::open();
        cook.load(
            &mut |path| install.read(path),
            "soundevents/soundevents_manifest.vrman",
        )
        .unwrap();
        let voices = heroes.iter();
        let voices = voices.map(|(class, voice)| spoken(&mut cook, class, voice, 1));
        let banks: Vec<_> = voices.collect();
        let mut catalog =
            Catalog::compile(&cook.graph, Routing::default(), ["General.Coins"]).unwrap();
        for bank in &banks {
            catalog.require_stacks(&cook.graph, bank.stacks()).unwrap();
        }
        let (view, unit, seat) = template();
        let mut view = view.clone();
        for (slot, &(class, _)) in heroes.iter().enumerate() {
            let hero = HeroId::from_key(class).expect("a stock hero");
            let team = [Team::Radiant, Team::Dire][usize::from(slot != PLAYER)];
            view.units.push(UnitView {
                id: id(slot),
                hero: Some(hero),
                template: None,
                team,
                owner: Some(SlotId::new(slot as u8).expect("valid slot")),
                pos: Vec2::default(),
                hp: 1000,
                max_hp: 1000,
                ..unit.clone()
            });
            view.players.push(PlayerView {
                slot: SlotId::new(slot as u8).expect("valid slot"),
                team,
                hero,
                unit: Some(id(slot)),
                ..seat.clone()
            });
        }
        let opening = seconds * HERTZ as i32;
        let tick = (opening + (PREGAME * HERTZ) as i32) as u32;
        view.tick = Tick::new(tick);
        view.clock.game = opening;
        view.clock.day = dotaoss_proto::Ticks::new(tick);
        let mut clock = Clock::new(Manual::default());
        let at = clock.now().unwrap();
        let rate = TickRate::new(HERTZ as u16).unwrap();
        let seat = SyntheticSession::live_seat(rate, Team::Radiant, PREGAME * HERTZ);
        let who = Perspective::Player { seat: 0, team: 0 };
        let seed = Seed {
            match_id: 1,
            perspective: 0,
        };
        let opening = i64::from(opening) + 1;
        let catalog = Arc::new(catalog);
        let mut stage = Self {
            track: Soundtrack::new(catalog, Epoch::default(), who, seed, rate, opening),
            app: start_app(seat.by_rules(preset), at),
            clock,
            media: Media::new(64 << 20),
            view,
            voices: banks,
            heard_to: 0,
            said: Vec::new(),
            speech: Vec::new(),
        };
        for voice in 0..heroes.len() {
            stage.join(voice);
        }
        stage.tell([]).unwrap();
        // First blood was drawn long ago.
        for seat in &mut stage.view.players {
            (seat.kills, seat.deaths) = (2, 2);
        }
        stage.tell([]).unwrap();
        stage
    }

    fn join(&mut self, voice: usize) {
        self.track.add_voice(&self.voices[voice]).unwrap();
        for clip in self.track.catalog().clips() {
            if self.media.get(clip).is_none() {
                let short = Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 480]).unwrap();
                self.media.insert(clip, short).unwrap();
            }
        }
    }

    /// One tick of the match, in which only these things happen.
    fn tell(&mut self, facts: impl IntoIterator<Item = EventKind>) -> Result<(), Error> {
        self.view.tick = Tick::new(self.view.tick.index() + 1);
        self.view.clock.game += 1;
        self.view.clock.day = dotaoss_proto::Ticks::new(self.view.clock.day.count() + 1);
        self.clock.port_mut().nanos += 1_000_000_000 / u64::from(HERTZ);
        let at = self.clock.now().unwrap();
        let listener = Listener::new(Point([0; 3]), [1, 0, 0]).unwrap();
        let height = |_| Some(Fixed::ZERO);
        let track = &mut self.track;
        let mut told = Ok(());
        let facts = facts.into_iter().collect();
        ingest_tick(&mut self.app, at, self.view.clone(), facts, |context| {
            let ground = TerrainGrid::default();
            track.project_tick(&context, listener, &ground).unwrap();
            let own = Audience::Player(PLAYER as u16);
            told = track.commits(&context, own, 0, height);
        })
        .unwrap();
        self.heard_to += u64::from(SAMPLE_RATE / HERTZ);
        self.track
            .commit_until(Sample(self.heard_to), &self.media)
            .unwrap();
        let catalog = Arc::clone(self.track.catalog());
        for command in self.track.drain() {
            if let Action::Start(start) = command.action {
                self.said.push(catalog.name(start.event).to_owned());
                self.speech.extend(start.speech);
            }
        }
        told
    }

    fn seconds(&mut self, seconds: u32) {
        for _ in 0..seconds * HERTZ {
            self.tell([]).unwrap();
        }
    }

    /// The lines begun since this was last asked, without the number of the take.
    fn said(&mut self) -> Vec<String> {
        let said = std::mem::take(&mut self.said).into_iter();
        said.map(|line| {
            let number = |c: char| c.is_ascii_digit() || c == '_';
            line.trim_end_matches(number).to_owned()
        })
        .collect()
    }

    /// What the player's hero answers its first order with, which may be about another hero.
    fn answer(&mut self, order: VoiceOrder<'_>, target: Option<usize>) -> Vec<String> {
        self.said.clear();
        let target = target.map(id);
        self.track.acknowledge(id(PLAYER), order, target).unwrap();
        self.tell([]).unwrap();
        self.said()
    }

    /// The rules by which a hero spoke since this was last asked.
    fn rules(&mut self, hero: usize) -> Vec<String> {
        let book = &self.voices[hero].books[0];
        let speech = std::mem::take(&mut self.speech).into_iter();
        speech
            .map(|speech| book.rule(speech.rule).to_owned())
            .collect()
    }

    /// The hero `killer` fells `fallen`, whose body is gone from the view with it.
    fn fell(
        &mut self,
        killer: usize,
        fallen: usize,
        inflictor: Option<Inflictor>,
    ) -> [EventKind; 2] {
        let (killer, unit) = (id(killer), id(fallen));
        for row in &mut self.view.players {
            if row.unit == Some(killer) {
                row.kills += 1;
            }
            if row.unit == Some(unit) {
                row.deaths += 1;
                row.respawn_left = Ticks::new(300);
            }
        }
        let body = self.view.units.iter().position(|held| held.id == unit);
        let body = self.view.units.remove(body.expect("a hero that stands"));
        [
            EventKind::Damaged {
                source: Some(killer),
                target: unit,
                amount: 100,
                kind: DamageKind::Magical,
                inflictor,
                removal: false,
                critical: false,
            },
            EventKind::Died {
                unit,
                killer: Some(killer),
                denied: false,
                assists: 0,
                credited_hero: Some(Box::new(killer)),
                pose: Some(dotaoss_proto::DeathPose {
                    at: body.pos,
                    facing: body.facing,
                }),
                audience: None,
            },
        ]
    }
}

fn owned(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

fn ability(key: &str) -> Option<Inflictor> {
    let id = AbilityId::from_key(key).expect("a stock ability");
    Some(Inflictor::Ability(id))
}

#[test]
fn a_hero_below_a_fifth_of_its_health_answers_every_order_in_pain() {
    let cast = VoiceOrder::Cast {
        ability: "bex_blob",
        item: false,
    };
    // How many answers one order gets, and whether they are in pain.
    let answers = |health| {
        [VoiceOrder::Move, VoiceOrder::Attack, cast].map(|order| {
            let mut stage = Stage::with(&[BEX], 60);
            stage.view.units[PLAYER].hp = health;
            stage.tell([]).unwrap();
            let said = stage.answer(order, None);
            let pained = |line: &String| line.contains("_pain") || line.contains("_emote");
            (said.len(), said.iter().any(pained))
        })
    };
    expect(
        [answers(200), answers(199)],
        Expected::contract(
            "an answer to a move, an attack and a cast, in pain once 200 of 1000 health are not left",
            [[(1, false); 3], [(1, true); 3]],
        ),
    );
}

#[test]
fn a_hero_sent_against_its_rival_says_so() {
    let sent = |order, target| {
        let mut stage = Stage::with(&[CRYSTAL_MAIDEN, LINA, AXE], 60);
        stage.answer(order, target)
    };
    expect(
        [
            sent(VoiceOrder::Attack, Some(1)),
            sent(VoiceOrder::Attack, Some(2)),
            sent(VoiceOrder::Attack, None),
        ],
        Expected::contract(
            "the Maiden about her sister, about anybody else and about a place",
            [
                owned(&["crystalmaiden_cm_lina"]),
                owned(&["crystalmaiden_cm_attack"]),
                owned(&["crystalmaiden_cm_attack"]),
            ],
        ),
    );
}

#[test]
fn a_hero_speaks_of_a_result_by_how_long_the_match_took() {
    let said = |minutes: i32, winner| {
        let mut stage = Stage::with(&[MARS], minutes * 60);
        stage.track.finish(winner, Some(id(PLAYER))).unwrap();
        stage.tell([]).unwrap();
        std::mem::take(&mut stage.said)
    };
    let early = [said(10, Team::Radiant), said(10, Team::Dire)];
    let of_an_early_end =
        |lines: &[String], known: &[&str]| lines.len() == 1 && known.contains(&lines[0].as_str());
    let late = said(40, Team::Radiant);
    expect(
        [
            of_an_early_end(&early[0], &["mars_mars_win_05"]),
            of_an_early_end(&early[1], &["mars_mars_lose_03", "mars_mars_lose_05"]),
            of_an_early_end(&late, &["mars_mars_win_05"]),
        ],
        Expected::contract(
            "his lines for an early victory and an early defeat, and none of them after 40 minutes",
            [true, true, false],
        ),
    );
}

#[test]
fn a_hero_in_another_form_answers_by_the_rules_of_that_form_until_it_is_over() {
    let forms = [
        (BEX, "modifier_bex_howling_mass", "BlobForm"),
        (LYCAN, "modifier_lycan_shapeshift", "IsInWolfForm"),
        (UNDYING, "modifier_undying_flesh_golem", "IsGolem"),
    ];
    // Whether the rule that answers an order is one of the form: before it, in it and after it.
    let answers = forms.map(|(hero, effect, name)| {
        let mut stage = Stage::with(&[hero], 60);
        let effect = EffectView {
            id: EffectId::from_key(effect).expect("a stock effect"),
            key: 1,
            time: None,
            stacks: None,
            caster: None,
            inflictor: None,
            effective_controls: 0,
        };
        [vec![], vec![effect], vec![]].map(|effects| {
            stage.view.units[PLAYER].effects = effects;
            stage.seconds(8);
            stage.speech.clear();
            stage.answer(VoiceOrder::Move, None);
            let rules = stage.rules(PLAYER);
            let of_the_form =
                |rule: &String| rule.ends_with(name) && !rule.ends_with("IsNotBlobForm");
            println!("{rules:?}");
            (rules.len(), rules.iter().any(of_the_form))
        })
    });
    expect(
        answers,
        Expected::contract(
            "one answer to each order, by a rule of the form only while the hero is in it",
            [[(1, false), (1, true), (1, false)]; 3],
        ),
    );
}

#[test]
fn each_shadowraze_is_spoken_of_by_how_far_it_reaches() {
    let razes = ["shadowraze1", "shadowraze2", "shadowraze3"].map(|raze| {
        let mut stage = Stage::with(&[SHADOW_FIEND], 60);
        stage.speech.clear();
        let cast = EventKind::AbilityCast {
            caster: id(PLAYER),
            ability: AbilityId::from_key(&format!("nevermore_{raze}")).expect("a raze"),
            point: None,
            aim_end: None,
            target: None,
            facing: None,
            level: Some(1),
            audience: None,
        };
        stage.tell([cast]).unwrap();
        stage.seconds(1);
        stage.rules(PLAYER)
    });
    expect(
        razes,
        Expected::contract(
            "one stock rule for each of the three",
            ["Short", "Medium", "Long"].map(|reach| {
                vec![format!(
                    "nevermore_CastExecuteIsShadowRazeIs{reach}ShadowRaze"
                )]
            }),
        ),
    );
}

#[test]
fn a_hero_with_a_line_for_the_level_it_reaches_says_that() {
    let rules = [6, 26].map(|level| {
        let mut stage = Stage::with(&[TIDEHUNTER], 60);
        stage.speech.clear();
        let unit = id(PLAYER);
        stage.tell([EventKind::LevelUp { unit, level }]).unwrap();
        stage.seconds(3);
        stage.rules(PLAYER)
    });
    expect(
        rules,
        Expected::contract(
            "the rule of the sixth level, and the one for any other",
            [
                owned(&["tidehunter_LevelUpIsLevel_6IsNotShark"]),
                owned(&["tidehunter_LevelUp"]),
            ],
        ),
    );
}

#[test]
fn a_hero_that_falls_to_its_rival_speaks_to_him() {
    let last_words = |killer: usize| {
        let mut stage = Stage::with(&[ZEUS, MARS, AXE], 60);
        stage.said.clear();
        let blow = stage.fell(killer, PLAYER, None);
        stage.tell(blow).unwrap();
        stage.tell([]).unwrap();
        let said = stage.said();
        said.into_iter().find(|line| line.starts_with("zuus_"))
    };
    expect(
        [last_words(1), last_words(2)],
        Expected::contract(
            "the last words of Zeus to his son and to anybody else",
            [
                Some("zuus_zeus_mars_death".to_owned()),
                Some("zuus_zuus_death".to_owned()),
            ],
        ),
    );
}

#[test]
fn a_kill_is_told_by_the_ability_that_made_it() {
    let boasts = |weapon: Option<Inflictor>| {
        let mut stage = Stage::with(&[GYROCOPTER, AXE], 60);
        stage.said.clear();
        let blow = stage.fell(PLAYER, 1, weapon);
        stage.tell(blow).unwrap();
        stage.tell([]).unwrap();
        let said = stage.said();
        said.into_iter()
            .find(|line| line.starts_with("gyrocopter_"))
    };
    let of_the_missile = |line: Option<String>| {
        let line = line.expect("he has something to say of every kill");
        line == "gyrocopter_gyro_homing_missile_impact"
    };
    expect(
        [
            of_the_missile(boasts(ability("gyrocopter_homing_missile"))),
            of_the_missile(boasts(ability("gyrocopter_rocket_barrage"))),
            of_the_missile(boasts(None)),
        ],
        Expected::contract(
            "his line for a kill by the missile, not for another ability or an attack",
            [true, false, false],
        ),
    );
}

#[test]
fn two_kills_with_one_ability_have_a_line_of_their_own() {
    let mut stage = Stage::with(&[WINDRANGER, AXE, MARS], 60);
    let powershot = ability("windrunner_powershot");
    let told = [1, 2].map(|enemy| {
        stage.said.clear();
        let blow = stage.fell(PLAYER, enemy, powershot);
        stage.tell(blow).unwrap();
        stage.seconds(3);
        let said = stage.said().into_iter();
        let mut said = said.filter(|line| line.starts_with("windrunner_"));
        let line = said.next().expect("she has something to say of every kill");
        line == "windrunner_wind_ability_powershot"
    });
    expect(
        told,
        Expected::contract(
            "her line for two at once, only for the second kill within six seconds",
            [false, true],
        ),
    );
}

#[test]
fn every_hero_in_sight_says_a_word_as_the_match_begins() {
    let mut stage = Stage::with(&[AXE, SNIPER], -1);
    stage.seconds(2);
    let before = stage.said();
    stage.seconds(1);
    let mut words = stage.said();
    words.sort_unstable();
    let known = [
        ("axe", ["axe_axe_spawn", "axe_axe_battlebegins"]),
        ("sniper", ["sniper_snip_spawn", "sniper_snip_spawn"]),
    ];
    let speaks = known.map(|(hero, lines)| {
        let own = words.iter().filter(|word| word.starts_with(hero));
        let own: Vec<_> = own.collect();
        own.len() == 1 && lines.contains(&own[0].as_str())
    });
    expect(
        (before, speaks),
        Expected::contract(
            "silence at the horn, and one word from each hero a second and a half after it",
            (Vec::new(), [true, true]),
        ),
    );
}

#[test]
fn no_hero_says_a_word_as_a_demo_begins() {
    let mut stage = Stage::by_rules(RulePreset::HeroDemo, &[AXE, SNIPER], -1);
    stage.seconds(3);
    let begins = stage.said();
    expect(
        (begins, stage.answer(VoiceOrder::Move, None)),
        Expected::contract(
            "silence when a match would have its words, from a hero that has a voice",
            (Vec::new(), owned(&["axe_axe_move"])),
        ),
    );
}

#[test]
fn a_spell_on_an_ally_and_one_on_an_enemy_are_spoken_of_by_different_rules() {
    // The stock rules that have a word for the spell of a hero, by whose side its target is on.
    let answers = |hero: Hero, spell: &str| {
        [Team::Radiant, Team::Dire].map(|side| {
            let mut stage = Stage::with(&[hero, AXE], 60);
            stage.view.units[1].team = side;
            stage.view.players[1].team = side;
            stage.tell([]).unwrap();
            stage.speech.clear();
            // They do not speak of every cast.
            for _ in 0..12 {
                let cast = EventKind::AbilityCast {
                    caster: id(PLAYER),
                    ability: AbilityId::from_key(spell).expect("a stock ability"),
                    point: None,
                    aim_end: None,
                    target: Some(Box::new(id(1))),
                    facing: None,
                    level: Some(1),
                    audience: None,
                };
                stage.tell([cast]).unwrap();
                stage.seconds(8);
            }
            let book = &stage.voices[PLAYER].books[0];
            let rules = stage.speech.iter().map(|speech| book.rule(speech.rule));
            let rules: BTreeSet<String> = rules.map(str::to_owned).collect();
            Vec::from_iter(rules)
        })
    };
    expect(
        [
            answers(ORACLE, "oracle_fates_edict"),
            answers(LARGO, "largo_catchy_lick"),
            answers(KEZ, "kez_grappling_claw"),
        ],
        Expected::contract(
            "two rules for each hero, by the side of the target",
            [
                [
                    "oracle_CastExecuteIsFatesEdictIsCastOnAllyChance_50%",
                    "oracle_CastExecuteIsFatesEdictIsCastOnEnemyChance_50%",
                ],
                [
                    "largo_CastExecuteIsLargoLickIsCasterTargetAlly",
                    "largo_CastExecuteIsLargoLick",
                ],
                [
                    "kez_CastExecuteIsGrappleClawChance_35%",
                    "kez_CastExecuteIsGrappleClawIsGrappleEnemyChance_35%",
                ],
            ]
            .map(|rules| rules.map(|rule| owned(&[rule]))),
        ),
    );
}

/// How many bodies the enemy has shown, and how many of them were heard to cry out.
#[derive(Default)]
struct Crowd {
    shown: u32,
    ticks_lost: u32,
}

impl Crowd {
    /// So many more images of Lina take the place of the last ones and are struck at once.
    fn struck(&mut self, stage: &mut Stage, images: u32) {
        let lina = stage.view.units[1].clone();
        stage.view.units.truncate(2);
        let mut blows = Vec::new();
        for _ in 0..images {
            self.shown += 1;
            let target = EntityId::side(1000 + self.shown);
            stage.view.units.push(UnitView {
                id: target,
                ..lina.clone()
            });
            blows.push(EventKind::Damaged {
                source: Some(id(PLAYER)),
                target,
                amount: 10,
                kind: DamageKind::Physical,
                inflictor: None,
                removal: false,
                critical: false,
            });
        }
        self.ticks_lost += u32::from(stage.tell(blows).is_err());
        stage.tell([]).unwrap();
    }
}

#[test]
fn a_match_with_more_bodies_than_the_engine_remembers_goes_on_speaking() {
    let mut stage = Stage::with(&[AXE, LINA], 60);
    let mut crowd = Crowd::default();
    stage.said.clear();
    // Each batch is struck a quarter of a second after the one before.
    for _ in 0..60 {
        crowd.struck(&mut stage, 20);
        for _ in 0..6 {
            stage.tell([]).unwrap();
        }
    }
    let cries = stage.said().len();
    expect(
        (crowd.shown, crowd.ticks_lost, cries),
        Expected::contract(
            "every image cries out, for those struck long ago are forgotten",
            (1200, 0, 1200),
        ),
    );
}

#[test]
fn more_bodies_at_once_than_the_engine_remembers_cost_no_other_sound() {
    let mut stage = Stage::with(&[AXE, LINA], 60);
    let mut crowd = Crowd::default();
    stage.said.clear();
    for _ in 0..26 {
        crowd.struck(&mut stage, 40);
    }
    let cries = stage.said().len();
    // Everyone remembered has just cried out, so for the next one there is no room yet.
    crowd.struck(&mut stage, 1);
    let one_too_many = stage.said();
    stage.seconds(5);
    let last = stage.view.units.last().expect("the last image").id;
    let grown = [id(PLAYER), last].map(|unit| EventKind::LevelUp { unit, level: 6 });
    stage.tell(grown).unwrap();
    stage.seconds(3);
    expect(
        (crowd.ticks_lost, cries, one_too_many, stage.said()),
        Expected::contract(
            "no tick is cut short, and once the cries are over everybody can speak again",
            (
                0,
                1040,
                Vec::new(),
                owned(&["axe_axe_level", "lina_lina_level"]),
            ),
        ),
    );
}

#[test]
fn a_match_takes_its_voices_with_it_and_the_next_starts_as_light() {
    let mut stage = Stage::with(&[AXE, SNIPER], 60);
    let shared = 1;
    let clips = |stage: &Stage| stage.track.catalog().clips().len();
    let both = clips(&stage);
    let next = Epoch {
        feed: 1,
        ..Epoch::default()
    };
    let who = stage.track.perspective();
    let seed = Seed {
        match_id: 2,
        perspective: 0,
    };
    let at = Sample(stage.heard_to);
    stage.track.leave(next, who, seed, at).unwrap();
    let empty = clips(&stage);
    stage.media.truncate(empty);
    stage.join(1);
    let sniper = clips(&stage);
    // The player has the other hero now.
    stage.view.units[PLAYER].hero = stage.view.units[1].hero;
    stage.tell([]).unwrap();
    expect(
        (
            empty,
            sniper - empty,
            both > sniper,
            stage.track.has_voice(AXE.0),
            stage.answer(VoiceOrder::Move, None),
        ),
        Expected::contract(
            "the clips of the pack alone, then those of the one voice that joined, which answers",
            (
                shared,
                stage.voices[1].clips().len(),
                true,
                false,
                owned(&["sniper_snip_move"]),
            ),
        ),
    );
}

const LOUD_FLOOR: f32 = 0.05;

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

/// A headless hero demo on the shared roster pack with music muted.
struct VoiceDemo {
    ear: Ear,
    cache: &'static Cache,
    pack: &'static Arc<Pack>,
}

impl VoiceDemo {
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
        demo.step(15);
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
        self.step(3);
    }

    fn own(&mut self) -> UnitView {
        self.ear.hero()
    }

    fn own_present(&mut self) -> bool {
        let at = self.ear.now();
        let snap = self.ear.client.match_snapshot(at);
        snap.frame
            .as_ref()
            .and_then(|frame| frame.hero(SlotId::of::<0>()))
            .is_some()
    }

    fn sequence(&self, id: EntityId) -> String {
        self.ear
            .client
            .cast()
            .sequence(id)
            .unwrap_or_default()
            .to_owned()
    }

    fn spawn_foe(&mut self, hero: HeroId, offset: [i32; 2]) -> EntityId {
        let before: BTreeSet<EntityId> = self.units().into_iter().map(|u| u.id).collect();
        let at = self.own().pos + Vec2::from_ints(offset[0], offset[1]);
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
            .id
    }

    fn units(&mut self) -> Vec<UnitView> {
        let at = self.ear.now();
        self.ear
            .client
            .world_view(at)
            .map(|view| view.units.clone())
            .unwrap_or_default()
    }

    fn unit(&mut self, id: EntityId) -> UnitView {
        self.units()
            .into_iter()
            .find(|u| u.id == id)
            .expect("unit in view")
    }
}

fn hero_id(short: &str) -> HeroId {
    HeroId::from_key(&format!("npc_dota_hero_{short}")).expect("a stock hero")
}

/// Walks a hero sixty times, seven seconds apart, and returns `(answered, longest_silent_run)`.
fn walk_answers(hero: Hero) -> (usize, usize) {
    let mut stage = Stage::with(&[hero], 60);
    stage.seconds(5);
    stage.said.clear();
    let mut answered = 0;
    let mut silent_run = 0;
    let mut longest_silent = 0;
    for _ in 0..60 {
        let said = stage.answer(VoiceOrder::Move, None);
        if said.is_empty() {
            silent_run += 1;
            longest_silent = longest_silent.max(silent_run);
        } else {
            answered += 1;
            silent_run = 0;
        }
        stage.seconds(7);
    }
    (answered, longest_silent)
}

#[test]
fn each_hero_stands_walks_and_strikes() {
    for (hero, blow) in [
        ("death_prophet", "Hero_DeathProphet.Attack"),
        ("disruptor", "Hero_Disruptor.Attack"),
        ("doom_bringer", "Hero_DoomBringer.Attack"),
        ("dragon_knight", "Hero_DragonKnight.Attack"),
        ("drow_ranger", "Hero_DrowRanger.Attack"),
    ] {
        let mut demo = VoiceDemo::open(hero_id(hero));
        let me = demo.own().id;
        let idle = !demo.sequence(me).is_empty();
        let from = demo.own().pos;
        demo.ear.forget();
        demo.ear.order(Order::Move(from + Vec2::from_ints(350, 0)));
        demo.step(20);
        let gait = demo.sequence(me).to_ascii_lowercase();
        demo.step(40);
        let gone = demo.own().pos.x.to_f32() - from.x.to_f32();
        let foe = demo.spawn_foe(HeroId::AXE, [140, 0]);
        demo.ear.forget();
        demo.ear.order(Order::Attack(Target::Unit(foe)));
        demo.step(55);
        let struck = demo.unit(foe);
        expect(
            (
                hero,
                idle,
                gait.contains("run"),
                gone > 250.0,
                struck.hp < struck.max_hp,
                times(&demo.ear.heard, blow) > 0,
                demo.ear.peak > LOUD_FLOOR,
            ),
            Expected::contract(
                "stands in a pose, runs, arrives, hurts the foe, and is heard aloud",
                (hero, true, true, true, true, true, true),
            ),
        );
    }
}

fn lives_and_dies_aloud(hero: HeroId, sounds: &str, voice: &str) {
    let mut demo = VoiceDemo::open(hero);
    let from = demo.own().pos;
    demo.ear.order(Order::Move(from + Vec2::from_ints(500, 0)));
    demo.step(40);
    let walked = demo.own().pos.x.to_int() - from.x.to_int();
    let foe = demo.spawn_foe(HeroId::AXE, [220, 0]);
    demo.ear.forget();
    demo.ear.order(Order::Attack(Target::Unit(foe)));
    let attack = format!("{sounds}.Attack");
    let mut struck = false;
    for _ in 0..150 {
        demo.step(1);
        if times(&demo.ear.heard, &attack) > 0 {
            struck = true;
            break;
        }
    }
    demo.ear.forget();
    demo.cheat(Cheat::Suicide);
    demo.step(60);
    let last = demo
        .ear
        .heard
        .iter()
        .filter(|(_, s)| s.event.starts_with(voice) && s.event.contains("_death_"))
        .count();
    expect(
        (walked > 150, struck, last, demo.ear.peak > LOUD_FLOOR),
        Expected::contract(
            "walks, strikes aloud, and says one death line aloud",
            (true, true, 1, true),
        ),
    );
}

#[test]
fn earth_spirit_walks_strikes_and_says_his_last_words() {
    lives_and_dies_aloud(HeroId::EARTH_SPIRIT, "Hero_EarthSpirit", "earth_spirit_");
}

#[test]
fn earthshaker_walks_strikes_and_says_his_last_words() {
    lives_and_dies_aloud(HeroId::EARTHSHAKER, "Hero_EarthShaker", "earthshaker_");
}

#[test]
fn elder_titan_walks_strikes_and_says_his_last_words() {
    lives_and_dies_aloud(HeroId::ELDER_TITAN, "Hero_ElderTitan", "elder_titan_");
}

#[test]
fn ember_spirit_walks_strikes_and_says_his_last_words() {
    lives_and_dies_aloud(HeroId::EMBER_SPIRIT, "Hero_EmberSpirit", "ember_spirit_");
}

#[test]
fn enchantress_walks_strikes_and_says_her_last_words() {
    lives_and_dies_aloud(HeroId::ENCHANTRESS, "Hero_Enchantress", "enchantress_");
}

#[test]
fn heroes_have_words_for_their_spells_and_voices() {
    let mut lacking = Vec::new();
    for hero in [
        "enigma",
        "faceless_void",
        "furion",
        "grimstroke",
        "gyrocopter",
    ] {
        let mut demo = VoiceDemo::open(hero_id(hero));
        demo.step(120);
        demo.ear.forget();
        let home = demo.own().pos;
        for ahead in [300, 0, 300, 0] {
            demo.ear
                .order(Order::Move(home + Vec2::from_ints(ahead, 0)));
            demo.step(90);
        }
        let answered = demo
            .ear
            .heard
            .iter()
            .any(|(_, s)| s.event.contains("_move_"));
        if !answered || demo.ear.peak <= LOUD_FLOOR {
            lacking.push(hero);
        }
    }
    expect(
        lacking,
        Expected::contract(
            "each of the five heroes answers a move order aloud in its own voice",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
fn each_of_the_five_answers_an_order_and_its_face_moves() {
    for key in ["hoodwink", "huskar", "invoker", "jakiro", "juggernaut"] {
        let mut demo = VoiceDemo::open(hero_id(key));
        demo.ear.client.still_faces();
        demo.step(300);
        demo.ear.forget();
        let home = demo.own().pos;
        let prefix = format!("{key}_");
        let mut lips_moved = false;
        let mut answered = false;
        for turn in 0..8 {
            let dx = if turn % 2 == 0 { 300 } else { 0 };
            demo.ear.order(Order::Move(home + Vec2::from_ints(dx, 0)));
            for _ in 0..45 {
                demo.step(1);
                lips_moved |= demo.ear.lips[0] || demo.ear.lips[1];
            }
            if demo
                .ear
                .heard
                .iter()
                .any(|(_, s)| s.event.starts_with(&prefix))
            {
                answered = true;
                break;
            }
        }
        expect(
            (key, answered, lips_moved, demo.ear.peak > LOUD_FLOOR),
            Expected::contract(
                "each hero answers aloud with moving lips",
                (key, true, true, true),
            ),
        );
    }
}

#[test]
fn each_of_the_five_cries_out_as_it_dies() {
    for key in ["hoodwink", "huskar", "invoker", "jakiro", "juggernaut"] {
        let mut demo = VoiceDemo::open(hero_id(key));
        demo.ear.forget();
        demo.cheat(Cheat::Suicide);
        demo.step(45);
        let prefix = format!("{key}_");
        let cries = demo
            .ear
            .heard
            .iter()
            .filter(|(_, s)| s.event.starts_with(&prefix) && s.event.contains("_death_"))
            .count();
        expect(
            (key, cries, demo.ear.peak > LOUD_FLOOR, !demo.own_present()),
            Expected::contract(
                "each hero speaks one death line aloud and leaves the map",
                (key, 1, true, true),
            ),
        );
    }
}

#[test]
fn a_walking_hero_answers_with_a_moving_mouth() {
    for hero in [
        "legion_commander",
        "kunkka",
        "keeper_of_the_light",
        "kez",
        "largo",
    ] {
        let mut demo = VoiceDemo::open(hero_id(hero));
        demo.ear.client.still_faces();
        demo.step(360);
        demo.ear.forget();
        let me = demo.own().id;
        let to = demo.own().pos + Vec2::from_ints(900, 0);
        demo.ear.order(Order::Move(to));
        let mut lips_moved = false;
        let mut ran = false;
        for _ in 0..90 {
            demo.step(1);
            lips_moved |= demo.ear.lips[0] || demo.ear.lips[1];
            ran |= demo.sequence(me).to_ascii_lowercase().contains("run");
        }
        let lines = demo
            .ear
            .heard
            .iter()
            .filter(|(_, s)| s.event.starts_with(hero))
            .count();
        expect(
            (hero, lines > 0, lips_moved, ran, demo.ear.peak > LOUD_FLOOR),
            Expected::contract(
                "each hero runs, answers aloud, and moves its lips while speaking",
                (hero, true, true, true, true),
            ),
        );
    }
}

#[test]
fn a_hero_falls_with_a_last_line_and_rises_again() {
    for hero in [
        "legion_commander",
        "kunkka",
        "keeper_of_the_light",
        "kez",
        "largo",
    ] {
        let mut demo = VoiceDemo::open(hero_id(hero));
        demo.step(20);
        demo.ear.forget();
        demo.cheat(Cheat::Suicide);
        demo.step(150);
        let lines = demo
            .ear
            .heard
            .iter()
            .filter(|(_, s)| s.event.starts_with(hero) && s.event.contains("_death_"))
            .count();
        let rose = demo.own_present();
        expect(
            (hero, lines, demo.ear.peak > LOUD_FLOOR, rose),
            Expected::contract(
                "each hero says one death line aloud and respawns",
                (hero, 1, true, true),
            ),
        );
    }
}

#[test]
fn puck_says_something_of_a_new_level() {
    let mut stage = Stage::with(&[PUCK], 60);
    stage.said.clear();
    stage
        .tell([EventKind::LevelUp {
            unit: id(PLAYER),
            level: 2,
        }])
        .unwrap();
    stage.seconds(3);
    let lines: Vec<String> = stage
        .said()
        .into_iter()
        .filter(|line| line.starts_with("puck_puck_level"))
        .collect();
    expect(
        lines.len(),
        Expected::contract("Puck speaks one level-up line on gaining a level", 1),
    );
}

#[test]
#[ignore = "red: GD-G18-023: taking the Aegis never raises TLK_DOTA_IMMORTALITY"]
fn a_hero_who_takes_the_aegis_says_so() {
    let mut stage = Stage::with(&[RAZOR], 60);
    stage.said.clear();
    let aegis = ItemId::from_key("item_aegis").expect("aegis");
    let taken = EventKind::ItemTaken {
        item: aegis,
        by: SlotId::of::<0>(),
        team: Team::Radiant,
    };
    stage.tell([taken]).unwrap();
    stage.seconds(2);
    let said = stage.said();
    let is_said = said.iter().any(|line| line.contains("immort"));
    expect(
        (is_said, &said),
        Expected::contract(
            "taking the Aegis triggers a hero's immortality voice line",
            (true, &said),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-024: one Ringmaster line with a long cooldown silences all other move answers"]
fn a_long_pause_of_one_line_does_not_silence_the_others() {
    let (answered, longest_silent) = walk_answers(RINGMASTER);
    expect(
        (
            answered >= 45,
            longest_silent <= 5,
            answered,
            longest_silent,
        ),
        Expected::contract(
            "a long cooldown on one Ringmaster line holds back only that line, not all move answers",
            (true, true, answered, longest_silent),
        ),
    );
}

#[test]
fn razor_answers_most_of_the_walks_he_is_sent_on() {
    let (answered, longest_silent) = walk_answers(RAZOR);
    expect(
        (answered >= 45, longest_silent <= 5),
        Expected::contract(
            "Razor answers most walks spaced seven seconds apart without long silent stretches",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G18-034: no hero greets a nearby ally because TLK_DOTA_ALLY_NEARBY is never raised"]
fn a_hero_greets_the_ally_he_has_a_word_for() {
    let mut stage = Stage::with(&[RUBICK, INVOKER], 120);
    stage.view.units[1].team = Team::Radiant;
    stage.view.units[1].pos = Vec2::from_ints(250, 0);
    stage.view.players[1].team = Team::Radiant;
    stage.seconds(2);
    stage.said.clear();
    for _ in 0..1600 {
        stage.tell([]).unwrap();
    }
    let said = stage.said();
    let greeted = said.iter().any(|line| line.contains("ally"));
    expect(
        (greeted, &said),
        Expected::contract(
            "Rubick greets nearby ally Invoker during the early game",
            (true, &said),
        ),
    );
}
