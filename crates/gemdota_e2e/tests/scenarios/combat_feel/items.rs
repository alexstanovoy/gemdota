//! Every slot an item is used from answers its key and its button the way abilities do.
use dotaoss_proto::{
    Aim, DispenserView, EntityId, Fixed, HeroId, ItemSlot, ItemView, NeutralEquipmentView, Order,
    RejectReason, SlotId, Target, Team, Ticks, UnitView, Vec2, WorldView,
};
use gemdota_engine::api::{
    AbilityKeybind, Action, AimShape, Camera, CastPreferences, CastSlot, Chord, ClientApp,
    Duration, Hotkey, Input, InputError, InputRouter, Instant, KeyRoute, Keys,
};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_live_seat};
use gemdota_testkit::{Expected, Server, expect};

const SEAT: SlotId = SlotId::of::<0>();
const MAIN: [(&str, ItemSlot); 6] = [
    ("Z", ItemSlot::of::<0>()),
    ("X", ItemSlot::of::<1>()),
    ("C", ItemSlot::of::<2>()),
    ("V", ItemSlot::of::<3>()),
    ("B", ItemSlot::of::<4>()),
    ("N", ItemSlot::of::<5>()),
];
/// The neutral slot has no key of its own until the player binds one.
const NEUTRAL_KEY: &str = "J";

/// What a press or a click came to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Told {
    Given(Order),
    Queued(Order),
    Aim(Aim),
    Quick(Aim),
    Refused(ItemSlot, RejectReason),
    Missed(InputError),
    Cancelled,
    Nothing,
}

impl From<Input> for Told {
    fn from(input: Input) -> Self {
        let unit_order = |action: Action| match action.order().expect("valid order") {
            dotaoss_proto::RecordedOrder::Unit { order, .. } => order,
            other => panic!("not a unit order: {other:?}"),
        };
        match input {
            Input::Play(_, action) => Self::Given(unit_order(action)),
            Input::QueueOrder(_, action) => Self::Queued(unit_order(action)),
            other => panic!("not an order: {other:?}"),
        }
    }
}

impl From<KeyRoute> for Told {
    fn from(route: KeyRoute) -> Self {
        match route {
            KeyRoute::Issue(input) => input.into(),
            KeyRoute::Aim(aim) => Self::Aim(aim),
            KeyRoute::Quick(aim) => Self::Quick(aim),
            KeyRoute::Refused(Some(CastSlot::Item(slot)), reason) => Self::Refused(slot, reason),
            KeyRoute::Cancelled => Self::Cancelled,
            KeyRoute::Ignored => Self::Nothing,
            other => panic!("not a cast: {other:?}"),
        }
    }
}

fn used(slot: ItemSlot, target: Target) -> Told {
    Told::Given(Order::Use { slot, target })
}

/// An item as the simulator tells its owner of a new one.
fn item(key: &str) -> ItemView {
    let id = dotaoss_core::item_by_key(&format!("item_{key}"));
    let id = id.unwrap_or_else(|| panic!("no item {key}"));
    let def = dotaoss_core::item_def(id).expect("a known item");
    ItemView {
        id,
        charges: (def.charges > 0).then_some(def.charges as u8),
        mode: None,
        aim: def.aim,
        owner: SEAT,
        dispenser: None,
        rune: None,
        expires_in: None,
        level: 1,
        on: None,
        own: Some(dotaoss_proto::OwnItemView {
            cooldown: None,
            mute_left: Ticks::ZERO,
            mana_cost: def.mana_cost,
            range: Some(def.cast_range),
            recharge_left: Ticks::ZERO,
            selling: false,
            locked: false,
            disassembly: None,
            sell_price: None,
            rune_left: None,
        }),
    }
}

/// A seat that plays Axe against Pudge, and the keyboard before it.
struct Bench {
    app: ClientApp<SyntheticSession>,
    view: WorldView,
    at: Instant,
    router: InputRouter,
}

