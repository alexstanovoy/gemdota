//! Facts of a match that casting and carrying everything does not bring about: a body at each level
//! of its ability, what is destroyed after it was laid, what a kill pays, and what an item wards off.
use super::{Arena, ArenaTargets, Driver, hero_by_suffix};
use dotaoss_proto::{
    AbilityId, AbilityListIndex, AbilitySlot, Cheat, CheatDamage, CheatGameTime, CheatHitDamage,
    CheatHp, CheatNeutralTier, CheatVitals, CreepSide, DamageKind, EntityId, HeroId, ItemId,
    ItemSlot, TalentSlot, Target, Team, UnitKind, Vec2,
};
use gemdota_engine::api::Action;

pub(super) fn exercise_rare_facts(driver: &mut Driver) {
    bodies_by_level(driver);
    laid_and_destroyed(driver);
    forms_and_stacks(driver);
    flagbearers(driver);
    tormentors(driver);
    items_that_guard(driver);
    items_that_strike(driver);
    items_used_on_others(driver);
    items_channelled(driver);
    an_item_of_ones_own(driver);
    through_the_gates(driver);
    held_back_and_spread(driver);
    a_zealot_for_a_friend(driver);
    a_level_gained(driver);
    a_shrine_taken(driver);
    cut_short(driver);
    a_culling_kill(driver);
}

fn ability(key: &str) -> AbilityId {
    AbilityId::from_key(key).unwrap_or_else(|| panic!("no ability {key}"))
}

fn item(key: &str) -> ItemId {
    dotaoss_core::item_by_key(key).unwrap_or_else(|| panic!("no item {key}"))
}

impl Arena<'_> {
    /// Has the hero know an ability at a level, and nothing else.
    fn relearn(&mut self, known: AbilityId, level: u8) {
        self.cheat_step(Cheat::UnlearnAbilities);
        let Some(own) = self.own_hero() else { return };
        let abilities = self.snapshot_abilities(own);
        let held = abilities.iter().find(|(_, id, ..)| *id == known);
        let slot = held.and_then(|(index, ..)| AbilityListIndex::new(*index));
        let slot = slot.unwrap_or_else(|| panic!("nobody has {:?}", known.key()));
        for _ in 0..level {
            self.cheat_step(Cheat::LearnAbility { slot });
        }
    }

    fn cast(&mut self, known: AbilityId, target: Target, ticks: usize) {
        let Some(own) = self.own_hero() else { return };
        let abilities = self.snapshot_abilities(own);
        let held = abilities.iter().find(|(_, id, ..)| *id == known);
        if let Some(slot) = held.and_then(|(index, ..)| AbilitySlot::new(*index)) {
            self.try_action(Action::Cast(slot, target));
        }
        self.step(ticks);
    }

    /// Puts an item into the hands of the hero, who is seen with it some ticks later.
    fn give(&mut self, id: ItemId) {
        self.cheat_step(Cheat::Item { item: id });
        self.step(6);
    }

    fn use_item(&mut self, id: ItemId, target: Target, ticks: usize) {
        let slot = self.view().and_then(|view| {
            let mut items = view.unit(self.own_hero()?)?.items.iter();
            let index = items.position(|held| held.as_ref().is_some_and(|held| held.id == id))?;
            ItemSlot::new(u8::try_from(index).ok()?)
        });
        if let Some(slot) = slot {
            self.try_action(Action::Use(slot, target));
        }
        self.step(ticks);
    }

    /// The living units whose name ends like that.
    fn all_of(&self, ending: &str) -> Vec<EntityId> {
        let is_one = |key: Option<&str>| key.is_some_and(|key| key.ends_with(ending));
        let units = self.view().into_iter().flat_map(|view| &view.units);
        let units =
            units.filter(|unit| unit.hp > 0 && is_one(unit.template.and_then(|name| name.key())));
        units.map(|unit| unit.id).collect()
    }

    fn destroy_all(&mut self, ending: &str) {
        for unit in self.all_of(ending) {
            let target = Target::Unit(unit);
            self.cheat_step(Cheat::Destroy { target });
        }
        self.step(6);
    }

    fn attack(&mut self, target: Option<EntityId>, ticks: usize) {
        if let Some(target) = target {
            self.cheat_step(Cheat::Wtf { on: false });
            self.try_action(Action::Attack(Target::Unit(target)));
            self.step(ticks);
        }
    }

    /// Has a foe throw a bolt that stuns at our hero.
    fn suffer_a_bolt(&mut self) {
        let sven = self.sven;
        self.cheat_step(Cheat::CreateHero {
            hero: sven,
            enemy: true,
            at: self.enemy1_pos,
        });
        self.cheat_step(Cheat::LevelBots { count: 29 });
        let foes = self.view().into_iter().flat_map(|view| &view.units);
        let mut foes = foes.filter(|unit| unit.team == Team::Dire && unit.hero == Some(sven));
        let foe = foes.next().map(|unit| unit.id);
        let (Some(own), Some(foe), Some(slot)) = (self.own_hero(), foe, AbilitySlot::new(0)) else {
            return;
        };
        if self.select_unit(foe) {
            self.try_action(Action::Learn(slot));
            self.step(2);
            self.try_action(Action::Cast(slot, Target::Unit(own)));
            self.step(45);
        }
        let _ = self.select_unit(own);
    }

    /// Has a wave come, and brings down the one of it that bears the flag.
    fn fell_flagbearer(&mut self, ending: &str) {
        self.cheat_step(Cheat::SpawnCreeps);
        self.step(10);
        let amount = CheatHitDamage::new(50_000).expect("a blow");
        for flagbearer in self.all_of(ending) {
            self.cheat_step(Cheat::Hit {
                target: Target::Unit(flagbearer),
                amount,
                kind: DamageKind::Pure,
                attributed: true,
            });
        }
        self.step(6);
        self.cheat_step(Cheat::KillCreeps {
            which: CreepSide::All,
        });
    }

    fn die_and_return(&mut self) {
        self.cheat_step(Cheat::Suicide);
        self.step(10);
        self.cheat_step(Cheat::Respawn);
        self.step(6);
    }
}

