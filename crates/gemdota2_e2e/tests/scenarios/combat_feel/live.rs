//! Items in the hands of a player: the keys and clicks of a host on one side, the simulation of the
//! local demo on the other.
use super::super::sounds::ear::Ear;
use dotaoss_proto::{
    Cheat, EntityId, HeroId, ItemId, SlotId, Target, Team, UnitKind, UnitView, Vec2,
};
use gemdota2_assets::CursorKind;
use gemdota2_client::{HostCommand, HostEvent, Modifiers};
use gemdota2_engine::api::{AllyClick, Gesture};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::{
    Pointer,
    hud::FloaterKind::{Gold, Physical},
};

const QUICK_ITEMS: &str = "DefaultItemQuickcastCheckBox";

fn id(key: &str) -> ItemId {
    let id = dotaoss_core::item_by_key(&format!("item_{key}"));
    id.unwrap_or_else(|| panic!("no item {key}"))
}

/// The player's hero in the demo, with these items in its first slots and nothing else.
pub struct Player {
    pub ear: Ear,
    cursor: CursorKind,
    /// Where the pointer was put last.
    pixel: [u32; 2],
}

impl Player {
    pub fn with(items: &[&str]) -> Self {
        Self::of(HeroId::SHADOW_FIEND, items)
    }

    pub fn of(hero: HeroId, items: &[&str]) -> Self {
        let mut ear = Ear::in_demo(hero);
        ear.cheat(Cheat::Levels { count: 11 });
        for item in items {
            ear.cheat(Cheat::Item { item: id(item) });
        }
        ear.cheat(Cheat::Refresh);
        ear.watch(None);
        ear.frames(10);
        ear.forget();
        let mut player = Self {
            ear,
            cursor: CursorKind::Dashboard,
            pixel: [0; 2],
        };
        let held = player.hero().items;
        let held = held.iter().take(items.len());
        let held = held.map(|slot| slot.as_ref().map(|held| held.id));
        let given = items.iter().map(|item| Some(id(item)));
        expect(
            held.collect::<Vec<_>>(),
            Expected::self_check("every item is in the slot of its turn", given.collect()),
        );
        player
    }

    pub fn hero(&mut self) -> UnitView {
        self.ear.hero()
    }

    pub fn key(&mut self, code: &str, alt: bool) {
        let at = self.ear.now();
        let modifiers = Modifiers {
            alt,
            ..Modifiers::default()
        };
        for down in [true, false] {
            let key = HostEvent::Key {
                code,
                modifiers,
                down,
                repeat: false,
            };
            // An order that is turned down is told to the player, and to the host as an error.
            drop(self.ear.client.on_event(at, key));
        }
        self.ear.frame();
    }

    /// Put the pointer over this spot of the ground, or over a body that stands there.
    pub fn point(&mut self, spot: Vec2, waist: i64) {
        let at = self.ear.now();
        let pixel = self.ear.client.pixel_of(at, spot, waist);
        self.pixel = pixel.expect("on screen");
        self.ear.pointer(Gesture::Move, self.pixel);
    }

    /// Press or let go of a button where the pointer is.
    pub fn hold(&mut self, gesture: Gesture) {
        self.ear.pointer(gesture, self.pixel);
    }

    fn click(&mut self, spot: Vec2, waist: i64) {
        self.point(spot, waist);
        let at = self.ear.now();
        let pixel = self.ear.client.pixel_of(at, spot, waist);
        let pixel = pixel.expect("on screen");
        for gesture in [Gesture::Down, Gesture::Up] {
            let at = self.ear.now();
            let client = &mut self.ear.client;
            // An order that is turned down is told to the player, and to the host as an error.
            drop(client.on_pointer(at, Pointer::Mouse, gesture, pixel, false));
            self.ear.frame();
        }
    }

    pub fn enemy(&mut self, x: i32, y: i32) -> UnitView {
        let hero = self.hero();
        let at = Vec2::from_ints(hero.pos.x.to_int() + x, hero.pos.y.to_int() + y);
        self.ear.cheat(Cheat::CreateHero {
            hero: HeroId::LINA,
            enemy: true,
            at,
        });
        self.ear.frames(15);
        self.unit(|unit| unit.team == Team::Dire && unit.hero.is_some())
    }

    fn unit(&mut self, wanted: impl Fn(&UnitView) -> bool) -> UnitView {
        let at = self.ear.now();
        let snap = self.ear.client.match_snapshot(at);
        let frame = snap.frame.as_ref().expect("a match in view");
        let mut units = frame.units().map(|unit| unit.observation());
        units.find(|unit| wanted(unit)).expect("the unit").clone()
    }

