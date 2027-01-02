//! What the server tells of the map, its objectives and the things on it, one change at a time in
//! a seat where nothing else goes on.
use super::{
    INTERFACE, SPEECH, calls,
    duel::{beside, first_seen},
    ear::{Ear, FRAME_NANOS},
    names,
};
use dotaoss_proto::{
    ActionPhase, Audience, Beat, Body, Cheat, CheatGameTime, DeathPose, EffectId, EffectView,
    EntityId, EventKind, Heard, HeroId, Inflictor, ItemId, Line, LootView, LotusTier,
    ObjectiveKind, Ping, PingAt, PingKind, RadarView, RuneKind, ServerMsg, SideRecord, SlotId,
    Speaker, Target, Team, TeleportView, Ticks, UnitActionView, UnitKind, UnitTemplateId, UnitView,
    Vec2, WorldView,
};
use gemdota_assets::{Cache, Pack};
use gemdota_audio::AudioGains;
use gemdota_engine::api::{Action, Phase};
use gemdota_testkit::{Expected, expect, resolve_dota_dir};
use std::sync::{Arc, OnceLock};

const AMBIENCE: u16 = 16;
/// Between two birds the map around a quiet hero stays below this share of full scale. The
/// softest sound told of here reaches 0.1 by itself.
const QUIET: f32 = 0.07;
/// How far a sound has to rise over the map around it.
const LOUDER: f32 = 1.2;

/// A quiet seat whose world a test changes as a server would.
pub struct Stage {
    pub ear: Ear,
    record: SideRecord,
    pub hero: UnitView,
    /// Lina as the Radiant see her.
    pub enemy: UnitView,
    pub tower: EntityId,
}

type Told = (EventKind, &'static [&'static str]);

fn item(key: &str) -> ItemId {
    ItemId::from_key(key).expect("a stock item")
}

impl Stage {
    pub fn open() -> Self {
        let (mut ear, record) = Ear::in_quiet();
        ear.seconds(2);
        let hero = ear.hero();
        let mut units = record.view.units.iter();
        let tower = units.find(|unit| unit.kind == UnitKind::Tower);
        Self {
            hero,
            enemy: first_seen(|unit| unit.hero == Some(HeroId::LINA)),
            tower: tower.expect("a tower in view").id,
            ear,
            record,
        }
    }

    pub fn view(&mut self) -> &mut WorldView {
        &mut self.record.view
    }

    /// Put another unit like this one next to the hero, as a unit of the given template.
    fn stand_as(&mut self, index: u32, unit: UnitView, kind: UnitKind, template: &str) -> EntityId {
        let template = UnitTemplateId::of_key(template);
        self.stand(index, UnitView { template, ..unit }, kind)
    }

    /// Put another unit like this one next to the hero.
    pub fn stand(&mut self, index: u32, mut unit: UnitView, kind: UnitKind) -> EntityId {
        unit.id = EntityId::side(1000 + index);
        unit.owner = None;
        unit.pos = beside(&self.hero, 150, 150);
        unit.kind = kind;
        unit.hero = unit.hero.filter(|_| kind == UnitKind::Hero);
        let id = unit.id;
        self.view().units.push(unit);
        id
    }

    /// Let one tick pass in which only these facts happen.
    pub fn tell(&mut self, events: impl IntoIterator<Item = EventKind>) {
        self.ear.tell(&mut self.record, events);
    }

    /// Let so many ticks pass, the first of them with these facts. Returns the stock sounds they
    /// raised, sorted. The birds and the music go on, and a hero may have a word to say.
    pub fn raised(
        &mut self,
        events: impl IntoIterator<Item = EventKind>,
        ticks: usize,
    ) -> Vec<String> {
        self.ear.forget();
        self.ear.tell(&mut self.record, events);
        for _ in 1..ticks {
            self.ear.tell(&mut self.record, []);
        }
        // What the last tick told is shown a few frames after it.
        self.ear.frames(5);
        let heard = self.ear.heard.iter().filter(|(_, sound)| {
            let role = sound.key.role;
            let goes_on = role == AMBIENCE || sound.event.contains(".laning_");
            !goes_on && role != SPEECH && role != INTERFACE
        });
        let mut raised: Vec<String> = heard.map(|(_, sound)| sound.event.clone()).collect();
        raised.sort_unstable();
        raised
    }

    /// Let the last sound fade and wait for a quiet moment. Returns how loud that is.
    pub fn settle(&mut self) -> f32 {
        for _ in 0..100 {
            self.ear.forget();
            self.ear.frames(10);
            if self.ear.peak < QUIET {
                break;
            }
        }
        self.ear.peak
    }

