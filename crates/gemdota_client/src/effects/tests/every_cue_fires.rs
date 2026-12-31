//! Headless `EffectStage` + `dotaoss` harness driving all 128 heroes, active items, summons, and
//! neutral creeps through the real `Book` and `EffectStage` (`observe_tick` + `sync_frame`),
//! asserting every cue row in `effects.tsv` spawns a placed `LiveEffect` or matches the
//! monotonically ratcheted `data/unreachable_cues_baseline.tsv`.
use super::{
    EffectBinding, EffectStage, EffectSyncContext, MapView, SelectionRingInputs,
    book::{Book, Subject},
};
use crate::{
    cast::{ActorPoses, Cast},
    fog::FogGrid,
    hydrate::{ParticleTree, synthetic_particle_tree},
};
use dotaoss_core::{Behavior, TargetTeam};
use dotaoss_proto::{
    AbilityId, AbilitySlot, ActionPhase, Aim, Cheat, CheatDamage, CheatHp, CheatNeutralTier,
    CreepTier, DamageKind, DemoUnit, EffectId, EntityId, Fixed, HeroId, Inflictor, ItemId,
    ItemSlot, LaneCreepKind, MapId, NeutralId, SlotId, Target, Team, UnitTemplateId, Vec2,
    WorldView,
};
use gemdota_assets::{CueRow, Trigger, parse_cue_row};
use gemdota_engine::api::{
    Action, CourierCommand, Duration, GameTime, Input, Instant, Manual, TerrainGrid, TickContext,
};
use gemdota_feed::{LocalConfig, Match};
use std::collections::{BTreeMap, BTreeSet};

#[path = "rare_facts.rs"]
mod rare_facts;

const EFFECTS_TSV: &str = include_str!("../../../../gemdota_cooker/data/effects.tsv");
const BASELINE_TSV: &str = include_str!("../../../data/unreachable_cues_baseline.tsv");
const HIDDEN_BODY_TSV: &str = include_str!("../../../data/hidden_body.tsv");

type CueKey = (String, String, String, String);

struct TableRow {
    number: u64,
    trigger: String,
    subject_key: String,
    until_word: String,
    parsed: CueRow,
    bound_subject: Option<Subject>,
}

impl TableRow {
    fn key(&self) -> CueKey {
        (
            self.trigger.clone(),
            self.subject_key.clone(),
            self.until_word.clone(),
            self.parsed.system.clone(),
        )
    }
}

/// Has a stage start `tree` by a row of the table.
pub(super) fn bind(stage: &mut EffectStage, number: u64, row: &[&str], tree: ParticleTree) {
    let row = parse_cue_row(row).expect("a row of the table");
    let bound = stage
        .book
        .insert_test_binding(number, &row.ability, row.cue, tree);
    bound.expect("something of the match");
}

fn load_table_into_book(book: &mut Book) -> Vec<TableRow> {
    let tree = synthetic_particle_tree(0, 4);
    let mut rows = Vec::new();
    for (idx, entry) in gemdota_assets::tsv::rows(EFFECTS_TSV).enumerate() {
        let [trigger, subject_key, _owner, _system, end, _points, _seen] =
            entry.exact::<7>().expect("effects.tsv row has 7 columns");
        let parsed = parse_cue_row(&entry.cols).unwrap_or_else(|| {
            panic!(
                "effects.tsv:{}: failed to parse cue row: {}",
                entry.line, entry.raw
            )
        });
        let number = idx as u64;
        let bound_subject =
            book.insert_test_binding(number, &parsed.ability, parsed.cue.clone(), tree.clone());
        let until_word = end.split_whitespace().next().unwrap_or("out").to_owned();
        rows.push(TableRow {
            number,
            trigger: trigger.to_owned(),
            subject_key: subject_key.to_owned(),
            until_word,
            parsed,
            bound_subject,
        });
    }
    rows
}

fn parse_baseline(text: &str) -> Result<BTreeMap<CueKey, String>, String> {
    let mut out = BTreeMap::new();
    let mut prev: Option<CueKey> = None;
    for entry in gemdota_assets::tsv::rows(text) {
        let Some([trigger, subject, until, system, reason]) = entry.exact::<5>() else {
            return Err(format!(
                "unreachable_cues_baseline.tsv:{}: expected 5 tab columns",
                entry.line
            ));
        };
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(format!(
                "unreachable_cues_baseline.tsv:{}: empty reason",
                entry.line
            ));
        }
        let key = (
            trigger.to_owned(),
            subject.to_owned(),
            until.to_owned(),
            system.to_owned(),
        );
        if let Some(p) = &prev
            && *p >= key
        {
            return Err(format!(
                "unreachable_cues_baseline.tsv:{}: rows must be strictly sorted and unique",
                entry.line
            ));
        }
        prev = Some(key.clone());
        out.insert(key, reason.to_owned());
    }
    Ok(out)
}

