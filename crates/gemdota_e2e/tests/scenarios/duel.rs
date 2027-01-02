//! A hero who knows all it can, alone or before a foe, in the Hero Demo: seen and heard as a player
//! has it, sixty frames a second.
use super::{
    Permit, gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Cheat, EntityId, HeroId, ItemId, ItemSlot, Target, UnitView, Vec2,
};
use gemdota_client::AudioGains;
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect, resolve_dota_dir};
use std::{path::Path, sync::OnceLock};

/// Whom or what an order is aimed at. Places are in units from the own hero.
#[derive(Clone, Copy, Debug)]
pub(super) enum Aim {
    Nobody,
    Own,
    Foe,
    Friend,
    /// The ground that the foe stands on.
    UnderFoe,
    Ground([i32; 2]),
    /// A vector order from one place to another, both in units from the own hero.
    Drag([i32; 2], [i32; 2]),
}

pub(super) struct Duel {
    pub screen: Screen,
    pub foe: Option<EntityId>,
    pub friend: Option<EntityId>,
    _gpu: Permit,
}

/// The pack of all heroes, units and both maps.
fn roster_pack() -> &'static Path {
    static ROSTER: OnceLock<gemdota_cooker::pack_cache::Roster> = OnceLock::new();
    let roster = ROSTER.get_or_init(|| {
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes")
    });
    &roster.directory
}

impl Duel {
    /// The hero alone, with no creeps and no costs.
    pub fn alone(hero: HeroId) -> Self {
        let pack = roster_pack();
        let gpu = gpu_permit();
        let mut screen = Screen::new(pack, [1920, 1080]);
        screen.play_demo(hero);
        screen.listen();
        let mut duel = Self {
            screen,
            foe: None,
            friend: None,
            _gpu: gpu,
        };
        duel.cheat(Cheat::CreepSpawning { on: false });
        duel.cheat(Cheat::Levels { count: 29 });
        duel.ticks(2);
        duel.cheat(Cheat::MaxAbilities);
        duel.cheat(Cheat::Wtf { on: true });
        duel.ticks(5);
        duel
    }

    /// The same with a foe so far away who knows all it can as well.
    pub fn against(hero: HeroId, foe: HeroId, away: [i32; 2]) -> Self {
        let mut duel = Self::alone(hero);
        let foe = duel.summon(foe, true, away);
        duel.foe = Some(foe);
        duel.cheat(Cheat::LevelBots { count: 29 });
        duel.ticks(4);
        duel.select(foe);
        duel.screen.order(Action::UnitCheat {
            cheat: Cheat::MaxAbilities,
            skip_own_hero: true,
        });
        duel.select(duel.own());
        duel.ticks(60);
        duel.screen.forget();
        duel
    }

    /// Lets so many ticks of the match pass.
    pub fn ticks(&mut self, count: usize) {
        for _ in 0..2 * count {
            self.screen.settle();
        }
    }

    pub fn cheat(&mut self, cheat: Cheat) {
        self.screen.order(Action::Setup(cheat));
    }

    /// Hands the own hero a stock item.
    pub fn give(&mut self, item: &str) {
        let item = ItemId::from_key(item).expect("a stock item");
        self.cheat(Cheat::Item { item });
        self.ticks(8);
    }

    /// Brings another hero into the match, so far from the own one.
    pub fn summon(&mut self, hero: HeroId, enemy: bool, away: [i32; 2]) -> EntityId {
        let (at, before) = (self.spot(away), self.units(|unit| Some(unit.id)));
        self.cheat(Cheat::CreateHero { hero, enemy, at });
        for _ in 0..30 {
            self.ticks(1);
            let came = self.units(|unit| {
                let is_new = unit.hero == Some(hero) && !before.contains(&unit.id);
                is_new.then_some(unit.id)
            });
            if let Some(&id) = came.first() {
                return id;
            }
        }
        panic!("the summoned hero never came into view");
    }

    /// What `pick` finds in the units in view.
    pub fn units<T>(&self, pick: impl Fn(&UnitView) -> Option<T>) -> Vec<T> {
        let seen = self.screen.presenter.match_snapshot(at(self.screen.now));
        let frame = seen.frame.expect("a match is on");
        let units = frame.units().map(|unit| unit.observation());
        units.filter_map(pick).collect()
    }

