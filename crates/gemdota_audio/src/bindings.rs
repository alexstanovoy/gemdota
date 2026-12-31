//! One cook-time join between NPC, item, interface and observed sound bindings.
//! Trigger identity always comes from an event, authored marker or local action.
#[cfg(feature = "cook")]
use crate::Cooker;
use crate::{Audience, AudioEngine, Catalog, Cue, Error, EventId, Request, Sequel, Source};
#[cfg(feature = "cook")]
use heatel::keyvalues::{self, Kv};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OutcomeId(pub(crate) u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    /// Selected by an explicit, event-time result in the projected facts.
    Result(OutcomeId),
    TreePlanted,
    Spawned,
    ZoneStart,
    /// What the effects of a subject sound like for as long as they last. No fact raises it, for
    /// most subjects lay several effects and one of them has the sound. Each effect raises the
    /// result that its stock modifier names. Cancel the same occurrence at removal, suspension or
    /// disclosure loss.
    EffectStart,
    Detonated,
    AbilityCast,
    AbilityKill,
    AbilityNoKill,
    CastStart,
    Damaged,
    Healed,
    Pulse,
    ChainStart,
    ChainJump,
    PointStrike,
    Strike,
    ItemConsumed,
    TreeCut,
    TreeGrew,
    Victory,
    Destroyed,
    Rebirth,
    ModifierApplied,
    ModifierRemoved,
    BossRoared,
    Contact,
    Return,
    Release,
    ItemUsed,
    ItemOutcome,
    ItemAlly,
    ItemEnemy,
    ItemPulse,
    ItemProc,
    /// A passive that went off by itself. The simulator tells it like a cast.
    AbilityProc,
    /// A passive that made a blow critical.
    AbilityCrit,
    ChannelOrigin,
    ChannelDestination,
    ChannelStart,
    ItemPickup,
    ItemDrop,
    WorldDrop,
    PreAttack,
    AttackLaunched,
    ProjectileImpact,
    Death,
    Idle,
    /// Whatever the animations of a unit start by themselves. No fact raises it. It tells which
    /// sounds to have at hand while the unit is in sight.
    Animated,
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
    /// A state of the score, such as the menu, the draft or the in-game director.
    Music,
    /// A public or disclosed occurrence of the map, named by the simulator's fact.
    World,
}
impl Trigger {
    /// How a blow that set off an item reached its target, by hand or by a shot. Some items sound
    /// different for each.
    pub const BLOW_RESULTS: [&'static str; 2] = ["melee", "ranged"];
    /// What the use of a toggle left it at.
    pub const TOGGLE_RESULTS: [&'static str; 2] = ["off", "on"];
    /// On which side the user of something stands.
    pub const TEAM_RESULTS: [&'static str; 2] = ["radiant", "dire"];
    /// On what something is used.
    pub const TARGET_RESULTS: [&'static str; 2] = ["creep", "hero"];
    /// Told to those on the side of the user, and to whoever watches both. Stock warns them alone
    /// of what a spell is about to do.
    pub const ALLIES_RESULT: &'static str = "allies";
    /// The same as a spell is being wound up.
    pub const ALLIES_WINDUP: &'static str = "phase:allies";
    /// Told to those on the other side.
    pub const ENEMIES_RESULT: &'static str = "enemies";
    /// What a spell or an item threw has left the hand.
    pub const LAUNCHED_RESULT: &'static str = "launched";
    /// Told to the player whose own hero is the user.
    pub const OWN_RESULT: &'static str = "own";
    /// Fired when a channelled ability loop finishes or is interrupted.
    pub const CHANNEL_END_RESULT: &'static str = "channel_end";
    /// Fired when a unit launches an attack while carrying a buff that modifies its attack sound.
    pub const BUFF_ATTACK_RESULT: &'static str = "buff_attack";
    /// Fired when a buff-modified attack strikes its target.
    pub const BUFF_IMPACT_RESULT: &'static str = "buff_impact";
    /// `applied:MODIFIER` and `removed:MODIFIER` happen once, as an ability or an item puts this
    /// stock modifier on a unit in sight, and as it goes away.
    const TURNS: [&'static str; 2] = ["applied", "removed"];
    /// Roles raised from what a unit does, by its template.
    pub const UNIT: [Self; 6] = [
        Self::PreAttack,
        Self::AttackLaunched,
        Self::ProjectileImpact,
        Self::Death,
        Self::Idle,
        Self::Animated,
    ];
    /// Roles raised from a fact that names an ability.
    pub const ABILITY: [Self; 19] = [
        Self::AbilityCast,
        Self::CastStart,
        Self::ChannelStart,
        Self::Damaged,
        Self::Healed,
        Self::PointStrike,
        Self::Contact,
        Self::Spawned,
        Self::EffectStart,
        Self::ZoneStart,
        Self::AbilityKill,
        Self::AbilityNoKill,
        Self::AbilityProc,
        Self::AbilityCrit,
        Self::Return,
        Self::Release,
        Self::ChainStart,
        Self::ItemAlly,
        Self::ItemEnemy,
    ];
    /// Roles that the cast of an ability raises, the first that it has. A passive one that goes off
    /// by itself, as a bash does, is told like a cast. So is the letting go of a spell, which is
    /// an ability of its own, and the first strike of a chain.
    pub const ACTIVATION: [Self; 4] = [
        Self::AbilityCast,
        Self::AbilityProc,
        Self::Release,
        Self::ChainStart,
    ];
    /// Roles raised from a fact that names an item.
    pub const ITEM: [Self; 13] = [
        Self::ItemUsed,
        Self::ItemConsumed,
        Self::ItemOutcome,
        Self::ItemAlly,
        Self::ItemEnemy,
        Self::ItemProc,
        Self::Damaged,
        Self::Healed,
        Self::PointStrike,
        Self::EffectStart,
        Self::ChannelStart,
        Self::ChannelOrigin,
        Self::ChannelDestination,
    ];
    /// Roles that the use of an item raises, the first that it has. A channel begins with the use.
    pub const USE: [Self; 3] = [Self::ItemUsed, Self::ItemConsumed, Self::ChannelStart];
    /// Roles that end with what has raised them. Only these may start a sound that has no end of
    /// its own.
    pub const LASTING: [Self; 6] = [
        Self::Idle,
        Self::ChannelStart,
        Self::ChannelOrigin,
        Self::ChannelDestination,
        Self::EffectStart,
        Self::ZoneStart,
    ];
    /// What tells the sound of a use, when that starts or while what it leaves behind lasts. The
    /// results of a use, as [`Bindings::results`] lists them, tell it as well.
    pub const TELLING: [Self; 11] = [
        Self::AbilityCast,
        Self::AbilityProc,
        Self::Release,
        Self::ChainStart,
        Self::ItemUsed,
        Self::ItemConsumed,
        Self::ItemAlly,
        Self::ItemEnemy,
        Self::ChannelStart,
        Self::EffectStart,
        Self::ZoneStart,
    ];
    /// Roles of the match itself and of the player's own purse, bag and hero.
    pub const MATCH: [Self; 17] = [
        Self::HeardPing,
        Self::GoldAward,
        Self::Deny,
        Self::LevelUp,
        Self::MeleePlayerImpact,
        Self::RangedPlayerImpact,
        Self::ItemPickup,
        Self::ItemDrop,
        Self::WorldDrop,
        Self::RuneActivated,
        Self::BossRoared,
        Self::TreeCut,
        Self::TreePlanted,
        Self::TreeGrew,
        Self::Day,
        Self::Night,
        Self::World,
    ];

    /// Whether a label is that of something which happens once with a use of an ability or an item,
    /// or after it: a result that a fact tells, or what the ability goes on to do.
    fn is_result(label: &str) -> bool {
        let told = [
            Self::BLOW_RESULTS,
            Self::TOGGLE_RESULTS,
            Self::TEAM_RESULTS,
            Self::TARGET_RESULTS,
        ];
        let own = [
            Self::ALLIES_RESULT,
            Self::ALLIES_WINDUP,
            Self::ENEMIES_RESULT,
            Self::LAUNCHED_RESULT,
            Self::OWN_RESULT,
            Self::CHANNEL_END_RESULT,
            Self::BUFF_ATTACK_RESULT,
            Self::BUFF_IMPACT_RESULT,
        ];
        let mut told = told.into_iter().flatten().chain(own);
        let is_after = matches!(Sequel::parse(label), Some(Sequel::After { .. }));
        is_after || Self::is_turn(label) || told.any(|told| told == label)
    }

    fn is_turn(label: &str) -> bool {
        let turn = label.split_once(':');
        turn.is_some_and(|(turn, _)| Self::TURNS.contains(&turn))
    }

    fn results(outcomes: &BTreeMap<String, OutcomeId>) -> impl Iterator<Item = Self> {
        let told = outcomes.iter().filter(|(label, _)| Self::is_result(label));
        told.map(|(_, id)| Self::Result(*id))
    }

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
                | Self::Music
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Script,
    SoundSet,
    /// Installed sound and witnessed gameplay edge, no replay sound packet.
    Installed,
    Marker,
    Observed,
    Replay,
    Interface,
}
/// Authored or observed source role, resolved independently for each layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    #[default]
    Supplied,
    Caster,
    Target,
    Point,
}

/// A point in a replay does not imply a cast target. Supply a point only when
/// the matching gameplay edge discloses that particular location.
#[derive(Clone, Copy, Debug, Default)]
pub struct Origins {
    pub caster: Option<Source>,
    pub target: Option<Source>,
    pub point: Option<crate::Point>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub origin: Origin,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub trigger: Trigger,
    pub subject: String,
    pub event: String,
    /// What named it. The scripts of the game itself name some sounds that it no longer has.
    pub evidence: Evidence,
}
/// The `AbilitySound` of a script. It is the clip that a trivia question of the client plays, and
/// the game starts no cast by it: a script copied from another hero still names that hero's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Quiz {
    activation: Trigger,
    event: String,
    /// The sounds of the hero whose ability it is. A creep's and an item's belong to nobody.
    owner: Option<String>,
}
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Bindings {
    pub(crate) inventory: Inventory,
    pub(crate) outcomes: BTreeMap<String, OutcomeId>,
    pub(crate) behavior: BTreeMap<String, String>,
    pub(crate) definitions: BTreeMap<Definition, BTreeSet<String>>,
    pub(crate) files: BTreeSet<String>,
    pub(crate) voices: BTreeMap<String, String>,
    pub(crate) quizzes: BTreeMap<String, Quiz>,
    /// What was used many times in recorded matches and started nothing.
    pub(crate) quiet: BTreeSet<String>,
    pub(crate) rows: BTreeMap<Trigger, BTreeMap<String, Vec<Binding>>>,
    pub missing: Vec<Missing>,
    pub ambiguous: Vec<Missing>,
}

/// An edge of the tables, and what the engine finds its rows by where its role alone does not tell:
/// the modifier of an effect, or the values that time a sequel.
#[cfg(feature = "cook")]
fn labelled<'a>(edge: &'a str, key: &str) -> Result<(&'a str, Option<&'a str>), crate::AudioError> {
    let refused = |why| Err(crate::AudioError::InvalidValue(why));
    let (kind, rest) = edge.split_once(':').unwrap_or((edge, ""));
    match kind {
        "effect" | "applied" | "removed" if rest.is_empty() => {
            refused(format!("the effect of {key} names no modifier"))
        }
        "effect" => Ok((kind, Some(rest))),
        "after" | "rolls" if Sequel::parse(edge).is_none() => {
            refused(format!("{edge} of {key} lacks a value of the ability"))
        }
        "applied" | "removed" | "after" | "rolls" => Ok((kind, Some(edge))),
        _ => Ok((edge, None)),
    }
}

#[cfg(feature = "cook")]
fn scripts<E: std::fmt::Display>(
    read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
    root: &str,
) -> Result<Vec<Kv>, crate::AudioError> {
    use crate::AudioError;
    let mut result = Vec::new();
    let mut stack = vec![root.to_owned()];
    let mut visited = BTreeSet::new();
    let mut budget = heatel::Budget::new(256 << 20);
    while let Some(path) = stack.pop() {
        if !visited.insert(path.clone()) {
            continue;
        }
        if visited.len() > 512 {
            return Err(AudioError::LimitExceeded("too many NPC script includes"));
        }
        let bytes = read(&path).map_err(|e| AudioError::Scoped {
            path: path.clone(),
            detail: e.to_string(),
        })?;
        let text = keyvalues::text(&bytes).map_err(|e| AudioError::Scoped {
            path: path.clone(),
            detail: e.to_string(),
        })?;
        let mut body = String::with_capacity(text.len());
        let mut includes = Vec::new();
        for line in text.lines() {
            if let Some(rest) = line.trim().strip_prefix("#base") {
                let file = rest
                    .trim()
                    .strip_prefix('"')
                    .and_then(|v| v.split_once('"'))
                    .ok_or(AudioError::InvalidFormat("invalid NPC include"))?
                    .0;
                let parent = path
                    .rsplit_once('/')
                    .ok_or(AudioError::InvalidFormat("invalid NPC path"))?
                    .0;
                if file.contains(['\\', ':', '\0'])
                    || file.split('/').any(|part| matches!(part, "" | "." | ".."))
                    || includes.len() >= 512
                {
                    return Err(AudioError::InvalidFormat("invalid NPC include path"));
                }
                includes.push(format!("{parent}/{file}"));
            } else {
                body.push_str(line);
                body.push('\n');
            }
        }
        stack.extend(includes.into_iter().rev());
        let data = keyvalues::parse_kv_in(&body, &mut budget).map_err(|e| AudioError::Scoped {
            path: path.clone(),
            detail: e.to_string(),
        })?;
        result.push(data);
    }
    Ok(result)
}
#[cfg(feature = "cook")]
fn index<'a>(files: &'a [Kv], table: &str) -> BTreeMap<String, &'a Kv> {
    let mut result = BTreeMap::new();
    for (name, fields) in files.iter().flat_map(|file| file.children_of(table)) {
        if fields.block().is_some() {
            result.entry(name.clone()).or_insert(fields);
        }
    }
    result
}