    fn runes(&self) -> impl Iterator<Item = Told> {
        let unit = self.hero.id;
        let raised: [(RuneKind, &[&str]); 9] = [
            (RuneKind::Water, &["Rune.Water"]),
            (RuneKind::Bounty, &["Rune.Bounty"]),
            (RuneKind::Haste, &["Rune.Haste"]),
            (RuneKind::AmplifyDamage, &["Rune.DD"]),
            (RuneKind::Arcane, &["Rune.Arcane"]),
            (RuneKind::Regeneration, &["Rune.Regen"]),
            (RuneKind::Illusion, &["Rune.Illusion"]),
            (RuneKind::Invisibility, &["Rune.Invis"]),
            (RuneKind::Shield, &["Rune.Shield"]),
        ];
        raised.into_iter().map(move |(kind, heard)| {
            let rune = EventKind::RuneActivated {
                unit,
                kind,
                bottled: false,
                gold: None,
            };
            (rune, heard)
        })
    }

    fn map(&self) -> Vec<Told> {
        let (hero, at) = (self.hero.id, self.hero.pos);
        let (by, team) = (Some(hero), Team::Radiant);
        vec![
            (EventKind::TreeFelled { at, by }, &["Tree.CutDown"]),
            (EventKind::TreeGrew { at }, &["Tree.GrowBack"]),
            (
                EventKind::Captured {
                    unit: self.tower,
                    team,
                    by,
                },
                &["Outpost.Captured", "Outpost.Captured.Notification"],
            ),
            (
                EventKind::ShrineActivated {
                    unit: hero,
                    team,
                    xp: 100,
                    by,
                },
                &["Shrine.Cast"],
            ),
            (
                EventKind::LotusPlucked {
                    pool: hero,
                    unit: by,
                    tier: LotusTier::Healing,
                },
                &["LotusPool.Target"],
            ),
            (
                EventKind::GateWarped {
                    from: hero,
                    to: hero,
                    unit: by,
                },
                &["TwinGate.Teleport.Appear"],
            ),
        ]
    }

    fn objectives(&self) -> Vec<Told> {
        let (objective, team) = (ObjectiveKind::Roshan, Team::Radiant);
        vec![
            (
                EventKind::BossRoared { objective, team },
                &["Roshan.RevengeRoar", "Roshan.RevengeRoar.Layer"],
            ),
            (
                EventKind::BossFell {
                    objective,
                    team: Some(team),
                    killer: Some(self.hero.id),
                },
                &[
                    "announcer_announcer_roshan_fallen_rad",
                    "valve_dota_001.music.roshan_end",
                ],
            ),
            (
                EventKind::MegaCreeps { team },
                &["announcer_announcer_mega_now_you"],
            ),
            (
                EventKind::BoughtBack {
                    slot: SlotId::of::<0>(),
                },
                &["valve_dota_001.stinger.buy_back_player"],
            ),
        ]
    }

    fn items(&self) -> impl Iterator<Item = Told> {
        let (hero, at) = (self.hero.id, self.hero.pos);
        let struck = EventKind::Proc {
            inflictor: Inflictor::Item(item("item_greater_crit")),
            carrier: Some(hero),
            target: Some(hero),
        };
        let used: [(&str, &[&str]); 4] = [
            ("item_blink", &["DOTA_Item.BlinkDagger.Activate"]),
            ("item_black_king_bar", &["DOTA_Item.BlackKingBar.Activate"]),
            (
                "item_mekansm",
                &["DOTA_Item.Mekansm.Activate", "DOTA_Item.Mekansm.Target"],
            ),
            ("item_tango", &["DOTA_Item.Tango.Activate"]),
        ];
        let used = used.into_iter().map(move |(key, heard)| {
            let used = EventKind::ItemUsed {
                caster: Some(hero),
                item: item(key),
                at: Some(at),
                target: Some(hero),
            };
            (used, heard)
        });
        let crit: [Told; 1] = [(struck, &["DOTA_Item.Daedelus.Crit"])];
        crit.into_iter().chain(used)
    }
}

/// Tell one fact after another, each with time to fade.
fn each_raises_its_own(mut stage: Stage, facts: Vec<Told>) {
    for (fact, sounds) in facts {
        // The score plays on all the while. It is turned down for whatever is not part of it.
        let scored = sounds
            .iter()
            .any(|name| name.starts_with("valve_dota_001."));
        let music = if scored { 1000 } else { 0 };
        let gains = AudioGains {
            music,
            ..AudioGains::UNITY
        };
        stage.ear.client.set_audio_gains(gains);
        let quiet = stage.settle();
        let what = format!("{fact:?}");
        let raised = stage.raised([fact], 12);
        let loud = stage.ear.peak;
        expect(
            (what.as_str(), raised, loud > LOUDER * quiet),
            Expected::contract(
                "one fact raises its own stock sounds once each, louder than the map around it",
                (
                    what.as_str(),
                    sounds.iter().map(|name| (*name).to_owned()).collect(),
                    true,
                ),
            ),
        );
    }
}