impl Bench {
    fn new() -> Self {
        let server = Server::demo();
        let [mut player, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let view = player.frame().snapshot().clone();
        let at = player.now();
        let rate = player.app().rate().expect("a match under way");
        let mut keys = super::super::load_keys("ARROW");
        let neutral = NEUTRAL_KEY.parse().expect("a key");
        let bound = keys.rebind_action("InventoryNeutral", neutral);
        bound.expect("bind the neutral slot");
        let mut bench = Self {
            app: start_live_seat(rate, Team::Radiant, 1, at),
            view,
            at,
            router: InputRouter::new(keys),
        };
        let hero = bench.hero_mut();
        (hero.mana, hero.max_mana) = (1000, 1000);
        hero.items = vec![None; 9];
        hero.town_portal = None;
        hero.neutral = None;
        bench.show();
        bench
    }

    /// With `key` in `slot`.
    fn holding(slot: ItemSlot, key: &str) -> Self {
        let mut bench = Self::new();
        bench.put(slot, item(key));
        bench
    }

    fn hero_mut(&mut self) -> &mut UnitView {
        let own = self.view.player(SEAT).and_then(|player| player.unit);
        let mut units = self.view.units.iter_mut();
        units.find(|unit| Some(unit.id) == own).expect("own hero")
    }

    fn enemy(&self) -> UnitView {
        let mut units = self.view.units.iter();
        let enemy = units.find(|unit| unit.hero == Some(HeroId::PUDGE));
        enemy.expect("the other hero").clone()
    }

    fn put(&mut self, slot: ItemSlot, held: ItemView) {
        let hero = self.hero_mut();
        match slot {
            ItemSlot::TOWN_PORTAL => hero.town_portal = Some(held),
            ItemSlot::NEUTRAL => {
                hero.neutral = Some(NeutralEquipmentView {
                    artifact: Some(held.id),
                    enchantment: None,
                    own: Some(dotaoss_proto::OwnNeutralView {
                        cooldown: held.cooldown(),
                        mana_cost: held.mana_cost(),
                        range: held.range(),
                        on: Some(false),
                        crafted_tier: None,
                    }),
                });
            }
            slot => hero.items[usize::from(slot.index())] = Some(held),
        }
        self.show();
    }

    /// Let the seat see the world as it is now.
    fn show(&mut self) {
        self.view.tick = self.view.tick.next().expect("a tick");
        let view = self.view.clone();
        ingest_tick(&mut self.app, self.at, view, vec![], |_| {}).expect("receive a tick");
        self.wait(500);
    }

    fn wait(&mut self, millis: u64) {
        let gap = Duration::from_nanos(millis * 1_000_000);
        self.at = self.at.after(gap).expect("later");
    }

    fn press(&mut self, chord: &str) -> Told {
        let snap = self.app.snapshot(self.at);
        let chord: Chord = chord.parse().expect("a chord");
        let route = self.router.press_snapshot(chord, false, &snap);
        route.expect("a hero to order").into()
    }

    /// Click where `at` is seen from straight above, on the first of `bodies` that is there.
    fn click(&mut self, at: Vec2, bodies: &[EntityId]) -> Told {
        let camera = super::super::input::overhead(at);
        self.click_through(&camera, bodies)
    }

    fn click_through(&mut self, camera: &Camera, bodies: &[EntityId]) -> Told {
        let snap = self.app.snapshot(self.at);
        let frame = snap.frame.as_ref().expect("a match in view");
        let ray = frame.picker(camera, [960, 540], Fixed::from_int(512));
        let mut ray = ray.expect("a ray to the ground");
        for &body in bodies {
            let [radius, height] = [48, 200].map(Fixed::from_int);
            ray.consider_bounds(body, Fixed::ZERO, radius, height);
        }
        match self.router.release(&ray) {
            Ok(Some(input)) => input.into(),
            Ok(None) => Told::Nothing,
            Err(error) => Told::Missed(error),
        }
    }
}

/// The first neutral artifact that is aimed so.
fn neutral(aim: Aim) -> &'static str {
    let tiers = dotaoss_core::NEUTRAL_CRAFTING.tiers.iter();
    let pools = tiers.flat_map(|tier| tier.artifact_pools);
    let artifacts = pools.flat_map(|pool| pool.artifacts);
    let mut defs = artifacts.filter_map(|artifact| dotaoss_core::item_def(artifact.item));
    let found = defs.find(|def| def.aim == Some(aim));
    let key = found
        .unwrap_or_else(|| panic!("no artifact aims at {aim:?}"))
        .key;
    key.trim_start_matches("item_")
}