#[cfg(feature = "cook")]
fn inherited<'a>(units: &BTreeMap<String, &'a Kv>, mut unit: &'a Kv, key: &str) -> Option<&'a str> {
    for _ in 0..16 {
        if let Some(value) = unit.trimmed(key) {
            return (!matches!(value, "" | "0")).then_some(value);
        }
        unit = units.get(unit.nonempty("include_keys_from")?)?;
    }
    None
}

#[cfg(feature = "cook")]
impl Bindings {
    pub fn read<E: std::fmt::Display>(
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
    ) -> Result<Self, crate::AudioError> {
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
                    result.behavior.insert(
                        ability.clone(),
                        data.trimmed("AbilityBehavior").unwrap_or("").into(),
                    );
                    if let Some(sound) = data.nonempty("AbilitySound") {
                        result.inventory.authored_abilities += 1;
                        let quiz = Quiz {
                            activation: Trigger::AbilityCast,
                            event: sound.into(),
                            owner: field("GameSoundsFile").map(str::to_owned),
                        };
                        result.quizzes.insert(ability.clone(), quiz);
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
                result
                    .behavior
                    .entry(key.clone())
                    .or_insert_with(|| data.trimmed("AbilityBehavior").unwrap_or("").to_owned());
                let activation = if kind == Definition::Item {
                    Trigger::ItemUsed
                } else {
                    Trigger::AbilityCast
                };
                if let Some(event) = data.nonempty("AbilitySound") {
                    result.inventory.authored_items += usize::from(kind == Definition::Item);
                    let quiz = Quiz {
                        activation,
                        event: event.into(),
                        owner: None,
                    };
                    result.quizzes.entry(key.clone()).or_insert(quiz);
                }
                for (role, field) in [
                    (Trigger::ItemPickup, "UIPickupSound"),
                    (Trigger::ItemDrop, "UIDropSound"),
                    (Trigger::WorldDrop, "WorldDropSound"),
                ] {
                    if let Some(event) = data.nonempty(field) {
                        result.add(role, &key, event, Evidence::Script);
                    }
                }
            }
        }
        result.observed()?;
        result.replays()?;
        result.edges()?;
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
                origin: Origin::Supplied,
                evidence,
            });
        }
    }
    fn observed(&mut self) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        for row in gemdota_wire::tsv::rows(include_str!("../data/bindings.tsv")) {
            let [edge, key, event, witness] = row.exact::<4>().ok_or_else(|| {
                AudioError::InvalidValue(format!(
                    "bindings.tsv:{}: invalid binding evidence",
                    row.line
                ))
            })?;
            use Trigger::*;
            let trigger = match edge {
                "item" => ItemUsed,
                "consume" => ItemConsumed,
                "tree_cut" => TreeCut,
                "tree_grow" => TreeGrew,
                "proc" => ItemProc,
                "ability_crit" => AbilityCrit,
                "cast" => AbilityCast,
                "phase" => CastStart,
                "strike" => Strike,
                "outcome" => ItemOutcome,
                "channel" => ChannelStart,
                "kill" => AbilityKill,
                "no_kill" => AbilityNoKill,
                "victory" => Victory,
                "destroyed" => Destroyed,
                "rebirth" => Rebirth,
                "point_strike" => PointStrike,
                "ally_target" => ItemAlly,
                "enemy_target" => ItemEnemy,
                "pulse" => ItemPulse,
                "boss" => BossRoared,
                "channel_from" => ChannelOrigin,
                "channel_to" => ChannelDestination,
                "contact" => Contact,
                "damage" => Damaged,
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
                "death" => Death,
                "music" => Music,
                "world" => World,
                "unresolved" => {
                    self.ambiguous.push(Missing {
                        trigger: ItemUsed,
                        subject: key.into(),
                        event: event.into(),
                        evidence: Evidence::Observed,
                    });
                    continue;
                }
                _ => {
                    return Err(AudioError::InvalidValue(format!(
                        "unknown captured trigger {edge}"
                    )));
                }
            };
            // A measured conditional edge owns this event instead of the generic cast.
            if matches!(
                trigger,
                AbilityKill | Contact | Damaged | Return | Release | CastStart | Strike
            ) && let Some(cast) = self.rows.get_mut(&AbilityCast).and_then(|m| m.get_mut(key))
            {
                cast.retain(|r| !r.event.eq_ignore_ascii_case(event));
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
            if let Some((_, site)) = witness.split_once(' ') {
                let site = match site {
                    "caster" => Origin::Caster,
                    "target" => Origin::Target,
                    "world" => Origin::Point,
                    _ => continue,
                };
                self.source(trigger, key, event, site, Evidence::Observed);
            }
        }
        Ok(())
    }

    fn source(
        &mut self,
        trigger: Trigger,
        key: &str,
        event: &str,
        origin: Origin,
        evidence: Evidence,
    ) {
        if let Some(binding) = self
            .rows
            .get_mut(&trigger)
            .and_then(|t| t.get_mut(key))
            .and_then(|rows| {
                rows.iter_mut()
                    .find(|b| b.event.eq_ignore_ascii_case(event))
            })
        {
            binding.origin = origin;
            binding.evidence = evidence;
        }
    }

    fn edges(&mut self) -> Result<(), crate::AudioError> {
        self.edge_table(
            "edges_disclosed.tsv",
            include_str!("../data/edges_disclosed.tsv"),
        )?;
        self.edge_table("edges.tsv", include_str!("../data/edges.tsv"))
    }

    fn edge_table(&mut self, file: &'static str, table: &str) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        for row in gemdota_wire::tsv::rows(table) {
            let [edge, key, event, source, witness] = row.exact::<5>().ok_or_else(|| {
                AudioError::InvalidValue(format!("{file}:{}: invalid disclosed edge row", row.line))
            })?;
            if edge == "quiet" {
                self.quiet.insert(key.to_owned());
                continue;
            }
            let (edge, label) = labelled(edge, key)?;
            let trigger = self.edge_role(edge, label)?;
            let origin = match source {
                "caster" => Origin::Caster,
                "target" => Origin::Target,
                "world" => Origin::Point,
                "supplied" => Origin::Supplied,
                _ => {
                    return Err(AudioError::InvalidValue(format!(
                        "invalid edge source {source}"
                    )));
                }
            };
            let evidence = if witness.starts_with("fact:") {
                Evidence::Installed
            } else {
                Evidence::Observed
            };
            // What has a moment, a condition or a lifetime of its own does not start with every
            // cast or use as well, and what only one side is told not with every windup.
            let general: &[Trigger] = match trigger {
                Trigger::Result(_) if edge == Trigger::ALLIES_WINDUP => {
                    &[Trigger::CastStart, Trigger::AbilityCast, Trigger::ItemUsed]
                }
                Trigger::Contact
                | Trigger::CastStart
                | Trigger::EffectStart
                | Trigger::ZoneStart
                | Trigger::ChannelStart
                | Trigger::Result(_) => &[Trigger::AbilityCast, Trigger::ItemUsed],
                _ => &[],
            };
            for general in general {
                let bound = self.rows.get_mut(general);
                if let Some(bound) = bound.and_then(|subjects| subjects.get_mut(key)) {
                    bound.retain(|bound| !bound.event.eq_ignore_ascii_case(event));
                }
            }
            let labelled = label.map(|label| self.outcome(label)).transpose()?;
            for role in BTreeSet::from_iter([Some(trigger), labelled].into_iter().flatten()) {
                self.add(role, key, event, evidence);
                self.source(role, key, event, origin, evidence);
            }
        }
        Ok(())
    }

    /// The role of an edge, which its label may tell apart.
    fn edge_role(&mut self, edge: &str, label: Option<&str>) -> Result<Trigger, crate::AudioError> {
        Ok(match edge {
            "cut" => Trigger::TreeCut,
            "plant" => Trigger::TreePlanted,
            "cast" => Trigger::AbilityCast,
            "phase" => Trigger::CastStart,
            Trigger::ALLIES_WINDUP => self.outcome(edge)?,
            "contact" => Trigger::Contact,
            "point" => Trigger::PointStrike,
            "from" => Trigger::ChannelOrigin,
            "to" => Trigger::ChannelDestination,
            "spawn" => Trigger::Spawned,
            "return" => Trigger::Return,
            "release" => Trigger::Release,
            "zone" | "rolls" => Trigger::ZoneStart,
            "after" | "applied" | "removed" => self.outcome(label.unwrap_or_default())?,
            "effect" => Trigger::EffectStart,
            "detonate" => Trigger::Detonated,
            "ally" => Trigger::ItemAlly,
            "enemy" => Trigger::ItemEnemy,
            "damage" => Trigger::Damaged,
            "heal" => Trigger::Healed,
            "pulse" => Trigger::Pulse,
            "proc" => Trigger::ItemProc,
            "ability_proc" => Trigger::AbilityProc,
            "ability_crit" => Trigger::AbilityCrit,
            "chain" => Trigger::ChainStart,
            "jump" => Trigger::ChainJump,
            "channel" => Trigger::ChannelStart,
            "use" => Trigger::ItemUsed,
            "outcome" => Trigger::ItemOutcome,
            _ => {
                let outcome = edge.strip_prefix("result:");
                let outcome = outcome.filter(|name| !name.is_empty()).ok_or_else(|| {
                    crate::AudioError::InvalidValue(format!("unknown edge {edge}"))
                })?;
                self.outcome(outcome)?
            }
        })
    }

    /// The role that one public result raises, by its label.
    fn outcome(&mut self, label: &str) -> Result<Trigger, crate::AudioError> {
        let next = u16::try_from(self.outcomes.len())
            .map_err(|_| crate::AudioError::LimitExceeded("too many outcome labels"))?;
        let known = self.outcomes.entry(label.to_owned());
        Ok(Trigger::Result(*known.or_insert(OutcomeId(next))))
    }

    /// Let the clip of a trivia question stand in for a cast or a use of which nothing better is
    /// known. Never one that belongs to another hero, nor one that is known to start at another
    /// moment or by something else.
    fn stand_in(&mut self, cook: &Cooker) {
        let known = self.roots().map(str::to_ascii_lowercase);
        let known: BTreeSet<String> = known.collect();
        let telling: Vec<Trigger> = Trigger::TELLING.into_iter().chain(self.results()).collect();
        for (subject, quiz) in std::mem::take(&mut self.quizzes) {
            let event = quiz.event.to_ascii_lowercase();
            let told = |role: &Trigger| !self.bindings(*role, &subject).is_empty();
            if telling.iter().any(told)
                || known.contains(&event)
                || cook.is_foreign(quiz.owner.as_deref(), &event)
            {
                continue;
            }
            self.add(quiz.activation, &subject, &quiz.event, Evidence::Script);
        }
    }
    /// Human-readable role for the cook ledger. Qualified roles stay typed
    /// when joined with the simulator's ID spaces.
    pub fn describe(&self, trigger: Trigger) -> String {
        if let Trigger::Result(id) = trigger
            && let Some((name, _)) = self.outcomes.iter().find(|(_, value)| **value == id)
        {
            return format!("Result({name})");
        }
        format!("{trigger:?}")
    }
}

