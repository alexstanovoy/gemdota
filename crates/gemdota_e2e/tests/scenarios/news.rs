//! What the feed and the chat tell of a match besides its kills, from what the server itself did.
use super::{
    deterministic_capture::native_harness,
    hud_facts::Seated,
    hud_heroes::{expect_that, panel},
    hud_match::pack_of,
    hud_watchers::{tell, watch_on},
    screen::{Screen, at},
    squads::own_hero,
};
use dotaoss_proto::{
    Cheat, CheatGold, EntityId, EventKind, HeroId, ItemId, ItemSlot, ItemView, ObjectiveKind,
    RadarView, RuneKind, SlotId, Target, Team, Ticks, UnitKind, UnitTemplateId, UnitView, Vec2,
    WorldView,
};
use gemdota_engine::api::{
    Action, AegisFate, ClientApp, Control, Input, KillParty, KillPartyKind, News, NewsRecord,
    Perspective, Phase, RuneFate, Tick,
};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client, Expected, Server, expect};
use std::collections::VecDeque;

/// Ticks in which an order is carried out where the hero stands.
const DONE: u32 = 45;

/// A place in the river that a rune of the cheat comes to.
fn rune_spot() -> Vec2 {
    dotaoss_core::map_of(dotaoss_core::DOTA_ID).rune_spots[0].at
}

/// Two players of a match on the whole map, and the ticks before which something was done.
struct Play {
    players: [Client; 2],
    done: Vec<(&'static str, u32)>,
}

impl Play {
    fn pass(&mut self, ticks: u32) {
        let [radiant, dire] = &mut self.players;
        for _ in 0..ticks {
            Client::step(radiant, dire);
        }
    }

    fn order(&mut self, player: usize, action: Action) {
        let client = &mut self.players[player];
        let seen = client.frame().presented();
        client.act(Input::Play(seen, action));
    }

    fn cheat(&mut self, player: usize, cheat: Cheat) {
        self.order(player, Action::Setup(cheat));
        self.pass(2);
    }

    /// Does what is told of as `what`.
    fn deed(&mut self, what: &'static str, player: usize, action: Action) {
        let tick = self.players[0].frame().header().tick;
        self.done.push((what, tick));
        self.order(player, action);
        self.pass(DONE);
    }

    fn view(&mut self) -> WorldView {
        self.players[0].frame().snapshot().clone()
    }