fn bodies_by_level(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_tiny"), driver);
    for level in 0..=3 {
        arena.relearn(ability("tiny_grow"), level);
        arena.step(4);
        arena.die_and_return();
    }
    Arena::open(hero_by_suffix("_brewmaster"), driver).die_and_return();
}

fn laid_and_destroyed(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_undying"), driver);
    for level in 1..=4 {
        let tombstone = ability("undying_tombstone");
        arena.relearn(tombstone, level);
        arena.cast(tombstone, Target::Pos(arena.enemy1_pos), 30);
        arena.destroy_all(&format!("_unit_tombstone{level}"));
    }
    let mut arena = Arena::open(hero_by_suffix("_bex"), driver);
    arena.cast(
        ability("bex_cosmic_horrors"),
        Target::Pos(arena.enemy1_pos),
        60,
    );
    arena.destroy_all("_bex_cosmic_horror");
    for (ward, template) in [
        ("item_ward_observer", "_observer_wards"),
        ("item_ward_sentry", "_sentry_wards"),
    ] {
        arena.give(item(ward));
        arena.use_item(item(ward), Target::Pos(arena.ally_pos), 30);
        arena.destroy_all(template);
    }
}

fn forms_and_stacks(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_dragon_knight"), driver);
    let form = ability("dragon_knight_elder_dragon_form");
    arena.relearn(form, 0);
    arena.cast(form, Target::None, 20);
    let enemy = arena.own_hero().and_then(|own| arena.targets(own).enemy);
    arena.attack(enemy, 70);

    let mut arena = Arena::open(hero_by_suffix("_nevermore"), driver);
    for _ in 0..3 {
        arena.cheat_step(Cheat::SetFacing {
            target: Target::None,
            toward: arena.enemy1_pos,
        });
        arena.cast(ability("nevermore_shadowraze1"), Target::None, 24);
    }
}

/// Only those of a real wave have a bonus. It is told to those who get it, who have to be on the
/// side of the viewer.
fn flagbearers(driver: &mut Driver) {
    let mut arena = Arena::open_on(dotaoss_core::DOTA_ID, hero_by_suffix("_axe"), driver);
    arena.cheat_step(Cheat::Invulnerable { on: true });
    let seconds = CheatGameTime::new(20 * 60).expect("a time of the match");
    arena.cheat_step(Cheat::SetGameTime { seconds });
    for (foes, own) in [("badguys", "goodguys"), ("goodguys", "badguys")] {
        arena.fell_flagbearer(&format!("_creep_{foes}_flagbearer"));
        // Theirs grow stronger with every barracks of ours that falls.
        for (lanes, rank) in [
            (&["mid"][..], "_upgraded"),
            (&["top", "bot"], "_upgraded_mega"),
        ] {
            for lane in lanes {
                for kind in ["melee", "range"] {
                    arena.destroy_all(&format!("_{own}_{kind}_rax_{lane}"));
                }
            }
            arena.fell_flagbearer(&format!("_creep_{foes}_flagbearer{rank}"));
        }
        arena.cheat_step(Cheat::DemoSwapTeam);
        arena.step(6);
    }
}