#[test]
fn runes_and_places_of_the_map_each_raise_their_stock_sound_once() {
    let stage = Stage::open();
    let facts = stage.runes().chain(stage.map()).collect();
    each_raises_its_own(stage, facts);
}

#[test]
fn objectives_and_items_each_raise_their_stock_sound_once() {
    let stage = Stage::open();
    let facts = stage.objectives().into_iter().chain(stage.items());
    let facts = facts.collect();
    each_raises_its_own(stage, facts);
}

#[test]
fn a_scan_a_glyph_and_a_scroll_are_heard_for_as_long_as_they_are_shown() {
    let mut stage = Stage::open();
    let at = stage.hero.pos;
    let mut heard: Vec<(&str, Vec<String>)> = Vec::new();

    let mut glyphs = stage.view().glyphs.iter_mut();
    let enemy = glyphs.find(|glyph| glyph.team == Team::Dire);
    enemy.expect("the enemy's glyph").active_for = Ticks::new(150);
    heard.push(("the enemy's glyph", stage.raised([], 10)));

    let radar = RadarView {
        at,
        ticks_left: Ticks::new(240),
        found: false,
    };
    stage.view().scans[0].radars.push(radar);
    heard.push(("a scan", stage.raised([], 1)));
    heard.push(("a second of nothing found", stage.raised([], 30)));
    stage.view().scans[0].radars[0].found = true;
    heard.push(("a second of an enemy found", stage.raised([], 30)));
    stage.view().scans[0].radars.clear();

    let scroll = TeleportView {
        slot: SlotId::of::<0>(),
        team: Team::Radiant,
        building: stage.tower,
        destination: at,
        ticks_left: Ticks::new(90),
        ticks_total: Ticks::new(90),
    };
    stage.view().teleports.push(scroll);
    heard.push(("a scroll", stage.raised([], 10)));
    stage.view().teleports.clear();
    let landed = EventKind::Teleported {
        slot: SlotId::of::<0>(),
        landed: true,
    };
    // The far end starts a quarter of a second late.
    heard.push(("the arrival", stage.raised([landed], 15)));
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    expect(
        heard,
        Expected::contract(
            "the announcer, the radar and the portal at both ends, each by its stock name",
            vec![
                (
                    "the enemy's glyph",
                    names(&["announcer_announcer_fort_dire"]),
                ),
                ("a scan", names(&["scan_minimap.activate"])),
                ("a second of nothing found", names(&["minimap_radar.cycle"])),
                (
                    "a second of an enemy found",
                    names(&["minimap_radar.target"]),
                ),
                (
                    "a scroll",
                    names(&["Portal.Loop_Appear", "Portal.Loop_Disappear"]),
                ),
                (
                    "the arrival",
                    names(&["Portal.Hero_Appear", "Portal.Hero_Disappear"]),
                ),
            ],
        ),
    );
}

#[test]
fn an_item_is_heard_once_when_it_is_put_down_and_once_when_it_is_taken() {
    let mut stage = Stage::open();
    let (aegis, at) = (item("item_aegis"), stage.hero.pos);
    let lying = LootView {
        id: EntityId::side(1100),
        pos: at,
        item: aegis,
        charges: None,
        seen_by: None,
        level: 1,
    };
    stage.view().loot.push(lying);
    let down = stage.raised([], 5);
    // The bag shows it and both sides are told of it on the same tick.
    stage.view().loot.clear();
    let hero = stage.hero.id;
    let mut units = stage.view().units.iter_mut();
    let bag = &mut units.find(|unit| unit.id == hero).expect("the hero").items;
    let mut held = *bag.iter().flatten().next().expect("an item bought");
    held.id = aegis;
    let free = bag.iter_mut().find(|slot| slot.is_none());
    *free.expect("room in the bag") = Some(held);
    let taken = EventKind::ItemTaken {
        item: aegis,
        by: SlotId::of::<0>(),
        team: Team::Radiant,
    };
    let up = stage.raised([taken], 5);
    expect(
        (down, up),
        Expected::contract(
            "one sound for each",
            (
                vec!["Item.DropWorld".to_owned()],
                vec!["Item.PickUpWorld".to_owned()],
            ),
        ),
    );
}

/// A public death of a hero to another.
pub fn killed(unit: EntityId, by: EntityId) -> EventKind {
    EventKind::Died {
        unit,
        killer: Some(by),
        denied: false,
        assists: 0,
        credited_hero: Some(Box::new(by)),
        pose: None,
        audience: None,
    }
}