    fn nearest_creep(&mut self) -> UnitView {
        self.nearest(UnitKind::CreepMelee)
    }

    /// The enemy of a kind that is closest to the hero.
    pub fn nearest(&mut self, kind: UnitKind) -> UnitView {
        let hero = self.hero();
        let at = self.ear.now();
        let snap = self.ear.client.match_snapshot(at);
        let frame = snap.frame.as_ref().expect("a match in view");
        let units = frame.units().map(|unit| unit.observation());
        let enemies = units.filter(|unit| unit.team == Team::Dire && unit.kind == kind);
        let nearest = enemies.min_by_key(|unit| unit.pos.distance_squared(hero.pos));
        nearest.expect("an enemy").clone()
    }

    /// An enemy creep beside the hero that the next blow kills.
    fn worn_creep(&mut self) -> UnitView {
        let hero = self.hero();
        let at = Vec2::from_ints(hero.pos.x.to_int() + 200, hero.pos.y.to_int());
        self.ear.cheat(Cheat::CreateCreeps { enemy: true, at });
        self.ear.frames(15);
        let creep = self.nearest_creep();
        self.ear.cheat(Cheat::SetVitals {
            target: Target::Unit(creep.id),
            vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<10>()),
        });
        self.by_id(creep.id)
    }

    fn attack(&mut self, enemy: &UnitView) {
        self.key("KeyA", false);
        let enemy = self.by_id(enemy.id);
        self.click(enemy.pos, 48);
    }

    fn by_id(&mut self, id: EntityId) -> UnitView {
        self.unit(|unit| unit.id == id)
    }

    /// How far a unit has got since it was looked at.
    fn moved(&mut self, before: &UnitView) -> i32 {
        let now = self.by_id(before.id).pos;
        let [x, y] = [now.x - before.pos.x, now.y - before.pos.y].map(|v| v.to_int());
        x.abs().max(y.abs())
    }

    /// The line in the middle of the screen, while it is there.
    fn told(&self) -> Option<String> {
        let ui = self.ear.client.active_ui().expect("an interface");
        let panel = ui
            .resolve(ui.root(), "ErrorMessages")
            .expect("the stock panel");
        let shown = ui.panel(panel).expect("panel");
        let label = ui.resolve(panel, "ErrorMsg").expect("its label");
        let label = ui.panel(label).expect("label");
        let on = shown.classes.iter().any(|class| class == "ShowErrorMsg");
        on.then(|| label.text.as_deref().unwrap_or_default().to_owned())
    }

    /// The cursors that the host was told to show since it was last asked.
    pub fn cursors(&mut self) -> Vec<CursorKind> {
        let told = self.ear.client.drain_host_commands().into_iter();
        let cursors = told.filter_map(|command| match command {
            HostCommand::SetCursor(kind) => Some(kind),
            _ => None,
        });
        let cursors: Vec<_> = cursors.collect();
        self.cursor = cursors.last().copied().unwrap_or(self.cursor);
        cursors
    }

    /// The cursor that the host shows now.
    pub fn cursor(&mut self) -> CursorKind {
        self.cursors();
        self.cursor
    }

    fn cues(&self) -> Vec<&str> {
        let heard = self.ear.heard.iter();
        let events = heard.map(|(_, sound)| sound.event.as_str());
        events
            .filter(|event| event.starts_with("General."))
            .collect()
    }

    /// The key written on the button of a slot.
    fn label(&self, slot: &str) -> Option<String> {
        let ui = self.ear.client.active_ui().expect("an interface");
        let slot = ui.resolve(ui.root(), slot).expect("the slot");
        let key = ui.resolve(slot, "HotkeyContainer").expect("its key");
        let shown = ui.panel(key).expect("panel").geometry.visible;
        let inside = ui.descendants(key).expect("its inside");
        let text = inside.iter().find_map(|panel| panel.text.as_deref());
        text.filter(|_| shown).map(str::to_owned)
    }
}