/// It stands on the one side of the map by day and on the other by night.
fn tormentors(driver: &mut Driver) {
    use dotaoss_core::{TORMENTOR_DAY_CHASM, TORMENTOR_NIGHT_CHASM};
    let mut arena = Arena::open_on(dotaoss_core::DOTA_ID, hero_by_suffix("_axe"), driver);
    for (minute, chasm) in [(21, TORMENTOR_DAY_CHASM), (35, TORMENTOR_NIGHT_CHASM)] {
        let seconds = CheatGameTime::new(minute * 60).expect("a time of the match");
        arena.cheat_step(Cheat::SetGameTime { seconds });
        let night = chasm == TORMENTOR_NIGHT_CHASM;
        arena.cheat_step(Cheat::TimeOfDay { night });
        arena.cheat_step(Cheat::Teleport { at: chasm });
        arena.step(120);
        arena.destroy_all("_miniboss");
    }
}

fn through_the_gates(driver: &mut Driver) {
    let mut arena = Arena::open_on(dotaoss_core::DOTA_ID, hero_by_suffix("_axe"), driver);
    for _ in 0..2 {
        // The way out of the one is the way into the other.
        for gate in dotaoss_core::DOTA_TWIN_GATES {
            let at = gate.at + Vec2::from_ints(0, -170);
            arena.cheat_step(Cheat::Teleport { at });
            arena.step(4);
            let units = arena.view().into_iter().flat_map(|view| &view.units);
            let mut gates = units.filter(|unit| unit.kind == UnitKind::TwinGate);
            let found = gates.find(|unit| unit.pos == gate.at).map(|unit| unit.id);
            arena.attack(found, 150);
        }
    }
}

/// What a promise held back comes down once it is over, and a curse goes on to those around.
fn held_back_and_spread(driver: &mut Driver) {
    let harm = |arena: &mut Arena<'_>, target: Target, amount: u16| {
        let amount = CheatDamage::new(amount).expect("some damage");
        arena.cheat_step(Cheat::Damage {
            target,
            amount,
            kind: DamageKind::Magical,
        });
    };
    let mut arena = Arena::open(hero_by_suffix("_oracle"), driver);
    let own = arena.own_hero().map_or(Target::None, Target::Unit);
    arena.cast(ability("oracle_false_promise"), own, 20);
    for _ in 0..3 {
        harm(&mut arena, own, 300);
    }
    arena.step(420);

    let mut arena = Arena::open_with_upgrades(hero_by_suffix("_witch_doctor"), true, true, driver);
    let talents = (0..8).filter_map(TalentSlot::new);
    for talent in talents {
        arena.try_action(Action::LearnTalent(talent));
        arena.step(2);
    }
    let curse = ability("witch_doctor_maledict");
    arena.cast(curse, Target::Pos(arena.enemy1_pos), 20);
    let cursed = arena.own_hero().and_then(|own| arena.targets(own).enemy);
    harm(&mut arena, cursed.map_or(Target::None, Target::Unit), 900);
    arena.step(200);
}

fn a_zealot_for_a_friend(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_chen"), driver);
    let Some(own) = arena.own_hero() else { return };
    let ArenaTargets { ally, neutral, .. } = arena.targets(own);
    let creep = neutral.map_or(Target::None, Target::Unit);
    arena.cast(ability("chen_holy_persuasion"), creep, 30);
    for zealot in arena.owned_other_units(own) {
        for (known, target) in [
            ("chen_anoint", Target::None),
            ("chen_martyrdom", ally.map_or(Target::None, Target::Unit)),
        ] {
            let _ = arena.select_unit(zealot);
            let known = ability(known);
            let abilities = arena.snapshot_abilities(zealot);
            let held = abilities.iter().find(|(_, id, ..)| *id == known);
            if let Some(slot) = held.and_then(|(index, ..)| AbilitySlot::new(*index)) {
                arena.try_action(Action::Cast(slot, target));
                arena.step(24);
            }
        }
    }
}

/// While something is missing that a level makes up for.
fn a_level_gained(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_axe"), driver);
    let seer = hero_by_suffix("_dark_seer");
    arena.cheat_step(Cheat::CreateHero {
        hero: seer,
        enemy: false,
        at: arena.stage_pos,
    });
    arena.step(6);
    let units = arena.view().into_iter().flat_map(|view| &view.units);
    let mut seers = units.filter(|unit| unit.hero == Some(seer));
    let target = seers
        .next()
        .map_or(Target::None, |unit| Target::Unit(unit.id));
    let hp = CheatHp::new(100).expect("some health");
    let vitals = CheatVitals::Hp(hp);
    arena.cheat_step(Cheat::SetVitals { target, vitals });
    arena.cheat_step(Cheat::LevelBots { count: 3 });
    arena.step(10);
}

fn items_that_guard(driver: &mut Driver) {
    let hero = hero_by_suffix("_vengefulspirit");
    for guard in [
        "item_lotus_orb",
        "item_infused_raindrop",
        "item_consecrated_wraps",
    ] {
        let mut arena = Arena::open(hero, driver);
        arena.give(item(guard));
        let Some(own) = arena.own_hero() else {
            continue;
        };
        arena.use_item(item(guard), Target::Unit(own), 4);
        arena.suffer_a_bolt();
        arena.cheat_step(Cheat::Refresh);
        arena.suffer_a_bolt();
        arena.settle_and_expire();
    }
}