#[test]
fn a_run_of_kills_is_called_as_it_grows() {
    let mut stage = Stage::open();
    let victim = stage.stand(0, stage.enemy.clone(), UnitKind::Hero);
    let mut players = stage.view().players.iter_mut();
    let enemy = players.find(|player| player.slot == SlotId::of::<1>());
    enemy.expect("the enemy's row").unit = Some(victim);
    stage.raised([], 1);
    let hero = stage.hero.id;
    let mut called: Vec<Vec<String>> = Vec::new();
    for _ in 0..5 {
        stage.raised([killed(victim, hero)], 90);
        let said = calls(&stage.ear.heard).into_iter().map(str::to_owned);
        called.push(said.collect());
    }
    expect(
        called,
        Expected::contract(
            "first blood, then each kill by the longest run it makes",
            [
                "1stblood",
                "kill_double",
                "kill_triple",
                "kill_ultra",
                "kill_rampage",
            ]
            .map(|call| vec![call.to_owned()])
            .into(),
        ),
    );
}

#[test]
fn a_courier_an_illusion_and_the_tormentor_fall_each_with_a_sound_of_its_own() {
    let mut stage = Stage::open();
    // Only one's own side is told which of its heroes are illusions.
    let mut illusion = stage.hero.clone();
    illusion.is_illusion = true;
    let mut neutral = stage.enemy.clone();
    neutral.team = Team::Neutral;
    let bodies = [
        (stage.enemy.clone(), UnitKind::Courier, "npc_dota_courier"),
        (illusion, UnitKind::Hero, "npc_dota_hero_nevermore"),
        (neutral, UnitKind::Tormentor, "npc_dota_miniboss"),
    ];
    let mut heard = Vec::new();
    for (index, (body, kind, template)) in (0..).zip(bodies) {
        let unit = stage.stand_as(index, body, kind, template);
        stage.raised([], 3);
        stage.view().units.pop();
        let died = EventKind::Died {
            unit,
            killer: None,
            denied: false,
            assists: 0,
            credited_hero: None,
            pose: Some(DeathPose {
                at: beside(&stage.hero, 150, 150),
                facing: stage.hero.facing,
            }),
            audience: None,
        };
        heard.push(stage.raised([died], 30));
    }
    let fell = [
        "announcer_announcer_cour_kill_dire",
        "General.Illusion.Destroy",
        "Miniboss.Tormenter.Death",
    ];
    expect(
        heard,
        Expected::contract(
            "one stock sound for each fall",
            fell.map(|name| vec![name.to_owned()]).into(),
        ),
    );
}

/// The music that started besides the laning tracks, by its name in the default set.
fn score(ear: &Ear) -> Vec<String> {
    let names = names(&ear.heard).into_iter();
    let music = names.filter_map(|name| name.strip_prefix("valve_dota_001.music."));
    let turned = music.filter(|name| !name.starts_with("laning_"));
    turned.map(str::to_owned).collect()
}

#[test]
fn the_score_follows_roshan_smoke_and_a_fight_of_four() {
    let mut stage = Stage::open();
    let hero = stage.hero.id;
    let blow = |source: EntityId, target: EntityId| EventKind::Damaged {
        source: Some(source),
        target,
        amount: 50,
        kind: dotaoss_proto::DamageKind::Physical,
        inflictor: None,
        removal: false,
        critical: false,
    };
    let mut played: Vec<(&str, Vec<String>)> = Vec::new();

    // The first blow is healed at once. He falls from half his health.
    let mut boss = stage.enemy.clone();
    boss.team = Team::Neutral;
    let boss = stage.stand_as(0, boss, UnitKind::Roshan, "npc_dota_roshan");
    stage.raised([blow(hero, boss)], 10);
    played.push(("Roshan unhurt", score(&stage.ear)));
    let body = stage.view().units.last_mut().expect("Roshan");
    body.hp = body.max_hp / 2;
    stage.raised([blow(hero, boss)], 60);
    played.push(("Roshan hurt", score(&stage.ear)));
    stage.view().units.pop();
    let fell = EventKind::BossFell {
        objective: ObjectiveKind::Roshan,
        team: Some(Team::Radiant),
        killer: Some(hero),
    };
    // The director lets no lesser track cut short the end of a fight or of a smoke.
    stage.raised([fell], 160);
    played.push(("Roshan fallen", score(&stage.ear)));

    let smoke = EffectView {
        key: 0,
        id: EffectId::ILLUSION,
        time: None,
        stacks: None,
        caster: None,
        inflictor: Some(Inflictor::Item(item("item_smoke_of_deceit"))),
        effective_controls: 0,
    };
    for (turn, ticks) in [
        ("smoke", 60),
        ("smoke broken", 300),
        ("smoke again", 60),
        ("smoke broken again", 300),
    ] {
        let mut units = stage.view().units.iter_mut();
        let own = units.find(|unit| unit.id == hero).expect("the hero");
        match own.effects.contains(&smoke) {
            true => own.effects.retain(|effect| *effect != smoke),
            false => own.effects.push(smoke),
        }
        stage.raised([], ticks);
        played.push((turn, score(&stage.ear)));
    }

    let ally = stage.stand(1, stage.hero.clone(), UnitKind::Hero);
    let [first, second] =
        [2, 3].map(|index| stage.stand(index, stage.enemy.clone(), UnitKind::Hero));
    stage.raised([blow(hero, first), blow(second, ally)], 60);
    played.push(("a fight of four", score(&stage.ear)));

    // The battle has three tracks to choose from.
    let track = |name: &String| {
        let end = |c: char| c == '_' || c.is_ascii_digit();
        name.trim_end_matches(end).to_owned()
    };
    let tracks = played.into_iter().map(|(when, names)| {
        let names: Vec<String> = names.iter().map(track).collect();
        (when, names)
    });
    let turned = [
        ("Roshan unhurt", ""),
        ("Roshan hurt", "roshan"),
        ("Roshan fallen", "roshan_end"),
        ("smoke", "smoke"),
        ("smoke broken", "smoke_end_creep"),
        ("smoke again", "smoke"),
        ("smoke broken again", "smoke_end_creep"),
        ("a fight of four", "battle"),
    ];
    let turned = turned.map(|(when, name)| {
        let name = Some(name).filter(|name| !name.is_empty());
        (when, name.map(str::to_owned).into_iter().collect())
    });
    expect(
        tracks.collect::<Vec<_>>(),
        Expected::contract("each turns the score to its own track", turned.into()),
    );
}