fn check_ratchet(
    unfired: &BTreeMap<CueKey, &'static str>,
    baseline_text: &str,
) -> Result<(), String> {
    let baseline = parse_baseline(baseline_text)?;
    let added: Vec<&CueKey> = unfired
        .keys()
        .filter(|k| !baseline.contains_key(*k))
        .collect();
    if !added.is_empty() {
        let preview: Vec<String> = added
            .iter()
            .take(20)
            .map(|(t, s, u, sys)| {
                format!(
                    "  {t}\t{s}\t{u}\t{sys}\t{}",
                    unfired[&(t.clone(), s.clone(), u.clone(), sys.clone())]
                )
            })
            .collect();
        return Err(format!(
            "every_cue_fires regression: {} cue(s) stopped firing outside baseline:\n{}",
            added.len(),
            preview.join("\n")
        ));
    }
    let resolved: Vec<&CueKey> = baseline
        .keys()
        .filter(|k| !unfired.contains_key(*k))
        .collect();
    if !resolved.is_empty() {
        let preview: Vec<String> = resolved
            .iter()
            .take(20)
            .map(|(t, s, u, sys)| format!("  {t}\t{s}\t{u}\t{sys}"))
            .collect();
        return Err(format!(
            "every_cue_fires ratchet: {} baseline cue(s) now fire cleanly — shrink data/unreachable_cues_baseline.tsv:\n{}",
            resolved.len(),
            preview.join("\n")
        ));
    }
    let changed_reasons: Vec<String> = unfired
        .iter()
        .filter_map(|(k, &actual)| {
            let expected = baseline.get(k)?;
            (expected != actual).then(|| {
                format!(
                    "  {}\t{}\t{}\t{}: baseline={expected}, actual={actual}",
                    k.0, k.1, k.2, k.3
                )
            })
        })
        .collect();
    if !changed_reasons.is_empty() {
        return Err(format!(
            "every_cue_fires reason drift: {} baseline row(s) changed classification:\n{}",
            changed_reasons.len(),
            changed_reasons
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(())
}

fn hero_by_suffix(suffix: &str) -> HeroId {
    dotaoss_core::HEROES
        .iter()
        .find(|h| !h.key.is_empty() && h.key.ends_with(suffix))
        .map(|h| h.id)
        .unwrap_or_else(|| panic!("expected hero ending with {suffix}"))
}

fn default_neutral_id() -> NeutralId {
    for (idx, def) in dotaoss_core::NEUTRALS.iter().enumerate() {
        if idx > 0 && def.offered && !def.unit.is_empty() && def.def.max_hp > 0 {
            return NeutralId(idx as u16);
        }
    }
    NeutralId(1)
}

struct Driver {
    stage: EffectStage,
    terrain: TerrainGrid,
    cast: Cast,
    fog: FogGrid,
    combat_meta: BTreeMap<String, gemdota_assets::UnitCombatMeta>,
    fired_entries: BTreeSet<u64>,
    cast_counts: BTreeMap<Inflictor, u32>,
    observed_effects: BTreeSet<EffectId>,
    observed_effect_ends: BTreeSet<EffectId>,
    observed_units: BTreeSet<UnitTemplateId>,
    prev_effects: BTreeSet<(EntityId, EffectId)>,
    watched_effect_ends: BTreeMap<EffectId, Vec<u64>>,
    watched_ground_ends: BTreeMap<AbilityId, Vec<u64>>,
    blast_abilities: BTreeSet<AbilityId>,
    hidden_body_watched: BTreeMap<EffectId, &'static str>,
    hidden_body_ticks: BTreeMap<&'static str, (u32, u32)>,
}

impl Driver {
    fn new(rows: &[TableRow], stage: EffectStage) -> Self {
        let mut watched_effect_ends: BTreeMap<EffectId, Vec<u64>> = BTreeMap::new();
        let mut watched_ground_ends: BTreeMap<AbilityId, Vec<u64>> = BTreeMap::new();
        let mut blast_abilities: BTreeSet<AbilityId> = BTreeSet::new();
        for row in rows {
            match (row.parsed.cue.on, row.bound_subject) {
                (Trigger::EffectEnd, Some(Subject::Effect(eff))) => {
                    watched_effect_ends.entry(eff).or_default().push(row.number);
                }
                (Trigger::GroundEnd, Some(Subject::Ability(ab))) => {
                    watched_ground_ends.entry(ab).or_default().push(row.number);
                }
                (Trigger::Blast, Some(Subject::Ability(ab))) => {
                    blast_abilities.insert(ab);
                }
                _ => {}
            }
        }
        let mut hidden_body_watched = BTreeMap::new();
        let mut hidden_body_ticks = BTreeMap::new();
        for line in HIDDEN_BODY_TSV.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(id) = EffectId::from_key(line) {
                hidden_body_watched.insert(id, line);
                hidden_body_ticks.insert(line, (0u32, 0u32));
            }
        }
        Self {
            stage,
            terrain: TerrainGrid::flat(Fixed::from_int(128)),
            cast: Cast::default(),
            fog: FogGrid::new(1),
            combat_meta: BTreeMap::new(),
            fired_entries: BTreeSet::new(),
            cast_counts: BTreeMap::new(),
            observed_effects: BTreeSet::new(),
            observed_effect_ends: BTreeSet::new(),
            observed_units: BTreeSet::new(),
            prev_effects: BTreeSet::new(),
            watched_effect_ends,
            watched_ground_ends,
            blast_abilities,
            hidden_body_watched,
            hidden_body_ticks,
        }
    }

    fn cast_count(&self, inf: Inflictor) -> u32 {
        self.cast_counts.get(&inf).copied().unwrap_or(0)
    }

    fn observe_tick(&mut self, ctx: &TickContext<'_>) {
        self.stage.observe_tick(&self.terrain, ctx);
        for fact in ctx.facts() {
            match fact.event() {
                dotaoss_proto::EventKind::AbilityCast { ability, .. } => {
                    *self
                        .cast_counts
                        .entry(Inflictor::Ability(*ability))
                        .or_default() += 1;
                }
                dotaoss_proto::EventKind::ItemUsed { item, .. } => {
                    *self.cast_counts.entry(Inflictor::Item(*item)).or_default() += 1;
                }
                _ => {}
            }
        }
        if let Some(view) = ctx.view() {
            let mut curr_effects = BTreeSet::new();
            for unit in &view.units {
                if let Some(tpl) = unit.template {
                    self.observed_units.insert(tpl);
                }
                let has_hidden = unit.statuses.bits & dotaoss_proto::StatusFlags::HIDDEN_BODY != 0;
                for eff in &unit.effects {
                    self.observed_effects.insert(eff.id);
                    curr_effects.insert((unit.id, eff.id));
                    if let Some(&key) = self.hidden_body_watched.get(&eff.id) {
                        let entry = self.hidden_body_ticks.entry(key).or_default();
                        entry.0 += 1;
                        entry.1 += u32::from(has_hidden);
                    }
                }
            }
            for &(_, eff_id) in self.prev_effects.difference(&curr_effects) {
                self.observed_effect_ends.insert(eff_id);
            }
            self.prev_effects = curr_effects;
        }
    }

    fn sync_snapshot(&mut self, game: &Match, now: Instant, fallback_focus: Vec2) {
        let snap = game.snapshot(now);
        let Some(frame) = snap.frame.as_ref() else {
            return;
        };
        let game_micros = frame.game_time().micros();
        let focus = snap
            .selected_unit
            .and_then(|id| frame.unit(id))
            .map(|u| u.observation().pos)
            .unwrap_or(fallback_focus);
        let poses = ActorPoses::new(&self.cast, GameTime::from_micros(game_micros));
        let _ = self.stage.sync_frame(EffectSyncContext {
            frame: Some(frame),
            terrain: &self.terrain,
            game_micros,
            selection: SelectionRingInputs {
                seat: snap.authority.seat,
                viewer_team: Some(Team::Radiant),
                primary_unit: snap.selected_unit,
                selected_units: snap.selected_units,
                hovered_unit: None,
                combat_meta: &self.combat_meta,
            },
            cast_range: None,
            cast_aims: Vec::new(),
            poses: &poses,
            cues: Vec::new(),
            markers: Vec::new(),
            world_props: Vec::new(),
            view: MapView {
                focus,
                fog: &self.fog,
                bounds: None,
            },
            falls: Vec::new(),
            pings: Vec::new(),
        });
        for eff in &self.stage.active {
            if let Some(number) = eff.fired_entry_number() {
                self.fired_entries.insert(number);
            }
        }
    }

    fn has_unfired_watched_end(&self, view: &WorldView) -> bool {
        for unit in &view.units {
            for eff in &unit.effects {
                if let Some(entries) = self.watched_effect_ends.get(&eff.id)
                    && entries.iter().any(|n| !self.fired_entries.contains(n))
                {
                    return true;
                }
            }
        }
        for zone in &view.ground_zones {
            if let Inflictor::Ability(ab) = zone.inflictor
                && let Some(entries) = self.watched_ground_ends.get(&ab)
                && entries.iter().any(|n| !self.fired_entries.contains(n))
            {
                return true;
            }
        }
        false
    }

    fn has_pending_unfired_delayed_cue(&self, game_micros: i64) -> bool {
        self.stage.active.iter().any(|eff| {
            matches!(
                &eff.binding,
                EffectBinding::Act(tie)
                    if !tie.placed
                        && eff.start.at.micros() > game_micros
                        && !self.fired_entries.contains(&tie.entry.number)
            )
        })
    }

    fn has_active_blast_summon(&self, view: &WorldView) -> bool {
        view.units.iter().any(|u| {
            u.hp > 0
                && matches!(u.summoned_by, Some(Inflictor::Ability(ab)) if self.blast_abilities.contains(&ab))
        })
    }

    fn classify_unfired(&self, row: &TableRow) -> &'static str {
        let Some(subject) = row.bound_subject else {
            return "unbound_subject";
        };
        let owner_inf = (!row.parsed.ability.is_empty()).then(|| {
            if row.parsed.ability.starts_with("item_") {
                dotaoss_core::item_by_key(&row.parsed.ability)
                    .map(Inflictor::Item)
                    .or_else(|| AbilityId::from_key(&row.parsed.ability).map(Inflictor::Ability))
            } else {
                AbilityId::from_key(&row.parsed.ability)
                    .map(Inflictor::Ability)
                    .or_else(|| dotaoss_core::item_by_key(&row.parsed.ability).map(Inflictor::Item))
            }
        });
        let owner_cast = owner_inf
            .flatten()
            .is_some_and(|inf| self.cast_count(inf) > 0);
        let subject_cast = match subject {
            Subject::Ability(a) => self.cast_count(Inflictor::Ability(a)) > 0,
            Subject::Item(i) => self.cast_count(Inflictor::Item(i)) > 0,
            Subject::Effect(e) => self.observed_effects.contains(&e),
            Subject::Unit(u) => self.observed_units.contains(&u),
        };
        if !subject_cast && !owner_cast {
            return "harness_untriggered";
        }
        match row.parsed.cue.on {
            Trigger::Effect => "harness_unobserved_modifier",
            Trigger::EffectEnd => {
                if matches!(subject, Subject::Effect(e) if self.observed_effects.contains(&e))
                    && !matches!(subject, Subject::Effect(e) if self.observed_effect_ends.contains(&e))
                {
                    "harness_modifier_unexpired"
                } else {
                    "harness_unobserved_effect_end"
                }
            }
            Trigger::Flight => "harness_unobserved_flight",
            Trigger::Homing => "harness_unobserved_homing",
            Trigger::Ground | Trigger::GroundEnd => "harness_unobserved_zone",
            Trigger::Hit => "harness_unobserved_hit",
            Trigger::Windup => "harness_unobserved_windup",
            Trigger::Cast => "harness_unobserved_cast",
            Trigger::Bought => "harness_unobserved_bought",
            Trigger::Blow => "harness_unobserved_blow",
            Trigger::Blast => "harness_unobserved_blast",
            Trigger::Orb => "harness_unobserved_orb",
            Trigger::Channel | Trigger::ChannelEnd => "harness_unobserved_channel",
            Trigger::Ready => "harness_unobserved_ready",
            Trigger::Unit => "harness_unobserved_unit",
            Trigger::Proc => "harness_unobserved_proc",
            Trigger::Heal => "harness_unobserved_heal",
            Trigger::Death => "harness_unobserved_death",
            Trigger::Spawn => "harness_unobserved_spawn",
            Trigger::Kill => "harness_unobserved_kill",
            Trigger::Stack => "harness_unobserved_stack",
            Trigger::Struck => "harness_unobserved_blow_taken",
            Trigger::Carried => "harness_unobserved_item",
            Trigger::Crit => "harness_unobserved_crit",
            Trigger::Bonus => "harness_unobserved_bonus",
        }
    }
}

struct ArenaTargets {
    own: Option<EntityId>,
    enemy: Option<EntityId>,
    ally: Option<EntityId>,
    enemy_creep: Option<EntityId>,
    neutral: Option<EntityId>,
}

struct Arena<'a> {
    game: Match,
    now: Instant,
    driver: &'a mut Driver,
    stage_pos: Vec2,
    far_pos: Vec2,
    enemy1_pos: Vec2,
    enemy2_pos: Vec2,
    ally_pos: Vec2,
    neutral_pos: Vec2,
    tree_pos: Vec2,
    axe: HeroId,
    sven: HeroId,
    neutral_id: NeutralId,
    scepter_on: bool,
    shard_on: bool,
    keep_enemy_low: bool,
}

#[derive(Default)]
struct CastState {
    attempted: BTreeSet<AbilityId>,
    failed_once: BTreeSet<AbilityId>,
    exercised_summons: BTreeSet<EntityId>,
    cast_count: usize,
}

impl<'a> Arena<'a> {
    fn open(hero: HeroId, driver: &'a mut Driver) -> Self {
        Self::open_with_upgrades(hero, true, true, driver)
    }

    fn open_with_upgrades(
        hero: HeroId,
        scepter: bool,
        shard: bool,
        driver: &'a mut Driver,
    ) -> Self {
        let mut arena = Self::open_on(dotaoss_core::DEMO_ID, hero, driver);
        arena.set_upgrades(scepter, shard);
        arena.step(6);
        arena
    }

    /// On a map, with neither of the upgrades.
    fn open_on(map: MapId, hero: HeroId, driver: &'a mut Driver) -> Self {
        driver.stage.leave_match();
        driver.prev_effects.clear();
        let now = Manual::instant(1_000_000_000);
        let cfg = if map == dotaoss_core::DEMO_ID {
            LocalConfig::hero_demo(map, hero, "probe")
        } else {
            // With all that a match has, as the demo has no neutral objectives.
            LocalConfig {
                has_cheats: true,
                ..LocalConfig::practice(hero, "probe")
            }
        };
        let game = Match::local(cfg, now).expect("open hero demo local match");
        let axe = hero_by_suffix("_axe");
        let sven = hero_by_suffix("_sven");
        let neutral_id = default_neutral_id();
        let mut arena = Self {
            game,
            now,
            driver,
            stage_pos: Vec2::from_ints(7600, 10560),
            far_pos: Vec2::from_ints(6200, 10560),
            enemy1_pos: Vec2::from_ints(7940, 10560),
            enemy2_pos: Vec2::from_ints(7980, 10635),
            ally_pos: Vec2::from_ints(7780, 10430),
            neutral_pos: Vec2::from_ints(7780, 10740),
            tree_pos: Vec2::from_ints(7730, 10690),
            axe,
            sven,
            neutral_id,
            scepter_on: false,
            shard_on: false,
            keep_enemy_low: false,
        };
        // Step past initial join frame BEFORE toggling Scepter/Shard so `sync_upgrades` sees
        // `!joins` and fires `Trigger::Bought`.
        arena.step(6);
        arena.take_places();
        arena.gather();
        arena
    }

    /// Lays the stage out from where the hero is.
    fn take_places(&mut self) {
        let origin = self
            .view()
            .and_then(|v| Some(v.unit(self.own_hero()?)?.pos))
            .expect("initial hero position");
        let ox = origin.x.to_f32() as i32;
        let oy = origin.y.to_f32() as i32;
        let sx = ox + 500;
        let sy = oy;
        self.stage_pos = Vec2::from_ints(sx, sy);
        // Far position (>1200u from enemy1) for enemy-proximity-breaking items (Smoke of Deceit).
        self.far_pos = Vec2::from_ints(ox - 1050, sy);
        // Align enemy1 -> enemy2 -> tree along +X so fast projectiles fly >= 2 ticks while
        // cleaves, Windranger Shackleshot, Mars Spear impales, and Timber Chain all connect.
        self.enemy1_pos = Vec2::from_ints(sx + 320, sy);
        self.enemy2_pos = Vec2::from_ints(sx + 410, sy);
        self.ally_pos = Vec2::from_ints(sx + 170, sy - 130);
        self.neutral_pos = Vec2::from_ints(sx + 170, sy + 170);
        self.tree_pos = Vec2::from_ints(sx + 490, sy);
    }