#[test]
fn power_treads_change_their_attribute_with_each_press_and_click() {
    let mut player = Player::with(&["power_treads"]);
    let mut modes = vec![player.hero().items[0].expect("treads").mode];
    for _ in 0..2 {
        player.key("KeyZ", false);
        player.ear.frames(30);
        modes.push(player.hero().items[0].expect("treads").mode);
    }
    player.ear.click(&["inventory_slot_0", "AbilityButton"]);
    player.ear.frames(30);
    modes.push(player.hero().items[0].expect("treads").mode);
    let turned = modes.windows(2).all(|pair| pair[0] != pair[1]);
    expect(
        (turned, modes[0] == modes[3], player.told()),
        Expected::owner(
            "three presses, by key and by pointer, go once around",
            (true, true, None),
        ),
    );
}

#[test]
fn an_item_without_a_target_works_at_once_and_says_when_it_rests() {
    let mut player = Player::with(&["phase_boots"]);
    player.key("KeyZ", false);
    player.ear.frames(5);
    let resting = !player.hero().items[0]
        .expect("boots")
        .cooldown_left()
        .is_zero();
    let quiet = player.told();
    player.ear.forget();
    player.key("KeyZ", false);
    player.ear.frames(5);
    let told = player.told();
    let cued = player.cues().contains(&"General.CastFail_ItemInCooldown");
    player.ear.seconds(3);
    expect(
        (resting, quiet, told, cued, player.told()),
        Expected::contract(
            "dota_hud_error_item_in_cooldown, for as long as it takes to read",
            (true, None, Some("Recharging...".to_owned()), true, None),
        ),
    );
}

#[test]
fn a_dagger_jumps_where_the_player_clicks_and_not_after_a_right_click() {
    let mut player = Player::with(&["blink"]);
    // As the game comes, the click that calls off an aim is an order to go there as well.
    let steps = "dota_continue_click_movement_after_cast_cancel";
    player.ear.client.set_setting(steps, false);
    let before = player.hero();
    let ahead = Vec2::from_ints(before.pos.x.to_int() + 400, before.pos.y.to_int() + 300);
    player.point(ahead, 0);
    player.cursors();
    player.key("KeyZ", false);
    let mut told = player.cursors();
    let at = player.ear.now();
    let pixel = player.ear.client.pixel_of(at, ahead, 0).expect("on screen");
    let context = Gesture::Context(AllyClick::Follow);
    player.ear.pointer(context, pixel);
    player.ear.frames(20);
    told.extend(player.cursors());
    let stayed = player.moved(&before) == 0;
    player.key("KeyZ", false);
    player.click(ahead, 0);
    player.ear.frames(30);
    let landed = player.hero().pos;
    let near = landed.within(ahead, dotaoss_proto::Fixed::from_int(60));
    expect(
        (told, stayed, near),
        Expected::owner(
            "aimed with another cursor, called off without a step, then there in one jump",
            (vec![CursorKind::Spell, CursorKind::Default], true, true),
        ),
    );
}

#[test]
fn a_staff_pushes_the_enemy_under_the_cursor_and_two_taps_push_oneself() {
    let mut player = Player::with(&["force_staff"]);
    let enemy = player.enemy(300, 200);
    player.key("KeyZ", false);
    player.click(enemy.pos, 64);
    player.ear.frames(30);
    let pushed = player.moved(&enemy);
    player.ear.cheat(Cheat::Refresh);
    let before = player.hero();
    player.key("KeyZ", false);
    player.key("KeyZ", false);
    player.ear.frames(30);
    let own = player.moved(&before);
    player.ear.cheat(Cheat::Refresh);
    let before = player.hero();
    player.key("KeyZ", true);
    player.ear.frames(30);
    let alt = player.moved(&before);
    expect(
        [pushed, own, alt].map(|way| way > 300),
        Expected::owner(
            "the enemy, the hero by a double tap, and the hero by ALT",
            [true; 3],
        ),
    );
}

#[test]
fn quickcast_burns_the_enemy_under_the_cursor_without_a_click() {
    let mut player = Player::with(&["blink", "dagon"]);
    player.ear.client.set_setting(QUICK_ITEMS, true);
    let enemy = player.enemy(250, 200);
    player.point(enemy.pos, 64);
    player.key("KeyX", false);
    player.ear.frames(20);
    let burned = player.by_id(enemy.id).hp < enemy.hp;
    let hero = player.hero();
    let resting = !hero.items[1].expect("dagon").cooldown_left().is_zero();
    let bare = Vec2::from_ints(hero.pos.x.to_int() - 300, hero.pos.y.to_int() - 100);
    player.ear.cheat(Cheat::Refresh);
    player.point(bare, 0);
    player.key("KeyX", false);
    player.ear.frames(5);
    expect(
        (burned, resting, player.told()),
        Expected::contract(
            "dota_hud_error_no_target where nobody stands",
            (true, true, Some("No Target".to_owned())),
        ),
    );
}