#[test]
fn a_quiet_seat_hears_the_map_and_nothing_else() {
    let mut stage = Stage::open();
    let raised = stage.raised([], 20);
    expect(
        (raised, stage.ear.peak > super::AUDIBLE),
        Expected::self_check(
            "nothing goes on around the hero, and the map itself is audible",
            (Vec::new(), true),
        ),
    );
}

#[test]
fn a_word_and_a_ping_ring_for_whom_they_are_meant_and_never_for_whoever_spoke() {
    let mut stage = Stage::open();
    stage.ear.client.set_setting("chat_sound", true);
    let at = PingAt::Spot(stage.hero.pos);
    let ping = Body::Ping(Ping {
        kind: PingKind::Danger,
        at,
    });
    let said = |from: u8, to: Audience, body: Body| Heard {
        tick: None,
        from: Speaker::Seat(SlotId::new(from).expect("valid slot")),
        line: Line { to, body },
    };
    let word = || Body::Text("ready".to_owned());
    let mut rung = |heard: Heard| {
        stage.ear.forget();
        stage.ear.receive(&ServerMsg::Heard(heard));
        stage.ear.frames(15);
        let sounds = stage.ear.heard.iter();
        let rung = sounds.filter(|(_, sound)| sound.key.role == INTERFACE);
        rung.map(|(_, sound)| sound.event.clone())
            .collect::<Vec<_>>()
    };
    expect(
        [
            rung(said(1, Audience::All, word())),
            rung(said(0, Audience::All, word())),
            rung(said(0, Audience::Team, ping)),
        ],
        Expected::contract(
            "an enemy's word to all, one's own word, and a warning on the map of one's own side",
            [
                vec!["Chat.All.Received".to_owned()],
                Vec::new(),
                ["General.PingWarning", "PingWarning.Layer"]
                    .map(str::to_owned)
                    .into(),
            ],
        ),
    );
}

#[test]
fn a_burst_of_blows_with_many_takes_holds_no_other_sound_back() {
    let mut stage = Stage::open();
    let creep = first_seen(|unit| unit.kind == UnitKind::CreepMelee);
    let sides = [
        (Team::Radiant, "npc_dota_creep_goodguys_melee"),
        (Team::Dire, "npc_dota_creep_badguys_melee"),
    ];
    let creeps = [0, 1].map(|index: u32| {
        let (team, template) = sides[index as usize];
        let body = UnitView {
            team,
            ..creep.clone()
        };
        stage.stand_as(index, body, UnitKind::CreepMelee, template)
    });
    stage.raised([], 10);
    let next_tick = dotaoss_proto::Tick::new(stage.view().tick.index() + 1);
    let phase_zero = Beat::at(next_tick);
    for unit in stage.view().units.iter_mut() {
        if creeps.contains(&unit.id) {
            unit.action = Some(UnitActionView {
                began: next_tick,
                phase: ActionPhase::AttackWindup,
                inflictor: None,
                phase_zero,
            });
        }
    }
    let (hero, at) = (stage.hero.id, stage.hero.pos);
    let blows = creeps.map(|attacker| EventKind::AttackLaunched {
        attacker,
        target: Some(hero),
    });
    let trees = [
        EventKind::TreeFelled { at, by: Some(hero) },
        EventKind::TreeGrew { at },
    ];
    let items = [
        "item_blink",
        "item_black_king_bar",
        "item_phase_boots",
        "item_force_staff",
        "item_cyclone",
        "item_ghost",
    ];
    let used = items.map(|key| EventKind::ItemUsed {
        caster: Some(hero),
        item: item(key),
        at: Some(at),
        target: None,
    });
    let raised = stage.raised(blows.into_iter().chain(trees).chain(used), 20);
    // For how many whole frames of the screen each sound was due before it started.
    let late = |takes: bool| {
        let sounds = stage.ear.heard.iter().map(|(_, sound)| sound);
        let named = sounds.filter(|sound| sound.event.starts_with("DOTA_Item.") != takes);
        let started = named.filter(|sound| raised.contains(&sound.event));
        let lost = started.map(|sound| sound.start.cursor.micros(sound.start.rate));
        lost.map(|lost| lost * 1000 / FRAME_NANOS).max()
    };
    expect(
        (raised.len(), late(false), late(true)),
        Expected::contract(
            "six items heard from their first sample, and six blows and trees a frame later at most",
            (12, Some(0), Some(1)),
        ),
    );
}

