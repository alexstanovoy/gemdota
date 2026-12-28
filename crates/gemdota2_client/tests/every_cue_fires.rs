//! Gate 2 (`every_cue_fires`): headless simulator test driving all 128 heroes, their abilities,
//! and active items through `dotaoss` and verifying every cue row in `effects_7029.tsv` actually
//! fires at least once, ratcheted monotonically against `data/unreachable_cues_baseline.tsv`.
use dotaoss_core::{Behavior, TargetTeam};
use dotaoss_proto::{
    AbilityId, AbilitySlot, ActionPhase, Aim, Cheat, CheatHitDamage, CheatNeutralTier, DamageKind,
    EffectId, EntityId, EventKind, HeroId, Inflictor, ItemId, ItemSlot, SlotId, Target, Team,
    UnitTemplateId, Vec2, WorldView,
};
use gemdota2_engine::api::{Action, Duration, Input, Instant, Manual, TickContext};
use gemdota2_feed::{LocalConfig, Match};
use std::collections::{BTreeMap, BTreeSet};

const EFFECTS_TSV: &str = include_str!("../../gemdota2_cooker/data/effects_7029.tsv");
const BASELINE_TSV: &str = include_str!("../data/unreachable_cues_baseline.tsv");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum CueSubject {
    Ability(AbilityId),
    Item(ItemId),
    Effect(EffectId),
    Unit(UnitTemplateId),
}

type CueKey = (String, String, String, String);

/// Mirror of `gemdota2_client::effects::book::act` (`item_`-prefixed names check items first).
fn resolve_act(name: &str) -> Option<Inflictor> {
    let item = || dotaoss_core::item_by_key(name).map(Inflictor::Item);
    let ability = || AbilityId::from_key(name).map(Inflictor::Ability);
    if name.starts_with("item_") {
        item().or_else(ability)
    } else {
        ability().or_else(item)
    }
}

fn resolve_subject(trigger: &str, name: &str) -> Option<CueSubject> {
    match trigger {
        "effect" | "effect_end" => dotaoss_core::EFFECTS
            .iter()
            .find(|def| !def.retired && def.key == name)
            .map(|def| CueSubject::Effect(def.id)),
        "unit" => UnitTemplateId::of_key(name).map(CueSubject::Unit),
        _ => match resolve_act(name)? {
            Inflictor::Ability(id) => Some(CueSubject::Ability(id)),
            Inflictor::Item(id) => Some(CueSubject::Item(id)),
            Inflictor::MapRule(_) => None,
        },
    }
}

#[derive(Clone, Debug)]
struct CueRow {
    trigger: String,
    subject_key: String,
    owner_key: String,
    system: String,
    until: String,
    subject: Option<CueSubject>,
}

impl CueRow {
    fn key(&self) -> CueKey {
        (
            self.trigger.clone(),
            self.subject_key.clone(),
            self.until.clone(),
            self.system.clone(),
        )
    }
}

fn parse_effect_rows() -> Vec<CueRow> {
    gemdota2_assets::tsv::rows(EFFECTS_TSV)
        .map(|row| {
            let [trigger, subject_key, owner_key, system, end, _points, _seen] = row
                .exact::<7>()
                .expect("effects_7029.tsv row has 7 columns");
            let until = end.split_whitespace().next().unwrap_or("out").to_owned();
            let subject = resolve_subject(trigger, subject_key);
            CueRow {
                trigger: trigger.to_owned(),
                subject_key: subject_key.to_owned(),
                owner_key: owner_key.to_owned(),
                system: system.to_owned(),
                until,
                subject,
            }
        })
        .collect()
}