fn all_slots() -> impl Iterator<Item = (&'static str, ItemSlot)> {
    let own = [
        ("T", ItemSlot::TOWN_PORTAL),
        (NEUTRAL_KEY, ItemSlot::NEUTRAL),
    ];
    MAIN.into_iter().chain(own)
}

#[test]
fn the_installed_template_binds_every_item_slot_and_alt_with_it() {
    let keys = super::super::load_keys("ARROW");
    let bound = |chord: String| keys.lookup(chord.parse().expect("a chord"));
    let slots = MAIN.into_iter().chain([("T", ItemSlot::TOWN_PORTAL)]);
    for (key, slot) in slots {
        let place = AbilityKeybind::Item(slot);
        expect(
            [bound(key.to_owned()), bound(format!("ALT+{key}"))],
            Expected::contract(
                "cfg/dotakeys.lst: ARROW and the dependency of each InventoryAutoCast",
                [Some(Hotkey::Cast(place)), Some(Hotkey::Alternate(place))],
            ),
        );
    }
}

#[test]
fn a_stock_template_keeps_the_keys_of_all_main_slots() {
    let list = gemdota_testkit::Install::open().read("cfg/dotakeys.lst");
    let cooked = gemdota_cooker::cook_keymap(&list.expect("the list")).expect("a keymap");
    // SMITE has T turn to the next unit and open the scoreboard, so it does not load at all.
    let templates = cooked.templates.iter();
    for template in templates.filter(|template| template.name != "SMITE") {
        let keys = Keys::from_keymap(&cooked, Some(&template.name));
        let keys = keys.unwrap_or_else(|error| panic!("{}: {error:?}", template.name));
        for (_, slot) in MAIN {
            let action = format!("Inventory{}", slot.index() + 1);
            let named = template.bindings.iter().find(|row| row.action == action);
            let named = named.map(|row| row.chord.parse::<Chord>().expect("a chord"));
            expect(
                keys.chord_for_cast(AbilityKeybind::Item(slot)),
                Expected::contract("the chord the template names", named),
            );
        }
    }
    let wasd = Keys::from_keymap(&cooked, Some("WASD")).expect("a stock template");
    let secondary = AbilityKeybind::Slot(3);
    expect(
        ["T", "ALT+T"].map(|chord| wasd.lookup(chord.parse().expect("a chord"))),
        Expected::owner(
            "an ability keeps the key that WASD gives to the scroll as well",
            [
                Some(Hotkey::Cast(secondary)),
                Some(Hotkey::Alternate(secondary)),
            ],
        ),
    );
}

#[test]
fn rebinding_an_item_moves_its_alt_chord_and_frees_the_old_ones() {
    let mut keys = super::super::load_keys("ARROW");
    let chord = |text: &str| text.parse::<Chord>().expect("a chord");
    let first = AbilityKeybind::Item(ItemSlot::of::<0>());
    let rebound = keys.rebind_action("Inventory1", chord("G"));
    rebound.expect("a stock action");
    expect(
        ["G", "ALT+G", "Z", "ALT+Z"].map(|text| keys.lookup(chord(text))),
        Expected::owner(
            "the item is on G, and Z does nothing",
            [
                Some(Hotkey::Cast(first)),
                Some(Hotkey::Alternate(first)),
                None,
                None,
            ],
        ),
    );
    keys.unbind_action("Inventory1");
    let quick = keys.rebind_action("Inventory1QuickCast", chord("Y"));
    quick.expect("a stock action");
    expect(
        keys.chord_for_cast(first),
        Expected::contract("its button shows the quickcast key", Some(chord("Y"))),
    );
}