const IN_SIGHT: [i32; 2] = [-420, -420];
/// Minimum stereo peak for non-music map sounds with music muted.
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

/// A headless client on the full Dota map with music muted so world cues alone are measured.
struct MapSeat {
    ear: Ear,
    cache: &'static Cache,
    pack: &'static Arc<Pack>,
}

impl MapSeat {
    fn launch(hero: HeroId) -> Self {
        let (cache, pack) = roster_pack();
        let mut ear = Ear::before(Arc::clone(pack));
        ear.client.set_audio_gains(AudioGains {
            music: 0,
            ..AudioGains::UNITY
        });
        let at = ear.now();
        ear.client
            .launch_demo_on(at, hero, dotaoss_core::DOTA_ID)
            .expect("launch the full map");
        let mut seat = Self { ear, cache, pack };
        for _ in 0..300 {
            seat.step(1);
            if seat.ear.client.phase() == Phase::Playing {
                break;
            }
        }
        expect(
            seat.ear.client.phase(),
            Expected::contract("the full map starts", Phase::Playing),
        );
        seat.step(10);
        seat
    }

    fn on_the_lanes() -> Self {
        let mut seat = Self::launch(HeroId::LINA);
        seat.cheat(Cheat::CreepSpawning { on: false });
        seat.cheat(Cheat::StartGame);
        seat.cheat(Cheat::AllVision { on: true });
        seat.cheat(Cheat::Invulnerable { on: true });
        seat.ear.order(Action::Hold);
        seat.step(5);
        seat
    }

    fn at_time(hero: HeroId, seconds: u32) -> Self {
        let mut seat = Self::launch(hero);
        seat.cheat(Cheat::AllVision { on: true });
        seat.cheat(Cheat::StartGame);
        let seconds = CheatGameTime::new(seconds).expect("valid game time");
        seat.cheat(Cheat::SetGameTime { seconds });
        seat.cheat(Cheat::TimeOfDay { night: false });
        seat.step(30);
        seat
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
        self.ear.order(Action::Setup(cheat));
        self.step(3);
    }

    fn forget(&mut self) {
        self.ear.forget();
    }

    fn hero(&mut self) -> UnitView {
        self.ear.hero()
    }

    fn view(&mut self) -> WorldView {
        let at = self.ear.now();
        self.ear
            .client
            .world_view(at)
            .expect("a world view on the full map")
            .clone()
    }

    fn named(&mut self, key: &str) -> UnitView {
        let units = self.view().units;
        units
            .into_iter()
            .find(|unit| unit.template.and_then(|template| template.key()) == Some(key))
            .unwrap_or_else(|| panic!("expected unit {key} on the map"))
    }

    fn unit_of(&mut self, kind: UnitKind, matches: impl Fn(&UnitView) -> bool) -> UnitView {
        self.view()
            .units
            .into_iter()
            .find(|unit| unit.kind == kind && matches(unit))
            .unwrap_or_else(|| panic!("expected {kind:?} on the map"))
    }

    fn go_beside(&mut self, key: &str, offset: [i32; 2]) {
        let unit = self.named(key);
        let at = unit.pos + Vec2::from_ints(offset[0], offset[1]);
        self.visit(at);
    }

    fn visit(&mut self, at: Vec2) {
        self.cheat(Cheat::Teleport { at });
        self.ear.watch(None);
        self.step(6);
    }

    fn destroy(&mut self, key: &str) {
        let id = self.named(key).id;
        self.cheat(Cheat::Destroy {
            target: Target::Unit(id),
        });
    }

    fn heard_at(&self, event: &str) -> Vec<u32> {
        self.ear
            .heard
            .iter()
            .filter_map(|(tick, sound)| (sound.event == event).then_some(*tick))
            .collect()
    }