fn parse_baseline(text: &str) -> Result<BTreeMap<CueKey, String>, String> {
    let mut out = BTreeMap::new();
    let mut prev: Option<CueKey> = None;
    for entry in gemdota2_assets::tsv::rows(text) {
        let Some([trigger, subject, until, system, reason]) = entry.exact::<5>() else {
            return Err(format!(
                "unreachable_cues_baseline.tsv:{}: expected 5 tab columns",
                entry.line
            ));
        };
        if reason.trim().is_empty() {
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
        out.insert(key, reason.trim().to_owned());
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
            .take(15)
            .map(|(t, s, u, sys)| format!("  {t}\t{s}\t{u}\t{sys}"))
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
            .take(15)
            .map(|(t, s, u, sys)| format!("  {t}\t{s}\t{u}\t{sys}"))
            .collect();
        return Err(format!(
            "every_cue_fires ratchet: {} baseline cue(s) now fire cleanly — shrink data/unreachable_cues_baseline.tsv:\n{}",
            resolved.len(),
            preview.join("\n")
        ));
    }
    Ok(())
}

#[derive(Default)]
struct ObservedFacts {
    casts: BTreeSet<Inflictor>,
    hits: BTreeSet<Inflictor>,
    flights: BTreeSet<Inflictor>,
    homings: BTreeSet<Inflictor>,
    zones: BTreeSet<Inflictor>,
    zone_ends: BTreeSet<Inflictor>,
    effects: BTreeSet<EffectId>,
    effect_ends: BTreeSet<EffectId>,
    windups: BTreeSet<AbilityId>,
    channels: BTreeSet<AbilityId>,
    channel_ends: BTreeSet<AbilityId>,
    units: BTreeSet<UnitTemplateId>,
    orbs: BTreeSet<Inflictor>,
    blows: BTreeSet<Inflictor>,
    readies: BTreeSet<AbilityId>,
    boughts: BTreeSet<Inflictor>,
    blasts: BTreeSet<Inflictor>,
    prev_effects: BTreeSet<(EntityId, EffectId)>,
    prev_zones: BTreeMap<u32, Inflictor>,
    prev_channels: BTreeMap<EntityId, AbilityId>,
}

impl ObservedFacts {
    fn reset_transient(&mut self) {
        self.prev_effects.clear();
        self.prev_zones.clear();
        self.prev_channels.clear();
    }

    fn observe(&mut self, ctx: &TickContext<'_>) {
        let Some(view) = ctx.view() else {
            return;
        };
        self.observe_events(ctx, view);
        self.observe_state(view);
    }

    fn observe_events(&mut self, ctx: &TickContext<'_>, view: &WorldView) {
        for fact in ctx.facts() {
            match fact.event() {
                EventKind::AbilityCast { ability, .. } => {
                    self.casts.insert(Inflictor::Ability(*ability));
                    if let Some(data) = ability.key().and_then(dotaoss_core::ability_data)
                        && data.behavior.has(Behavior::ATTACK)
                    {
                        self.orbs.insert(Inflictor::Ability(*ability));
                    }
                }
                EventKind::ItemUsed { item, .. } => {
                    self.casts.insert(Inflictor::Item(*item));
                }
                EventKind::Damaged {
                    inflictor: Some(inf),
                    ..
                } => {
                    self.hits.insert(*inf);
                }
                EventKind::Proc { inflictor, .. } => {
                    self.blows.insert(*inflictor);
                    self.hits.insert(*inflictor);
                }
                EventKind::ProjectileLaunched {
                    source: Some(source),
                    inflictor: None,
                    ..
                } => {
                    if let Some(unit) = view.unit(**source) {
                        for ab in &unit.abilities {
                            if ab.on
                                && ab.level.is_some_and(|l| l > 0)
                                && let Some(data) = ab.id.key().and_then(dotaoss_core::ability_data)
                                && data.behavior.has(Behavior::ATTACK)
                            {
                                self.orbs.insert(Inflictor::Ability(ab.id));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn observe_state(&mut self, view: &WorldView) {
        let mut curr_effects = BTreeSet::new();
        let mut curr_channels = BTreeMap::new();
        for unit in &view.units {
            if let Some(tpl) = unit.template {
                self.units.insert(tpl);
            }
            for eff in &unit.effects {
                self.effects.insert(eff.id);
                curr_effects.insert((unit.id, eff.id));
            }
            if let Some(act) = unit.action
                && let Some(Inflictor::Ability(ab)) = act.inflictor
            {
                match act.phase {
                    ActionPhase::CastPoint => {
                        self.windups.insert(ab);
                    }
                    ActionPhase::Channel => {
                        self.channels.insert(ab);
                        curr_channels.insert(unit.id, ab);
                    }
                    _ => {}
                }
            }
            for ab in &unit.abilities {
                if ab.level.is_some_and(|l| l > 0)
                    && ab.own.is_some_and(|own| own.cooldown.is_none())
                {
                    self.readies.insert(ab.id);
                }
            }
            for item in unit.items.iter().flatten() {
                self.boughts.insert(Inflictor::Item(item.id));
            }
        }
        for &(_, eff_id) in self.prev_effects.difference(&curr_effects) {
            self.effect_ends.insert(eff_id);
        }
        self.prev_effects = curr_effects;

        for (uid, ab) in &self.prev_channels {
            if curr_channels.get(uid) != Some(ab) {
                self.channel_ends.insert(*ab);
            }
        }
        self.prev_channels = curr_channels;

        for proj in &view.projectiles {
            if let Some(inf) = proj.inflictor {
                if proj.homing {
                    self.homings.insert(inf);
                } else {
                    self.flights.insert(inf);
                }
            }
        }

        let mut curr_zones = BTreeMap::new();
        for zone in &view.ground_zones {
            self.zones.insert(zone.inflictor);
            curr_zones.insert(zone.id, zone.inflictor);
        }
        for (zid, inf) in &self.prev_zones {
            if !curr_zones.contains_key(zid) {
                self.zone_ends.insert(*inf);
            }
        }
        self.prev_zones = curr_zones;
    }

    fn row_fired(&self, row: &CueRow) -> bool {
        let Some(subject) = row.subject else {
            return false;
        };
        let as_inf = |s| match s {
            CueSubject::Ability(a) => Some(Inflictor::Ability(a)),
            CueSubject::Item(i) => Some(Inflictor::Item(i)),
            _ => None,
        };
        let trigger_ok = match row.trigger.as_str() {
            "cast" => as_inf(subject).is_some_and(|inf| self.casts.contains(&inf)),
            "hit" => as_inf(subject).is_some_and(|inf| self.hits.contains(&inf)),
            "flight" => as_inf(subject).is_some_and(|inf| self.flights.contains(&inf)),
            "homing" => as_inf(subject).is_some_and(|inf| self.homings.contains(&inf)),
            "ground" => as_inf(subject).is_some_and(|inf| self.zones.contains(&inf)),
            "ground_end" => as_inf(subject).is_some_and(|inf| self.zone_ends.contains(&inf)),
            "effect" => matches!(subject, CueSubject::Effect(e) if self.effects.contains(&e)),
            "effect_end" => {
                matches!(subject, CueSubject::Effect(e) if self.effect_ends.contains(&e))
            }
            "windup" => matches!(subject, CueSubject::Ability(a) if self.windups.contains(&a)),
            "channel" => matches!(subject, CueSubject::Ability(a) if self.channels.contains(&a)),
            "channel_end" => {
                matches!(subject, CueSubject::Ability(a) if self.channel_ends.contains(&a))
            }
            "unit" => matches!(subject, CueSubject::Unit(u) if self.units.contains(&u)),
            "orb" => as_inf(subject).is_some_and(|inf| self.orbs.contains(&inf)),
            "blow" => as_inf(subject).is_some_and(|inf| self.blows.contains(&inf)),
            "ready" => matches!(subject, CueSubject::Ability(a) if self.readies.contains(&a)),
            "bought" => as_inf(subject).is_some_and(|inf| self.boughts.contains(&inf)),
            "blast" => as_inf(subject).is_some_and(|inf| self.blasts.contains(&inf)),
            _ => false,
        };
        if !trigger_ok {
            return false;
        }
        match row.until.as_str() {
            "zone" => as_inf(subject).is_some_and(|inf| self.zones.contains(&inf)),
            "flight" if row.trigger == "cast" => as_inf(subject)
                .is_some_and(|inf| self.flights.contains(&inf) || self.homings.contains(&inf)),
            _ => true,
        }
    }

    fn classify_unfired(&self, row: &CueRow) -> &'static str {
        let owner_cast = resolve_act(&row.owner_key).is_some_and(|inf| self.casts.contains(&inf));
        let subject_cast = match row.subject {
            Some(CueSubject::Ability(a)) => self.casts.contains(&Inflictor::Ability(a)),
            Some(CueSubject::Item(i)) => self.casts.contains(&Inflictor::Item(i)),
            _ => owner_cast,
        };
        if !subject_cast {
            return "harness_untriggered";
        }
        if row.trigger == "flight" || (row.trigger == "cast" && row.until == "flight") {
            "sim_missing_flight"
        } else if row.trigger == "homing" {
            "sim_missing_homing"
        } else if row.trigger == "ground" || row.trigger == "ground_end" || row.until == "zone" {
            "sim_missing_zone"
        } else if matches!(row.trigger.as_str(), "effect" | "effect_end") {
            "sim_missing_modifier"
        } else {
            "sim_missing_event"
        }
    }
}

struct Arena<'a> {
    game: Match,
    now: Instant,
    observed: &'a mut ObservedFacts,
    stage: Vec2,
    enemy1_pos: Vec2,
    enemy2_pos: Vec2,
    ally_pos: Vec2,
    tree_pos: Vec2,
}

impl<'a> Arena<'a> {
    fn open(hero: HeroId, observed: &'a mut ObservedFacts) -> Self {
        observed.reset_transient();
        let now = Manual::instant(1_000_000_000);
        let cfg = LocalConfig::hero_demo(dotaoss_core::DEMO_ID, hero, "probe");
        let game = Match::local(cfg, now).expect("open hero demo local match");
        let mut arena = Self {
            game,
            now,
            observed,
            stage: Vec2::from_ints(7600, 10560),
            enemy1_pos: Vec2::from_ints(7840, 10560),
            enemy2_pos: Vec2::from_ints(7900, 10680),
            ally_pos: Vec2::from_ints(7780, 10420),
            tree_pos: Vec2::from_ints(7740, 10700),
        };
        arena.step(5);
        let origin = arena
            .view()
            .and_then(|v| Some(v.unit(arena.own_hero()?)?.pos))
            .expect("initial hero position");
        let ox = origin.x.to_f32() as i32;
        let oy = origin.y.to_f32() as i32;
        let sx = ox + 500;
        let sy = oy;
        arena.stage = Vec2::from_ints(sx, sy);
        arena.enemy1_pos = Vec2::from_ints(sx + 240, sy);
        arena.enemy2_pos = Vec2::from_ints(sx + 300, sy + 120);
        arena.ally_pos = Vec2::from_ints(sx + 180, sy - 140);
        arena.tree_pos = Vec2::from_ints(sx + 140, sy + 140);

        let axe = dotaoss_core::hero_by_key("npc_dota_hero_axe").expect("axe");
        let sven = dotaoss_core::hero_by_key("npc_dota_hero_sven").expect("sven");
        for c in [
            Cheat::AllVision { on: true },
            Cheat::Wtf { on: true },
            Cheat::Invulnerable { on: true },
            Cheat::Levels { count: 30 },
            Cheat::MaxAbilities,
            Cheat::ToggleUpgrade { scepter: true },
            Cheat::ToggleUpgrade { scepter: false },
            Cheat::Teleport { at: arena.stage },
            Cheat::CreateHero {
                hero: axe,
                enemy: true,
                at: arena.enemy1_pos,
            },
            Cheat::CreateHero {
                hero: axe,
                enemy: true,
                at: arena.enemy2_pos,
            },
            Cheat::CreateHero {
                hero: sven,
                enemy: false,
                at: arena.ally_pos,
            },
            Cheat::CreateCreeps {
                enemy: true,
                at: arena.enemy2_pos,
            },
            Cheat::LevelBots { count: 29 },
        ] {
            arena.cheat_step(c);
        }
        arena.step(5);
        arena
    }

    fn step(&mut self, ticks: usize) {
        let step_ns = 33_333_334_u64;
        for _ in 0..ticks {
            self.now = self.now.after(Duration::from_nanos(step_ns)).unwrap();
            let obs = &mut *self.observed;
            self.game
                .advance(self.now, |ctx| obs.observe(&ctx))
                .expect("advance local match");
        }
    }

    fn try_action(&mut self, action: Action) -> bool {
        let Some(frame) = self.game.snapshot(self.now).frame else {
            return false;
        };
        let stamp = frame.presented();
        let obs = &mut *self.observed;
        self.game
            .input_with(self.now, Input::Play(stamp, action), |ctx| {
                obs.observe(&ctx)
            })
            .is_ok()
    }

    fn cheat_step(&mut self, cheat: Cheat) {
        self.try_action(Action::Cheat(cheat));
        self.step(1);
    }

    fn view(&self) -> Option<&WorldView> {
        self.game.snapshot(self.now).frame.map(|w| w.snapshot())
    }

    fn own_hero(&self) -> Option<EntityId> {
        let seat = SlotId::of::<0>();
        self.view()?
            .units
            .iter()
            .find_map(|u| (u.owner == Some(seat) && u.hero.is_some()).then_some(u.id))
    }

    fn targets(
        &self,
    ) -> (
        Option<EntityId>,
        Option<EntityId>,
        Option<EntityId>,
        Option<EntityId>,
    ) {
        let own = self.own_hero();
        let Some(view) = self.view() else {
            return (own, None, None, None);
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
        let ally = view
            .units
            .iter()
            .find(|u| u.team == Team::Radiant && u.hero.is_some() && Some(u.id) != own && u.hp > 0)
            .map(|u| u.id);
        (own, enemy, ally, enemy_creep)
    }

    fn cast_pass(&mut self, tried: &mut BTreeSet<AbilityId>, cast_count: &mut usize) {
        let abilities: Vec<(u8, AbilityId, Aim, bool)> = self
            .view()
            .and_then(|v| {
                let own = self.own_hero()?;
                let u = v.unit(own)?;
                Some(
                    u.abilities
                        .iter()
                        .enumerate()
                        .map(|(i, a)| (i as u8, a.id, a.aim, a.passive))
                        .collect(),
                )
            })
            .unwrap_or_default();

        for (idx, ab_id, aim, passive) in abilities {
            if passive || !tried.insert(ab_id) {
                continue;
            }
            let Some(slot) = AbilitySlot::new(idx) else {
                continue;
            };
            let key = ab_id.key().unwrap_or("");
            if key.starts_with("special_bonus_") || key == "generic_hidden" {
                continue;
            }
            self.try_action(Action::Stop);
            self.cheat_step(Cheat::Refresh);
            let data = dotaoss_core::ability_data(key);
            let behavior = data.map_or(Behavior::NONE, |d| d.behavior);
            let (own, enemy, ally, enemy_creep) = self.targets();
            let target_team = data.and_then(|d| d.target_team);
            let mut targets = Vec::new();
            match aim {
                Aim::Own => targets.push(Target::None),
                Aim::Point | Aim::Building => targets.push(Target::Pos(self.enemy1_pos)),
                Aim::Tree => {
                    if let Some(branches) = dotaoss_core::item_by_key("item_branches") {
                        self.cheat_step(Cheat::Item { item: branches });
                        self.step(4);
                        if let Some(is) = ItemSlot::new(0) {
                            self.try_action(Action::Use(is, Target::Pos(self.tree_pos)));
                            self.step(5);
                        }
                    }
                    targets.push(Target::Pos(self.tree_pos));
                }
                Aim::Vector => {
                    targets.push(Target::Vector {
                        start: self.enemy1_pos,
                        end: self.enemy2_pos,
                    });
                    if let Some(e) = enemy {
                        targets.push(Target::VectorUnit {
                            unit: e,
                            end: self.enemy2_pos,
                        });
                    }
                    if let Some(a) = ally {
                        targets.push(Target::VectorUnit {
                            unit: a,
                            end: self.enemy1_pos,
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
                        if let Some(c) = enemy_creep {
                            targets.push(Target::Unit(c));
                        }
                    }
                    _ => {
                        if let Some(e) = enemy {
                            targets.push(Target::Unit(e));
                        }
                        if let Some(c) = enemy_creep {
                            targets.push(Target::Unit(c));
                        }
                    }
                },
            }
            if behavior.has(Behavior::POINT) && aim == Aim::Unit {
                targets.push(Target::Pos(self.enemy1_pos));
            }
            if behavior.has(Behavior::AUTOCAST) || behavior.has(Behavior::ATTACK) {
                self.try_action(Action::ToggleAuto(slot));
                if let Some(e) = enemy {
                    self.try_action(Action::Attack(Target::Unit(e)));
                    self.step(18);
                }
            }
            for target in targets {
                if self.try_action(Action::Cast(slot, target)) {
                    *cast_count += 1;
                    self.step(20);
                    if behavior.has(Behavior::CHANNELLED) {
                        self.try_action(Action::Stop);
                        self.step(3);
                    }
                }
            }
            self.cheat_step(Cheat::Teleport { at: self.stage });
            self.step(2);
        }
    }

    fn exercise_invoker(&mut self, tried: &mut BTreeSet<AbilityId>, cast_count: &mut usize) {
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
            self.cast_pass(tried, cast_count);
        }
    }
}

#[test]
fn every_cue_in_effects_table_fires_or_matches_unreachable_baseline() {
    let rows = parse_effect_rows();
    // 1. Dust of Appearance (`item_dust`) MUST resolve to `CueSubject::Item` (not Ability).
    let dust_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.subject_key == "item_dust")
        .collect();
    assert!(
        !dust_rows.is_empty(),
        "expected item_dust rows in effects_7029.tsv"
    );
    for row in &dust_rows {
        assert!(
            matches!(row.subject, Some(CueSubject::Item(_))),
            "item_dust must resolve to ItemId, got {:?}",
            row.subject
        );
    }

    let mut observed = ObservedFacts::default();
    let mut total_abilities_cast = 0usize;

    for hero_def in &dotaoss_core::HEROES {
        if hero_def.key.is_empty() {
            continue;
        }
        let mut arena = Arena::open(hero_def.id, &mut observed);
        let mut tried = BTreeSet::new();
        arena.cast_pass(&mut tried, &mut total_abilities_cast);
        arena.cast_pass(&mut tried, &mut total_abilities_cast);
        arena.cast_pass(&mut tried, &mut total_abilities_cast);
        if hero_def.key == "npc_dota_hero_invoker" {
            arena.exercise_invoker(&mut tried, &mut total_abilities_cast);
        }
        if let Some(e) = arena.targets().1 {
            arena.try_action(Action::Attack(Target::Unit(e)));
            arena.step(20);
        }
        arena.step(15);
    }

    let item_ids: Vec<ItemId> = rows
        .iter()
        .filter_map(|r| match r.subject {
            Some(CueSubject::Item(id)) => Some(id),
            _ => r
                .owner_key
                .starts_with("item_")
                .then(|| dotaoss_core::item_by_key(&r.owner_key))
                .flatten(),
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let axe = dotaoss_core::hero_by_key("npc_dota_hero_axe").expect("axe");
    for chunk in item_ids.chunks(5) {
        let mut arena = Arena::open(axe, &mut observed);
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
            arena.step(5);
            let slot_idx = arena.view().and_then(|v| {
                let own = arena.own_hero()?;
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
                let (own, enemy, ally, enemy_creep) = arena.targets();
                let mut targets = vec![Target::None, Target::Pos(arena.enemy1_pos)];
                if let Some(e) = enemy {
                    targets.push(Target::Unit(e));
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
                        arena.step(10);
                    }
                }
            }
        }
    }

    {
        let mut arena = Arena::open(axe, &mut observed);
        arena.try_action(Action::Glyph);
        arena.try_action(Action::Scan(arena.enemy1_pos));
        if let Some(e) = arena.targets().1 {
            arena.cheat_step(Cheat::Hit {
                target: Target::Unit(e),
                amount: CheatHitDamage::new(50).unwrap(),
                kind: DamageKind::Physical,
                attributed: true,
            });
        }
        arena.step(20);
    }

    // Dust of Appearance MUST actually fire in the live simulator!
    let dust_id = dotaoss_core::item_by_key("item_dust").expect("item_dust");
    assert!(
        observed.casts.contains(&Inflictor::Item(dust_id)),
        "Dust of Appearance (item_dust) must fire ItemUsed in simulator"
    );

    let mut unfired: BTreeMap<CueKey, &'static str> = BTreeMap::new();
    let mut fired_unique: BTreeSet<CueKey> = BTreeSet::new();
    for row in &rows {
        let key = row.key();
        if observed.row_fired(row) {
            fired_unique.insert(key);
        } else {
            unfired
                .entry(key)
                .or_insert_with(|| observed.classify_unfired(row));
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
        "Gate 2 (every_cue_fires): cast {} abilities; fired {}/{} unique cues; unreachable={} ({:?})",
        total_abilities_cast,
        fired_unique.len(),
        fired_unique.len() + unfired.len(),
        unfired.len(),
        by_reason,
    );

    check_ratchet(&unfired, BASELINE_TSV).unwrap_or_else(|err| panic!("{err}"));
}

#[test]
fn every_cue_fires_ratchet_rejects_regressions_and_stale_baseline_entries() {
    let base = "\
# Columns: trigger\tsubject\tuntil\tsystem\treason
flight\tsample_spell\tflight\tparticles/a.vpcf\tsim_missing_flight
zone\tsample_zone\tzone\tparticles/b.vpcf\tsim_missing_zone
";
    let key_a = (
        "flight".to_owned(),
        "sample_spell".to_owned(),
        "flight".to_owned(),
        "particles/a.vpcf".to_owned(),
    );
    let key_b = (
        "zone".to_owned(),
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

    // Exact match passes.
    let exact = BTreeMap::from([
        (key_a.clone(), "sim_missing_flight"),
        (key_b.clone(), "sim_missing_zone"),
    ]);
    assert!(check_ratchet(&exact, base).is_ok());

    // Any new unfired row outside baseline MUST fail closed.
    let mut regressed = exact.clone();
    regressed.insert(key_c, "sim_missing_event");
    let err = check_ratchet(&regressed, base).expect_err("regression must fail");
    assert!(err.contains("regression"), "{err}");

    // Any baseline row that now fires MUST force tightening the baseline.
    let mut improved = exact;
    improved.remove(&key_a);
    let err = check_ratchet(&improved, base).expect_err("stale baseline must fail");
    assert!(err.contains("ratchet"), "{err}");

    // Empty reason fails closed.
    let bad_reason = "flight\tsample_spell\tflight\tparticles/a.vpcf\t\n";
    assert!(parse_baseline(bad_reason).is_err());
}