    /// Has everybody there whom abilities and items may need.
    fn gather(&mut self) {
        let Self {
            axe,
            sven,
            neutral_id,
            stage_pos,
            ..
        } = *self;
        for cheat in [
            Cheat::AllVision { on: true },
            Cheat::Wtf { on: true },
            Cheat::Levels { count: 30 },
            Cheat::MaxAbilities,
            Cheat::Teleport { at: stage_pos },
            Cheat::CreateHero {
                hero: axe,
                enemy: true,
                at: self.enemy1_pos,
            },
            Cheat::CreateHero {
                hero: axe,
                enemy: true,
                at: self.enemy2_pos,
            },
            Cheat::CreateHero {
                hero: sven,
                enemy: false,
                at: self.ally_pos,
            },
            Cheat::CreateCreeps {
                enemy: true,
                at: self.enemy2_pos,
            },
            Cheat::SpawnUnit {
                unit: DemoUnit::Neutral { id: neutral_id },
                team: Team::Neutral,
                at: self.neutral_pos,
            },
            Cheat::PlantTree { at: self.tree_pos },
            Cheat::PlantTree {
                at: stage_pos + Vec2::from_ints(110, 110),
            },
            Cheat::LevelBots { count: 29 },
        ] {
            self.cheat_step(cheat);
        }
    }

    fn set_upgrades(&mut self, scepter: bool, shard: bool) {
        let mut gained = false;
        if self.scepter_on != scepter {
            self.cheat_step(Cheat::ToggleUpgrade { scepter: true });
            self.scepter_on = scepter;
            gained |= scepter;
        }
        if self.shard_on != shard {
            self.cheat_step(Cheat::ToggleUpgrade { scepter: false });
            self.shard_on = shard;
            gained |= shard;
        }
        if gained {
            self.cheat_step(Cheat::MaxAbilities);
        }
    }

    /// Have the cheat-created enemy hero learn and spend mana on a non-taunting spell (Battle
    /// Hunger) and swing once at our hero, triggering enemy-cast and enemy-hit reactive abilities
    /// (e.g. Nether Ward, Spiked Carapace, Spell Steal, Magic Stick/Wand charges) without leaving
    /// an undispellable taunt on our hero.
    fn trigger_enemy_action(&mut self) {
        self.ensure_actors_alive();
        let Some(own) = self.own_hero() else {
            return;
        };
        let Some(enemy) = self.targets(own).enemy else {
            return;
        };
        self.cheat_step(Cheat::Wtf { on: false });
        if self.select_unit(enemy) {
            if let Some(slot1) = AbilitySlot::new(1) {
                self.try_action(Action::Learn(slot1));
                self.step(2);
                self.try_action(Action::Cast(slot1, Target::Unit(own)));
                self.step(14);
            }
            self.try_action(Action::Attack(Target::Unit(own)));
            self.step(18);
        }
        let _ = self.select_unit(own);
        self.cheat_step(Cheat::Dispel {
            target: Target::None,
            strong: true,
            buffs: false,
        });
        self.cheat_step(Cheat::Wtf { on: true });
    }

    fn step(&mut self, ticks: usize) {
        let step_ns = 33_333_334_u64;
        for _ in 0..ticks {
            self.now = self.now.after(Duration::from_nanos(step_ns)).unwrap();
            let driver = &mut *self.driver;
            self.game
                .advance(self.now, |ctx| driver.observe_tick(&ctx))
                .expect("advance local match");
            self.driver
                .sync_snapshot(&self.game, self.now, self.stage_pos);
        }
    }

    fn try_input(&mut self, make: impl FnOnce(gemdota_engine::api::Presented) -> Input) -> bool {
        let Some(frame) = self.game.snapshot(self.now).frame else {
            return false;
        };
        let stamp = frame.presented();
        let driver = &mut *self.driver;
        self.game
            .input_with(self.now, make(stamp), |ctx| driver.observe_tick(&ctx))
            .is_ok()
    }

    fn try_action(&mut self, action: Action) -> bool {
        self.try_input(|stamp| Input::Play(stamp, action))
    }

    fn select_unit(&mut self, id: EntityId) -> bool {
        let ok = self.try_input(|stamp| Input::Select(stamp, id));
        self.step(1);
        ok
    }

    fn cheat_step(&mut self, cheat: Cheat) {
        self.try_action(Action::Cheat(cheat));
        self.step(2);
    }

    fn view(&self) -> Option<&WorldView> {
        self.game.snapshot(self.now).frame.map(|w| w.snapshot())
    }

    fn game_micros(&self) -> i64 {
        self.game
            .snapshot(self.now)
            .frame
            .map_or(0, |f| f.game_time().micros())
    }

    fn own_hero(&self) -> Option<EntityId> {
        let seat = SlotId::of::<0>();
        self.view()?.units.iter().find_map(|u| {
            (u.owner == Some(seat) && u.hero.is_some() && !u.is_illusion).then_some(u.id)
        })
    }