fn items_that_strike(driver: &mut Driver) {
    let hero = hero_by_suffix("_vengefulspirit");
    for weapon in [
        "item_lifesteal",
        "item_mask_of_madness",
        "item_satanic",
        "item_disperser",
    ] {
        let mut arena = Arena::open(hero, driver);
        arena.give(item(weapon));
        strike_all(&mut arena);
    }
    let mut arena = Arena::open(hero, driver);
    let shiv = item("item_serrated_shiv");
    let tier = dotaoss_core::neutral_artifact_tier(shiv).and_then(CheatNeutralTier::new);
    arena.cheat_step(Cheat::EquipNeutral {
        tier,
        artifact: Some(shiv),
        enchantment: None,
        curio_boost: false,
    });
    strike_all(&mut arena);
    strike_all(&mut arena);
}

fn strike_all(arena: &mut Arena<'_>) {
    let Some(own) = arena.own_hero() else { return };
    let ArenaTargets { enemy, .. } = arena.targets(own);
    arena.attack(enemy, 120);
    let creeps = arena.view().into_iter().flat_map(|view| &view.units);
    let mut creeps = creeps
        .filter(|unit| unit.team == Team::Dire && unit.kind == UnitKind::CreepMelee && unit.hp > 0);
    let creep = creeps.next().map(|unit| unit.id);
    arena.attack(creep, 90);
}

fn items_used_on_others(driver: &mut Driver) {
    let hero: HeroId = hero_by_suffix("_vengefulspirit");
    let shared = [
        "item_tango",
        "item_enchanted_mango",
        "item_famango",
        "item_great_famango",
        "item_greater_famango",
        "item_foragers_mana",
        "item_ward_observer",
        "item_ward_sentry",
    ];
    for some in shared.chunks(4) {
        let mut arena = Arena::open(hero, driver);
        for gift in some {
            arena.give(item(gift));
            let ally = arena.own_hero().and_then(|own| arena.targets(own).ally);
            if let Some(ally) = ally {
                arena.use_item(item(gift), Target::Unit(ally), 40);
            }
        }
    }
    let mut arena = Arena::open(hero, driver);
    let helm = item("item_helm_of_the_dominator");
    arena.give(helm);
    let neutral = arena.own_hero().and_then(|own| arena.targets(own).neutral);
    if let Some(neutral) = neutral {
        arena.use_item(helm, Target::Unit(neutral), 14);
    }
}

/// To the end, where using one after another cuts each of them short.
fn items_channelled(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_vengefulspirit"), driver);
    for hammer in ["item_meteor_hammer", "item_starforge"] {
        arena.give(item(hammer));
        arena.use_item(item(hammer), Target::Pos(arena.enemy1_pos), 90);
    }
}

/// A witch doctor begins with an artifact that counts until it is used.
fn an_item_of_ones_own(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_witch_doctor"), driver);
    arena.step(40);
    arena.try_action(Action::Use(ItemSlot::NEUTRAL, Target::None));
    arena.step(20);
}

fn a_shrine_taken(driver: &mut Driver) {
    let mut arena = Arena::open_on(dotaoss_core::DOTA_ID, hero_by_suffix("_axe"), driver);
    // They are ready anew every seven minutes.
    let seconds = CheatGameTime::new(14 * 60 - 1).expect("a time of the match");
    arena.cheat_step(Cheat::SetGameTime { seconds });
    arena.step(40);
    for shrine in dotaoss_core::DOTA_SHRINES {
        let at = shrine + Vec2::from_ints(0, -150);
        arena.cheat_step(Cheat::Teleport { at });
        arena.step(150);
    }
}

/// A channel interrupted before it is over.
fn cut_short(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_dawnbreaker"), driver);
    let guardian = ability("dawnbreaker_solar_guardian");
    arena.cast(guardian, Target::Pos(arena.ally_pos), 6);
    arena.suffer_a_bolt();
}

/// An execute below threshold, so the kill boost spreads to the caster and allies.
fn a_culling_kill(driver: &mut Driver) {
    let mut arena = Arena::open(hero_by_suffix("_axe"), driver);
    let Some(enemy) = arena.own_hero().and_then(|own| arena.targets(own).enemy) else {
        return;
    };
    let target = Target::Unit(enemy);
    let hp = CheatHp::new(100).expect("low health");
    arena.cheat_step(Cheat::SetVitals {
        target,
        vitals: CheatVitals::Hp(hp),
    });
    arena.cast(ability("axe_culling_blade"), target, 45);
}
