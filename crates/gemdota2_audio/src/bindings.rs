//! One cook-time join between NPC, item, interface and observed sound bindings.
//! Trigger identity always comes from an event, authored marker or local action.
use crate::{Audience, AudioEngine, Catalog, Cooker, Cue, Error, EventId, Request, Source};
use heatel::keyvalues::{self, Kv};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    AbilityCast,
    AbilityKill,
    Contact,
    Return,
    Release,
    ItemUsed,
    ItemOutcome,
    ChannelStart,
    ItemPickup,
    ItemDrop,
    WorldDrop,
    PreAttack,
    AttackLaunched,
    ProjectileImpact,
    Death,
    Idle,
    Pick,
    Ban,
    HeroSelected,
    GoldAward,
    Deny,
    LevelUp,
    MeleePlayerImpact,
    RangedPlayerImpact,
    RuneActivated,
    Interface,
    Panorama,
    HeardPing,
    Day,
    Night,
    Marker,
}
impl Trigger {
    fn private(self) -> bool {
        matches!(
            self,
            Self::Interface
                | Self::Panorama
                | Self::ItemPickup
                | Self::ItemDrop
                | Self::GoldAward
                | Self::Deny
                | Self::LevelUp
                | Self::MeleePlayerImpact
                | Self::RangedPlayerImpact
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Script,
    SoundSet,
    Marker,
    Observed,
    Interface,
}
#[derive(Clone, Debug)]
pub struct Binding {
    pub event: String,
    pub evidence: Evidence,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Inventory {
    pub heroes: usize,
    pub units: usize,
    pub hero_abilities: usize,
    pub shared_abilities: usize,
    pub items: usize,
    pub authored_abilities: usize,
    pub authored_items: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Definition {
    Hero,
    Unit,
    Ability,
    SharedAbility,
    Item,
}
#[derive(Debug)]
pub struct Missing {
    pub trigger: Trigger,
    pub subject: String,
    pub event: String,
}
#[derive(Default)]
pub struct Bindings {
    inventory: Inventory,
    definitions: BTreeMap<Definition, BTreeSet<String>>,
    files: BTreeSet<String>,
    voices: BTreeMap<String, String>,
    rows: BTreeMap<Trigger, BTreeMap<String, Vec<Binding>>>,
    pub missing: Vec<Missing>,
    pub ambiguous: Vec<Missing>,
}

fn scripts(
    read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
    root: &str,
) -> Result<Vec<Kv>, String> {
    let mut result = Vec::new();
    let mut stack = vec![root.to_owned()];
    let mut visited = BTreeSet::new();
    let mut budget = heatel::Budget::new(256 << 20);
    while let Some(path) = stack.pop() {
        if !visited.insert(path.clone()) {
            continue;
        }
        if visited.len() > 512 {
            return Err("too many NPC script includes".into());
        }
        let bytes = read(&path)?;
        let text = keyvalues::text(&bytes).map_err(|e| format!("{path}: {e}"))?;
        let mut body = String::with_capacity(text.len());
        let mut includes = Vec::new();
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("#base") {
                let file = rest
                    .trim()
                    .strip_prefix('"')
                    .and_then(|v| v.split_once('"'))
                    .ok_or("invalid NPC include")?
                    .0;
                let parent = path.rsplit_once('/').ok_or("invalid NPC path")?.0;
                if file.contains(['\\', ':', '\0'])
                    || file.split('/').any(|part| matches!(part, "" | "." | ".."))
                    || includes.len() >= 512
                {
                    return Err("invalid NPC include path".into());
                }
                includes.push(format!("{parent}/{file}"));
            } else {
                body.push_str(line);
                body.push('\n');
            }
        }
        stack.extend(includes.into_iter().rev());
        let data =
            keyvalues::parse_kv_in(&body, &mut budget).map_err(|e| format!("{path}: {e}"))?;
        result.push(data);
    }
    Ok(result)
}
fn index<'a>(files: &'a [Kv], table: &str) -> BTreeMap<String, &'a Kv> {
    let mut result = BTreeMap::new();
    for (name, fields) in files.iter().flat_map(|file| file.children_of(table)) {
        if fields.block().is_some() {
            result.entry(name.clone()).or_insert(fields);
        }
    }
    result
}

fn inherited<'a>(units: &BTreeMap<String, &'a Kv>, mut unit: &'a Kv, key: &str) -> Option<&'a str> {
    for _ in 0..16 {
        if let Some(value) = unit.trimmed(key) {
            return (!matches!(value, "" | "0")).then_some(value);
        }
        unit = units.get(unit.nonempty("include_keys_from")?)?;
    }
    None
}

impl Bindings {
    pub fn read(read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>) -> Result<Self, String> {
        let mut result = Self::default();
        for (path, table, kind) in [
            ("scripts/npc/npc_heroes.txt", "DOTAHeroes", Definition::Hero),
            ("scripts/npc/npc_units.txt", "DOTAUnits", Definition::Unit),
        ] {
            let files = scripts(read, path)?;
            let defs = index(&files, table);
            for (name, unit) in &defs {
                if kind == Definition::Hero && unit.trimmed("Enabled") != Some("1") {
                    continue;
                }
                result.remember(kind, name);
                let field = |key: &str| inherited(&defs, unit, key);
                if let Some(file) = field("GameSoundsFile") {
                    result.files.insert(file.into());
                }
                if let Some(file) = field("VoiceFile") {
                    result.voices.insert(name.clone(), file.into());
                }
                if let Some(set) = field("SoundSet") {
                    for (role, suffix) in [
                        (Trigger::PreAttack, "PreAttack"),
                        (Trigger::AttackLaunched, "Attack"),
                        (Trigger::ProjectileImpact, "ProjectileImpact"),
                        (Trigger::Death, "Death"),
                    ] {
                        result.add(role, name, &format!("{set}.{suffix}"), Evidence::SoundSet);
                    }
                }
                for (role, key) in [
                    (Trigger::Idle, "IdleSoundLoop"),
                    (Trigger::Pick, "PickSound"),
                    (Trigger::Ban, "BanSound"),
                    (Trigger::HeroSelected, "HeroSelectSoundEffect"),
                ] {
                    if let Some(event) = field(key) {
                        result.add(role, name, event, Evidence::Script);
                    }
                }
                for (ability, data) in unit.children_of("AbilityDefinitions") {
                    result.remember(Definition::Ability, ability);
                    if let Some(sound) = data.nonempty("AbilitySound") {
                        result.inventory.authored_abilities += 1;
                        result.add(Trigger::AbilityCast, ability, sound, Evidence::Script);
                    }
                }
            }
        }
        for (path, kind) in [
            ("scripts/npc/npc_abilities.txt", Definition::SharedAbility),
            ("scripts/npc/items.txt", Definition::Item),
        ] {
            for (key, data) in index(&scripts(read, path)?, "DOTAAbilities") {
                result.remember(kind, &key);
                let activation = if kind == Definition::Item {
                    Trigger::ItemUsed
                } else {
                    Trigger::AbilityCast
                };
                for (role, field) in [
                    (activation, "AbilitySound"),
                    (Trigger::ItemPickup, "UIPickupSound"),
                    (Trigger::ItemDrop, "UIDropSound"),
                    (Trigger::WorldDrop, "WorldDropSound"),
                ] {
                    if let Some(event) = data.nonempty(field) {
                        if role == Trigger::ItemUsed {
                            result.inventory.authored_items += 1;
                        }
                        result.add(role, &key, event, Evidence::Script);
                    }
                }
            }
        }
        result.observed()?;
        Ok(result)
    }
    fn remember(&mut self, kind: Definition, name: &str) {
        let set = self.definitions.entry(kind).or_default();
        set.insert(name.into());
        let count = match kind {
            Definition::Hero => &mut self.inventory.heroes,
            Definition::Unit => &mut self.inventory.units,
            Definition::Item => &mut self.inventory.items,
            Definition::Ability => &mut self.inventory.hero_abilities,
            Definition::SharedAbility => &mut self.inventory.shared_abilities,
        };
        *count = set.len();
    }