    /// The hero of Radiant goes where a rune of this kind has just come.
    fn rune(&mut self, kind: RuneKind) -> EntityId {
        let mut at = rune_spot();
        at.x += dotaoss_proto::Fixed::from_int(-120);
        self.cheat(0, Cheat::Teleport { at });
        let at = rune_spot();
        self.cheat(0, Cheat::SpawnRune { kind, at });
        self.pass(4);
        let runes = self.view().runes;
        let rune = runes.iter().find(|rune| rune.kind == kind);
        rune.expect("a rune in sight").id
    }
}

fn item(key: &str) -> ItemId {
    dotaoss_core::item_by_key(key).expect("a stock item")
}

/// The deeds of both players, one after another.
fn play(play: &mut Play) {
    play.cheat(0, Cheat::StartGame);
    play.cheat(0, Cheat::CreepSpawning { on: false });
    // Neither Glyph nor Scan waits for its first charge.
    play.cheat(0, Cheat::Refresh);
    for player in [0, 1] {
        play.cheat(
            player,
            Cheat::Gold {
                amount: CheatGold::of::<20_000>(),
            },
        );
        play.cheat(player, Cheat::Levels { count: 24 });
    }
    play.pass(DONE);
    play.deed("glyph", 0, Action::Glyph);
    play.deed("scan", 1, Action::Scan(rune_spot()));
    let rune = play.rune(RuneKind::Bounty);
    play.deed("bounty", 0, Action::Take(rune));
    let bottle = item("item_bottle");
    play.cheat(0, Cheat::Item { item: bottle });
    let rune = play.rune(RuneKind::Haste);
    play.deed("bottled", 0, Action::Take(rune));
    let rune = play.rune(RuneKind::Regeneration);
    play.deed("denied rune", 0, Action::Attack(Target::Unit(rune)));
    play.deed("fallen by itself", 1, Action::Setup(Cheat::Suicide));
    play.deed("buyback", 1, Action::Buyback);
    aegis(play);
    denied_tower(play);
    felled_ward(play);
}

/// Roshan falls to Radiant, whose hero takes the Aegis.
fn aegis(play: &mut Play) {
    let at = dotaoss_core::ROSHAN_DAY_PIT;
    play.cheat(0, Cheat::Teleport { at });
    play.pass(4);
    let units = play.view().units;
    let roshan = units.iter().find(|unit| unit.kind == UnitKind::Roshan);
    let target = Target::Unit(roshan.expect("Roshan in sight").id);
    play.deed("roshan", 0, Action::Setup(Cheat::Destroy { target }));
    let loot = play.view().loot;
    let aegis = loot.iter().find(|loot| loot.item == ItemId::AEGIS);
    let aegis = aegis.expect("the Aegis on the ground").id;
    play.deed("aegis", 0, Action::Take(aegis));
}

/// A tower of Radiant falls to its own hero.
fn denied_tower(play: &mut Play) {
    let units = play.view().units;
    let is_own = |unit: &&UnitView| unit.kind == UnitKind::Tower && unit.team == Team::Radiant;
    let target = Target::Unit(units.iter().find(is_own).expect("an own tower").id);
    let destroy = Action::Setup(Cheat::Destroy { target });
    play.deed("denied tower", 0, destroy);
}

/// A ward of Dire falls to the hero of Radiant, who sees it with a gem.
fn felled_ward(play: &mut Play) {
    let at = rune_spot();
    let gem = item("item_gem");
    let ward = item("item_ward_observer");
    for (player, item) in [(0, gem), (1, ward)] {
        play.cheat(player, Cheat::Teleport { at });
        play.cheat(player, Cheat::Item { item });
    }
    play.pass(DONE);
    let hero = play.players[1].frame().snapshot().clone();
    let hero = hero.units.iter();
    let mut lina = hero.filter(|unit| unit.hero == Some(HeroId::LINA));
    let held = &lina.next().expect("the own hero").items;
    let is_ward = |held: &Option<ItemView>| held.as_ref().is_some_and(|held| held.id == ward);
    let slot = held.iter().position(is_ward).expect("a ward in the bag");
    let slot = ItemSlot::new(slot as u8).expect("a slot");
    play.order(1, Action::Use(slot, Target::Pos(at)));
    play.pass(DONE);
    let units = play.view().units;
    let ward = units.iter().find(|unit| unit.kind == UnitKind::Ward);
    let target = Target::Unit(ward.expect("the ward in sight").id);
    let destroy = Action::Setup(Cheat::Destroy { target });
    play.deed("felled ward", 0, destroy);
}

/// The recording of the deeds and when each of them was done.
fn recorded() -> (Vec<u8>, Vec<(&'static str, u32)>) {
    let scratch = Scratch::new("news");
    let path = scratch.join("match.drp");
    let done = {
        let server = Server::match_cheats_recording(path.clone());
        let players = server.playing([HeroId::AXE, HeroId::LINA]);
        let mut told = Play {
            players,
            done: Vec::new(),
        };
        play(&mut told);
        let [radiant, dire] = &mut told.players;
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        told.done
    };
    (std::fs::read(&path).expect("a recording"), done)
}

/// A match on the whole map whose ticks are told by hand, from what a server told of its first.
struct Told {
    app: ClientApp<SyntheticSession>,
    now: u64,
    view: WorldView,
}

impl Told {
    /// Seen by a spectator of a match of Axe, who is of Radiant, against Lina.
    fn new() -> Self {
        let server = Server::solo_cheats_with_spectators();
        let mut axe = server.connect("left");
        axe.until("a seat", |app| app.lobby().slot.is_some());
        let mut spectator = server.connect_spectator("observer");
        spectator.until("the lobby", |app| app.phase() == Phase::Lobby);
        let mut lina = server.connect("right");
        for (client, hero) in [(&mut axe, HeroId::AXE), (&mut lina, HeroId::LINA)] {
            client.until("the draft", |app| app.phase() == Phase::Selecting);
            client.act(Input::LockIn(hero));
        }
        for client in [&mut axe, &mut lina, &mut spectator] {
            client.until("the match", |app| app.phase() == Phase::Playing);
        }
        let rate = spectator.app().rate().expect("a rate");
        let view = spectator.frame().snapshot().clone();
        let session = SyntheticSession::live_spectator(rate, 1);
        Self {
            app: start_app(session, at(0)),
            now: 0,
            view,
        }
    }

    /// What the next tick makes news of, with these events and changes.
    fn tick(&mut self, events: Vec<EventKind>, change: impl FnOnce(&mut WorldView)) -> Vec<News> {
        change(&mut self.view);
        self.now += 100_000_000;
        self.view.tick = Tick::new(self.view.tick.index() + 1);
        self.view.clock.game += 1;
        let now = at(self.now);
        ingest_tick(&mut self.app, now, self.view.clone(), events, |_| {}).expect("a tick");
        let news = self.app.snapshot(now).news.iter();
        let news = news.filter(|record| record.at == now);
        news.map(|record| record.news.clone()).collect()
    }

    fn hero(&self, slot: u8) -> EntityId {
        let player = &self.view.players[usize::from(slot)];
        player.unit.expect("a hero that is alive")
    }

    fn party(&self, slot: u8) -> KillParty {
        let seat = SlotId::new(slot).expect("a seat");
        let player = &self.view.players[usize::from(slot)];
        KillParty {
            seat: Some(seat),
            hero: Some(player.hero),
            kind: KillPartyKind::Hero {
                name: format!("Player {}", slot + 1),
            },
            team: Some(player.team),
        }
    }
}

#[test]
fn a_glyph_a_scan_and_a_courier_are_news_once_and_never_ahead_of_the_first_tick() {
    let mut told = Told::new();
    let glyph =
        |ticks: u32| move |view: &mut WorldView| view.glyphs[0].active_for = Ticks::new(ticks);
    let scan = |count: usize| {
        move |view: &mut WorldView| {
            let radar = RadarView {
                at: Vec2::from_ints(0, 0),
                ticks_left: Ticks::new(60),
                found: false,
            };
            view.scans[1].radars = vec![radar; count];
        }
    };
    let courier = |left: Option<u32>| {
        move |view: &mut WorldView| {
            let own = view.players[0].own.as_mut().expect("the own player");
            own.courier_respawn_left = left.map(Ticks::new);
        }
    };
    let nothing: Vec<News> = Vec::new();
    // It began before anybody looked.
    let seen = [
        told.tick(Vec::new(), glyph(90)),
        told.tick(Vec::new(), glyph(89)),
        told.tick(Vec::new(), glyph(210)),
        told.tick(Vec::new(), glyph(0)),
        told.tick(Vec::new(), scan(1)),
        told.tick(Vec::new(), scan(1)),
        told.tick(Vec::new(), scan(0)),
        told.tick(Vec::new(), courier(Some(30))),
        told.tick(Vec::new(), courier(None)),
        told.tick(Vec::new(), courier(None)),
    ];
    let sides = [Team::Radiant, Team::Dire];
    expect(
        told.view.scans[1].team,
        Expected::self_check("the second row is of Dire", sides[1]),
    );
    expect(
        seen,
        Expected::contract(
            "each is told as it begins",
            [
                nothing.clone(),
                nothing.clone(),
                vec![News::Glyph(sides[0])],
                nothing.clone(),
                vec![News::Scan(sides[1])],
                nothing.clone(),
                nothing.clone(),
                nothing.clone(),
                vec![News::CourierBack(sides[0])],
                nothing,
            ],
        ),
    );
}

#[test]
fn a_rune_is_news_of_whoever_used_it_kept_it_or_denied_it() {
    let mut told = Told::new();
    let [axe, lina] = [0, 1].map(|slot| told.hero(slot));
    let [by_axe, by_lina] = [0, 1].map(|slot| told.party(slot));
    let at = Vec2::from_ints(0, 0);
    let rune = |by: &KillParty, kind, fate, gold| News::Rune {
        by: by.clone(),
        kind,
        fate,
        gold,
    };
    let runes = told.tick(
        vec![
            EventKind::RuneActivated {
                unit: axe,
                kind: RuneKind::Bounty,
                bottled: false,
                gold: Some(40),
            },
            EventKind::RuneBottled {
                unit: lina,
                kind: RuneKind::Haste,
            },
            EventKind::RuneDenied {
                unit: lina,
                kind: RuneKind::Water,
                at,
                team: Team::Dire,
            },
        ],
        |_| {},
    );
    expect(
        runes,
        Expected::contract(
            "a rune that was used, one kept and one denied",
            vec![
                rune(&by_axe, RuneKind::Bounty, RuneFate::Activated, Some(40)),
                rune(&by_lina, RuneKind::Haste, RuneFate::Bottled, None),
                rune(&by_lina, RuneKind::Water, RuneFate::Denied, None),
            ],
        ),
    );
}

#[test]
fn the_aegis_is_snatched_by_the_side_that_did_not_fell_roshan() {
    let mut told = Told::new();
    let axe = told.hero(0);
    let [by_axe, by_lina] = [0, 1].map(|slot| told.party(slot));
    let taken = |slot, team| EventKind::ItemTaken {
        item: ItemId::AEGIS,
        by: SlotId::new(slot).expect("a seat"),
        team,
    };
    let fell = EventKind::BossFell {
        objective: ObjectiveKind::Roshan,
        team: Some(Team::Radiant),
        killer: Some(axe),
    };
    let denied = EventKind::ItemDestroyed {
        item: ItemId::AEGIS,
        by: Some(SlotId::of::<0>()),
        team: Team::Radiant,
    };
    let events = vec![fell, taken(0, Team::Radiant), taken(1, Team::Dire), denied];
    let aegis = told.tick(events, |_| {});
    let of = |by: &KillParty, fate| News::Aegis {
        by: by.clone(),
        fate,
    };
    expect(
        aegis,
        Expected::contract(
            "one took it, one snatched it and one denied it",
            vec![
                of(&by_axe, AegisFate::Taken),
                of(&by_lina, AegisFate::Snatched),
                of(&by_axe, AegisFate::Denied),
            ],
        ),
    );
}

/// What Dire and its hero do in one busy tick.
fn deeds_of_dire([axe, lina]: [EntityId; 2]) -> Vec<EventKind> {
    let at = Vec2::from_ints(0, 0);
    let team = Team::Dire;
    let died = |unit, killer| EventKind::Died {
        unit,
        killer,
        denied: true,
        assists: 0,
        credited_hero: None,
        pose: None,
        audience: None,
    };
    let placed = |key| EventKind::ItemPlaced {
        item: item(key),
        team,
        at,
    };
    vec![
        EventKind::BoughtBack {
            slot: SlotId::of::<1>(),
        },
        EventKind::ShrineActivated {
            unit: lina,
            team,
            xp: 280,
            by: Some(lina),
        },
        EventKind::BossFell {
            objective: ObjectiveKind::Tormentor,
            team: Some(team),
            killer: Some(lina),
        },
        EventKind::BossRoared {
            objective: ObjectiveKind::Roshan,
            team,
        },
        placed("item_roshans_banner"),
        // Of nothing else that is put somewhere the feed tells.
        placed("item_ward_sentry"),
        EventKind::Captured {
            unit: lina,
            team,
            by: Some(lina),
        },
        died(axe, Some(lina)),
        died(lina, Some(lina)),
    ]
}

#[test]
fn what_a_side_does_as_one_is_news_of_that_side_and_no_kill() {
    let mut told = Told::new();
    let heroes = [0, 1].map(|slot| told.hero(slot));
    let [by_axe, by_lina] = [0, 1].map(|slot| told.party(slot));
    let team = Team::Dire;
    let news = told.tick(deeds_of_dire(heroes), |_| {});
    let told_of = vec![
        News::BoughtBack(by_lina.clone()),
        News::Wisdom {
            by: by_lina.clone(),
            experience: 280,
        },
        News::TormentorFell(team),
        News::RoshanRoared(team),
        News::BannerPlanted(team),
        News::OutpostCaptured(team),
        News::Denied {
            by: Some(by_lina.clone()),
            fallen: by_axe,
        },
        News::Denied {
            by: None,
            fallen: by_lina,
        },
    ];
    expect(
        news,
        Expected::contract("each with its side or its hero", told_of),
    );
    let now = self::at(told.now);
    expect(
        told.app.snapshot(now).kills.len(),
        Expected::contract("and none of them is a kill", 0),
    );
}

#[test]
fn a_jump_in_a_recording_leaves_no_news_of_the_time_before_it() {
    let mut told = Told::new();
    let rate = told.app.rate().expect("a rate");
    let last = Tick::new(told.view.tick.index() + 1000);
    let session = SyntheticSession::recorded(rate, Perspective::Spectator, 1, Tick::new(1), last);
    told.app = start_app(session, at(0));
    let bought = || {
        vec![EventKind::BoughtBack {
            slot: SlotId::of::<1>(),
        }]
    };
    let before = told.tick(bought(), |_| {}).len();
    let goal = told.view.tick.index() + 50;
    let now = at(told.now);
    let seek = Input::Transport(Control::Seek(Tick::new(goal)));
    told.app.push_input(now, seek).expect("a jump");
    told.app.advance_to(now, |_| {}).expect("a jump");
    let left = told.app.snapshot(now).news.len();
    let on_the_way = told.tick(bought(), |view| view.tick = Tick::new(goal - 20));
    let there = told.tick(bought(), |view| view.tick = Tick::new(goal - 1));
    expect(
        (before, left, on_the_way.len(), there.len()),
        Expected::contract("only what is watched is told", (1, 0, 0, 1)),
    );
}

/// What the feed of a player has by now: who fell, and what fell to its own side.
fn fallen(client: &mut Client) -> (Vec<KillPartyKind>, Vec<KillPartyKind>) {
    let now = client.now();
    let seen = client.app().snapshot(now);
    let kills = seen.kills.iter().map(|kill| kill.victim.kind.clone());
    let denied = seen.news.iter().filter_map(|record| match &record.news {
        News::Denied { fallen, .. } => Some(fallen.kind.clone()),
        _ => None,
    });
    (kills.collect(), denied.collect())
}

/// The server has both off the map by the end of the tick on which they fall.
#[test]
fn a_denied_tower_and_a_felled_ward_are_told_to_both_sides_by_the_match_itself() {
    let server = Server::match_cheats();
    let players = server.playing([HeroId::AXE, HeroId::LINA]);
    let mut play = Play {
        players,
        done: Vec::new(),
    };
    play.cheat(0, Cheat::StartGame);
    play.cheat(0, Cheat::CreepSpawning { on: false });
    play.pass(DONE);
    denied_tower(&mut play);
    felled_ward(&mut play);
    let ward = UnitTemplateId::of_key("npc_dota_observer_wards");
    let kills = vec![KillPartyKind::Ward {
        team: Team::Dire,
        template: ward.expect("a stock unit"),
    }];
    let denied = vec![KillPartyKind::Tower {
        team: Team::Radiant,
        tier: Some(1),
    }];
    expect(
        play.players.each_mut().map(fallen),
        Expected::contract(
            "both sides hear of the ward and of the tower, once each",
            [(kills.clone(), denied.clone()), (kills, denied)],
        ),
    );
}

impl Told {
    /// A unit of Dire that the match counts among the wards.
    fn stand(&mut self, index: u32, template: &str) -> EntityId {
        let id = EntityId::new(index, 1);
        let any = self.view.units[0].clone();
        self.view.units.push(UnitView {
            id,
            kind: UnitKind::Ward,
            team: Team::Dire,
            hero: None,
            owner: None,
            template: Some(UnitTemplateId::of_key(template).expect(template)),
            ..any
        });
        id
    }

    /// The hero of Radiant brings a unit down, which is off the map by then. How many kills the
    /// feed has.
    fn bring_down(&mut self, unit: EntityId) -> usize {
        let died = EventKind::Died {
            unit,
            killer: Some(self.hero(0)),
            denied: false,
            assists: 0,
            credited_hero: None,
            pose: None,
            audience: None,
        };
        self.tick(vec![died], |view| {
            view.units.retain(|seen| seen.id != unit);
        });
        self.app.snapshot(self::at(self.now)).kills.len()
    }
}

#[test]
fn of_all_that_a_match_counts_among_the_wards_only_those_that_see_are_told_of() {
    let mut told = Told::new();
    let keys = [
        "npc_dota_techies_land_mine",
        "npc_dota_observer_wards",
        "npc_dota_shadow_shaman_ward_1",
        "npc_dota_sentry_wards",
    ];
    let mut indices = 5_000..;
    let kills = keys.map(|key| {
        let unit = told.stand(indices.next().expect("a number"), key);
        told.tick(Vec::new(), |_| {});
        // It is out of sight for a while before it falls.
        told.tick(Vec::new(), |view| view.units.retain(|seen| seen.id != unit));
        told.bring_down(unit)
    });
    expect(
        kills,
        Expected::contract("a mine and a serpent are no news", [0, 1, 1, 2]),
    );
}

#[test]
fn whoever_paused_stays_in_the_chat_however_much_the_feed_tells_after_it() {
    let mut told = Told::new();
    let axe = told.hero(0);
    let bought = EventKind::BoughtBack {
        slot: SlotId::of::<1>(),
    };
    let rune = || EventKind::RuneActivated {
        unit: axe,
        kind: RuneKind::Water,
        bottled: false,
        gold: None,
    };
    told.tick(vec![bought], |_| {});
    for _ in 0..40 {
        told.tick(vec![rune()], |_| {});
    }
    let seen = told.app.snapshot(at(told.now));
    let is_bought = |news: &News| matches!(news, News::BoughtBack(_));
    let count = |told: &VecDeque<NewsRecord>| {
        let told = told.iter().filter(|record| is_bought(&record.news));
        told.count()
    };
    expect(
        (count(seen.news), count(seen.deeds)),
        Expected::contract("it has left the feed, and not the chat", (0, 1)),
    );
}

/// The line that tells of it is that of a rune, with a place for its picture.
#[test]
fn a_shrine_of_wisdom_has_its_picture_in_the_feed_as_any_rune() {
    let _gpu = super::gpu_permit();
    let mut seat = Seated::new();
    let axe = own_hero(&seat.screen);
    let shrine = EventKind::ShrineActivated {
        unit: axe,
        team: Team::Radiant,
        xp: 280,
        by: Some(axe),
    };
    seat.happens(vec![shrine]);
    seat.screen.save("news_wisdom");
    let ui = seat.screen.ui();
    let manager = panel(ui, &["combat_events", "ToastManager"]);
    let pictures = ui.descendants(manager).expect("the feed").iter();
    let pictures = pictures.filter(|piece| piece.name.as_deref() == Some("RuneIcon"));
    let shown = pictures.filter(|piece| piece.geometry.visible && piece.image.is_some());
    let rows = rows(&seat.screen);
    expect(
        (rows.len(), shown.count()),
        Expected::contract("one row with its picture", (1, 1)),
    );
    let words = "Shrine of Wisdom ( 280 XP)";
    expect_that(&rows, rows[0].ends_with(words), words);
}

/// The words of each row of the feed, as they are read from the left.
fn rows(screen: &Screen) -> Vec<String> {
    let ui = screen.ui();
    let manager = panel(ui, &["combat_events", "ToastManager"]);
    let rows = ui.descendants(manager).expect("the feed").iter();
    let rows = rows.filter(|row| row.kind == "DOTACombatEventRow" && row.geometry.visible);
    rows.map(|row| {
        let pieces = ui.descendants(row.id).expect("a row").iter();
        let mut words: Vec<_> = pieces
            .filter(|piece| piece.geometry.visible && piece.kind == "TextRun")
            .collect();
        words.sort_by_key(|piece| piece.geometry.bounds().origin[0]);
        let words = words.iter().filter_map(|piece| piece.text.as_deref());
        words.collect::<Vec<_>>().join(" ")
    })
    .collect()
}

#[test]
fn the_feed_tells_what_both_sides_do_besides_killing() {
    let (replay, done) = recorded();
    let pack = pack_of(native_harness(), "news", &replay);
    let _gpu = super::gpu_permit();
    let mut screen = watch_on(&pack, replay);
    let told = done.iter().map(|&(what, tick)| {
        tell(&mut screen, Input::Transport(Control::Pause), 0);
        let before = Control::Seek(Tick::new(tick - 5));
        tell(&mut screen, Input::Transport(before), 40);
        tell(&mut screen, Input::Transport(Control::Resume), 105);
        screen.save(&format!("news_{}", what.replace(' ', "_")));
        (what, rows(&screen))
    });
    let told: Vec<_> = told.collect();
    let words = [
        ("glyph", "Radiant structures fortified"),
        ("scan", "The Dire Scan"),
        ("bounty", "Bounty rune"),
        ("bottled", "bottled Haste rune"),
        ("denied rune", "denied Regeneration rune"),
        ("fallen by itself", "Denied"),
        ("buyback", "bought back"),
        ("roshan", "Roshan"),
        ("aegis", "Aegis of the Immortal"),
        ("denied tower", "Tower"),
        ("felled ward", "Observer Ward"),
    ];
    for ((what, rows), (of, words)) in told.iter().zip(words) {
        expect(*what, Expected::self_check("the deeds are in order", of));
        let is_told = rows.iter().filter(|row| row.contains(words)).count();
        expect_that(rows, is_told == 1, words);
    }
    expect(told.len(), Expected::self_check("every deed", words.len()));
}

struct ChapterFeed {
    replay: Vec<u8>,
    chapters: Vec<(&'static str, u32)>,
}

fn chapter_feed() -> &'static ChapterFeed {
    use dotaoss_proto::{CheatGameTime, CheatHitDamage, DamageKind};
    use std::sync::OnceLock;
    static FEED: OnceLock<ChapterFeed> = OnceLock::new();
    FEED.get_or_init(|| {
        let scratch = Scratch::new("news_chapters");
        let path = scratch.join("match.drp");
        let chapters = {
            let server = Server::match_cheats_recording(path.clone());
            let mut seats = server.playing([
                super::hud_heroes::hero("silencer"),
                super::hud_heroes::hero("shredder"),
            ]);
            let mut chapters = Vec::new();
            let wait = |seats: &mut [Client; 2], ticks: usize| {
                let [r, d] = seats;
                for _ in 0..ticks {
                    Client::step(r, d);
                }
            };
            let act = |seats: &mut [Client; 2], seat: usize, action: Action| {
                let seen = seats[seat].frame().presented();
                drop(seats[seat].try_act(Input::Play(seen, action)));
                wait(seats, 3);
            };
            let setup = |seats: &mut [Client; 2], seat: usize, cheat: Cheat| {
                act(seats, seat, Action::Setup(cheat));
            };
            let find = |seats: &mut [Client; 2], pred: &dyn Fn(&UnitView) -> bool| {
                seats[0]
                    .frame()
                    .snapshot()
                    .units
                    .iter()
                    .find(|u| pred(u))
                    .cloned()
            };
            let strike = |seats: &mut [Client; 2], target: EntityId| {
                setup(
                    seats,
                    0,
                    Cheat::Hit {
                        target: Target::Unit(target),
                        amount: CheatHitDamage::new(90_000).expect("damage"),
                        kind: DamageKind::Pure,
                        attributed: true,
                    },
                );
            };
            setup(&mut seats, 0, Cheat::CreepSpawning { on: false });
            setup(&mut seats, 0, Cheat::AllVision { on: true });
            setup(&mut seats, 0, Cheat::StartGame);
            setup(
                &mut seats,
                0,
                Cheat::SetGameTime {
                    seconds: CheatGameTime::new(6 * 60).expect("game time"),
                },
            );
            for seat in [0, 1] {
                setup(&mut seats, seat, Cheat::Levels { count: 11 });
                setup(
                    &mut seats,
                    seat,
                    Cheat::Gold {
                        amount: CheatGold::of::<20_000>(),
                    },
                );
            }

            wait(&mut seats, 200);
            chapters.push(("first_blood", seats[0].frame().header().tick));
            let foe = find(&mut seats, &|u| u.team == Team::Dire && u.hero.is_some())
                .expect("Dire hero")
                .id;
            strike(&mut seats, foe);

            wait(&mut seats, 200);
            chapters.push(("tower", seats[0].frame().header().tick));
            if let Some(t1) = find(&mut seats, &|u| {
                u.template.and_then(|t| t.key()) == Some("npc_dota_badguys_tower1_mid")
            }) {
                strike(&mut seats, t1.id);
            }

            if let Some(t2) = find(&mut seats, &|u| {
                u.template.and_then(|t| t.key()) == Some("npc_dota_badguys_tower2_mid")
            }) {
                strike(&mut seats, t2.id);
            }
            wait(&mut seats, 200);
            chapters.push(("outpost", seats[0].frame().header().tick));
            if let Some(outpost) = find(&mut seats, &|u| {
                u.kind == UnitKind::Outpost && u.team == Team::Dire
            }) {
                let near =
                    Vec2::from_ints(outpost.pos.x.to_int() - 200, outpost.pos.y.to_int() - 200);
                setup(&mut seats, 0, Cheat::Teleport { at: near });
                wait(&mut seats, 10);
                act(&mut seats, 0, Action::Attack(Target::Unit(outpost.id)));
                wait(&mut seats, 60);
            }

            setup(&mut seats, 0, Cheat::Invulnerable { on: true });
            setup(
                &mut seats,
                0,
                Cheat::SetGameTime {
                    seconds: CheatGameTime::new(20 * 60 + 10).expect("20m"),
                },
            );
            for night in [true, false] {
                setup(&mut seats, 0, Cheat::TimeOfDay { night });
            }
            let chasm = dotaoss_core::TORMENTOR_DAY_CHASM;
            setup(
                &mut seats,
                0,
                Cheat::Teleport {
                    at: Vec2::from_ints(chasm.x.to_int() - 550, chasm.y.to_int()),
                },
            );
            wait(&mut seats, 200);
            chapters.push(("tormentor", seats[0].frame().header().tick));
            if let Some(tormentor) = find(&mut seats, &|u| u.kind == UnitKind::Tormentor) {
                strike(&mut seats, tormentor.id);
            }
            wait(&mut seats, 200);

            let [mut radiant, mut dire] = seats;
            radiant.act(Input::Leave);
            dire.act(Input::EndTurn);
            radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
            chapters
        };
        ChapterFeed {
            replay: std::fs::read(&path).expect("read news chapters replay"),
            chapters,
        }
    })
}

#[derive(Debug)]
struct FeedRow {
    says: String,
    is_ours: bool,
    is_theirs: bool,
}

fn watch_chapter(chapter: &str, ticks: usize) -> (Screen, Vec<FeedRow>) {
    let feed = chapter_feed();
    let (_, tick) = feed
        .chapters
        .iter()
        .find(|(name, _)| *name == chapter)
        .expect("recorded chapter");
    let session = gemdota_feed::Match::recording(
        feed.replay.clone(),
        at(0),
        Perspective::Team(Team::Radiant),
    )
    .expect("recording session");
    let mut screen = Screen::of(session, super::hud_heroes::roster_pack(), [1920, 1080]);
    for _ in 0..600 {
        screen.settle();
        if screen.presenter.is_presenting_match_hud() {
            break;
        }
    }
    screen.listen();
    tell(&mut screen, Input::Transport(Control::Pause), 0);
    tell(
        &mut screen,
        Input::Transport(Control::Seek(Tick::new(tick.saturating_sub(5)))),
        30,
    );
    screen.forget();
    tell(&mut screen, Input::Transport(Control::Resume), 0);
    super::hud_heroes::step_ticks(&mut screen, ticks);
    let ui = screen.ui();
    let feed_root = panel(ui, &["combat_events"]);
    let rows: Vec<FeedRow> = ui
        .descendants(feed_root)
        .expect("combat_events descendants")
        .iter()
        .filter(|row| row.kind == "DOTACombatEventRow" && row.geometry.visible)
        .map(|row| {
            let mut parts: Vec<_> = ui
                .descendants(row.id)
                .expect("row parts")
                .iter()
                .filter(|p| p.geometry.visible && p.kind == "TextRun")
                .collect();
            parts.sort_by_key(|p| p.geometry.bounds().origin[0]);
            let says = parts
                .iter()
                .filter_map(|p| p.text.as_deref())
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            FeedRow {
                says,
                is_ours: row.classes.iter().any(|c| c == "AllyEvent"),
                is_theirs: row.classes.iter().any(|c| c == "EnemyEvent"),
            }
        })
        .collect();
    (screen, rows)
}

#[test]
fn a_first_blood_is_told_and_called_out() {
    let _gpu = super::gpu_permit();
    let (screen, rows) = watch_chapter("first_blood", 60);
    let heard = screen.heard("announcer_killing_spree_announcer_1stblood_01");
    expect_that(
        (heard, screen.peak()),
        heard > 0 && screen.peak() > 0.05,
        "first blood announcer line is heard",
    );
    expect_that(
        &rows,
        rows.iter().any(|row| row.says.contains("right")),
        "the combat feed row tells of first blood",
    );
}

#[test]
#[ignore = "red: GD-G19-044: the top banner does not announce who drew first blood"]
fn a_first_blood_banner_tells_who_drew_first_blood() {
    use super::hud_heroes::texts;
    let _gpu = super::gpu_permit();
    let (screen, _rows) = watch_chapter("first_blood", 60);
    let hud_lines: Vec<String> = texts(screen.ui(), &[])
        .into_iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    expect_that(
        &hud_lines,
        hud_lines
            .iter()
            .any(|line| line.contains("left drew first blood by killing right")),
        "the top banner announces 'left drew first blood by killing right'",
    );
}

#[test]
fn the_fall_of_a_tormentor_is_told_in_the_feed() {
    let _gpu = super::gpu_permit();
    let (screen, rows) = watch_chapter("tormentor", 60);
    let heard = screen.heard("Miniboss.Tormenter.Death");
    expect_that(
        (heard, screen.peak()),
        heard > 0 && screen.peak() > 0.05,
        "Tormentor death is heard",
    );
    expect_that(
        &rows,
        rows.iter().any(|row| row.says.contains("tormentor")),
        "the feed tells that a Tormentor fell",
    );
}

#[test]
fn an_outpost_that_our_side_takes_is_painted_as_ours() {
    let _gpu = super::gpu_permit();
    let (screen, rows) = watch_chapter("outpost", 250);
    let heard = screen.heard("Outpost.Captured");
    expect(
        (heard, screen.peak() > 0.05),
        Expected::contract("Outpost capture is heard once", (1, true)),
    );
    let row = rows.iter().find(|row| row.says.contains("outpost"));
    let row = row.expect("the feed tells of the outpost");
    expect_that(
        row,
        row.is_ours && !row.is_theirs,
        "allied outpost capture is painted as AllyEvent",
    );
}

#[test]
#[ignore = "red: GD-G19-016: a side that kills is called \"Dire\", and its shared gold is not told"]
fn a_side_that_kills_is_named_as_in_the_game() {
    use super::{
        duel::Duel,
        hud_heroes::{hero, texts},
    };
    use dotaoss_proto::{CheatHp, CheatVitals};
    let mut duel = Duel::against(hero("silencer"), HeroId::PUDGE, [900, 0]);
    let own = duel.own();
    let at = duel.read(own, |u| u.pos) + Vec2::from_ints(120, 60);
    for _ in 0..2 {
        duel.cheat(Cheat::CreateCreeps { enemy: true, at });
    }
    duel.screen.forget();
    let vitals = CheatVitals::Hp(CheatHp::of::<1>());
    for _ in 0..90 {
        let alive = duel.units(|u| (u.id == own).then_some(u.id));
        if alive.is_empty() {
            break;
        }
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(own),
            vitals,
        });
    }
    duel.ticks(60);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "death to Dire creeps is audible",
    );
    let feed_texts: Vec<String> = texts(duel.screen.ui(), &["combat_events"])
        .into_iter()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    expect_that(
        &feed_texts,
        feed_texts.iter().any(|t| t == "the dire"),
        "a Dire creep kill calls the side 'The Dire'",
    );
    expect_that(
        &feed_texts,
        feed_texts.iter().any(|t| t.contains("shared bounty")),
        "a Dire creep kill tells of the shared bounty",
    );
}

#[test]
#[ignore = "red: GD-G19-040: a tower falls to nobody and for nothing in the feed"]
fn what_a_tower_was_worth_is_told_in_the_feed() {
    let _gpu = super::gpu_permit();
    let (screen, rows) = watch_chapter("tower", 60);
    expect_that(screen.peak(), screen.peak() > 0.05, "tower fall is heard");
    let fallen = rows
        .iter()
        .find(|row| row.says.contains("tower"))
        .expect("a row tells that the tower fell");
    expect_that(
        fallen,
        fallen.says.contains("each"),
        "tower kill feed row tells how much gold each teammate received",
    );
}