#[test]
fn a_scroll_taken_twice_goes_home() {
    let mut player = Player::with(&[]);
    let hero = player.hero();
    let scrolls = hero.town_portal.map(|scroll| scroll.id);
    player.key("KeyT", false);
    player.key("KeyT", false);
    player.ear.frames(10);
    let at = player.ear.now();
    let snap = player.ear.client.match_snapshot(at);
    let frame = snap.frame.as_ref().expect("a match in view");
    let map = dotaoss_core::map_of(frame.map_id());
    let home = dotaoss_core::fountain_pos(map, Team::Radiant);
    let trips = frame.snapshot().teleports.iter();
    let mut trips = trips.filter(|trip| trip.slot == SlotId::of::<0>());
    let near = |spot: Vec2| spot.within(home, dotaoss_proto::Fixed::from_int(2500));
    let way = trips.next().map(|trip| near(trip.destination));
    expect(
        (scrolls.is_some(), way),
        Expected::owner(
            "a double tap of T is a trip to the fountain",
            (true, Some(true)),
        ),
    );
}

#[test]
fn each_button_names_its_key_only_while_there_is_something_to_use() {
    let mut player = Player::with(&["blink", "ring_of_health"]);
    let labels = ["inventory_slot_0", "inventory_slot_1", "inventory_slot_2"];
    let before = labels.map(|slot| player.label(slot));
    player.key("KeyX", false);
    player.ear.frames(3);
    let passive = player.told();
    player.ear.seconds(3);
    player.key("KeyC", false);
    player.ear.frames(3);
    expect(
        (before, passive, player.told()),
        Expected::contract(
            "Z on the dagger, nothing on what only works by itself or is not there, and a word \
             about each",
            (
                [Some("Z".to_owned()), None, None],
                Some("Ability is Inactive".to_owned()),
                Some("Item Is Not In Selected Unit's Inventory".to_owned()),
            ),
        ),
    );
}

#[test]
fn the_key_on_a_button_is_written_in_the_middle_of_its_badge() {
    let player = Player::with(&["blink", "force_staff", "cyclone"]);
    let ui = player.ear.client.active_ui().expect("an interface");
    let slots = ["inventory_slot_0", "inventory_slot_1", "inventory_slot_2"];
    let badges = slots.map(|slot| {
        let slot = ui.resolve(ui.root(), slot).expect("the slot");
        let key = ui.resolve(slot, "HotkeyContainer").expect("its key");
        let inside = ui.descendants(key).expect("its inside");
        let label = inside.iter().find(|panel| panel.text.is_some());
        let label = label.expect("the letter");
        let line = &label.label.as_ref().expect("shaped text").lines[0];
        let glyphs = &label.label.as_ref().expect("shaped text").glyphs[line.glyphs.clone()];
        let room = label.geometry.content_box.size[0].raw();
        let [before, text] = [glyphs[0].origin[0].raw(), line.width.raw()];
        let after = room - before - text;
        (
            label.text.clone().unwrap_or_default(),
            after > 64 && (before - after).abs() <= 64,
        )
    });
    expect(
        badges,
        Expected::contract(
            "7029 centres the letter in a badge that is wider than it",
            ["Z", "X", "C"].map(|key| (key.to_owned(), true)),
        ),
    );
}

#[test]
fn a_creep_the_player_finishes_rings_and_pays_at_a_full_purse() {
    let mut player = Player::with(&[]);
    player.ear.cheat(Cheat::Gold {
        amount: dotaoss_proto::CheatGold::of::<99_999>(),
    });
    let creep = player.worn_creep();
    player.ear.forget();
    player.attack(&creep);
    let mut seen = Vec::new();
    for _ in 0..60 {
        player.ear.frame();
        for floater in player.ear.client.floaters().shown() {
            let what = (floater.kind, floater.amount > 0);
            if !seen.contains(&what) {
                seen.push(what);
            }
        }
    }
    let gold = {
        let at = player.ear.now();
        let snap = player.ear.client.match_snapshot(at);
        let frame = snap.frame.as_ref().expect("a match in view");
        let row = frame
            .players()
            .iter()
            .find(|row| row.slot == SlotId::of::<0>());
        row.and_then(|row| row.gold())
    };
    expect(
        (gold, player.cues().contains(&"General.Coins"), seen),
        Expected::owner(
            "the purse took nothing, and the coins and the number come all the same",
            (Some(99_999), true, vec![(Physical, true), (Gold, true)]),
        ),
    );
}