    fn add(&mut self, trigger: Trigger, key: &str, event: &str, evidence: Evidence) {
        if event.is_empty() || event == "0" {
            return;
        }
        let list = self
            .rows
            .entry(trigger)
            .or_default()
            .entry(key.into())
            .or_default();
        if !list.iter().any(|r| r.event.eq_ignore_ascii_case(event)) {
            list.push(Binding {
                event: event.into(),
                evidence,
            });
        }
    }
    fn observed(&mut self) -> Result<(), String> {
        for row in include_str!("../data/bindings.tsv")
            .lines()
            .filter(|s| !s.starts_with('#'))
        {
            let [edge, key, event, _]: [&str; 4] = row
                .split('\t')
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| "invalid binding evidence")?;
            use Trigger::*;
            let trigger = match edge {
                "item" => ItemUsed,
                "outcome" => ItemOutcome,
                "channel" => ChannelStart,
                "kill" => AbilityKill,
                "contact" => Contact,
                "return" => Return,
                "release" => Release,
                "rune" => RuneActivated,
                "ui" => Interface,
                "ping" => HeardPing,
                "level" => LevelUp,
                "gold" => GoldAward,
                "deny" => Deny,
                "melee" => MeleePlayerImpact,
                "ranged" => RangedPlayerImpact,
                "day" => Day,
                "night" => Night,
                "unresolved" => {
                    self.ambiguous.push(Missing {
                        trigger: ItemUsed,
                        subject: key.into(),
                        event: event.into(),
                    });
                    continue;
                }
                _ => return Err(format!("unknown captured trigger {edge}")),
            };
            // A measured conditional edge owns this event instead of the generic cast.
            if matches!(trigger, AbilityKill | Contact | Return | Release)
                && let Some(cast) = self.rows.get_mut(&AbilityCast).and_then(|m| m.get_mut(key))
            {
                cast.retain(|r| !r.event.eq_ignore_ascii_case(event));
            }
            if trigger == ItemUsed
                && self
                    .rows
                    .get(&trigger)
                    .and_then(|m| m.get(key))
                    .is_some_and(|rows| rows.iter().any(|r| r.evidence == Evidence::Script))
            {
                continue;
            }
            self.add(
                trigger,
                key,
                event,
                if edge == "ui" {
                    Evidence::Interface
                } else {
                    Evidence::Observed
                },
            );
        }
        Ok(())
    }