#[test]
fn an_item_without_a_target_is_used_as_its_key_goes_down_in_every_slot() {
    for (key, slot) in all_slots() {
        let held = if slot == ItemSlot::NEUTRAL {
            neutral(Aim::Own)
        } else if slot == ItemSlot::of::<1>() {
            "bottle"
        } else {
            "phase_boots"
        };
        let mut bench = Bench::holding(slot, held);
        expect(
            [bench.press(key), bench.press(&format!("SHIFT+{key}"))],
            Expected::owner(
                "used at once, and queued with SHIFT",
                [
                    used(slot, Target::None),
                    Told::Queued(Order::Use {
                        slot,
                        target: Target::None,
                    }),
                ],
            ),
        );
    }
}

#[test]
fn a_toggle_switches_on_every_press() {
    let mut bench = Bench::holding(ItemSlot::of::<2>(), "power_treads");
    let switched = used(ItemSlot::of::<2>(), Target::None);
    expect(
        ["C", "C", "ALT+C"].map(|chord| bench.press(chord)),
        Expected::owner(
            "three presses, three switches",
            [switched.clone(), switched.clone(), switched],
        ),
    );
}

#[test]
fn an_item_aimed_at_the_ground_waits_for_a_click_or_is_called_off() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "blink");
    let spot = Vec2::from_ints(7104, 10560);
    expect(
        [bench.press("Z"), bench.click(spot, &[])],
        Expected::owner(
            "aimed by the key, given by the click",
            [
                Told::Aim(Aim::Point),
                used(ItemSlot::of::<0>(), Target::Pos(spot)),
            ],
        ),
    );
    bench.wait(1000);
    expect(
        [
            bench.press("Z"),
            bench.press("ESCAPE"),
            bench.click(spot, &[]),
        ],
        Expected::owner(
            "nothing is left to click once called off",
            [Told::Aim(Aim::Point), Told::Cancelled, Told::Nothing],
        ),
    );
}

#[test]
fn an_item_aimed_at_a_unit_takes_the_one_under_the_cursor_and_nothing_else() {
    let mut bench = Bench::holding(ItemSlot::of::<1>(), "force_staff");
    let enemy = bench.enemy();
    expect(
        [bench.press("X"), bench.click(enemy.pos, &[enemy.id])],
        Expected::owner(
            "the enemy is pushed",
            [
                Told::Aim(Aim::Unit),
                used(ItemSlot::of::<1>(), Target::Unit(enemy.id)),
            ],
        ),
    );
    bench.wait(1000);
    expect(
        [bench.press("X"), bench.click(enemy.pos, &[])],
        Expected::owner(
            "bare ground is no target",
            [
                Told::Aim(Aim::Unit),
                Told::Missed(InputError::InvalidTarget),
            ],
        ),
    );
}

#[test]
fn quickcast_uses_items_at_the_cursor_and_leaves_abilities_alone() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "force_staff");
    bench.router.set_preferences(CastPreferences {
        quick_items: true,
        ..CastPreferences::default()
    });
    let enemy = bench.enemy();
    expect(
        [bench.press("Z"), bench.click(enemy.pos, &[enemy.id])],
        Expected::owner(
            "cast where the cursor is, without a click",
            [
                Told::Quick(Aim::Unit),
                used(ItemSlot::of::<0>(), Target::Unit(enemy.id)),
            ],
        ),
    );
    expect(
        bench.press("W"),
        Expected::owner("the setting is for items", Told::Aim(Aim::Unit)),
    );
}