#[test]
fn a_single_blow_that_kills_shows_its_damage_and_its_gold_over_the_kill() {
    let mut player = Player::with(&[]);
    // A held hero hits nothing, so nothing is on screen that the blow could add to.
    let own = Target::Unit(player.hero().id);
    let ticks = dotaoss_proto::ModifierTicks::of::<81>();
    player.ear.cheat(Cheat::Stun { target: own, ticks });
    let hero = player.hero();
    let at = Vec2::from_ints(hero.pos.x.to_int() + 200, hero.pos.y.to_int());
    player.ear.cheat(Cheat::CreateCreeps { enemy: true, at });
    player.ear.frames(15);
    // Weaken the ranged creep, which stays clear of the melee creeps crowding the hero.
    let creep = player.nearest(UnitKind::CreepRanged);
    player.ear.cheat(Cheat::SetVitals {
        target: Target::Unit(creep.id),
        vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<10>()),
    });
    player.ear.seconds(2);
    let creep = player.by_id(creep.id);
    player.attack(&creep);
    // Creeps strike the hero meanwhile, and those blows have numbers of their own at the hero.
    let over_the_creep = |player: &mut Player| {
        let hero = player.hero();
        let at = player.ear.now();
        let across = |spot| {
            let pixel = player.ear.client.pixel_of(at, spot, 0).expect("on screen");
            pixel[0] as i32
        };
        let [kill, killer] = [across(creep.pos), across(hero.pos)];
        let numbers = player.ear.client.floaters().shown().iter();
        let over_it = numbers.filter(|number| {
            let x = number.center_q6[0] / 64;
            (x - kill).abs() * 4 < (x - killer).abs()
        });
        let kinds: Vec<_> = over_it.map(|number| number.kind).collect();
        ((kill - killer).abs() > 30, kinds)
    };
    let mut told = (false, Vec::new());
    for _ in 0..90 {
        told = over_the_creep(&mut player);
        if told.1.contains(&Gold) {
            break;
        }
        expect(
            told.1.len(),
            Expected::self_check("no blow before the one that kills", 0),
        );
        player.ear.frame();
    }
    expect(
        told,
        Expected::owner(
            "the blow and the gold it earned, both over the creep and not over the hero",
            (true, vec![Physical, Gold]),
        ),
    );
}

#[test]
fn death_ends_an_aim_and_the_keys_of_items_say_so() {
    let mut player = Player::with(&["blink"]);
    let hero = player.hero();
    let beside = Vec2::from_ints(hero.pos.x.to_int() + 300, hero.pos.y.to_int());
    player.point(beside, 0);
    player.cursors();
    player.key("KeyZ", false);
    let mut told = player.cursors();
    let target = Target::Unit(hero.id);
    player.ear.cheat(Cheat::Destroy { target });
    player.ear.frames(5);
    told.extend(player.cursors());
    player.ear.forget();
    player.key("KeyZ", false);
    player.ear.frames(3);
    expect(
        (told, player.told(), player.cues()),
        Expected::contract(
            "the usual cursor is back, then dota_hud_error_unit_dead and its sound",
            (
                vec![CursorKind::Spell, CursorKind::Default],
                Some("Dead".to_owned()),
                vec!["General.Dead"],
            ),
        ),
    );
}

#[test]
fn a_ward_that_rests_can_be_aimed_and_is_refused_on_the_ground() {
    let mut player = Player::with(&["ward_sentry"]);
    let item = id("ward_sentry");
    player.ear.cheat(Cheat::Item { item });
    let hero = player.hero();
    let ahead = |x: i32| Vec2::from_ints(hero.pos.x.to_int() + x, hero.pos.y.to_int() + 150);
    player.key("KeyZ", false);
    player.click(ahead(150), 0);
    player.ear.frames(10);
    let first = player.told();
    let resting = player.hero().items[0].is_some_and(|ward| !ward.cooldown_left().is_zero());
    player.cursors();
    player.key("KeyZ", false);
    let aims = player.cursors();
    let quiet = player.told();
    player.click(ahead(-150), 0);
    player.ear.frames(3);
    expect(
        ((resting, first, quiet), aims, player.told()),
        Expected::contract(
            "it can still be handed to an ally, and says that it rests where it cannot be placed",
            (
                (true, None, None),
                vec![CursorKind::SpellAlly],
                Some("Recharging...".to_owned()),
            ),
        ),
    );
}