    pub fn read<T>(&self, unit: EntityId, read: impl Fn(&UnitView) -> T) -> T {
        let mut found = self.units(|seen| (seen.id == unit).then(|| read(seen)));
        found.pop().expect("a unit in view")
    }

    pub fn own(&self) -> EntityId {
        let seen = self.screen.presenter.match_snapshot(at(self.screen.now));
        let frame = seen.frame.expect("a match is on");
        let hero = frame.hero(dotaoss_proto::SlotId::of::<0>());
        hero.expect("the player's hero").observation().id
    }

    fn spot(&self, away: [i32; 2]) -> Vec2 {
        self.read(self.own(), |unit| unit.pos) + Vec2::from_ints(away[0], away[1])
    }

    fn select(&mut self, unit: EntityId) {
        let now = at(self.screen.now);
        let presenter = &mut self.screen.presenter;
        let seen = presenter.match_snapshot(now).frame;
        let stamp = seen.expect("a match is on").presented();
        let selected = presenter.input(now, Input::Select(stamp, unit));
        selected.expect("select a unit");
    }

    fn target(&self, aim: Aim) -> Target {
        match aim {
            Aim::Nobody => Target::None,
            Aim::Own => Target::Unit(self.own()),
            Aim::Foe => Target::Unit(self.foe.expect("a foe")),
            Aim::Friend => Target::Unit(self.friend.expect("a friend")),
            Aim::UnderFoe => Target::Pos(self.read(self.foe.expect("a foe"), |unit| unit.pos)),
            Aim::Ground(away) => Target::Pos(self.spot(away)),
            Aim::Drag(start, end) => Target::Vector {
                start: self.spot(start),
                end: self.spot(end),
            },
        }
    }

    /// Uses an ability or an item that the own hero has, by its stock name.
    pub fn cast(&mut self, key: &str, aim: Aim) {
        let (own, target) = (self.own(), self.target(aim));
        let action = if let Some(item) = ItemId::from_key(key) {
            let held = self.read(own, |unit| {
                unit.items
                    .iter()
                    .position(|held| held.is_some_and(|held| held.id == item))
            });
            let slot = if item == ItemId::TOWN_PORTAL_SCROLL {
                ItemSlot::TOWN_PORTAL
            } else {
                let index = held.expect("an item that is held");
                ItemSlot::new(index as u8).expect("a valid item slot")
            };
            Action::Use(slot, target)
        } else {
            let ability = AbilityId::from_key(key).expect("a stock ability");
            let known = self.read(own, |unit| {
                unit.abilities.iter().position(|held| held.id == ability)
            });
            let slot = known.and_then(|slot| AbilitySlot::new(slot as u8));
            Action::Cast(slot.expect("an ability that is known"), target)
        };
        self.screen.order(action);
    }

    /// That the speakers gave something and that each sound started so many times.
    #[track_caller]
    pub fn expect_heard(&self, sounds: &[(&str, usize)]) {
        let is_sky_turn = !sounds.is_empty()
            && sounds
                .iter()
                .all(|(event, _)| matches!(*event, "General.Night" | "General.Morning"));
        let floor = if is_sky_turn { 0.02 } else { 0.05 };
        let counted = sounds
            .iter()
            .map(|(event, _)| (*event, self.screen.heard(event)));
        expect(
            (self.screen.peak() > floor, counted.collect::<Vec<_>>()),
            Expected::contract("aloud, and each so many times", (true, sounds.to_vec())),
        );
    }

    /// That so much of an effect is drawn.
    #[track_caller]
    pub fn expect_drawn(&self, part: &str, least: u32) {
        let drawn = self.screen.drawn(part);
        expect(
            (part, drawn, drawn >= least),
            Expected::contract("as many particles as that", (part, drawn, true)),
        );
    }

    /// Writes a picture under `$GEMDOTA_CAPTURE_OUT/<stage>/<name>.png`, and nowhere else.
    pub fn save(&self, stage: &str, name: &str) {
        self.screen.save_in(stage, name);
    }
}