    fn heard_count(&self, event: &str) -> usize {
        self.heard_at(event).len()
    }

    fn until(&mut self, max_frames: usize, mut check: impl FnMut(&mut Self) -> bool) -> bool {
        for _ in 0..max_frames {
            if check(self) {
                return true;
            }
            self.step(1);
        }
        check(self)
    }
}

fn missing_events(seat: &MapSeat, wanted: &[(&str, usize)]) -> Vec<String> {
    wanted
        .iter()
        .filter_map(|&(event, least)| {
            let count = seat.heard_count(event);
            (count < least).then(|| format!("{event}: {count} of {least}"))
        })
        .collect()
}

#[test]
#[ignore = "red: GD-G11-021: attacking a tower plays no Damage.Building sound on its stones"]
fn a_blow_at_a_tower_is_heard_on_its_stones() {
    let mut seat = MapSeat::launch(HeroId::LIFE_STEALER);
    seat.cheat(Cheat::CreepSpawning { on: false });
    seat.cheat(Cheat::StartGame);
    seat.cheat(Cheat::Invulnerable { on: true });
    seat.step(5);
    let tower = "npc_dota_badguys_tower1_mid";
    seat.go_beside(tower, [-200, -200]);
    let before = seat.named(tower);
    seat.forget();
    seat.ear.order(Action::Attack(Target::Unit(before.id)));
    seat.step(120);
    let damaged = seat.named(tower).hp < before.hp;
    expect(
        (
            damaged,
            seat.heard_count("Hero_LifeStealer.Attack") > 0,
            seat.ear.peak > LOUD_FLOOR,
            seat.heard_count("Damage.Building") > 0,
        ),
        Expected::contract(
            "tower blows deal damage, play attack audio aloud, and sound on the stones",
            (true, true, true, true),
        ),
    );
}

#[test]
fn a_scan_is_heard_to_begin_and_to_go_round() {
    let mut seat = MapSeat::on_the_lanes();
    seat.cheat(Cheat::Levels { count: 29 });
    seat.cheat(Cheat::MaxAbilities);
    seat.cheat(Cheat::Wtf { on: true });
    seat.go_beside("npc_dota_goodguys_tower1_mid", IN_SIGHT);
    seat.forget();
    let at = seat.hero().pos + Vec2::from_ints(300, 300);
    seat.ear.order(Action::Scan(at));
    seat.step(75);
    expect(
        (
            seat.heard_count("scan_minimap.activate"),
            seat.heard_count("minimap_radar.cycle") >= 2,
            seat.ear.peak > LOUD_FLOOR,
        ),
        Expected::contract(
            "a radar scan activates once, cycles aloud, and is audible",
            (1, true, true),
        ),
    );
}

