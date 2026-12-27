//! What the server tells of the map, its objectives and the things on it, one change at a time in
//! a seat where nothing else goes on.
use super::{
    INTERFACE, SPEECH, calls,
    duel::{beside, first_seen},
    ear::{Ear, FRAME_NANOS},
    names,
};
use dotaoss_proto::{
    ActionPhaseView, Audience, Body, EffectId, EffectView, EntityId, EventKind, Heard, HeroId,
    Inflictor, ItemId, Line, LootView, LotusTier, ObjectiveKind, Ping, PingAt, PingKind, RadarView,
    RuneKind, ServerMsg, SideRecord, SlotId, Speaker, Team, TeleportView, Ticks, UnitActionPhase,
    UnitKind, UnitTemplateId, UnitView, WorldView,
};
use gemdota2_audio::AudioGains;
use gemdota2_testkit::{Expected, expect};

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
        let struck = EventKind::ItemProc {
            item: item("item_greater_crit"),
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
        gold: 0,
        bounty: Some(200),
        assists: 0,
        awards: None,
        credited_hero: Some(Box::new(by)),
        bounty_gross: Some(200),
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
        let pose = EventKind::UnitDeathPose {
            unit,
            at: beside(&stage.hero, 150, 150),
            facing: stage.hero.facing,
            audience: None,
        };
        let died = EventKind::Died {
            unit,
            killer: None,
            denied: false,
            gold: 0,
            bounty: None,
            assists: 0,
            awards: None,
            credited_hero: None,
            bounty_gross: None,
        };
        heard.push(stage.raised([died, pose], 30));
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
        id: EffectId::ILLUSION,
        ticks_left: None,
        stacks: None,
        caster: None,
        inflictor: Some(Inflictor::Item(item("item_smoke_of_deceit"))),
        ticks_total: None,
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
    for unit in stage.view().units.iter_mut() {
        if creeps.contains(&unit.id) {
            unit.action_phase = Some(ActionPhaseView {
                phase: UnitActionPhase::AttackWindup,
                elapsed: Ticks::ZERO,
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