#[test]
fn a_silent_match_has_a_peak_of_zero() {
    let mut duel = Duel::alone(HeroId::CRYSTAL_MAIDEN);
    // Wait out the spawn greeting so only the Demo map's quiet ambience remains.
    duel.ticks(300);
    duel.screen.forget();
    duel.ticks(30);
    let idle = duel.screen.peak();
    expect(
        (idle, idle < 0.01),
        Expected::contract(
            "with music muted, an idle match stays far below the hearing bar",
            (idle, true),
        ),
    );
    duel.screen
        .presenter
        .client_mut()
        .set_audio_gains(AudioGains {
            master: 0,
            game: 0,
            music: 0,
            voice: 0,
        });
    duel.ticks(10);
    duel.screen.forget();
    duel.ticks(30);
    duel.save("duel", "silent");
    expect(
        duel.screen.peak(),
        Expected::contract("a silent match has a peak of zero", 0.0),
    );
}

#[test]
fn a_cast_is_heard_on_its_tick() {
    let mut duel = Duel::against(HeroId::DARK_SEER, HeroId::AXE, [400, 0]);
    duel.friend = Some(duel.summon(HeroId::CRYSTAL_MAIDEN, false, [200, 150]));
    duel.give("item_blink");
    duel.give("item_black_king_bar");
    duel.ticks(20);
    duel.screen.forget();
    let start_pos = duel.read(duel.own(), |unit| unit.pos);
    duel.cast("item_blink", Aim::Ground([150, 0]));
    let mut blinked_tick = None;
    for _ in 0..10 {
        duel.ticks(1);
        if blinked_tick.is_none() && duel.read(duel.own(), |unit| unit.pos) != start_pos {
            blinked_tick = Some(duel.screen.tick());
        }
    }
    let blinked = blinked_tick.expect("the hero blinked");
    let heard = duel.screen.heard_at("DOTA_Item.BlinkDagger.Activate");
    let on_tick = heard.len() == 1 && heard[0].abs_diff(blinked) <= 1;
    duel.expect_heard(&[("DOTA_Item.BlinkDagger.Activate", 1)]);
    expect(
        (blinked, &heard, on_tick),
        Expected::contract(
            "a blink is heard on the tick it happens",
            (blinked, &heard, true),
        ),
    );
    duel.screen.forget();
    duel.cast("item_black_king_bar", Aim::Nobody);
    duel.ticks(10);
    duel.cast("dark_seer_ion_shell", Aim::Own);
    duel.ticks(20);
    duel.cast("dark_seer_ion_shell", Aim::Friend);
    duel.ticks(20);
    duel.cast("dark_seer_ion_shell", Aim::Foe);
    duel.ticks(20);
    duel.cast(
        "dark_seer_wall_of_replica",
        Aim::Drag([250, -150], [250, 150]),
    );
    duel.ticks(30);
    duel.expect_heard(&[
        ("DOTA_Item.BlackKingBar.Activate", 1),
        ("Hero_Dark_Seer.Ion_Shield_Start", 3),
        ("Hero_Dark_Seer.Wall_of_Replica_Start", 1),
    ]);
}

#[test]
fn an_effect_without_a_drawable_part_is_not_seen() {
    let mut duel = Duel::against(HeroId::CRYSTAL_MAIDEN, HeroId::AXE, [450, 0]);
    duel.cast("crystal_maiden_crystal_nova", Aim::UnderFoe);
    duel.ticks(12);
    duel.expect_drawn("maiden_crystal_nova", 50);
    let nova = duel.screen.drawn("maiden_crystal_nova");
    let nova_whole = duel.screen.drawn_whole("maiden_crystal_nova");
    let frost = duel.screen.effects("status_effect_frost");
    let frost_drawn = duel.screen.drawn("status_effect_frost");
    let frost_whole = duel.screen.drawn_whole("status_effect_frost");
    expect(
        (
            nova_whole == nova,
            !frost.is_empty(),
            frost_drawn,
            frost_whole,
        ),
        Expected::contract(
            "a playable burst is drawn whole, while a live status coat without particle draws is not seen",
            (true, true, 0, 0),
        ),
    );
}