#[cfg(feature = "cook")]
impl Bindings {
    fn replays(&mut self) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        for row in gemdota_wire::tsv::rows(include_str!("../data/replay_events.tsv")) {
            let [edge, key, event, source, _starts, _matches, _example] =
                row.exact::<7>().ok_or_else(|| {
                    AudioError::InvalidValue(format!(
                        "replay_events.tsv:{}: invalid replay edge",
                        row.line
                    ))
                })?;
            let trigger = match edge {
                "ability" => Trigger::AbilityCast,
                "item" => Trigger::ItemUsed,
                "phase" => Trigger::CastStart,
                "modifier_add" => Trigger::ModifierApplied,
                "modifier_remove" => Trigger::ModifierRemoved,
                _ => {
                    return Err(AudioError::InvalidValue(format!(
                        "replay_events.tsv:{}: invalid replay edge {edge}",
                        row.line
                    )));
                }
            };
            let origin = match source {
                "caster" => Origin::Caster,
                "target" => Origin::Target,
                "world" => Origin::Point,
                _ => {
                    return Err(AudioError::InvalidValue(format!(
                        "replay_events.tsv:{}: invalid replay source {source}",
                        row.line
                    )));
                }
            };
            if trigger == Trigger::CastStart
                && let Some(rows) = self
                    .rows
                    .get_mut(&Trigger::AbilityCast)
                    .and_then(|t| t.get_mut(key))
            {
                rows.retain(|b| !b.event.eq_ignore_ascii_case(event));
            }
            self.add(trigger, key, event, Evidence::Replay);
            self.source(trigger, key, event, origin, Evidence::Replay);
        }
        Ok(())
    }

    /// Whole-install audit. Match cooking can instead resolve against a selected graph.
    pub fn load<E: std::fmt::Display>(
        &mut self,
        cook: &mut Cooker,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
    ) -> Result<(), crate::AudioError> {
        self.load_units(cook, read);
        for path in self.voices.values() {
            if let Err(error) = cook.load(read, path) {
                cook.unavailable.push((path.clone(), error.to_string()));
            }
        }
        self.resolve(cook);
        Ok(())
    }

    /// Load the soundevent script of every unit, without the voices, which are far larger.
    /// A script missing from the mounts is recorded, as in [`Self::load`].
    pub fn load_units<E: std::fmt::Display>(
        &self,
        cook: &mut Cooker,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
    ) {
        for path in &self.files {
            if let Err(error) = cook.load_unit(read, path) {
                cook.unavailable.push((path.clone(), error.to_string()));
            }
        }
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
    /// Leave one role of a unit to its animation, when that starts any of the same sounds at a
    /// frame of its own. Bound twice, a blow would sound twice.
    pub fn yield_to_animation(&mut self, role: Trigger, unit: &str, markers: &BTreeSet<String>) {
        let animated = |binding: &Binding| {
            let named = |marker: &String| marker.eq_ignore_ascii_case(&binding.event);
            markers.iter().any(named)
        };
        if let Some(units) = self.rows.get_mut(&role)
            && units
                .get(unit)
                .is_some_and(|rows| rows.iter().any(animated))
        {
            units.remove(unit);
        }
    }
    /// Let `role` of a unit start what only its animations name. A fact is told even where no
    /// animation plays. Call it once the markers are resolved.
    pub fn borrow_from_animation(&mut self, role: Trigger, unit: &str, markers: &BTreeSet<String>) {
        if self.events(role, unit).next().is_some() {
            return;
        }
        let named = markers.iter();
        let named = named.flat_map(|name| self.events(Trigger::Marker, name));
        let named: Vec<String> = named.map(str::to_owned).collect();
        for event in named {
            self.add(role, unit, &event, Evidence::Marker);
        }
    }
    pub fn resolve(&mut self, cook: &Cooker) {
        self.stand_in(cook);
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
                                evidence: row.evidence,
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
}

impl Bindings {
    /// Preserve the declared behavior for audits. No trigger is inferred
    /// from these flags, including for hidden and passive abilities.
    pub fn behavior(&self, key: &str) -> Option<&str> {
        self.behavior.get(key).map(String::as_str)
    }
    /// Whether the subject was used many times in recorded matches and started nothing.
    pub fn is_quiet(&self, subject: &str) -> bool {
        self.quiet.contains(subject)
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
    /// The clip that the script names for a trivia question, until [`Self::resolve`] takes it. For
    /// audits: no fact starts it.
    #[doc(hidden)]
    pub fn quiz(&self, subject: &str) -> Option<&str> {
        self.quizzes.get(subject).map(|quiz| quiz.event.as_str())
    }
    pub fn events(&self, trigger: Trigger, key: &str) -> impl Iterator<Item = &str> {
        self.rows
            .get(&trigger)
            .and_then(|table| table.get(key))
            .into_iter()
            .flatten()
            .map(|b| b.event.as_str())
    }
    /// Every soundevent bound to `subject` across all triggers.
    pub fn events_for_subject<'a>(
        &'a self,
        subject: &'a str,
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.rows
            .values()
            .filter_map(move |table| table.get(subject))
            .flatten()
            .map(|b| b.event.as_str())
    }
    /// Every subject bound under one trigger.
    pub fn subjects(&self, trigger: Trigger) -> impl Iterator<Item = &str> {
        let table = self.rows.get(&trigger);
        table.into_iter().flatten().map(|(key, _)| key.as_str())
    }
    /// The role raised by one public result, by its label.
    pub fn result(&self, label: &str) -> Option<Trigger> {
        self.outcomes.get(label).copied().map(Trigger::Result)
    }
    /// Every role that a use of an ability or an item raises by its result, or later.
    pub fn results(&self) -> impl Iterator<Item = Trigger> {
        Trigger::results(&self.outcomes)
    }
    /// Every sequel of a spell that has a sound, and the role that it raises.
    pub fn sequels(&self) -> impl Iterator<Item = (Sequel<'_>, Trigger)> {
        sequels(&self.outcomes)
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
    /// Require all layers of each role and never silently omit an unavailable child.
    pub fn bind(&self, bank: &Catalog) -> Result<Hooks, Error> {
        let mut hooks = Hooks {
            outcomes: self.outcomes.clone(),
            ..Hooks::default()
        };
        for (&trigger, table) in &self.rows {
            for (name, rows) in table {
                let id = HookId(hooks.plans.len());
                let ids = rows
                    .iter()
                    .map(|r| {
                        bank.event(&r.event)
                            .map(|id| (id, r.origin))
                            .ok_or(Error::UnknownAsset)
                    })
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

fn sequels(outcomes: &BTreeMap<String, OutcomeId>) -> impl Iterator<Item = (Sequel<'_>, Trigger)> {
    let labels = outcomes.iter();
    labels.filter_map(|(label, id)| Some((Sequel::parse(label)?, Trigger::Result(*id))))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookId(usize);
#[derive(Default)]
pub struct Hooks {
    outcomes: BTreeMap<String, OutcomeId>,
    keys: BTreeMap<Trigger, BTreeMap<String, HookId>>,
    plans: Vec<(Trigger, Vec<(EventId, Origin)>)>,
}
impl Hooks {
    /// Resolve the possible public result values once at cook time. Unknown
    /// results and withheld values have no generic fallback.
    pub fn result(&self, label: &str) -> Option<Trigger> {
        self.outcomes.get(label).copied().map(Trigger::Result)
    }
    /// Every role that a use of an ability or an item raises by its result, or later.
    pub fn results(&self) -> impl Iterator<Item = Trigger> {
        Trigger::results(&self.outcomes)
    }
    /// What a stock modifier raises as it is put on, and as it goes away.
    pub fn turns(&self, modifier: &str) -> [Option<Trigger>; 2] {
        Trigger::TURNS.map(|turn| self.result(&format!("{turn}:{modifier}")))
    }
    /// Every sequel of a spell that has a sound, and the role that it raises.
    pub fn sequels(&self) -> impl Iterator<Item = (Sequel<'_>, Trigger)> {
        sequels(&self.outcomes)
    }
    pub fn lookup(&self, trigger: Trigger, subject: &str) -> Option<HookId> {
        self.keys.get(&trigger)?.get(subject).copied()
    }

    /// The hook of every subject bound under one trigger.
    pub fn role(&self, trigger: Trigger) -> impl Iterator<Item = HookId> + '_ {
        self.keys
            .get(&trigger)
            .into_iter()
            .flatten()
            .map(|(_, id)| *id)
    }

    /// Whether any layer of a hook is heard at `origin`.
    pub fn is_heard_at(&self, hook: HookId, origin: Origin) -> bool {
        let plan = self.plans.get(hook.0);
        plan.is_some_and(|(_, layers)| layers.iter().any(|layer| layer.1 == origin))
    }

    /// The soundevents one hook starts, in layer order.
    pub fn events(&self, hook: HookId) -> impl Iterator<Item = EventId> + '_ {
        let plan = self.plans.get(hook.0);
        plan.into_iter().flat_map(|(_, events)| events).map(|e| e.0)
    }

    pub fn fire(
        &self,
        engine: &mut AudioEngine,
        hook: HookId,
        request: Request,
    ) -> Result<(), Error> {
        let (_, events) = self.plans.get(hook.0).ok_or(Error::UnknownAsset)?;
        if events.windows(2).any(|pair| pair[0].1 != pair[1].1) {
            return Err(Error::OriginsRequired);
        }
        let origins = Origins {
            caster: request.source,
            target: request.source,
            point: match request.source {
                Some(Source::WorldPoint(p)) => Some(p),
                _ => None,
            },
        };
        self.fire_at(engine, hook, request, origins)
    }

    /// Resolve each layer at the authorized event-time origin. In particular,
    /// never replace a hidden caster by a visible victim or vice versa.
    pub fn fire_at(
        &self,
        engine: &mut AudioEngine,
        hook: HookId,
        request: Request,
        origins: Origins,
    ) -> Result<(), Error> {
        self.each_layer(hook, request, origins, |cue| engine.submit(cue))
    }

    /// The same for what sounds until its key is cancelled.
    pub fn hold_at(
        &self,
        engine: &mut AudioEngine,
        hook: HookId,
        request: Request,
        origins: Origins,
    ) -> Result<(), Error> {
        self.each_layer(hook, request, origins, |cue| engine.submit_lasting(cue))
    }

    fn each_layer(
        &self,
        hook: HookId,
        request: Request,
        origins: Origins,
        mut submit: impl FnMut(Cue) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (trigger, events) = self.plans.get(hook.0).ok_or(Error::UnknownAsset)?;
        if trigger.private()
            && (!matches!(request.audience, Audience::Player(_) | Audience::Local)
                || request.source != Some(Source::Listener))
        {
            return Ok(());
        }
        if *trigger == Trigger::HeardPing
            && !matches!(request.audience, Audience::Team(_) | Audience::Spectators)
        {
            return Ok(());
        }
        for (index, &(event, origin)) in events.iter().enumerate() {
            let mut request = request;
            request.source = match origin {
                Origin::Supplied => request.source,
                Origin::Caster => origins.caster,
                Origin::Target => origins.target,
                Origin::Point => origins.point.map(Source::WorldPoint),
            };
            if request.source.is_none() {
                continue;
            }
            request.key.layer = request
                .key
                .layer
                .checked_add(u16::try_from(index).map_err(|_| Error::WorkLimit)?)
                .ok_or(Error::WorkLimit)?;
            submit(Cue { request, event })?;
        }
        Ok(())
    }
}

/// The soundevent an animation marker starts or stops, as authored.
pub fn marker_name(marker: &heatel::anim::AnimEvent) -> Option<&str> {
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
            for &(event, _) in &self.plans[hook.0].1 {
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

/// Join registered simulator IDs to the cooked hook programs once, at setup.
/// Keep empty rows so a missing binding cannot be mistaken for an unknown ID.
pub struct RegistryHooks<Id>(BTreeMap<Id, BTreeMap<Trigger, HookId>>);
impl<Id: Ord> RegistryHooks<Id> {
    pub fn get(&self, id: &Id) -> Option<&BTreeMap<Trigger, HookId>> {
        self.0.get(id)
    }
    pub fn hook(&self, id: &Id, trigger: Trigger) -> Option<HookId> {
        self.get(id)?.get(&trigger).copied()
    }
}
impl Hooks {
    pub fn registry<'a, Id: Ord>(
        &self,
        ids: impl IntoIterator<Item = (Id, &'a str)>,
    ) -> Result<RegistryHooks<Id>, Error> {
        let mut output = BTreeMap::new();
        for (id, key) in ids {
            let roles = self
                .keys
                .iter()
                .filter_map(|(role, bindings)| Some((*role, *bindings.get(key)?)))
                .collect();
            if output.insert(id, roles).is_some() {
                return Err(Error::DuplicateId);
            }
        }
        Ok(RegistryHooks(output))
    }
}

#[cfg(all(test, feature = "cook"))]
mod tests {
    use super::*;

    fn refused(row: &str) -> String {
        let read = Bindings::default().edge_table("test.tsv", row);
        read.expect_err("a row that lacks something").to_string()
    }

    #[test]
    fn an_effect_that_names_no_modifier_is_refused() {
        for edge in ["effect", "effect:", "applied", "applied:", "removed:"] {
            let row = format!("{edge}\tsome_spell\tA.Sound\ttarget\tfact:server");
            let error = refused(&row);
            let reason = "the effect of some_spell names no modifier";
            assert!(error.contains(reason), "{edge}: {error}");
        }
    }

    #[test]
    fn a_sequel_that_names_too_few_values_is_refused() {
        for edge in ["after:", "after:delay:interval", "rolls:land_time"] {
            let row = format!("{edge}\tsome_spell\tA.Sound\tworld\theard");
            let error = refused(&row);
            let reason = format!("{edge} of some_spell lacks a value of the ability");
            assert!(error.contains(&reason), "{edge}: {error}");
        }
    }

    #[test]
    fn what_is_told_apart_no_longer_starts_with_every_cast() {
        let mut bindings = Bindings::default();
        let table = "cast\tsome_spell\tA.Sound\tworld\t1/1\n\
                     result:allies\tsome_spell\ta.sound\tworld\theard\n\
                     after:duration\tsome_spell\tA.Later\tworld\theard";
        bindings.edge_table("test.tsv", table).expect("the rows");
        let cast = bindings.events(Trigger::AbilityCast, "some_spell");
        assert_eq!(cast.count(), 0);
        let told: Vec<&str> = bindings
            .results()
            .flat_map(|role| bindings.events(role, "some_spell"))
            .collect();
        assert_eq!(told, ["A.Later", "a.sound"]);
    }
}