#[test]
fn two_quick_taps_use_an_item_on_oneself_only_if_the_first_did_nothing() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "force_staff");
    bench.router.set_preferences(CastPreferences {
        quick_items: true,
        ..CastPreferences::default()
    });
    let (own, enemy) = (bench.hero_mut().id, bench.enemy());
    let missed = [bench.press("Z"), bench.click(enemy.pos, &[])];
    bench.wait(200);
    expect(
        (missed, bench.press("Z")),
        Expected::owner(
            "nobody under the cursor, so the second tap is for oneself",
            (
                [
                    Told::Quick(Aim::Unit),
                    Told::Missed(InputError::InvalidTarget),
                ],
                used(ItemSlot::of::<0>(), Target::Unit(own)),
            ),
        ),
    );
    let _ = [bench.press("Z"), bench.click(enemy.pos, &[enemy.id])];
    bench.wait(200);
    expect(
        bench.press("Z"),
        Expected::owner(
            "the first tap was used up by the enemy it hit",
            Told::Quick(Aim::Unit),
        ),
    );
}

/// What pressing twice or with ALT does to each kind of item, for the hero at its place.
fn alternates(hero: &UnitView) -> Vec<(&'static str, Target)> {
    let fountain = dotaoss_core::map_of(dotaoss_core::DOTA_ID);
    let fountain = dotaoss_core::fountain_pos(fountain, hero.team);
    let own = Target::Unit(hero.id);
    vec![
        ("force_staff", own),
        ("cyclone", own),
        ("flask", own),
        ("clarity", own),
        ("glimmer_cape", own),
        ("lotus_orb", own),
        ("branches", Target::Pos(hero.pos)),
        ("blink", Target::Pos(fountain)),
        ("tpscroll", Target::None),
    ]
}

#[test]
fn a_double_tap_and_alt_use_an_item_on_oneself_or_toward_the_fountain() {
    let hero = Bench::new().hero_mut().clone();
    for (key, target) in alternates(&hero) {
        let (chord, slot) = match key {
            "tpscroll" => ("T", ItemSlot::TOWN_PORTAL),
            _ => ("V", ItemSlot::of::<3>()),
        };
        let mut bench = Bench::holding(slot, key);
        let first = bench.press(chord);
        bench.wait(300);
        let twice = bench.press(chord);
        bench.wait(5000);
        let alt = bench.press(&format!("ALT+{chord}"));
        expect(
            (key, matches!(first, Told::Aim(_)), twice, alt),
            Expected::contract(
                "the simulator says what the second press does",
                (key, true, used(slot, target), used(slot, target)),
            ),
        );
    }
}

#[test]
fn a_neutral_item_is_aimed_and_cast_on_oneself_like_any_other() {
    let slot = ItemSlot::NEUTRAL;
    let mut bench = Bench::holding(slot, neutral(Aim::Unit));
    let enemy = bench.enemy();
    expect(
        [
            bench.press(NEUTRAL_KEY),
            bench.click(enemy.pos, &[enemy.id]),
        ],
        Expected::owner(
            "aimed by its key, given by the click",
            [Told::Aim(Aim::Unit), used(slot, Target::Unit(enemy.id))],
        ),
    );
}

#[test]
fn a_second_press_that_comes_late_or_is_switched_off_only_aims_again() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "force_staff");
    let first = bench.press("Z");
    bench.wait(700);
    let late = bench.press("Z");
    bench.wait(5000);
    bench.router.set_preferences(CastPreferences {
        double_tap_items: false,
        ..CastPreferences::default()
    });
    let off = [bench.press("Z"), bench.press("Z")];
    let aims = Told::Aim(Aim::Unit);
    expect(
        ([first, late], off),
        Expected::contract(
            "0.6 seconds by default, and a setting of its own",
            ([aims.clone(), aims.clone()], [aims.clone(), aims]),
        ),
    );
}

#[test]
fn a_ward_dispenser_switches_on_a_double_tap_even_when_the_first_kind_is_out() {
    let mut bench = Bench::new();
    let mut wards = item("ward_dispenser");
    wards.charges = Some(0);
    wards.dispenser = Some(DispenserView {
        observers: 0,
        sentries: 2,
        sentry_active: false,
    });
    bench.put(ItemSlot::of::<4>(), wards);
    let slot = ItemSlot::of::<4>();
    expect(
        [bench.press("B"), bench.press("B"), bench.press("ALT+B")],
        Expected::contract(
            "no ward to place, then the other kind",
            [
                Told::Refused(slot, RejectReason::NoCharges),
                Told::Given(Order::SwitchWard { slot }),
                Told::Given(Order::SwitchWard { slot }),
            ],
        ),
    );
}