    /// Whole-install audit. Match cooking can instead resolve against a selected graph.
    pub fn load(
        &mut self,
        cook: &mut Cooker,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        for path in self.files.iter().chain(self.voices.values()) {
            if let Err(error) = cook.load(read, path) {
                cook.unavailable.push((path.clone(), error));
            }
        }
        self.resolve(cook);
        Ok(())
    }

    /// Add actual marker and Panorama event fields while their source resources
    /// are being cooked. A chosen sequence's markers own the role exclusively.
    pub fn animation(&mut self, marker: &heatel::anim::AnimEvent) {
        if let Some(sound) = marker_name(marker) {
            self.marker(sound);
        }
    }
    pub fn marker(&mut self, event: &str) {
        self.add(Trigger::Marker, event, event, Evidence::Marker);
    }
    pub fn panorama(&mut self, event: &str) {
        self.add(Trigger::Panorama, event, event, Evidence::Interface);
    }
    pub fn resolve(&mut self, cook: &Cooker) {
        let names: BTreeMap<_, _> = cook
            .graph
            .event_names()
            .map(|name| (name.to_ascii_lowercase(), name))
            .collect();
        for (&trigger, keys) in &mut self.rows {
            keys.retain(|key, rows| {
                rows.retain_mut(|row| {
                    let Some(&name) = names.get(&row.event.to_ascii_lowercase()) else {
                        if row.evidence != Evidence::SoundSet {
                            self.missing.push(Missing {
                                trigger,
                                subject: key.clone(),
                                event: row.event.clone(),
                            });
                        }
                        return false;
                    };
                    row.event = name.into();
                    true
                });
                !rows.is_empty()
            });
        }
    }
    pub fn inventory(&self) -> Inventory {
        self.inventory
    }
    pub fn definitions(&self, kind: Definition) -> impl Iterator<Item = &str> {
        self.definitions
            .get(&kind)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
    pub fn events(&self, trigger: Trigger, key: &str) -> impl Iterator<Item = &str> {
        self.rows
            .get(&trigger)
            .and_then(|table| table.get(key))
            .into_iter()
            .flatten()
            .map(|b| b.event.as_str())
    }
    /// Distinguish unbound definitions from missing simulation edges. Never
    /// manufacture an event from the spelling of a skill or item.
    pub fn unbound(&self, kind: Definition, trigger: Trigger) -> impl Iterator<Item = &str> {
        self.definitions(kind)
            .filter(move |name| self.events(trigger, name).next().is_none())
    }
    pub fn bindings(&self, trigger: Trigger, key: &str) -> &[Binding] {
        self.rows
            .get(&trigger)
            .and_then(|t| t.get(key))
            .map_or(&[], Vec::as_slice)
    }
    pub fn coverage(&self) -> BTreeMap<Trigger, usize> {
        self.rows.iter().map(|(k, v)| (*k, v.len())).collect()
    }
    pub fn roots(&self) -> impl Iterator<Item = &str> {
        self.rows
            .values()
            .flat_map(|m| m.values())
            .flatten()
            .map(|binding| binding.event.as_str())
    }
    pub fn bind(&self, bank: &Catalog) -> Result<Hooks, Error> {
        let mut hooks = Hooks::default();
        for (&trigger, table) in &self.rows {
            for (name, rows) in table {
                let id = HookId(hooks.plans.len());
                let ids = rows
                    .iter()
                    .map(|r| bank.event(&r.event).ok_or(Error::UnknownAsset))
                    .collect::<Result<Vec<_>, _>>()?;
                hooks.plans.push((trigger, ids));
                hooks
                    .keys
                    .entry(trigger)
                    .or_default()
                    .insert(name.clone(), id);
            }
        }
        Ok(hooks)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookId(usize);
#[derive(Default)]
pub struct Hooks {
    keys: BTreeMap<Trigger, BTreeMap<String, HookId>>,
    plans: Vec<(Trigger, Vec<EventId>)>,
}
impl Hooks {
    pub fn lookup(&self, trigger: Trigger, subject: &str) -> Option<HookId> {
        self.keys.get(&trigger)?.get(subject).copied()
    }

    pub fn fire(
        &self,
        engine: &mut AudioEngine,
        hook: HookId,
        request: Request,
    ) -> Result<(), Error> {
        let (trigger, events) = self.plans.get(hook.0).ok_or(Error::UnknownAsset)?;
        if trigger.private()
            && (!matches!(request.audience, Audience::Player(_))
                || request.source != Some(Source::Listener))
        {
            return Ok(());
        }
        if *trigger == Trigger::HeardPing
            && !matches!(request.audience, Audience::Team(_) | Audience::Spectators)
        {
            return Ok(());
        }
        for (index, &event) in events.iter().enumerate() {
            let mut request = request;
            request.key.layer = request
                .key
                .layer
                .checked_add(index as u16)
                .ok_or(Error::WorkLimit)?;
            engine.submit(Cue { request, event })?;
        }
        Ok(())
    }
}

fn marker_name(marker: &heatel::anim::AnimEvent) -> Option<&str> {
    use heatel::anim::EventData;
    match &marker.data {
        EventData::PlaySound { sound, .. } => Some(sound),
        EventData::Other(Some(value))
            if matches!(
                marker.name.as_str(),
                "AE_DOTA_PLAY_SOUND_ATTACK"
                    | "AE_DOTA_PLAY_SOUND_ATTACK_BACKSTAB"
                    | "AE_CL_PLAYSOUND_POSITION"
                    | "AE_CL_STOPSOUND"
            ) =>
        {
            value.get("name")?.as_str()
        }
        _ => None,
    }
}

impl Hooks {
    /// Retain the animation lane's exact deadline and suppression decision.
    pub fn animation(&self, marker: &heatel::anim::AnimEvent) -> Option<HookId> {
        self.lookup(Trigger::Marker, marker_name(marker)?)
    }
    /// Call at an actual unsuppressed marker. Pass speech markers to
    /// AudioEngine::speak instead. The animation owner cancels stop-on-change
    /// markers by their exact request key.
    pub fn fire_marker(
        &self,
        engine: &mut AudioEngine,
        request: Request,
        marker: &heatel::anim::AnimEvent,
    ) -> Result<bool, Error> {
        let Some(hook) = self.animation(marker) else {
            return Ok(false);
        };
        if marker.name == "AE_CL_STOPSOUND" {
            for &event in &self.plans[hook.0].1 {
                engine.stop_marker(request, event)?;
            }
        } else {
            self.fire(engine, hook, request)?;
        }
        Ok(true)
    }
    /// Only the chosen variant can own this role. A scheduled marker suppresses
    /// the table binding even when its media has not arrived yet.
    pub fn unit(&self, role: Trigger, unit: &str, owns_marker: bool) -> Option<HookId> {
        if owns_marker
            || !matches!(
                role,
                Trigger::Death
                    | Trigger::AttackLaunched
                    | Trigger::ProjectileImpact
                    | Trigger::PreAttack
            )
        {
            return None;
        }
        self.lookup(role, unit)
    }
}