    fn owned_other_units(&self, own: EntityId) -> Vec<EntityId> {
        let seat = SlotId::of::<0>();
        self.view()
            .map(|v| {
                v.units
                    .iter()
                    .filter(|u| {
                        u.owner == Some(seat)
                            && u.id != own
                            && u.hp > 0
                            && u.kind != dotaoss_proto::UnitKind::Courier
                    })
                    .map(|u| u.id)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn targets(&self, actor: EntityId) -> ArenaTargets {
        let Some(view) = self.view() else {
            return ArenaTargets {
                own: Some(actor),
                enemy: None,
                ally: None,
                enemy_creep: None,
                neutral: None,
            };
        };
        let enemy = view
            .units
            .iter()
            .find(|u| u.team == Team::Dire && u.hero.is_some() && u.hp > 0)
            .map(|u| u.id);
        let enemy_creep = view
            .units
            .iter()
            .find(|u| u.team == Team::Dire && u.hero.is_none() && u.hp > 0)
            .map(|u| u.id);
        let neutral = view
            .units
            .iter()
            .find(|u| u.team == Team::Neutral && u.hp > 0)
            .map(|u| u.id);
        let ally = view
            .units
            .iter()
            .find(|u| u.team == Team::Radiant && u.hero.is_some() && u.id != actor && u.hp > 0)
            .map(|u| u.id);
        ArenaTargets {
            own: Some(actor),
            enemy,
            ally,
            enemy_creep,
            neutral,
        }
    }

    fn ensure_actors_alive(&mut self) {
        let Some(view) = self.view() else {
            return;
        };
        let own = self.own_hero();
        let own_dead = own.is_none_or(|id| view.unit(id).is_none_or(|u| u.hp <= 0));
        let enemy_heroes: Vec<(EntityId, i32, i32, Vec2)> = view
            .units
            .iter()
            .filter(|u| u.team == Team::Dire && u.hero.is_some() && u.hp > 0)
            .map(|u| (u.id, u.hp, u.max_hp, u.pos))
            .collect();
        let near_enemies = enemy_heroes
            .iter()
            .filter(|(_, _, _, pos)| {
                let dx = pos.x.to_f32() - self.stage_pos.x.to_f32();
                let dy = pos.y.to_f32() - self.stage_pos.y.to_f32();
                dx * dx + dy * dy <= 550.0 * 550.0
            })
            .count();
        let has_ally = view
            .units
            .iter()
            .any(|u| u.team == Team::Radiant && u.hero.is_some() && Some(u.id) != own && u.hp > 0);
        let has_neutral = view
            .units
            .iter()
            .any(|u| u.team == Team::Neutral && u.hp > 0);

        if own_dead {
            self.cheat_step(Cheat::Respawn);
            self.cheat_step(Cheat::Teleport { at: self.stage_pos });
        }
        if near_enemies < 2 {
            self.cheat_step(Cheat::CreateHero {
                hero: self.axe,
                enemy: true,
                at: self.enemy1_pos,
            });
            self.cheat_step(Cheat::CreateHero {
                hero: self.axe,
                enemy: true,
                at: self.enemy2_pos,
            });
            self.cheat_step(Cheat::LevelBots { count: 29 });
        }
        let enemy_heroes: Vec<(EntityId, i32, i32)> = self
            .view()
            .map(|v| {
                v.units
                    .iter()
                    .filter(|u| u.team == Team::Dire && u.hero.is_some() && u.hp > 0)
                    .map(|u| (u.id, u.hp, u.max_hp))
                    .collect()
            })
            .unwrap_or_default();
        for (eid, hp, max_hp) in enemy_heroes {
            if self.keep_enemy_low {
                if max_hp > 0 && hp > max_hp / 10 {
                    let target_hp = (max_hp / 20).max(1);
                    if let Some(hp_val) = CheatHp::new(target_hp) {
                        self.cheat_step(Cheat::SetVitals {
                            target: Target::Unit(eid),
                            vitals: dotaoss_proto::CheatVitals::Hp(hp_val),
                        });
                    }
                }
            } else if max_hp > 0 && hp < max_hp / 2 {
                let target_hp = ((max_hp * 7) / 10).max(1);
                if let Some(hp_val) = CheatHp::new(target_hp) {
                    self.cheat_step(Cheat::SetVitals {
                        target: Target::Unit(eid),
                        vitals: dotaoss_proto::CheatVitals::Hp(hp_val),
                    });
                }
            }
        }
        if !has_ally {
            self.cheat_step(Cheat::CreateHero {
                hero: self.sven,
                enemy: false,
                at: self.ally_pos,
            });
        }
        if !has_neutral {
            self.cheat_step(Cheat::SpawnUnit {
                unit: DemoUnit::Neutral {
                    id: self.neutral_id,
                },
                team: Team::Neutral,
                at: self.neutral_pos,
            });
        }
    }

    fn wait_idle(&mut self, actor: EntityId, max_ticks: usize) {
        for _ in 0..max_ticks {
            let idle = self
                .view()
                .and_then(|v| v.unit(actor))
                .is_none_or(|u| u.action.is_none() && u.forced.is_none());
            if idle {
                return;
            }
            self.step(1);
        }
    }

    fn wait_cast_point_done(&mut self, actor: EntityId, max_ticks: usize) {
        // First wait briefly for turn/walk into CastPoint before checking whether CastPoint ended.
        let mut saw_cast_point = false;
        for tick in 0..max_ticks {
            let phase = self
                .view()
                .and_then(|v| v.unit(actor))
                .and_then(|u| u.action)
                .map(|a| a.phase);
            if phase == Some(ActionPhase::CastPoint) {
                saw_cast_point = true;
            } else if saw_cast_point || phase == Some(ActionPhase::Channel) || tick >= 6 {
                return;
            }
            self.step(1);
        }
    }

    fn wait_channel_finish(&mut self, actor: EntityId, max_ticks: usize) {
        // Wait for channel (and any preceding turn/cast-point or subsequent forced air-time) to
        // complete naturally instead of cutting channels short.
        let mut saw_channel = false;
        for tick in 0..max_ticks {
            let (phase, forced) = self
                .view()
                .and_then(|v| v.unit(actor))
                .map(|u| (u.action.map(|a| a.phase), u.forced.is_some()))
                .unwrap_or((None, false));
            if phase == Some(ActionPhase::Channel) {
                saw_channel = true;
            }
            let done = phase.is_none() && !forced && (saw_channel || tick >= 24);
            if done {
                break;
            }
            self.step(1);
        }
        // Let post-channel landing/air-time/stomp impacts settle (e.g. Solar Guardian, Echo Stomp).
        for tick in 0..55 {
            let still_active = self.view().is_some_and(|v| {
                v.unit(actor)
                    .is_some_and(|u| u.action.is_some() || u.forced.is_some())
                    || !v.projectiles.is_empty()
            });
            if !still_active && tick >= 24 {
                break;
            }
            self.step(1);
        }
    }

    fn wait_cast_settle(&mut self, actor: EntityId, max_ticks: usize) {
        for tick in 0..max_ticks {
            let settled = self.view().is_none_or(|v| {
                let unit_idle = v
                    .unit(actor)
                    .is_none_or(|u| u.action.is_none() && u.forced.is_none());
                unit_idle && v.projectiles.is_empty()
            });
            if settled && tick >= 20 {
                return;
            }
            self.step(1);
        }
    }

    fn snapshot_abilities(&self, actor: EntityId) -> Vec<(u8, AbilityId, Aim, bool, u8, bool)> {
        self.view()
            .and_then(|v| {
                let u = v.unit(actor)?;
                Some(
                    u.abilities
                        .iter()
                        .enumerate()
                        .map(|(i, a)| (i as u8, a.id, a.aim, a.passive, a.level.unwrap_or(0), a.on))
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    fn build_targets_for(
        &mut self,
        actor: EntityId,
        aim: Aim,
        behavior: Behavior,
        target_team: Option<TargetTeam>,
        pass_index: usize,
    ) -> Vec<Target> {
        let ArenaTargets {
            own,
            enemy,
            ally,
            enemy_creep,
            neutral,
        } = self.targets(actor);
        let enemy_pos = enemy
            .and_then(|e| self.view()?.unit(e).map(|u| u.pos))
            .unwrap_or(self.enemy1_pos);
        let ally_pos = ally
            .and_then(|a| self.view()?.unit(a).map(|u| u.pos))
            .unwrap_or(self.ally_pos);
        let mut targets = Vec::new();
        match aim {
            Aim::Own => targets.push(Target::None),
            Aim::Point | Aim::Building => {
                if matches!(target_team, Some(TargetTeam::Friendly)) {
                    targets.push(Target::Pos(ally_pos));
                }
                targets.push(Target::Pos(enemy_pos));
                if pass_index == 1 {
                    // Close point 100u ahead along +X so nearby-remnant spells (e.g. Earth Spirit
                    // Stone Caller + Boulder Smash) place remnants inside kick search radius
                    // aligned directly toward enemy1.
                    let near_ahead = Vec2::from_ints(
                        self.stage_pos.x.to_f32() as i32 + 100,
                        self.stage_pos.y.to_f32() as i32,
                    );
                    targets.push(Target::Pos(near_ahead));
                } else if pass_index >= 2 {
                    // Off-axis point so edge-zone spells (e.g. Jakiro Macropyre ice edge) clip
                    // enemy1 along their lateral strip.
                    targets.push(Target::Pos(self.neutral_pos));
                }
            }
            Aim::Tree => {
                let near_tree = Vec2::from_ints(
                    self.stage_pos.x.to_f32() as i32 + 110,
                    self.stage_pos.y.to_f32() as i32 + 110,
                );
                self.cheat_step(Cheat::PlantTree { at: near_tree });
                targets.push(Target::Pos(near_tree));
            }
            Aim::Vector => {
                let vector_end = if (enemy_pos.x - self.enemy2_pos.x).abs() < Fixed::from_int(16)
                    && (enemy_pos.y - self.enemy2_pos.y).abs() < Fixed::from_int(16)
                {
                    Vec2::from_ints(
                        enemy_pos.x.to_f32() as i32 + 200,
                        enemy_pos.y.to_f32() as i32,
                    )
                } else {
                    self.enemy2_pos
                };
                targets.push(Target::Vector {
                    start: enemy_pos,
                    end: vector_end,
                });
                if let Some(e) = enemy {
                    targets.push(Target::VectorUnit {
                        unit: e,
                        end: vector_end,
                    });
                }
                if let Some(a) = ally {
                    targets.push(Target::VectorUnit {
                        unit: a,
                        end: enemy_pos,
                    });
                }
            }
            Aim::Unit => match target_team {
                Some(TargetTeam::Friendly) => {
                    if let Some(a) = ally {
                        targets.push(Target::Unit(a));
                    }
                    if let Some(o) = own {
                        targets.push(Target::Unit(o));
                    }
                }
                Some(TargetTeam::Both) => {
                    if let Some(e) = enemy {
                        targets.push(Target::Unit(e));
                    }
                    if let Some(a) = ally {
                        targets.push(Target::Unit(a));
                    }
                    if let Some(o) = own {
                        targets.push(Target::Unit(o));
                    }
                    if let Some(n) = neutral {
                        targets.push(Target::Unit(n));
                    }
                    if let Some(c) = enemy_creep {
                        targets.push(Target::Unit(c));
                    }
                }
                _ => {
                    if let Some(e) = enemy {
                        targets.push(Target::Unit(e));
                    }
                    if let Some(n) = neutral {
                        targets.push(Target::Unit(n));
                    }
                    if let Some(c) = enemy_creep {
                        targets.push(Target::Unit(c));
                    }
                }
            },
        }
        if behavior.has(Behavior::POINT) && aim == Aim::Unit {
            targets.push(Target::Pos(enemy_pos));
        }
        if behavior.has(Behavior::UNIT_TARGET)
            && aim == Aim::Point
            && let Some(e) = enemy
        {
            targets.push(Target::Unit(e));
        }
        targets
    }

    fn try_cast_sub_abilities(
        &mut self,
        actor: EntityId,
        parent_ab: AbilityId,
        initial_bar: &BTreeSet<AbilityId>,
        failed_once: &BTreeSet<AbilityId>,
        attempted: &mut BTreeSet<AbilityId>,
        cast_count: &mut usize,
    ) {
        let now_bar = self.snapshot_abilities(actor);
        for (idx, ab_id, aim, passive, level, _) in now_bar {
            if passive || level == 0 || ab_id == parent_ab || attempted.contains(&ab_id) {
                continue;
            }
            // Only probe abilities that newly appeared on the bar (sub-abilities / stance swaps)
            // or already failed an earlier attempt (prerequisite-gated abilities like Ethereal
            // Jaunt or Psionic Trap detonate), never cutting ahead of untouched primary spells.
            if initial_bar.contains(&ab_id) && !failed_once.contains(&ab_id) {
                continue;
            }
            let key = ab_id.key().unwrap_or("");
            if key.starts_with("special_bonus_") || key == "generic_hidden" {
                continue;
            }
            let data = dotaoss_core::ability_data(key);
            let behavior = data.map_or(Behavior::NONE, |d| d.behavior);
            if behavior.has(Behavior::TOGGLE)
                || behavior.has(Behavior::AUTOCAST)
                || behavior.has(Behavior::ATTACK)
            {
                continue;
            }
            let Some(slot) = AbilitySlot::new(idx) else {
                continue;
            };
            let target_team = data.and_then(|d| d.target_team);
            let targets = self.build_targets_for(actor, aim, behavior, target_team, 0);
            for target in targets {
                let count_before = self.driver.cast_count(Inflictor::Ability(ab_id));
                if self.try_action(Action::Cast(slot, target)) {
                    *cast_count += 1;
                    self.step(2);
                    self.wait_cast_point_done(actor, 40);
                    let is_channelling = self
                        .view()
                        .and_then(|v| v.unit(actor))
                        .and_then(|u| u.action)
                        .is_some_and(|a| a.phase == ActionPhase::Channel);
                    if behavior.has(Behavior::CHANNELLED) || is_channelling {
                        // Also probe nested mid-channel sub-abilities (e.g. Primal Spring Early
                        // unlocked while channelling Primal Spring from Tree Dance).
                        self.step(14);
                        for (s_idx, s_id, s_aim, s_pas, s_lvl, _) in self.snapshot_abilities(actor)
                        {
                            if !s_pas
                                && s_lvl > 0
                                && s_id != ab_id
                                && !initial_bar.contains(&s_id)
                                && !attempted.contains(&s_id)
                                && let Some(s_slot) = AbilitySlot::new(s_idx)
                            {
                                let s_data = s_id.key().and_then(dotaoss_core::ability_data);
                                let s_beh = s_data.map_or(Behavior::NONE, |d| d.behavior);
                                let s_targets = self.build_targets_for(
                                    actor,
                                    s_aim,
                                    s_beh,
                                    s_data.and_then(|d| d.target_team),
                                    0,
                                );
                                if let Some(t) = s_targets.into_iter().next()
                                    && self.try_action(Action::Cast(s_slot, t))
                                {
                                    *cast_count += 1;
                                    self.step(12);
                                    attempted.insert(s_id);
                                }
                            }
                        }
                        self.wait_channel_finish(actor, 200);
                    } else {
                        self.wait_cast_settle(actor, 60);
                    }
                    if self.driver.cast_count(Inflictor::Ability(ab_id)) > count_before {
                        attempted.insert(ab_id);
                        break;
                    }
                }
            }
        }
    }

    fn cast_pass(
        &mut self,
        actor: EntityId,
        is_own_hero: bool,
        pass_index: usize,
        st: &mut CastState,
    ) {
        let mut abilities = self.snapshot_abilities(actor);
        let initial_bar: BTreeSet<AbilityId> = abilities.iter().map(|a| a.1).collect();
        // Cast non-toggle abilities before stance/weapon toggles so initial-form abilities
        // (e.g. Troll Warlord ranged axes, Kez Katana spells) run before switching stance.
        abilities.sort_by_key(|&(_, ab_id, _, _, _, _)| {
            ab_id
                .key()
                .and_then(dotaoss_core::ability_data)
                .is_some_and(|d| d.behavior.has(Behavior::TOGGLE))
        });
        for (idx, ab_id, aim, passive, level, is_on) in abilities {
            if passive || level == 0 || st.attempted.contains(&ab_id) {
                continue;
            }
            let key = ab_id.key().unwrap_or("");
            if key.starts_with("special_bonus_") || key == "generic_hidden" {
                continue;
            }
            let Some(slot) = AbilitySlot::new(idx) else {
                continue;
            };
            if is_own_hero {
                self.ensure_actors_alive();
                if let Some(own) = self.own_hero() {
                    let _ = self.select_unit(own);
                }
            }
            self.try_action(Action::Stop);
            self.wait_idle(actor, 25);
            if is_own_hero {
                self.cheat_step(Cheat::Refresh);
                if let Some(view) = self.view()
                    && let Some(u) = view.unit(actor)
                    && u.max_hp > 100
                    && let Some(hp) = CheatHp::new((u.max_hp * 7) / 10)
                {
                    self.cheat_step(Cheat::SetVitals {
                        target: Target::None,
                        vitals: dotaoss_proto::CheatVitals::Hp(hp),
                    });
                }
            }
            let data = dotaoss_core::ability_data(key);
            let behavior = data.map_or(Behavior::NONE, |d| d.behavior);
            let target_team = data.and_then(|d| d.target_team);
            let targets = self.build_targets_for(actor, aim, behavior, target_team, pass_index);

            if behavior.has(Behavior::AUTOCAST) || behavior.has(Behavior::ATTACK) {
                // Run with -wtf off so cooldown-gated attacks (`kunkka_tidebringer`) set cooldown
                // and fire `Trigger::Blow`; only toggle autocast ON when it is currently OFF.
                self.cheat_step(Cheat::Wtf { on: false });
                let toggled_on = !is_on;
                if toggled_on {
                    self.try_action(Action::ToggleAuto(slot));
                }
                if let Some(e) = self.targets(actor).enemy {
                    self.try_action(Action::Attack(Target::Unit(e)));
                    self.step(55);
                }
                if toggled_on {
                    self.try_action(Action::ToggleAuto(slot));
                }
                self.cheat_step(Cheat::Wtf { on: true });
            }

            let mut cast_succeeded = false;
            let mut casts_done = 0usize;
            let max_casts_per_ability = if matches!(target_team, Some(TargetTeam::Both)) {
                3
            } else if pass_index >= 1 {
                2
            } else {
                1
            };
            for target in targets {
                let count_before = self.driver.cast_count(Inflictor::Ability(ab_id));
                if self.try_action(Action::Cast(slot, target)) {
                    st.cast_count += 1;
                    // Wait for turn + CastPoint windup to complete before probing sub-abilities so
                    // windup cues never get interrupted mid-cast-point.
                    self.step(2);
                    self.wait_cast_point_done(actor, 40);

                    let is_channelling = self
                        .view()
                        .and_then(|v| v.unit(actor))
                        .and_then(|u| u.action)
                        .is_some_and(|a| a.phase == ActionPhase::Channel);
                    if behavior.has(Behavior::CHANNELLED) || is_channelling {
                        if pass_index == 1 {
                            // On pass 2, also probe mid-channel early-release sub-abilities
                            // (e.g. Primal Spring Early) while passes 1 & 3 let every channel
                            // run all the way to completion.
                            self.step(14);
                            self.try_cast_sub_abilities(
                                actor,
                                ab_id,
                                &initial_bar,
                                &st.failed_once,
                                &mut st.attempted,
                                &mut st.cast_count,
                            );
                        }
                        self.wait_channel_finish(actor, 210);
                    } else {
                        self.step(6);
                        if pass_index >= 1 {
                            // Passes 2 & 3 probe sub-abilities immediately while the parent
                            // flight/buff/disguise/perch window is live (Ethereal Jaunt, Converge,
                            // Telekinesis Land, Reverse Time Walk, Mischief Untransform, Primal
                            // Spring). Pass 1 attacks first so held-attack buffs (Tree Grab cleave)
                            // land before their toss sub-ability consumes them.
                            self.try_cast_sub_abilities(
                                actor,
                                ab_id,
                                &initial_bar,
                                &st.failed_once,
                                &mut st.attempted,
                                &mut st.cast_count,
                            );
                        }
                        self.wait_cast_settle(actor, 80);
                    }

                    // Attack `enemy1` from stage distance so follow-up attack/roll effects (Tree
                    // Grab cleave before tossing, Phantom Rush, Enchant Totem, Gyroshell roll, Io
                    // Spirits/Tether, Earth Spirit Stone Remnant positioning, Bounty Hunter Track
                    // kill) fire cleanly. Pass 1 uses 55 ticks so slower melee heroes (Tiny Tree
                    // Grab, Pangolier Gyroshell, Wraith King) complete their strike cleanly.
                    if is_own_hero && let Some(e) = self.targets(actor).enemy {
                        self.try_action(Action::Attack(Target::Unit(e)));
                        self.step(if pass_index == 0 { 55 } else { 28 });
                    }

                    self.try_cast_sub_abilities(
                        actor,
                        ab_id,
                        &initial_bar,
                        &st.failed_once,
                        &mut st.attempted,
                        &mut st.cast_count,
                    );

                    if self.driver.cast_count(Inflictor::Ability(ab_id)) > count_before {
                        cast_succeeded = true;
                        casts_done += 1;
                        if casts_done >= max_casts_per_ability {
                            break;
                        }
                    }
                }
            }
            if cast_succeeded {
                st.failed_once.remove(&ab_id);
                if !behavior.has(Behavior::TOGGLE) {
                    st.attempted.insert(ab_id);
                }
            } else {
                st.failed_once.insert(ab_id);
            }

            // Exercise any newly summoned/dominated player-owned units (familiars, split spirits,
            // clones, tempest double, wolves, dominated neutrals) before resetting state.
            if is_own_hero && let Some(own) = self.own_hero() {
                let summons = self.owned_other_units(own);
                for sid in summons {
                    if !st.exercised_summons.insert(sid) {
                        continue;
                    }
                    if self.select_unit(sid) {
                        let mut sub = CastState {
                            exercised_summons: std::mem::take(&mut st.exercised_summons),
                            cast_count: st.cast_count,
                            ..CastState::default()
                        };
                        self.cast_pass(sid, false, 0, &mut sub);
                        st.exercised_summons = sub.exercised_summons;
                        st.cast_count = sub.cast_count;
                    }
                }
                let _ = self.select_unit(own);
            }

            if is_own_hero && self.own_hero().is_some() {
                self.cheat_step(Cheat::Teleport { at: self.stage_pos });
            }
        }
    }

    fn exercise_invoker(&mut self, own: EntityId, st: &mut CastState) {
        let combos: [[u8; 3]; 10] = [
            [0, 0, 0],
            [0, 0, 1],
            [0, 0, 2],
            [1, 1, 1],
            [1, 1, 0],
            [1, 1, 2],
            [2, 2, 2],
            [2, 2, 0],
            [2, 2, 1],
            [0, 1, 2],
        ];
        let invoke_slot = AbilitySlot::new(5).expect("invoke slot");
        for orbs in combos {
            for orb in orbs {
                if let Some(slot) = AbilitySlot::new(orb) {
                    self.try_action(Action::Cast(slot, Target::None));
                    self.step(2);
                }
            }
            self.try_action(Action::Cast(invoke_slot, Target::None));
            self.step(5);
            if orbs == [0, 0, 2] {
                let ice_wall_pos = Vec2::from_ints(
                    self.enemy1_pos.x.to_f32() as i32 - 200,
                    self.enemy1_pos.y.to_f32() as i32,
                );
                self.cheat_step(Cheat::Teleport { at: ice_wall_pos });
            }
            self.cast_pass(own, true, 0, st);
        }
    }

    /// Exercise all four Dark Carnival Souvenirs via repeatable seeded enemy kills (up to 32
    /// rounds) rather than relying on a single death rolling a specific souvenir.
    fn exercise_ringmaster(&mut self, own: EntityId, st: &mut CastState) {
        let pool: Vec<AbilityId> = [
            "ringmaster_funhouse_mirror",
            "ringmaster_strongman_tonic",
            "ringmaster_whoopee_cushion",
            "ringmaster_summon_unicycle",
        ]
        .into_iter()
        .filter_map(AbilityId::from_key)
        .collect();
        let close_pos = Vec2::from_ints(
            self.enemy1_pos.x.to_f32() as i32 - 60,
            self.enemy1_pos.y.to_f32() as i32,
        );
        for round in 0..32usize {
            if pool
                .iter()
                .all(|&ab| self.driver.cast_count(Inflictor::Ability(ab)) > 0)
            {
                break;
            }
            self.ensure_actors_alive();
            let _ = self.select_unit(own);
            self.cheat_step(Cheat::Refresh);
            self.cheat_step(Cheat::Teleport { at: close_pos });
            let held = self
                .snapshot_abilities(own)
                .into_iter()
                .find(|(_, id, ..)| pool.contains(id));
            if held.is_none()
                && let Some(victim) = self.view().and_then(|v| {
                    v.units
                        .iter()
                        .filter(|u| u.team == Team::Dire && u.hero.is_some() && u.hp > 0)
                        .nth(1)
                        .or_else(|| {
                            v.units
                                .iter()
                                .find(|u| u.team == Team::Dire && u.hero.is_some() && u.hp > 0)
                        })
                        .map(|u| u.id)
                })
            {
                self.cheat_step(Cheat::Destroy {
                    target: Target::Unit(victim),
                });
                self.step(2 + (round % 3));
                self.ensure_actors_alive();
            }
            let Some((idx, _, aim, passive, level, _)) = self
                .snapshot_abilities(own)
                .into_iter()
                .find(|(_, id, ..)| pool.contains(id))
            else {
                continue;
            };
            if passive || level == 0 {
                continue;
            }
            let Some(slot) = AbilitySlot::new(idx) else {
                continue;
            };
            let target = if aim == Aim::Unit {
                self.targets(own)
                    .ally
                    .map_or(Target::Unit(own), Target::Unit)
            } else {
                Target::None
            };
            if self.try_action(Action::Cast(slot, target)) {
                st.cast_count += 1;
                self.step(18);
            }
        }
        self.cheat_step(Cheat::Teleport { at: self.stage_pos });
    }

    /// Place a Stone Remnant directly between Earth Spirit and `enemy1` and kick it through
    /// `enemy1` so the rolled-stone slow debuff applies reliably regardless of walk pathing.
    fn exercise_earth_spirit(&mut self, own: EntityId, st: &mut CastState) {
        let Some(stone_caller) = AbilityId::from_key("earth_spirit_stone_caller") else {
            return;
        };
        let Some(boulder_smash) = AbilityId::from_key("earth_spirit_boulder_smash") else {
            return;
        };
        self.ensure_actors_alive();
        let _ = self.select_unit(own);
        self.cheat_step(Cheat::Refresh);
        self.cheat_step(Cheat::Teleport { at: self.stage_pos });
        self.cheat_step(Cheat::SetFacing {
            target: Target::None,
            toward: self.enemy1_pos,
        });
        let bar = self.snapshot_abilities(own);
        let stone_slot = bar
            .iter()
            .find(|(_, id, ..)| *id == stone_caller)
            .and_then(|(idx, ..)| AbilitySlot::new(*idx));
        let smash_slot = bar
            .iter()
            .find(|(_, id, ..)| *id == boulder_smash)
            .and_then(|(idx, ..)| AbilitySlot::new(*idx));
        let (Some(stone_slot), Some(smash_slot)) = (stone_slot, smash_slot) else {
            return;
        };
        let remnant_pos = Vec2::from_ints(
            self.stage_pos.x.to_f32() as i32 + 100,
            self.stage_pos.y.to_f32() as i32,
        );
        if self.try_action(Action::Cast(stone_slot, Target::Pos(remnant_pos))) {
            st.cast_count += 1;
            self.step(4);
        }
        if self.try_action(Action::Cast(smash_slot, Target::Pos(self.enemy1_pos))) {
            st.cast_count += 1;
            self.step(24);
        }
    }

    /// Ask for a Glyph with creeps about: it shows something else on what walks than on what is
    /// built.
    fn exercise_glyph(&mut self) {
        self.cheat_step(Cheat::CreateCreeps {
            enemy: false,
            at: self.ally_pos,
        });
        self.step(4);
        self.try_action(Action::Glyph);
    }

    /// Strike Wraith King down twice: the first time Reincarnation brings him back, and the second,
    /// while it cools down, he fights on as a ghost for a while.
    fn exercise_skeleton_king(&mut self, own: EntityId) {
        self.ensure_actors_alive();
        self.cheat_step(Cheat::Wtf { on: false });
        let (Some(hp), Some(amount)) = (CheatHp::new(1), CheatDamage::new(1000)) else {
            return;
        };
        // Nothing hurts whoever has just come back for three seconds.
        self.step(100);
        let target = Target::Unit(own);
        for ticks in [120, 260] {
            self.cheat_step(Cheat::SetVitals {
                target,
                vitals: dotaoss_proto::CheatVitals::Hp(hp),
            });
            self.cheat_step(Cheat::Damage {
                target,
                amount,
                kind: DamageKind::Pure,
            });
            self.step(ticks);
        }
        self.cheat_step(Cheat::Wtf { on: true });
        self.ensure_actors_alive();
    }

    /// Cast Tether on `ally` and move across `enemy1` so the tether beam crosses `enemy1` cleanly,
    /// then break Tether and return to `stage_pos` so subsequent cast passes start cleanly.
    fn exercise_wisp(&mut self, own: EntityId, st: &mut CastState) {
        let Some(tether) = AbilityId::from_key("wisp_tether") else {
            return;
        };
        let tether_break = AbilityId::from_key("wisp_tether_break");
        self.ensure_actors_alive();
        let _ = self.select_unit(own);
        self.cheat_step(Cheat::Refresh);
        self.cheat_step(Cheat::Teleport { at: self.stage_pos });
        let Some(ally) = self.targets(own).ally else {
            return;
        };
        let Some(tether_slot) = self
            .snapshot_abilities(own)
            .into_iter()
            .find(|(_, id, ..)| *id == tether)
            .and_then(|(idx, ..)| AbilitySlot::new(idx))
        else {
            return;
        };
        let (Some(ally_pos), Some(enemy_pos)) = (
            self.view().and_then(|v| v.unit(ally).map(|u| u.pos)),
            self.targets(own)
                .enemy
                .and_then(|e| self.view()?.unit(e).map(|u| u.pos)),
        ) else {
            return;
        };
        if self.try_action(Action::Cast(tether_slot, Target::Unit(ally))) {
            st.cast_count += 1;
            self.step(6);
            let across = Vec2::from_ints(
                2 * enemy_pos.x.to_f32() as i32 - ally_pos.x.to_f32() as i32,
                2 * enemy_pos.y.to_f32() as i32 - ally_pos.y.to_f32() as i32,
            );
            self.cheat_step(Cheat::Teleport { at: across });
            self.step(10);
            if let Some(break_slot) = tether_break.and_then(|brk| {
                self.snapshot_abilities(own)
                    .into_iter()
                    .find(|(_, id, ..)| *id == brk)
                    .and_then(|(idx, ..)| AbilitySlot::new(idx))
            }) {
                self.cheat_step(Cheat::Refresh);
                let _ = self.try_action(Action::Cast(break_slot, Target::None));
                self.step(2);
            }
            self.cheat_step(Cheat::Teleport { at: self.stage_pos });
            self.cheat_step(Cheat::Refresh);
        }
    }

    fn settle_and_expire(&mut self) {
        // Wait for armed traps/mines (e.g. Techies Proximity Mines) to detonate near enemy1.
        let has_blast_unit = self
            .view()
            .is_some_and(|v| self.driver.has_active_blast_summon(v));
        if has_blast_unit {
            self.step(140);
        }

        // Wait dynamically for any pending delayed cues (`delay:X`), active modifiers with
        // unfired `EffectEnd`, or ground zones with unfired `GroundEnd`.
        let mut dispelled = false;
        for tick in 0..640 {
            let gm = self.game_micros();
            let waiting_delayed = self.driver.has_pending_unfired_delayed_cue(gm);
            let waiting_end = self
                .view()
                .is_some_and(|v| self.driver.has_unfired_watched_end(v));
            if !waiting_delayed && !waiting_end {
                break;
            }
            if waiting_end && !waiting_delayed && tick >= 210 && !dispelled {
                dispelled = true;
                let unit_ids: Vec<EntityId> = self
                    .view()
                    .map(|v| v.units.iter().filter(|u| u.hp > 0).map(|u| u.id).collect())
                    .unwrap_or_default();
                for uid in unit_ids {
                    self.cheat_step(Cheat::Dispel {
                        target: Target::Unit(uid),
                        strong: true,
                        buffs: false,
                    });
                    self.cheat_step(Cheat::Dispel {
                        target: Target::Unit(uid),
                        strong: true,
                        buffs: true,
                    });
                }
            }
            self.step(1);
        }
    }
}

fn exercise_items_on_hero(
    hero: HeroId,
    item_ids: &[ItemId],
    chunk_size: usize,
    driver: &mut Driver,
    attack_after_equip: bool,
    cast_unit_spell: bool,
) {
    for chunk in item_ids.chunks(chunk_size.max(1)) {
        let mut arena = Arena::open(hero, driver);
        for &item_id in chunk {
            let def = dotaoss_core::item_def(item_id);
            let neutral_tier =
                dotaoss_core::neutral_artifact_tier(item_id).and_then(CheatNeutralTier::new);
            if let Some(tier) = neutral_tier {
                arena.cheat_step(Cheat::EquipNeutral {
                    tier: Some(tier),
                    artifact: Some(item_id),
                    enchantment: None,
                    curio_boost: false,
                });
            } else {
                arena.cheat_step(Cheat::Item { item: item_id });
            }
            arena.step(4);

            let Some(own) = arena.own_hero() else {
                continue;
            };
            // Grant kill/charge stacks for charge-gated items (Urn/Vessel/Distiller/Stick/Wand)
            // when the item starts at 0 charges.
            let has_zero_charges = arena.view().and_then(|v| v.unit(own)).is_some_and(|u| {
                u.items
                    .iter()
                    .flatten()
                    .any(|it| it.id == item_id && it.charges == Some(0))
            });
            if has_zero_charges {
                arena.trigger_enemy_action();
                if let Some(e) = arena.targets(own).enemy {
                    arena.cheat_step(Cheat::Destroy {
                        target: Target::Unit(e),
                    });
                    arena.step(5);
                    arena.ensure_actors_alive();
                }
            }

            if attack_after_equip && let Some(e) = arena.targets(own).enemy {
                arena.cheat_step(Cheat::Wtf { on: false });
                arena.try_action(Action::Attack(Target::Unit(e)));
                arena.step(35);
                arena.cheat_step(Cheat::Wtf { on: true });
            }

            if cast_unit_spell
                && let Some(e) = arena.targets(own).enemy
                && let Some(slot0) = AbilitySlot::new(0)
            {
                arena.try_action(Action::Cast(slot0, Target::Unit(e)));
                arena.step(12);
            }

            let slot_idx = arena.view().and_then(|v| {
                let u = v.unit(own)?;
                if u.town_portal.as_ref().is_some_and(|tp| tp.id == item_id) {
                    return Some(15usize);
                }
                if u.neutral.as_ref().and_then(|n| n.artifact) == Some(item_id) {
                    return Some(16usize);
                }
                u.items
                    .iter()
                    .position(|it| it.as_ref().is_some_and(|i| i.id == item_id))
            });
            if let Some(idx) = slot_idx
                && let Some(slot) = ItemSlot::new(idx as u8)
            {
                arena.cheat_step(Cheat::PlantTree { at: arena.tree_pos });
                let ArenaTargets {
                    own,
                    enemy,
                    ally,
                    enemy_creep,
                    neutral,
                } = arena.targets(own);
                let mut targets = vec![
                    Target::None,
                    Target::Pos(arena.enemy1_pos),
                    Target::Pos(arena.tree_pos),
                ];
                if let Some(e) = enemy {
                    targets.push(Target::Unit(e));
                }
                if let Some(n) = neutral {
                    targets.push(Target::Unit(n));
                }
                if let Some(c) = enemy_creep {
                    targets.push(Target::Unit(c));
                }
                if let Some(a) = ally {
                    targets.push(Target::Unit(a));
                }
                if let Some(o) = own
                    && def.is_some_and(|d| !matches!(d.target_team, Some(TargetTeam::Enemy)))
                {
                    targets.push(Target::Unit(o));
                }
                for target in targets {
                    if arena.try_action(Action::Use(slot, target)) {
                        arena.step(14);
                    }
                }
                // After combat-range uses, if a consumable was spent (freed its slot), re-grant it
                // and try a no-target use far from enemies so proximity-breaking buffs (e.g. Smoke
                // of Deceit) stay active long enough to render.
                let still_carried = arena.view().and_then(|v| {
                    let u = v.unit(arena.own_hero()?)?;
                    u.items
                        .iter()
                        .position(|it| it.as_ref().is_some_and(|i| i.id == item_id))
                });
                if still_carried.is_none() && neutral_tier.is_none() {
                    arena.cheat_step(Cheat::Item { item: item_id });
                    arena.cheat_step(Cheat::Refresh);
                    arena.cheat_step(Cheat::Teleport { at: arena.far_pos });
                    let far_slot = arena.view().and_then(|v| {
                        let u = v.unit(arena.own_hero()?)?;
                        u.items
                            .iter()
                            .position(|it| it.as_ref().is_some_and(|i| i.id == item_id))
                            .and_then(|i| ItemSlot::new(i as u8))
                    });
                    if let Some(fslot) = far_slot
                        && arena.try_action(Action::Use(fslot, Target::None))
                    {
                        arena.step(8);
                    }
                    arena.cheat_step(Cheat::Teleport {
                        at: arena.stage_pos,
                    });
                }
            }
        }
        // Cross the 70% HP threshold from above for damage-reactive items (Aeon Disk, Rattlecage).
        if let Some(own) = arena.own_hero()
            && let Some(max_hp) = arena.view().and_then(|v| v.unit(own)).map(|u| u.max_hp)
            && max_hp > 200
        {
            if let Some(hp) = CheatHp::new((max_hp * 76) / 100) {
                arena.cheat_step(Cheat::SetVitals {
                    target: Target::None,
                    vitals: dotaoss_proto::CheatVitals::Hp(hp),
                });
            }
            let dmg_amt = ((max_hp * 35) / 100).clamp(1, 1000) as u16;
            if let Some(dmg) = CheatDamage::new(dmg_amt) {
                arena.cheat_step(Cheat::Damage {
                    target: Target::None,
                    amount: dmg,
                    kind: DamageKind::Physical,
                });
                arena.step(12);
            }
        }
        arena.settle_and_expire();
    }
}

/// What one item does may keep another from doing anything: those get an arena of their own.
fn exercise_items_that_did_nothing(
    rows: &[TableRow],
    item_of: impl Fn(&TableRow) -> Option<ItemId>,
    orb_items: &BTreeSet<ItemId>,
    driver: &mut Driver,
) {
    let left = rows
        .iter()
        .filter(|row| !driver.fired_entries.contains(&row.number))
        .filter_map(item_of)
        .filter(|id| !orb_items.contains(id));
    let left: BTreeSet<ItemId> = left.collect();
    let left: Vec<ItemId> = left.into_iter().collect();
    let hero = hero_by_suffix("_vengefulspirit");
    exercise_items_on_hero(hero, &left, 1, driver, true, true);
}

fn exercise_neutrals_and_world(driver: &mut Driver) {
    let axe = hero_by_suffix("_axe");
    // 1. World cheats: Glyph, Scan, DemoTowers, DemoCreeps, DemoDummy, Courier SpeedBurst/Shield.
    {
        let mut arena = Arena::open(axe, driver);
        arena.exercise_glyph();
        arena.try_action(Action::Scan(arena.enemy1_pos));
        arena.cheat_step(Cheat::DemoTowers { on: true });
        arena.cheat_step(Cheat::DemoCreeps { on: true });
        arena.cheat_step(Cheat::DemoDummy);
        arena.cheat_step(Cheat::SpawnNeutrals);
        for team in [Team::Radiant, Team::Dire] {
            for tier in [CreepTier::Normal, CreepTier::Super, CreepTier::Mega] {
                arena.cheat_step(Cheat::SpawnUnit {
                    unit: DemoUnit::LaneCreep {
                        kind: LaneCreepKind::FLAGBEARER,
                        tier,
                    },
                    team,
                    at: arena.stage_pos,
                });
            }
        }
        arena.try_input(|stamp| Input::Courier(stamp, CourierCommand::SpeedBurst));
        arena.try_input(|stamp| Input::Courier(stamp, CourierCommand::Shield));
        arena.step(20);
        arena.settle_and_expire();
    }

    // 2. Dominate neutral creeps (including Ancients via Helm of the Overlord) so their active
    //    spells and passive attack modifiers fire cleanly.
    let Some(hotd) = dotaoss_core::item_by_key("item_helm_of_the_overlord")
        .or_else(|| dotaoss_core::item_by_key("item_helm_of_the_dominator"))
    else {
        return;
    };
    let active_neutrals: Vec<NeutralId> = dotaoss_core::NEUTRALS
        .iter()
        .enumerate()
        .filter_map(|(idx, n)| {
            (idx > 0 && n.offered && !n.unit.is_empty() && !n.abilities.is_empty())
                .then_some(NeutralId(idx as u16))
        })
        .collect();
    for chunk in active_neutrals.chunks(6) {
        let mut arena = Arena::open(axe, driver);
        arena.cheat_step(Cheat::Item { item: hotd });
        arena.step(4);
        let hotd_slot = arena.view().and_then(|v| {
            let own = arena.own_hero()?;
            let u = v.unit(own)?;
            u.items
                .iter()
                .position(|it| it.as_ref().is_some_and(|i| i.id == hotd))
                .and_then(|i| ItemSlot::new(i as u8))
        });
        let Some(hotd_slot) = hotd_slot else {
            break;
        };
        // Keep ally injured so neutral heals (Forest Troll High Priest) cast cleanly.
        if let Some(own) = arena.own_hero()
            && let Some(ally) = arena.targets(own).ally
            && let Some(u) = arena.view().and_then(|v| v.unit(ally))
            && let Some(hp) = CheatHp::new((u.max_hp * 5) / 10)
        {
            arena.cheat_step(Cheat::SetVitals {
                target: Target::Unit(ally),
                vitals: dotaoss_proto::CheatVitals::Hp(hp),
            });
        }
        let mut neutral_state = CastState::default();
        for &nid in chunk {
            let Some(own) = arena.own_hero() else {
                break;
            };
            let _ = arena.select_unit(own);
            arena.cheat_step(Cheat::Refresh);
            arena.cheat_step(Cheat::SpawnUnit {
                unit: DemoUnit::Neutral { id: nid },
                team: Team::Neutral,
                at: arena.neutral_pos,
            });
            arena.step(4);
            let spawned = arena.view().and_then(|v| {
                v.units
                    .iter()
                    .find(|u| u.team == Team::Neutral && u.neutral_creep == Some(nid) && u.hp > 0)
                    .map(|u| u.id)
            });
            let Some(nid_unit) = spawned else {
                continue;
            };
            if arena.try_action(Action::Use(hotd_slot, Target::Unit(nid_unit))) {
                arena.step(8);
                if arena.select_unit(nid_unit) {
                    neutral_state.attempted.clear();
                    neutral_state.failed_once.clear();
                    arena.cast_pass(nid_unit, false, 0, &mut neutral_state);
                    if let Some(e) = arena.targets(nid_unit).enemy {
                        arena.try_action(Action::Attack(Target::Unit(e)));
                        arena.step(60);
                    }
                }
            }
        }
        arena.settle_and_expire();
    }
}

#[test]
fn every_cue_in_effects_table_fires_or_matches_unreachable_baseline() {
    let mut stage = EffectStage::default();
    let rows = load_table_into_book(&mut stage.book);

    // Dust of Appearance (`item_dust`) MUST resolve via real `book::act` to `Subject::Item`.
    let dust_rows: Vec<&TableRow> = rows
        .iter()
        .filter(|r| r.subject_key == "item_dust")
        .collect();
    assert!(
        !dust_rows.is_empty(),
        "expected item_dust rows in effects.tsv"
    );
    for row in &dust_rows {
        assert!(
            matches!(row.bound_subject, Some(Subject::Item(_))),
            "item_dust must bind to Subject::Item in Book, got {:?}",
            row.bound_subject
        );
    }

    let mut driver = Driver::new(&rows, stage);
    let mut total_abilities_cast = 0usize;

    // 1. Drive every hero through real `dotaoss` + `EffectStage`:
    //    - Pass 1: base kit (no Scepter, no Shard) so non-upgraded variants (e.g. homing Gush,
    //      base Enchant Totem, Tree Grab cleave) fire and transform/summon states activate.
    //    - Pass 2: Scepter + Shard ON with healthy enemies and cleared `attempted` so form-shifted
    //      / follow-up abilities (e.g. Dragon Tail in Elder Dragon Form, Boulder Smash with Stone
    //      Remnant) and Scepter/Shard upgrades cast again.
    //    - Pass 3: Scepter + Shard ON + night time + incoming damage + low-HP enemy + enemy spell
    //      cast & attack (for Culling Blade kill, Ice Blast shatter, Nether Ward zap, Spell Steal,
    //      Spiked Carapace, and off-axis edge zones).
    for hero_def in &dotaoss_core::HEROES {
        if hero_def.key.is_empty() {
            continue;
        }
        let mut arena = Arena::open_with_upgrades(hero_def.id, false, false, &mut driver);
        let Some(own) = arena.own_hero() else {
            continue;
        };
        let mut cast_state = CastState {
            cast_count: total_abilities_cast,
            ..CastState::default()
        };
        if hero_def.key.ends_with("_wisp") {
            arena.exercise_wisp(own, &mut cast_state);
        }
        arena.cast_pass(own, true, 0, &mut cast_state);

        // Pass 2: enable both Aghanim's Scepter and Shard with healthy enemies, allowing every
        // ability to cast again so active forms (Elder Dragon Form, Stone Remnants, stances) and
        // Scepter/Shard upgrades fire without enemies dying prematurely.
        arena.set_upgrades(true, true);
        cast_state.attempted.clear();
        arena.cast_pass(own, true, 1, &mut cast_state);

        // Trigger an enemy spell cast and attack while wards/traps/buffs from pass 2 are live.
        arena.trigger_enemy_action();

        // Pass 3: keep Scepter + Shard ON, plus secondary combat states (night time, incoming
        // damage stacks, low-HP enemy hero for execute/shatter thresholds, and recent nearby hero
        // kill).
        if !cast_state.failed_once.is_empty() {
            arena.step(120);
        }
        arena.cheat_step(Cheat::TimeOfDay { night: true });
        if let Some(dmg) = CheatDamage::new(120) {
            for _ in 0..4 {
                arena.cheat_step(Cheat::Damage {
                    target: Target::None,
                    amount: dmg,
                    kind: DamageKind::Physical,
                });
            }
        }
        if let Some(low_enemy) = arena.view().and_then(|v| {
            v.units
                .iter()
                .filter(|u| u.team == Team::Dire && u.hero.is_some() && u.hp > 0)
                .nth(1)
                .map(|u| (u.id, u.max_hp))
        }) {
            if let Some(hp) = CheatHp::new((low_enemy.1 / 10).max(1)) {
                arena.cheat_step(Cheat::SetVitals {
                    target: Target::Unit(low_enemy.0),
                    vitals: dotaoss_proto::CheatVitals::Hp(hp),
                });
            }
            arena.step(6);
            arena.cheat_step(Cheat::Destroy {
                target: Target::Unit(low_enemy.0),
            });
            arena.step(6);
            arena.ensure_actors_alive();
        }
        // Keep enemies at low HP during pass 3 so execute/shatter spells (Culling Blade,
        // Ice Blast) trigger kill boosts and death effects on contact.
        arena.keep_enemy_low = true;
        cast_state.attempted.clear();
        arena.cast_pass(own, true, 2, &mut cast_state);
        arena.keep_enemy_low = false;
        arena.trigger_enemy_action();
        if hero_def.key.ends_with("_invoker") {
            arena.exercise_invoker(own, &mut cast_state);
        } else if hero_def.key.ends_with("_ringmaster") {
            arena.exercise_ringmaster(own, &mut cast_state);
        } else if hero_def.key.ends_with("_earth_spirit") {
            arena.exercise_earth_spirit(own, &mut cast_state);
        } else if hero_def.key.ends_with("_skeleton_king") {
            arena.exercise_skeleton_king(own);
        }
        total_abilities_cast = cast_state.cast_count;

        // Melee/ranged attack phase with -wtf off right beside enemy1 (triggers cleaves,
        // cooldown-gated attack blows, close-range self-casts like Horn Toss/Pounce/Meld,
        // multi-hit passives like Jingu/Rip Tide/Greater Bash, and gaze mechanics).
        // If own hero is mid-reincarnation or dead, let it finish before close combat + suicide.
        for _ in 0..120 {
            if arena
                .view()
                .and_then(|v| v.unit(own))
                .is_some_and(|u| u.hp > 0)
            {
                break;
            }
            arena.step(1);
        }
        arena.ensure_actors_alive();
        arena.cheat_step(Cheat::Refresh);
        if let Some(max_hp) = arena.view().and_then(|v| v.unit(own)).map(|u| u.max_hp)
            && let Some(hp) = CheatHp::new(max_hp.max(1))
        {
            arena.cheat_step(Cheat::SetVitals {
                target: Target::None,
                vitals: dotaoss_proto::CheatVitals::Hp(hp),
            });
        }
        let _ = arena.select_unit(own);
        let close_pos = Vec2::from_ints(
            arena.enemy1_pos.x.to_f32() as i32 - 80,
            arena.enemy1_pos.y.to_f32() as i32,
        );
        arena.cheat_step(Cheat::Teleport { at: close_pos });
        arena.cheat_step(Cheat::SetFacing {
            target: Target::None,
            toward: arena.enemy1_pos,
        });
        if let Some(e) = arena.targets(own).enemy {
            arena.cheat_step(Cheat::SetFacing {
                target: Target::Unit(e),
                toward: close_pos,
            });
            // Re-cast short-range self-targeted abilities (`Aim::Own`, non-toggle, non-channel)
            // directly in front of enemy1 so melee-range AoEs and on-attack buffs (Meld, Horn
            // Toss, Pounce, Insatiable Hunger on freshly spawned spiderlings) connect.
            for (idx, ab_id, aim, passive, level, _) in arena.snapshot_abilities(own) {
                if passive || level == 0 || aim != Aim::Own {
                    continue;
                }
                let key = ab_id.key().unwrap_or("");
                let beh = dotaoss_core::ability_data(key).map_or(Behavior::NONE, |d| d.behavior);
                if beh.has(Behavior::TOGGLE) || beh.has(Behavior::CHANNELLED) {
                    continue;
                }
                if let Some(slot) = AbilitySlot::new(idx) {
                    arena.cheat_step(Cheat::Refresh);
                    if arena.try_action(Action::Cast(slot, Target::None)) {
                        arena.step(10);
                        arena.try_action(Action::Attack(Target::Unit(e)));
                        arena.step(20);
                    }
                }
            }
            arena.cheat_step(Cheat::Wtf { on: false });
            arena.try_action(Action::Attack(Target::Unit(e)));
            arena.step(140);
        }
        arena.settle_and_expire();

        // Ally death + self suicide + respawn probes (Reincarnation, Scepter wraith, death
        // explosions, and fountain respawn invulnerability).
        if let Some(ally) = arena.targets(own).ally {
            arena.cheat_step(Cheat::Destroy {
                target: Target::Unit(ally),
            });
            arena.step(8);
        }
        arena.cheat_step(Cheat::Suicide);
        arena.step(16);
        arena.cheat_step(Cheat::Respawn);
        arena.step(4);
    }

    // 2. Drive items referenced in `effects.tsv`:
    //    - Orb items run one per arena on a ranged hero so `Arms::ready` never shadows an orb
    //      behind an earlier inventory slot.
    //    - Remaining items run on a ranged hero with a unit-targeted spell (exercises Phylactery
    //      plus ranged attack debuffs).
    //    - Melee cleave/bash items run on a melee hero.
    let orb_items: BTreeSet<ItemId> = rows
        .iter()
        .filter_map(|r| match (r.parsed.cue.on, r.bound_subject) {
            (Trigger::Orb, Some(Subject::Item(id))) => Some(id),
            _ => None,
        })
        .collect();
    let item_of = |row: &TableRow| match row.bound_subject {
        Some(Subject::Item(id)) => Some(id),
        _ => (row.parsed.ability.starts_with("item_"))
            .then(|| dotaoss_core::item_by_key(&row.parsed.ability))
            .flatten(),
    };
    let all_items: Vec<ItemId> = rows
        .iter()
        .filter_map(item_of)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let orb_list: Vec<ItemId> = orb_items.iter().copied().collect();
    let other_items: Vec<ItemId> = all_items
        .into_iter()
        .filter(|id| !orb_items.contains(id))
        .collect();

    let ranged_caster = hero_by_suffix("_vengefulspirit");
    let melee_hero = hero_by_suffix("_axe");
    exercise_items_on_hero(ranged_caster, &orb_list, 1, &mut driver, true, false);
    exercise_items_on_hero(ranged_caster, &other_items, 5, &mut driver, true, true);
    let melee_attack_items: Vec<ItemId> = [
        "item_bfury",
        "item_basher",
        "item_abyssal_blade",
        "item_harpoon",
    ]
    .into_iter()
    .filter_map(dotaoss_core::item_by_key)
    .collect();
    exercise_items_on_hero(melee_hero, &melee_attack_items, 4, &mut driver, true, false);
    exercise_items_that_did_nothing(&rows, item_of, &orb_items, &mut driver);

    // 3. Drive world features, courier abilities, and dominated neutral creeps.
    exercise_neutrals_and_world(&mut driver);
    rare_facts::exercise_rare_facts(&mut driver);

    // Dust of Appearance MUST actually spawn a placed `LiveEffect` in `EffectStage`!
    assert!(
        dust_rows
            .iter()
            .any(|row| driver.fired_entries.contains(&row.number)),
        "Dust of Appearance (item_dust) must spawn a placed LiveEffect in EffectStage"
    );

    let mut unfired: BTreeMap<CueKey, &'static str> = BTreeMap::new();
    let mut fired_unique: BTreeSet<CueKey> = BTreeSet::new();
    for row in &rows {
        let key = row.key();
        if driver.fired_entries.contains(&row.number) {
            fired_unique.insert(key);
        } else {
            unfired
                .entry(key)
                .or_insert_with(|| driver.classify_unfired(row));
        }
    }
    for k in &fired_unique {
        unfired.remove(k);
    }

    let mut by_reason: BTreeMap<&'static str, usize> = BTreeMap::new();
    for &reason in unfired.values() {
        *by_reason.entry(reason).or_default() += 1;
    }
    println!(
        "every_cue_fires: cast {} abilities; EffectStage spawned {}/{} unique cues; unreachable={} ({:?})",
        total_abilities_cast,
        fired_unique.len(),
        fired_unique.len() + unfired.len(),
        unfired.len(),
        by_reason,
    );

    // Verify no modifier remaining in `hidden_body.tsv` already receives
    // `StatusFlags::HIDDEN_BODY` on every tick from the simulator (retire it as soon as it does).
    for (key, (seen, hidden)) in &driver.hidden_body_ticks {
        assert!(
            *seen == 0 || *hidden < *seen,
            "hidden_body.tsv row `{key}` now has StatusFlags::HIDDEN_BODY set on all {seen}/{seen} observed ticks — retire it from data/hidden_body.tsv"
        );
    }

    check_ratchet(&unfired, BASELINE_TSV).unwrap_or_else(|err| panic!("{err}"));
}

#[test]
fn every_cue_fires_ratchet_rejects_regressions_stale_entries_and_reason_drift() {
    let base = "\
# Columns: trigger\tsubject\tuntil\tsystem\treason
flight\tsample_spell\tflight\tparticles/a.vpcf\tharness_unobserved_flight
ground\tsample_zone\tzone\tparticles/b.vpcf\tharness_unobserved_zone
";
    let key_a = (
        "flight".to_owned(),
        "sample_spell".to_owned(),
        "flight".to_owned(),
        "particles/a.vpcf".to_owned(),
    );
    let key_b = (
        "ground".to_owned(),
        "sample_zone".to_owned(),
        "zone".to_owned(),
        "particles/b.vpcf".to_owned(),
    );
    let key_c = (
        "cast".to_owned(),
        "new_broken_spell".to_owned(),
        "out".to_owned(),
        "particles/c.vpcf".to_owned(),
    );

    let exact = BTreeMap::from([
        (key_a.clone(), "harness_unobserved_flight"),
        (key_b.clone(), "harness_unobserved_zone"),
    ]);
    assert!(check_ratchet(&exact, base).is_ok());

    let mut regressed = exact.clone();
    regressed.insert(key_c, "harness_unobserved_hit");
    let err = check_ratchet(&regressed, base).expect_err("regression must fail");
    assert!(err.contains("regression"), "{err}");

    let mut improved = exact.clone();
    improved.remove(&key_a);
    let err = check_ratchet(&improved, base).expect_err("stale baseline must fail");
    assert!(err.contains("ratchet"), "{err}");

    let mut drifted = exact;
    drifted.insert(key_a, "harness_untriggered");
    let err = check_ratchet(&drifted, base).expect_err("reason drift must fail");
    assert!(err.contains("reason drift"), "{err}");

    let bad_reason = "flight\tsample_spell\tflight\tparticles/a.vpcf\t\n";
    assert!(parse_baseline(bad_reason).is_err());
}