#[test]
fn a_ward_dispenser_covers_what_the_ward_that_is_next_will_see() {
    let slot = ItemSlot::of::<4>();
    let [first, second] = [false, true].map(|sentry_active| {
        let mut bench = Bench::new();
        let mut wards = item("ward_dispenser");
        wards.dispenser = Some(DispenserView {
            observers: 1,
            sentries: 1,
            sentry_active,
        });
        bench.put(slot, wards);
        let _ = bench.press("B");
        let at = bench.hero_mut().pos;
        let camera = super::super::input::overhead(at);
        let snap = bench.app.snapshot(bench.at);
        let frame = snap.frame.as_ref().expect("a match in view");
        let ray = frame.picker(&camera, [960, 540], Fixed::from_int(512));
        let aims = bench.router.cast_aims(&ray.expect("a ray to the ground"));
        let radii = aims.into_iter().map(|aim| match aim.shape {
            AimShape::Area { radius, .. } => radius,
            other => panic!("not a circle: {other:?}"),
        });
        radii.collect::<Vec<_>>()
    });
    expect(
        [first, second],
        Expected::contract(
            "how far an Observer Ward sees, and how far a Sentry Ward sees the unseen",
            [vec![1600], vec![1050]],
        ),
    );
}

#[test]
fn a_tree_is_hit_through_its_crown_and_open_ground_is_not_one() {
    let terrain = dotaoss_core::terrain_of(dotaoss_core::map_of(dotaoss_core::DOTA_ID));
    let trees = terrain.tree_positions();
    let near = |at: Vec2, reach: i32| {
        let close = |tree: &&Vec2| tree.within(at, Fixed::from_int(reach));
        trees.iter().filter(close).count()
    };
    let lone = trees.iter().find(|&&tree| near(tree, 400) == 1);
    let tree = *lone.expect("a tree that stands alone");
    let beside = |x: i32| Vec2 {
        x: tree.x + Fixed::from_int(x),
        ..tree
    };
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "tango");
    let mut chop = |at: Vec2| {
        bench.wait(5000);
        let _ = bench.press("Z");
        bench.click(at, &[])
    };
    expect(
        [chop(tree), chop(beside(40)), chop(beside(200))],
        Expected::owner(
            "the tree itself, its edge, and nothing",
            [
                used(ItemSlot::of::<0>(), Target::Pos(tree)),
                used(ItemSlot::of::<0>(), Target::Pos(tree)),
                Told::Missed(InputError::NoTree),
            ],
        ),
    );
    let index = trees.iter().position(|&other| other == tree);
    bench.view.felled_trees = vec![index.expect("its place") as u32];
    bench.show();
    let _ = bench.press("Z");
    expect(
        bench.click(tree, &[]),
        Expected::owner("a felled tree is gone", Told::Missed(InputError::NoTree)),
    );
}

#[test]
fn what_cannot_be_used_is_refused_with_its_reason_as_the_key_goes_down() {
    let slot = ItemSlot::of::<0>();
    let ready = item("force_staff");
    let mut empty_stick = item("magic_stick");
    empty_stick.charges = Some(0);
    let mut cooling = ready;
    cooling.set_cooldown_left(Ticks::new(40));
    let mut dear = ready;
    dear.set_mana_cost(5000);
    let mut muted = ready;
    muted.set_mute_left(Ticks::new(40));
    let cases = [
        (cooling, RejectReason::OnCooldown),
        (dear, RejectReason::NotEnoughMana),
        (muted, RejectReason::NotReady),
        (empty_stick, RejectReason::NoCharges),
        (item("ring_of_health"), RejectReason::NotCastable),
    ];
    for (held, reason) in cases {
        let mut bench = Bench::new();
        bench.put(slot, held);
        expect(
            [bench.press("Z"), bench.click(Vec2::ZERO, &[])],
            Expected::owner(
                "refused at once, with nothing left to aim",
                [Told::Refused(slot, reason), Told::Nothing],
            ),
        );
    }
    expect(
        all_slots()
            .map(|(key, _)| Bench::new().press(key))
            .collect::<Vec<_>>(),
        Expected::owner(
            "an empty slot says so",
            all_slots()
                .map(|(_, slot)| Told::Refused(slot, RejectReason::EmptySlot))
                .collect(),
        ),
    );
}