/// Stock match recordings show the tower-fall announcer line after the destruction rubble settles
/// (more than a second after `Building_DireTower.Destruction`), not on the destruction tick.
#[test]
#[ignore = "red: GD-G11-017: the announcer calls a tower fall on the destruction tick instead of after the rubble settles"]
fn the_announcer_waits_until_a_tower_has_fallen() {
    let mut seat = MapSeat::on_the_lanes();
    let tower = "npc_dota_badguys_tower1_mid";
    seat.go_beside(tower, IN_SIGHT);
    seat.forget();
    seat.destroy(tower);
    seat.step(75);
    let fell = seat.heard_at("Building_DireTower.Destruction");
    let told = seat.heard_at("announcer_announcer_twr_fall_enm_mid");
    let waits = told
        .first()
        .zip(fell.first())
        .map_or(0, |(t, f)| t.saturating_sub(*f));
    expect(
        (
            seat.ear.peak > LOUD_FLOOR,
            fell.len(),
            told.len(),
            waits >= 30,
        ),
        Expected::contract(
            "the tower falls aloud once and the announcer waits at least a second after destruction",
            (true, 1, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-020: a tower bolt hitting a hero omits Tower.HeroImpact"]
fn the_bolt_of_a_tower_is_heard_on_the_hero_that_it_strikes() {
    let mut seat = MapSeat::on_the_lanes();
    seat.cheat(Cheat::Levels { count: 29 });
    seat.go_beside("npc_dota_badguys_tower1_mid", IN_SIGHT);
    seat.cheat(Cheat::Invulnerable { on: false });
    seat.forget();
    seat.step(90);
    let hero = seat.hero();
    expect(
        (
            seat.heard_count("Tower.Fire.Attack") > 0,
            hero.hp < hero.max_hp,
            seat.ear.peak > LOUD_FLOOR,
            seat.heard_count("Tower.HeroImpact") > 0,
        ),
        Expected::contract(
            "tower bolts fire aloud, hurt the hero, and play Tower.HeroImpact on impact",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-022: destroying the last barracks of either side plays no MegaCreeps horn"]
fn the_last_barracks_falls_to_the_horn_of_the_mega_creeps() {
    let mut seat = MapSeat::on_the_lanes();
    let barracks = [
        "melee_rax_mid",
        "range_rax_mid",
        "melee_rax_top",
        "range_rax_top",
        "melee_rax_bot",
        "range_rax_bot",
    ];
    let results = [
        ("badguys", "MegaCreeps.Radiant"),
        ("goodguys", "MegaCreeps.Dire"),
    ]
    .map(|(side, horn)| {
        seat.go_beside(&format!("npc_dota_{side}_melee_rax_mid"), IN_SIGHT);
        let mut early_horns = 0usize;
        let mut last_destruction = false;
        let mut last_loud = false;
        let mut last_horns = 0usize;
        for (index, rax) in barracks.iter().enumerate() {
            seat.forget();
            seat.destroy(&format!("npc_dota_{side}_{rax}"));
            seat.step(20);
            let horns = seat.heard_count(horn);
            if index + 1 < barracks.len() {
                early_horns += horns;
            } else {
                last_destruction = seat.heard_count("Building_Generic.Destruction") > 0;
                last_loud = seat.ear.peak > LOUD_FLOOR;
                last_horns = horns;
            }
        }
        (horn, early_horns, last_destruction, last_loud, last_horns)
    });
    expect(
        results,
        Expected::contract(
            "earlier barracks never play the MegaCreeps horn, and destroying the last barracks of either side plays destruction and that side's MegaCreeps horn once",
            [
                ("MegaCreeps.Radiant", 0, true, true, 1),
                ("MegaCreeps.Dire", 0, true, true, 1),
            ],
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-020a: Lotus Pool omits LotusPool.Channel and Twin Gate omits TwinGate.Channel.End"]
fn a_lotus_pool_and_a_twin_gate_are_heard_from_the_first_to_the_last() {
    let mut seat = MapSeat::at_time(HeroId::MARS, 176);
    let pool = seat.unit_of(UnitKind::LotusPool, |_| true);
    seat.visit(pool.pos + Vec2::from_ints(260, 0));
    seat.forget();
    let taken = seat.until(600, |s| s.heard_count("LotusPool.Target") > 0);
    let pool_missing = missing_events(&seat, &[("LotusPool.Channel", 1), ("LotusPool.Target", 1)]);

    let gate = seat.unit_of(UnitKind::TwinGate, |_| true);
    seat.visit(gate.pos + Vec2::from_ints(260, 0));
    seat.forget();
    seat.ear.order(Action::Follow(gate.id));
    let came = seat.until(300, |s| s.heard_count("TwinGate.Teleport.Appear") > 0);
    seat.step(5);
    let gate_missing = missing_events(
        &seat,
        &[
            ("TwinGate.Channel", 1),
            ("TwinGate.Teleport.Appear", 1),
            ("TwinGate.Channel.End", 1),
        ],
    );
    expect(
        (
            taken,
            came,
            seat.ear.peak > LOUD_FLOOR,
            [pool_missing, gate_missing].concat(),
        ),
        Expected::contract(
            "both Lotus Pool and Twin Gate play every start, arrival, and end cue aloud",
            (true, true, true, Vec::<String>::new()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G13-018: Wisdom Shrine plays legacy Shrine.Cast instead of xp_fountain.channel and Rune.XP"]
fn a_wisdom_shrine_sounds_as_it_does_in_matches_while_a_hero_is_seen_in_it() {
    let mut seat = MapSeat::at_time(HeroId::MARS, 417);
    let shrine = seat.unit_of(UnitKind::Shrine, |_| true);
    let is_ready = |seat: &mut MapSeat| {
        seat.view()
            .units
            .into_iter()
            .find(|u| u.id == shrine.id)
            .and_then(|u| u.objective_ready)
            .is_some_and(|ready| ready.radiant)
    };
    seat.visit(shrine.pos + Vec2::from_ints(900, 0));
    let became_ready = seat.until(300, is_ready);
    seat.step(60);
    seat.visit(shrine.pos + Vec2::from_ints(100, 0));
    seat.forget();
    let is_taken = seat.until(400, |s| !is_ready(s));
    seat.step(15);
    let missing = missing_events(&seat, &[("xp_fountain.channel", 1), ("Rune.XP", 1)]);
    expect(
        (
            became_ready,
            is_taken,
            seat.ear.peak > LOUD_FLOOR,
            missing,
            seat.heard_count("Shrine.Cast"),
        ),
        Expected::contract(
            "taking a Wisdom Shrine plays xp_fountain.channel and Rune.XP aloud and never legacy Shrine.Cast",
            (true, true, true, Vec::<String>::new(), 0),
        ),
    );
}
