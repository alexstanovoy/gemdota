//! What heroes say by their own stock rules, for facts told one tick at a time. A test cooks the
//! voices of its few heroes from the install, and every clip has a short stand-in.
use super::audio::spoken;
use dotaoss_proto::{
    AbilityId, DamageKind, EffectId, EffectView, EntityId, EventKind, Fixed, HeroId, Inflictor,
    Kit, PlayerView, RulePreset, SlotId, Team, Tick, Ticks, UnitView, Vec2, WorldView,
};
use gemdota_audio::{
    Action, Audience, Catalog, Clip, Cooker, Epoch, Error, Listener, Media, Perspective, Point,
    Routing, SAMPLE_RATE, Sample, Seed, Speech, VoiceBank,
};
use gemdota_engine::api::{ClientApp, Clock, Soundtrack, TerrainGrid, TickRate, VoiceOrder};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
use gemdota_testkit::{Expected, Install, Manual, Server, expect};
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
fn a_hero_that_will_stand_up_again_has_other_last_words_for_its_own_side_alone() {
    // The hero that falls is on the side of the player or against it, and comes back by itself or
    // does not.
    let last_words = |fallen: usize, reincarnating: bool| {
        let mut stage = Stage::with(&[AXE, AXE], 60);
        stage.speech.clear();
        let blow = stage.fell(1 - fallen, fallen, None);
        let kit = Kit {
            reincarnating,
            abilities: Vec::new(),
            items: Vec::new(),
            town_portal: None,
            sellable_slots: 0,
            neutral: None,
            max_hp: 1000,
            max_mana: 1000,
            recap: None,
        };
        let own = &mut stage.view.players[PLAYER].own;
        let own = own.as_mut().expect("what the player is told of their seat");
        own.kit = (fallen == PLAYER).then_some(kit);
        stage.view.players[1].own = None;
        stage.tell(blow).unwrap();
        stage.tell([]).unwrap();
        let mut rules = stage.rules(fallen);
        rules.retain(|rule| rule.contains("_Death"));
        rules
    };
    expect(
        [
            last_words(PLAYER, true),
            last_words(PLAYER, false),
            last_words(1, true),
        ],
        Expected::contract(
            "nobody is told that an enemy will be back",
            ["axe_DeathIsReincarnating", "axe_Death", "axe_Death"].map(|rule| owned(&[rule])),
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