/// Everything about a key that gives it nothing to do now, with the word for it.
fn dead_keys() -> Vec<(&'static str, Option<ItemView>, RejectReason)> {
    let staff = item("force_staff");
    let mut resting = staff;
    resting.set_cooldown_left(Ticks::new(40));
    let mut dear = staff;
    dear.set_mana_cost(5000);
    let mut muted = staff;
    muted.set_mute_left(Ticks::new(40));
    vec![
        ("X", None, RejectReason::EmptySlot),
        ("X", Some(item("ring_of_health")), RejectReason::NotCastable),
        ("X", Some(resting), RejectReason::OnCooldown),
        ("ALT+X", Some(resting), RejectReason::OnCooldown),
        ("X", Some(dear), RejectReason::NotEnoughMana),
        ("ALT+X", Some(dear), RejectReason::NotEnoughMana),
        ("X", Some(muted), RejectReason::NotReady),
    ]
}

#[test]
fn a_key_with_nothing_to_use_leaves_the_current_aim_alone() {
    for (key, held, reason) in dead_keys() {
        for quick_items in [false, true] {
            let mut bench = Bench::holding(ItemSlot::of::<0>(), "blink");
            if let Some(held) = held {
                bench.put(ItemSlot::of::<1>(), held);
            }
            let ahead = bench.hero_mut().pos;
            let aimed = bench.press("Z");
            // Quickcast fires on the press, so an aim that waits was begun without it.
            bench.router.set_preferences(CastPreferences {
                quick_items,
                ..CastPreferences::default()
            });
            expect(
                [aimed, bench.press(key), bench.click(ahead, &[])],
                Expected::owner(
                    "the dagger still jumps where the player clicks",
                    [
                        Told::Aim(Aim::Point),
                        Told::Refused(ItemSlot::of::<1>(), reason),
                        used(ItemSlot::of::<0>(), Target::Pos(ahead)),
                    ],
                ),
            );
        }
    }
}

#[test]
fn a_key_with_nothing_to_use_between_two_taps_does_not_part_them() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "force_staff");
    let own = bench.hero_mut().id;
    let taps = ["Z", "X", "Z"].map(|key| bench.press(key));
    expect(
        taps,
        Expected::owner(
            "the staff is used on oneself all the same",
            [
                Told::Aim(Aim::Unit),
                Told::Refused(ItemSlot::of::<1>(), RejectReason::EmptySlot),
                used(ItemSlot::of::<0>(), Target::Unit(own)),
            ],
        ),
    );
}

#[test]
fn a_resting_item_can_still_be_handed_to_an_ally() {
    let slot = ItemSlot::of::<0>();
    let mut resting = item("tango");
    resting.set_cooldown_left(Ticks::new(40));
    let mut bench = Bench::new();
    bench.put(slot, resting);
    let mut ally = bench.enemy();
    ally.id = EntityId::new(4242, 1);
    ally.team = Team::Radiant;
    bench.view.units.push(ally.clone());
    bench.show();
    expect(
        [bench.press("Z"), bench.click(ally.pos, &[ally.id])],
        Expected::contract(
            "handing one over waits for no cooldown",
            [Told::Aim(Aim::Tree), used(slot, Target::Unit(ally.id))],
        ),
    );
}

#[test]
fn an_item_that_left_its_slot_is_not_used_by_a_click_that_was_meant_for_it() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "force_staff");
    let enemy = bench.enemy();
    let _ = bench.press("Z");
    bench.put(ItemSlot::of::<0>(), item("cyclone"));
    expect(
        bench.click(enemy.pos, &[enemy.id]),
        Expected::owner(
            "the click is void",
            Told::Missed(InputError::ChangedBinding),
        ),
    );
}

#[test]
fn an_order_for_an_item_that_was_swapped_since_it_was_seen_is_not_sent() {
    let mut bench = Bench::holding(ItemSlot::of::<0>(), "phase_boots");
    let snap = bench.app.snapshot(bench.at);
    let stamp = snap.frame.as_ref().expect("a match in view").presented();
    bench.put(ItemSlot::of::<0>(), item("power_treads"));
    let order = Input::Play(stamp, Action::Use(ItemSlot::of::<0>(), Target::None));
    bench.app.push_input(bench.at, order).expect("room for it");
    let at = bench.at;
    let refused = bench.app.advance_to(at, |_| {}).err();
    let changed = gemdota_engine::api::AppError::Input(InputError::ChangedBinding);
    expect(
        refused,
        Expected::contract("the slot holds something else by now", Some(changed)),
    );
}

#[test]
#[ignore = "red: GD-G16-023: only the first Dagon shows its beam"]
fn every_dagon_shows_its_beam() {
    use super::super::{
        duel::{Aim, Duel},
        hud_heroes::expect_that,
    };
    let mut duel = Duel::against(HeroId::SVEN, HeroId::AXE, [600, 0]);
    let foe = duel.foe.expect("enemy Axe");
    let mut beamless = Vec::new();
    for key in [
        "item_dagon",
        "item_dagon_2",
        "item_dagon_3",
        "item_dagon_4",
        "item_dagon_5",
    ] {
        let max_hp = duel.read(foe, |u| u.max_hp);
        if let Some(hp) = dotaoss_proto::CheatHp::new(max_hp) {
            duel.cheat(dotaoss_proto::Cheat::SetVitals {
                target: Target::Unit(foe),
                vitals: dotaoss_proto::CheatVitals::Hp(hp),
            });
        }
        duel.give(key);
        duel.ticks(20);
        duel.screen.forget();
        duel.cast(key, Aim::Foe);
        let mut beam = 0u32;
        for _ in 0..25 {
            duel.ticks(1);
            let drawn_beam: u32 = duel
                .screen
                .presenter
                .effect_snapshots()
                .into_iter()
                .filter(|e| e.root.ends_with("items_fx/dagon.vpcf"))
                .flat_map(|e| e.draws)
                .map(|d| d.count)
                .sum();
            beam = beam.max(drawn_beam);
        }
        duel.expect_heard(&[("DOTA_Item.Dagon.Activate", 1)]);
        if beam == 0 {
            beamless.push(key);
        }
    }
    expect_that(
        &beamless,
        beamless.is_empty(),
        "Dagon levels 1 through 5 all draw their beam effect",
    );
}

#[test]
#[ignore = "red: GD-G16-027: the bolt of Phylactery is heard, but not seen"]
fn phylactery_throws_its_bolt() {
    use super::super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    let mut duel = Duel::against(hero("phantom_assassin"), HeroId::AXE, [600, 0]);
    duel.give("item_phylactery");
    duel.ticks(30);
    duel.screen.forget();
    duel.cast("phantom_assassin_stifling_dagger", Aim::Foe);
    let mut bolt_drawn = 0u32;
    for _ in 0..70 {
        duel.ticks(1);
        bolt_drawn = bolt_drawn.max(duel.screen.drawn("items_fx/phylactery"));
        if duel.screen.heard("Item.Phylactery.Target") > 0 && bolt_drawn > 0 {
            break;
        }
    }
    duel.expect_heard(&[("Item.Phylactery.Target", 1)]);
    expect_that(
        bolt_drawn,
        bolt_drawn > 0,
        "Phylactery draws items_fx/phylactery.vpcf when empowering a targeted spell",
    );
}
