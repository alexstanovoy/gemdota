//! Pre-cooked, versioned binary codec for compiled audio routing, catalog, and bindings.
//!
//! Built on `gemdota2_wire` so every collection is strictly bounded by remaining wire bytes
//! and a shared heap allocation budget, followed by one semantic validation pass.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use gemdota2_wire::{
    Reader, Result as WireResult, Shape, ShapeHasher, Wire, WireError, read_index, shape_combine,
    shape_enum, shape_struct_typed, shape_tags, wire, write_index,
};

use crate::{
    AudioError, Binding, Bindings, Catalog, ClipId, EventId, Evidence, Inventory, MapAmbience,
    Origin, OutcomeId, Phonemes, Point, Routing, Track, Trigger,
    mix::{
        GROUPS, Group, Layer, Mix, Trigger as MixTrigger,
        graph::{Dynamics, MixCommand, MixGraph, MixValue},
    },
    stack::{Event, Operator, Port, Text},
};

const MAGIC: &[u8; 8] = b"GD2SND\0\0";
/// Binary wire version for pre-cooked `SoundBank` blobs.
pub const SOUND_BANK_VERSION: u16 = 4;
/// Structural wire shape digest covering every persisted field of a `SoundBank` payload.
pub const SOUND_BANK_SHAPE: [u8; 32] = shape_struct_typed(
    "gemdota2_audio::SoundBank",
    &[
        ("routing", Routing::SHAPE),
        ("paths", Vec::<String>::SHAPE),
        ("stacks", BTreeMap::<String, Vec<Operator>>::SHAPE),
        ("events", BTreeMap::<String, Event>::SHAPE),
        ("inventory", Inventory::SHAPE),
        ("outcomes", Vec::<String>::SHAPE),
        (
            "rows",
            BTreeMap::<Trigger, BTreeMap<String, Vec<Binding>>>::SHAPE,
        ),
        ("ambience", BTreeMap::<u16, MapAmbience>::SHAPE),
        ("phonemes", Phonemes::SHAPE),
    ],
);

const MAX_DECODE_BUDGET: usize = 64 << 20;
const MAX_ITEMS: usize = 131_072;
const MAX_PORT_DEPTH: u8 = 8;

/// Pre-cooked audio runtime tables (`Routing` + `Catalog` + `Bindings` + the ambience of each map
/// + the phoneme table).
#[derive(Debug)]
pub struct SoundBank {
    pub catalog: Arc<Catalog>,
    pub bindings: Bindings,
    /// By map number.
    pub ambience: BTreeMap<u16, MapAmbience>,
    /// What the face of a hero does with each sound of its speech.
    pub phonemes: Phonemes,
}

impl SoundBank {
    /// Encode into the canonical, deterministic versioned binary representation.
    pub fn encode(&self) -> Result<Vec<u8>, AudioError> {
        validate_routing(self.catalog.routing())?;
        validate_catalog(&self.catalog)?;

        // Retain every compiled binding row individually so one uncompiled row never drops valid siblings.
        let mut pruned_rows: BTreeMap<Trigger, BTreeMap<String, Vec<Binding>>> = BTreeMap::new();
        for (&trigger, table) in &self.bindings.rows {
            let mut entries = BTreeMap::new();
            for (subject, rows) in table {
                let kept: Vec<Binding> = rows
                    .iter()
                    .filter(|row| self.catalog.event(&row.event).is_some())
                    .cloned()
                    .collect();
                if !kept.is_empty() {
                    entries.insert(subject.clone(), kept);
                }
            }
            if !entries.is_empty() {
                pruned_rows.insert(trigger, entries);
            }
        }

        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(MAGIC);
        SOUND_BANK_VERSION.write(&mut out);
        out.extend_from_slice(&SOUND_BANK_SHAPE);
        self.catalog.routing().as_ref().write(&mut out);
        self.catalog.paths.write(&mut out);
        self.catalog.stacks.write(&mut out);
        self.catalog.events.write(&mut out);
        self.bindings.inventory.write(&mut out);
        self.bindings.outcomes.write(&mut out);
        pruned_rows.write(&mut out);
        validate_ambience(&self.ambience, &self.catalog)?;
        self.ambience.write(&mut out);
        self.phonemes.write(&mut out);
        Ok(out)
    }

    /// Decode and validate a pre-cooked `SoundBank` blob. Rejects any other version explicitly.
    pub fn decode(bytes: &[u8]) -> Result<Self, AudioError> {
        let mut r = Reader::new(bytes, MAX_DECODE_BUDGET);
        let magic = r.take(8).map_err(|e| AudioError::Wire(e.to_string()))?;
        if magic != MAGIC {
            return Err(AudioError::InvalidBankMagic);
        }
        let version = u16::read(&mut r).map_err(|e| AudioError::Wire(e.to_string()))?;
        if version != SOUND_BANK_VERSION {
            return Err(AudioError::UnsupportedBankVersion {
                version,
                expected: SOUND_BANK_VERSION,
            });
        }
        let shape = r.take(32).map_err(|e| AudioError::Wire(e.to_string()))?;
        if shape != SOUND_BANK_SHAPE {
            return Err(AudioError::Wire("sound bank ABI shape mismatch".into()));
        }

        let routing =
            Arc::new(<Routing as Wire>::read(&mut r).map_err(|e| AudioError::Wire(e.to_string()))?);
        let paths = Vec::<String>::read(&mut r).map_err(|e| AudioError::Wire(e.to_string()))?;
        let stacks = BTreeMap::<Text, Arc<Vec<Operator>>>::read(&mut r)
            .map_err(|e| AudioError::Wire(e.to_string()))?;
        let events =
            Vec::<Arc<Event>>::read(&mut r).map_err(|e| AudioError::Wire(e.to_string()))?;
        let inventory = Inventory::read(&mut r).map_err(|e| AudioError::Wire(e.to_string()))?;
        let outcomes = BTreeMap::<String, OutcomeId>::read(&mut r)
            .map_err(|e| AudioError::Wire(e.to_string()))?;
        let rows = BTreeMap::<Trigger, BTreeMap<String, Vec<Binding>>>::read(&mut r)
            .map_err(|e| AudioError::Wire(e.to_string()))?;
        let ambience = BTreeMap::<u16, MapAmbience>::read(&mut r)
            .map_err(|e| AudioError::Wire(e.to_string()))?;
        let phonemes =
            <Phonemes as Wire>::read(&mut r).map_err(|e| AudioError::Wire(e.to_string()))?;
        r.end().map_err(|e| AudioError::Wire(e.to_string()))?;

        let names = events
            .iter()
            .enumerate()
            .map(|(i, ev)| (ev.name.to_ascii_lowercase(), EventId(i as u32)))
            .collect();
        let catalog = Catalog {
            events,
            names,
            stacks,
            paths,
            routing,
        };
        let bindings = Bindings {
            inventory,
            outcomes,
            behavior: BTreeMap::new(),
            quizzes: BTreeMap::new(),
            quiet: BTreeSet::new(),
            definitions: BTreeMap::new(),
            files: BTreeSet::new(),
            voices: BTreeMap::new(),
            rows,
            missing: Vec::new(),
            ambiguous: Vec::new(),
        };

        validate_routing(catalog.routing())?;
        validate_catalog(&catalog)?;
        validate_bindings(&bindings, &catalog)?;
        validate_ambience(&ambience, &catalog)?;

        Ok(Self {
            catalog: Arc::new(catalog),
            bindings,
            ambience,
            phonemes,
        })
    }
}

wire!(Group {
    name,
    path,
    class,
    minimum,
    priority,
    duck_gain,
    threshold
});
wire!(Mix { name, gain, level });
wire!(Dynamics {
    threshold,
    ratio,
    knee,
    attack,
    release,
    rms,
    gain,
    limiter,
    limiter_ratio
});
wire!(MixGraph {
    submixes,
    commands,
    heap
});
wire!(Routing {
    groups,
    mixes,
    layers,
    dynamics,
    graph
});
wire!(Operator {
    name,
    class,
    fields,
    args,
    referenced
});
wire!(Event {
    name,
    stack,
    params,
    tracks
});
wire!(Binding {
    origin,
    event,
    evidence
});

impl Shape for EventId {
    const SHAPE: [u8; 32] = shape_struct_typed("EventId", &[("0", u32::SHAPE)]);
}

impl Wire for EventId {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self(u32::read(input)?))
    }
}

impl Shape for Point {
    const SHAPE: [u8; 32] = shape_struct_typed("Point", &[("0", <[i32; 3]>::SHAPE)]);
}

impl Wire for Point {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self(Wire::read(input)?))
    }
}

impl Shape for ClipId {
    const SHAPE: [u8; 32] = shape_struct_typed("ClipId", &[("0", u32::SHAPE)]);
}

impl Wire for ClipId {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self(u32::read(input)?))
    }
}

impl Shape for OutcomeId {
    const SHAPE: [u8; 32] = shape_struct_typed("OutcomeId", &[("0", u16::SHAPE)]);
}

impl Wire for OutcomeId {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self(u16::read(input)?))
    }
}

impl Shape for MixTrigger {
    const SHAPE: [u8; 32] = shape_struct_typed(
        "MixTrigger",
        &[
            ("group", u32::SHAPE),
            ("threshold", f32::SHAPE),
            ("amount", f32::SHAPE),
            ("attack", u32::SHAPE),
            ("release", u32::SHAPE),
        ],
    );
}

impl Wire for MixTrigger {
    fn write(&self, out: &mut Vec<u8>) {
        write_index(self.group, out);
        self.threshold.write(out);
        self.amount.write(out);
        self.attack.write(out);
        self.release.write(out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self {
            group: read_index(input)?,
            threshold: f32::read(input)?,
            amount: f32::read(input)?,
            attack: u32::read(input)?,
            release: u32::read(input)?,
        })
    }
}

impl Shape for Layer {
    const SHAPE: [u8; 32] = shape_struct_typed(
        "Layer",
        &[
            ("levels", Vec::<(u32, f32)>::SHAPE),
            ("triggers", Vec::<MixTrigger>::SHAPE),
        ],
    );
}

impl Wire for Layer {
    fn write(&self, out: &mut Vec<u8>) {
        write_index(self.levels.len(), out);
        for &(group, gain) in &self.levels {
            write_index(group, out);
            gain.write(out);
        }
        self.triggers.write(out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        let len = read_index(input)?;
        input.reserve::<(usize, f32)>(len)?;
        let mut levels = Vec::with_capacity(len);
        for _ in 0..len {
            levels.push((read_index(input)?, f32::read(input)?));
        }
        Ok(Self {
            levels,
            triggers: Vec::read(input)?,
        })
    }
}

impl Shape for MixValue {
    const SHAPE: [u8; 32] = shape_enum(
        "MixValue",
        &[("Constant", 0, f32::SHAPE), ("Heap", 1, u8::SHAPE)],
    );
}

impl Wire for MixValue {
    fn write(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Constant(c) => {
                0u8.write(out);
                c.write(out);
            }
            Self::Heap(i) => {
                1u8.write(out);
                i.write(out);
            }
        }
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        match u8::read(input)? {
            0 => Ok(Self::Constant(f32::read(input)?)),
            1 => Ok(Self::Heap(u8::read(input)?)),
            _ => Err(WireError::Invalid("mix value")),
        }
    }
}

impl Shape for MixCommand {
    const SHAPE: [u8; 32] = shape_enum(
        "MixCommand",
        &[
            (
                "Copy",
                0,
                shape_combine("Copy", &[u8::SHAPE, u8::SHAPE, MixValue::SHAPE]),
            ),
            (
                "Accumulate",
                1,
                shape_combine("Accumulate", &[u8::SHAPE, u8::SHAPE, MixValue::SHAPE]),
            ),
            (
                "ControlCopy",
                2,
                shape_combine("ControlCopy", &[MixValue::SHAPE, u8::SHAPE, bool::SHAPE]),
            ),
            (
                "Sidechain",
                3,
                shape_combine("Sidechain", &[u8::SHAPE, u8::SHAPE]),
            ),
            (
                "Process",
                4,
                shape_combine("Process", &[u8::SHAPE, u8::SHAPE, u8::SHAPE]),
            ),
            (
                "Output",
                5,
                shape_combine(
                    "Output",
                    &[u8::SHAPE, u8::SHAPE, MixValue::SHAPE, MixValue::SHAPE],
                ),
            ),
        ],
    );
}

impl Wire for MixCommand {
    fn write(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Copy {
                source,
                target,
                gain,
            } => {
                0u8.write(out);
                source.write(out);
                target.write(out);
                gain.write(out);
            }
            Self::Accumulate {
                source,
                target,
                gain,
            } => {
                1u8.write(out);
                source.write(out);
                target.write(out);
                gain.write(out);
            }
            Self::ControlCopy {
                source,
                target,
                only_negative,
            } => {
                2u8.write(out);
                source.write(out);
                target.write(out);
                only_negative.write(out);
            }
            Self::Sidechain { source, processor } => {
                3u8.write(out);
                source.write(out);
                processor.write(out);
            }
            Self::Process {
                source,
                target,
                processor,
            } => {
                4u8.write(out);
                source.write(out);
                target.write(out);
                processor.write(out);
            }
            Self::Output {
                source,
                other,
                gain,
                other_gain,
            } => {
                5u8.write(out);
                source.write(out);
                other.write(out);
                gain.write(out);
                other_gain.write(out);
            }
        }
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(match u8::read(input)? {
            0 => Self::Copy {
                source: u8::read(input)?,
                target: u8::read(input)?,
                gain: MixValue::read(input)?,
            },
            1 => Self::Accumulate {
                source: u8::read(input)?,
                target: u8::read(input)?,
                gain: MixValue::read(input)?,
            },
            2 => Self::ControlCopy {
                source: MixValue::read(input)?,
                target: u8::read(input)?,
                only_negative: bool::read(input)?,
            },
            3 => Self::Sidechain {
                source: u8::read(input)?,
                processor: u8::read(input)?,
            },
            4 => Self::Process {
                source: u8::read(input)?,
                target: u8::read(input)?,
                processor: u8::read(input)?,
            },
            5 => Self::Output {
                source: u8::read(input)?,
                other: u8::read(input)?,
                gain: MixValue::read(input)?,
                other_gain: MixValue::read(input)?,
            },
            _ => return Err(WireError::Invalid("mix command")),
        })
    }
}

impl Shape for Port {
    const SHAPE: [u8; 32] = shape_enum(
        "Port",
        &[
            ("Empty", 0, <()>::SHAPE),
            ("Number", 1, i64::SHAPE),
            ("Elapsed", 2, i64::SHAPE),
            ("Vector", 3, <[i64; 3]>::SHAPE),
            ("Stereo", 4, <[i64; 2]>::SHAPE),
            ("Sample", 5, <(ClipId, u16)>::SHAPE),
            ("Text", 6, Text::SHAPE),
            (
                "Link",
                7,
                shape_combine("Link", &[Text::SHAPE, Text::SHAPE, u32::SHAPE]),
            ),
            (
                "List",
                8,
                ShapeHasher::new().update_str("PortList").finalize(),
            ),
        ],
    );
}

impl Wire for Port {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Empty => 0u8.write(out),
            Self::Number(v) => {
                1u8.write(out);
                v.write(out);
            }
            Self::Elapsed(v) => {
                2u8.write(out);
                v.write(out);
            }
            Self::Vector(v) => {
                3u8.write(out);
                v.write(out);
            }
            Self::Stereo(v) => {
                4u8.write(out);
                v.write(out);
            }
            Self::Sample(clip, flags) => {
                5u8.write(out);
                clip.write(out);
                flags.write(out);
            }
            Self::Text(s) => {
                6u8.write(out);
                s.write(out);
            }
            Self::Link(op, field, idx) => {
                7u8.write(out);
                op.write(out);
                field.write(out);
                let raw = if *idx == usize::MAX {
                    u32::MAX
                } else {
                    u32::try_from(*idx).expect("operator link index fits u32")
                };
                raw.write(out);
            }
            Self::List(items) => {
                8u8.write(out);
                items.write(out);
            }
        }
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(match u8::read(input)? {
            0 => Self::Empty,
            1 => Self::Number(i64::read(input)?),
            2 => Self::Elapsed(i64::read(input)?),
            3 => Self::Vector(Wire::read(input)?),
            4 => Self::Stereo(Wire::read(input)?),
            5 => Self::Sample(ClipId::read(input)?, u16::read(input)?),
            6 => Self::Text(Text::read(input)?),
            7 => {
                let op = Text::read(input)?;
                let field = Text::read(input)?;
                let raw = u32::read(input)?;
                let idx = if raw == u32::MAX {
                    usize::MAX
                } else {
                    raw as usize
                };
                Self::Link(op, field, idx)
            }
            8 => Self::List(input.with_depth(MAX_PORT_DEPTH, Arc::<[Self]>::read)?),
            _ => return Err(WireError::Invalid("port")),
        })
    }
}

impl Shape for Track {
    const SHAPE: [u8; 32] = shape_struct_typed(
        "Track",
        &[
            ("files", Vec::<Text>::SHAPE),
            ("selection", Option::<Text>::SHAPE),
            ("index", u32::SHAPE),
        ],
    );
}

impl Wire for Track {
    fn write(&self, out: &mut Vec<u8>) {
        self.files.write(out);
        self.selection.write(out);
        write_index(self.index, out);
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self {
            files: Wire::read(input)?,
            selection: Wire::read(input)?,
            index: read_index(input)?,
        })
    }
}

impl Shape for Inventory {
    const SHAPE: [u8; 32] = shape_struct_typed(
        "Inventory",
        &[
            ("heroes", u32::SHAPE),
            ("units", u32::SHAPE),
            ("hero_abilities", u32::SHAPE),
            ("shared_abilities", u32::SHAPE),
            ("items", u32::SHAPE),
            ("authored_abilities", u32::SHAPE),
            ("authored_items", u32::SHAPE),
        ],
    );
}

impl Wire for Inventory {
    fn write(&self, out: &mut Vec<u8>) {
        for v in [
            self.heroes,
            self.units,
            self.hero_abilities,
            self.shared_abilities,
            self.items,
            self.authored_abilities,
            self.authored_items,
        ] {
            write_index(v, out);
        }
    }
    fn read(input: &mut Reader<'_>) -> WireResult<Self> {
        Ok(Self {
            heroes: read_index(input)?,
            units: read_index(input)?,
            hero_abilities: read_index(input)?,
            shared_abilities: read_index(input)?,
            items: read_index(input)?,
            authored_abilities: read_index(input)?,
            authored_items: read_index(input)?,
        })
    }
}

macro_rules! unit_wire_enum {
    ($ty:ty, $err:literal, { $($variant:ident = $tag:literal),* $(,)? }) => {
        impl Shape for $ty {
            const SHAPE: [u8; 32] = shape_tags(stringify!($ty), &[$( (stringify!($variant), $tag) ),*]);
        }
        impl Wire for $ty {
            fn write(&self, out: &mut Vec<u8>) {
                out.push(match self { $(Self::$variant => $tag,)* });
            }
            fn read(input: &mut Reader<'_>) -> WireResult<Self> {
                match u8::read(input)? {
                    $($tag => Ok(Self::$variant),)*
                    _ => Err(WireError::Invalid($err)),
                }
            }
        }
    };
}

unit_wire_enum!(Origin, "origin", {
    Supplied = 0, Caster = 1, Target = 2, Point = 3,
});

unit_wire_enum!(Evidence, "evidence", {
    Script = 0, SoundSet = 1, Installed = 2, Marker = 3, Observed = 4, Replay = 5, Interface = 6,
});

macro_rules! trigger_wire {
    ($($variant:ident = $tag:literal),* $(,)?) => {
        impl Shape for Trigger {
            const SHAPE: [u8; 32] = shape_enum(
                "Trigger",
                &[
                    ("Result", 0, OutcomeId::SHAPE),
                    $( (stringify!($variant), $tag, <()>::SHAPE) ),*
                ],
            );
        }
        impl Wire for Trigger {
            fn write(&self, out: &mut Vec<u8>) {
                match *self {
                    Self::Result(id) => {
                        0u8.write(out);
                        id.write(out);
                    }
                    $(Self::$variant => $tag.write(out),)*
                }
            }
            fn read(input: &mut Reader<'_>) -> WireResult<Self> {
                match u8::read(input)? {
                    0 => Ok(Self::Result(OutcomeId::read(input)?)),
                    $($tag => Ok(Self::$variant),)*
                    _ => Err(WireError::Invalid("trigger")),
                }
            }
        }
    };
}

trigger_wire!(
    TreePlanted = 1u8,
    Spawned = 2u8,
    ZoneStart = 3u8,
    EffectStart = 4u8,
    Detonated = 5u8,
    AbilityCast = 6u8,
    AbilityKill = 7u8,
    AbilityNoKill = 8u8,
    CastStart = 9u8,
    Damaged = 10u8,
    Healed = 11u8,
    Pulse = 12u8,
    ChainStart = 13u8,
    ChainJump = 14u8,
    PointStrike = 15u8,
    Strike = 16u8,
    ItemConsumed = 17u8,
    TreeCut = 18u8,
    TreeGrew = 19u8,
    Victory = 20u8,
    Destroyed = 21u8,
    Rebirth = 22u8,
    ModifierApplied = 23u8,
    ModifierRemoved = 24u8,
    BossRoared = 25u8,
    Contact = 26u8,
    Return = 27u8,
    Release = 28u8,
    ItemUsed = 29u8,
    ItemOutcome = 30u8,
    ItemAlly = 31u8,
    ItemEnemy = 32u8,
    ItemPulse = 33u8,
    ItemProc = 34u8,
    AbilityProc = 35u8,
    ChannelOrigin = 36u8,
    ChannelDestination = 37u8,
    ChannelStart = 38u8,
    ItemPickup = 39u8,
    ItemDrop = 40u8,
    WorldDrop = 41u8,
    PreAttack = 42u8,
    AttackLaunched = 43u8,
    ProjectileImpact = 44u8,
    Death = 45u8,
    Idle = 46u8,
    Pick = 47u8,
    Ban = 48u8,
    HeroSelected = 49u8,
    GoldAward = 50u8,
    Deny = 51u8,
    LevelUp = 52u8,
    MeleePlayerImpact = 53u8,
    RangedPlayerImpact = 54u8,
    RuneActivated = 55u8,
    Interface = 56u8,
    Panorama = 57u8,
    HeardPing = 58u8,
    Day = 59u8,
    Night = 60u8,
    Marker = 61u8,
    Music = 62u8,
    World = 63u8,
    Animated = 64u8,
    AbilityCrit = 65u8,
);

fn check_finite(v: f32) -> Result<(), AudioError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(AudioError::InvalidFormat("non-finite float in sound bank"))
    }
}

fn validate_routing(r: &Routing) -> Result<(), AudioError> {
    if r.groups.is_empty() || r.groups.len() > GROUPS {
        return Err(AudioError::InvalidFormat("invalid sound bank group count"));
    }
    if r.mixes.is_empty() || r.mixes.len() > 256 {
        return Err(AudioError::InvalidFormat("invalid sound bank mix count"));
    }
    if r.layers.len() > 1024 || r.dynamics.len() > 32 {
        return Err(AudioError::LimitExceeded(
            "sound bank routing exceeds limit",
        ));
    }
    for g in &r.groups {
        if let Some(v) = g.duck_gain {
            check_finite(v)?;
        }
        if let Some(v) = g.threshold {
            check_finite(v)?;
        }
    }
    for l in &r.layers {
        if l.levels.len() > GROUPS || l.triggers.len() > 256 {
            return Err(AudioError::LimitExceeded("sound bank layer exceeds limit"));
        }
        for &(group, gain) in &l.levels {
            if group >= r.groups.len() {
                return Err(AudioError::InvalidFormat(
                    "sound bank layer group out of range",
                ));
            }
            check_finite(gain)?;
        }
        for t in &l.triggers {
            if t.group >= r.groups.len() {
                return Err(AudioError::InvalidFormat(
                    "sound bank trigger group out of range",
                ));
            }
            check_finite(t.threshold)?;
            check_finite(t.amount)?;
        }
    }
    for d in &r.dynamics {
        for v in [
            d.threshold,
            d.ratio,
            d.knee,
            d.attack,
            d.release,
            d.rms,
            d.gain,
            d.limiter,
            d.limiter_ratio,
        ] {
            check_finite(v)?;
        }
    }
    if let Some(g) = &r.graph {
        if g.submixes.len() > 32 || g.commands.len() > 4096 || g.heap.len() > 256 {
            return Err(AudioError::LimitExceeded("VMIX graph exceeds limit"));
        }
        for &v in &g.heap {
            check_finite(v)?;
        }
        let check_sub = |idx: u8| -> Result<(), AudioError> {
            (usize::from(idx) < g.submixes.len())
                .then_some(())
                .ok_or(AudioError::InvalidFormat("VMIX submix index out of range"))
        };
        let check_proc =
            |idx: u8| -> Result<(), AudioError> {
                (usize::from(idx) < r.dynamics.len()).then_some(()).ok_or(
                    AudioError::InvalidFormat("VMIX processor index out of range"),
                )
            };
        let check_cell = |idx: u8| -> Result<(), AudioError> {
            (usize::from(idx) < g.heap.len())
                .then_some(())
                .ok_or(AudioError::InvalidFormat("VMIX heap cell out of range"))
        };
        let check_val = |v: MixValue| -> Result<(), AudioError> {
            match v {
                MixValue::Constant(c) => check_finite(c),
                MixValue::Heap(idx) => check_cell(idx),
            }
        };
        for &cmd in &g.commands {
            match cmd {
                MixCommand::Copy {
                    source,
                    target,
                    gain,
                }
                | MixCommand::Accumulate {
                    source,
                    target,
                    gain,
                } => {
                    check_sub(source)?;
                    check_sub(target)?;
                    check_val(gain)?;
                }
                MixCommand::ControlCopy { source, target, .. } => {
                    check_val(source)?;
                    check_cell(target)?;
                }
                MixCommand::Sidechain { source, processor } => {
                    check_sub(source)?;
                    check_proc(processor)?;
                }
                MixCommand::Process {
                    source,
                    target,
                    processor,
                } => {
                    check_sub(source)?;
                    check_sub(target)?;
                    check_proc(processor)?;
                }
                MixCommand::Output {
                    source,
                    other,
                    gain,
                    other_gain,
                } => {
                    check_sub(source)?;
                    check_sub(other)?;
                    check_val(gain)?;
                    check_val(other_gain)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_port(
    port: &Port,
    clip_count: usize,
    op_count: Option<usize>,
    depth: u8,
) -> Result<(), AudioError> {
    if depth > MAX_PORT_DEPTH {
        return Err(AudioError::LimitExceeded("port nesting exceeds limit"));
    }
    match port {
        Port::Sample(clip, _) if clip.index() >= clip_count => {
            Err(AudioError::InvalidFormat("port clip ID out of range"))
        }
        Port::Link(_, _, idx) if *idx != usize::MAX && op_count.is_some_and(|n| *idx >= n) => {
            Err(AudioError::InvalidFormat("operator link slot out of range"))
        }
        Port::List(items) => {
            if items.len() > 4096 {
                return Err(AudioError::LimitExceeded("port list exceeds limit"));
            }
            for item in items.iter() {
                validate_port(item, clip_count, op_count, depth + 1)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_catalog(c: &Catalog) -> Result<(), AudioError> {
    let clips = c.paths.len();
    if clips > MAX_ITEMS || c.stacks.len() > MAX_ITEMS || c.events.len() > MAX_ITEMS {
        return Err(AudioError::LimitExceeded("sound catalog exceeds limit"));
    }
    for ops in c.stacks.values() {
        if ops.len() > 4096 {
            return Err(AudioError::LimitExceeded(
                "sound stack exceeds operator limit",
            ));
        }
        for op in ops.iter() {
            if op.fields.len() > 4096 || op.args.len() > 4096 {
                return Err(AudioError::LimitExceeded("operator fields exceed limit"));
            }
            for port in op.fields.values().chain(op.args.values()) {
                validate_port(port, clips, Some(ops.len()), 0)?;
            }
        }
    }
    for ev in &c.events {
        if !c.stacks.contains_key(&ev.stack) {
            return Err(AudioError::Validation(format!(
                "event references unknown stack {}",
                ev.stack
            )));
        }
        if ev.params.len() > 4096 || ev.tracks.len() > 256 {
            return Err(AudioError::LimitExceeded("event definition exceeds limit"));
        }
        for port in ev.params.values() {
            validate_port(port, clips, None, 0)?;
        }
        for track in ev.tracks.values() {
            if track.files.len() > 4096 || track.index > 4096 {
                return Err(AudioError::LimitExceeded("track exceeds limit"));
            }
            for &(clip, _) in &track.files {
                if clip.index() >= clips {
                    return Err(AudioError::InvalidFormat("track clip ID out of range"));
                }
            }
        }
    }
    Ok(())
}

fn validate_ambience(
    maps: &BTreeMap<u16, MapAmbience>,
    catalog: &Catalog,
) -> Result<(), AudioError> {
    if maps.len() > 64 {
        return Err(AudioError::LimitExceeded("map ambience exceeds limit"));
    }
    for map in maps.values() {
        if map.zones.len() > heatel::sound::soundscapes::MAX_PLACED {
            return Err(AudioError::LimitExceeded("ambient zones exceed limit"));
        }
        for id in map.events() {
            if id.index() >= catalog.event_count() {
                return Err(AudioError::InvalidFormat("ambient event out of range"));
            }
        }
    }
    Ok(())
}

fn validate_bindings(b: &Bindings, catalog: &Catalog) -> Result<(), AudioError> {
    if b.outcomes.len() > 4096 || b.rows.len() > 4096 {
        return Err(AudioError::LimitExceeded("sound bindings exceed limit"));
    }
    for table in b.rows.values() {
        if table.len() > MAX_ITEMS {
            return Err(AudioError::LimitExceeded(
                "sound binding table exceeds limit",
            ));
        }
        for rows in table.values() {
            if rows.len() > 256 {
                return Err(AudioError::LimitExceeded("sound binding rows exceed limit"));
            }
            for row in rows {
                if catalog.event(&row.event).is_none() {
                    return Err(AudioError::Validation(format!(
                        "binding references unknown event {}",
                        row.event
                    )));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::UNIT;

    fn sample_bank() -> SoundBank {
        let routing = Routing {
            groups: vec![Group {
                name: "All".into(),
                path: String::new(),
                class: "Default".into(),
                minimum: Some(UNIT),
                priority: 10,
                duck_gain: Some(0.5),
                threshold: Some(0.25),
            }],
            mixes: vec![Mix {
                name: "base".into(),
                gain: [UNIT; GROUPS],
                level: [UNIT; GROUPS],
            }],
            layers: vec![Layer {
                levels: vec![(0, 0.75)],
                triggers: vec![MixTrigger {
                    group: 0,
                    threshold: 0.2,
                    amount: 0.5,
                    attack: 480,
                    release: 960,
                }],
            }],
            dynamics: vec![Dynamics {
                threshold: -6.0,
                ratio: 4.0,
                knee: 3.0,
                attack: 0.01,
                release: 0.1,
                rms: 0.02,
                gain: 1.5,
                limiter: -0.5,
                limiter_ratio: 10.0,
            }],
            graph: Some(MixGraph {
                submixes: vec![1],
                commands: vec![
                    MixCommand::Process {
                        source: 0,
                        target: 0,
                        processor: 0,
                    },
                    MixCommand::Output {
                        source: 0,
                        other: 0,
                        gain: MixValue::Constant(1.0),
                        other_gain: MixValue::Heap(0),
                    },
                ],
                heap: vec![0.0],
            }),
        };

        let mut stacks = BTreeMap::new();
        stacks.insert(
            Arc::from("test_stack"),
            Arc::new(vec![Operator {
                name: Arc::from("public"),
                class: Arc::from("public"),
                fields: BTreeMap::from([(Arc::from("volume"), Port::Number(UNIT))]),
                args: BTreeMap::from([(Arc::from("clip"), Port::Sample(ClipId(0), 1))]),
                referenced: true,
            }]),
        );
        let mut tracks = BTreeMap::new();
        tracks.insert(
            Arc::from("main"),
            Track {
                files: vec![(ClipId(0), 100)],
                selection: Some(Arc::from("random")),
                index: 0,
            },
        );
        let events = vec![Arc::new(Event {
            name: Arc::from("Hero.Cast"),
            stack: Arc::from("test_stack"),
            params: BTreeMap::from([(
                Arc::from("list"),
                Port::List(Arc::from([
                    Port::Text(Arc::from("ok")),
                    Port::Vector([1, 2, 3]),
                ])),
            )]),
            tracks,
        })];
        let names = BTreeMap::from([("hero.cast".into(), EventId(0))]);
        let catalog = Arc::new(Catalog {
            events,
            names,
            stacks,
            paths: vec!["sounds/test_clip.vsnd_c".into()],
            routing: Arc::new(routing),
        });

        let mut bindings = Bindings::default();
        bindings.rows.insert(
            Trigger::AbilityCast,
            BTreeMap::from([(
                "axe_berserkers_call".into(),
                vec![Binding {
                    origin: Origin::Caster,
                    event: "Hero.Cast".into(),
                    evidence: Evidence::Script,
                }],
            )]),
        );
        SoundBank {
            catalog,
            bindings,
            ambience: BTreeMap::from([(1, MapAmbience::sample(EventId(0)))]),
            phonemes: Phonemes::sample(),
        }
    }

    #[test]
    fn sound_bank_roundtrip_and_version_rejection() {
        let bank = sample_bank();
        let bytes = bank.encode().expect("encode");
        let decoded = SoundBank::decode(&bytes).expect("decode");
        assert_eq!(decoded.catalog, bank.catalog);
        assert_eq!(decoded.bindings.rows, bank.bindings.rows);
        assert_eq!(decoded.ambience, bank.ambience);
        assert_eq!(decoded.phonemes, bank.phonemes);

        let mut bad_ver = bytes.clone();
        bad_ver[8..10].copy_from_slice(&99u16.to_le_bytes());
        let err = SoundBank::decode(&bad_ver).expect_err("must reject wrong version");
        assert_eq!(
            err,
            AudioError::UnsupportedBankVersion {
                version: 99,
                expected: SOUND_BANK_VERSION,
            }
        );
        assert!(
            err.to_string()
                .contains("unsupported sound bank version 99"),
            "{err}"
        );

        let mut bad_shape = bytes.clone();
        bad_shape[10] ^= 0xFF;
        let shape_err = SoundBank::decode(&bad_shape).expect_err("must reject wrong shape");
        assert!(
            shape_err.to_string().contains("shape mismatch"),
            "{shape_err}"
        );

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(SoundBank::decode(&bad_magic).is_err());

        let mut trailing = bytes;
        trailing.push(0);
        assert!(SoundBank::decode(&trailing).is_err());
    }

    #[test]
    fn sound_bank_rejects_hostile_length_without_overallocating() {
        let mut hostile = Vec::new();
        hostile.extend_from_slice(MAGIC);
        SOUND_BANK_VERSION.write(&mut hostile);
        hostile.extend_from_slice(&SOUND_BANK_SHAPE);
        // Claim 100_000 groups inside a small payload.
        100_000u32.write(&mut hostile);
        let err = SoundBank::decode(&hostile).expect_err("must reject oversized count");
        assert!(err.to_string().contains("collection length"), "{err}");
    }

    #[test]
    fn sound_bank_rejects_an_ambient_layer_outside_the_catalogue() {
        let mut bank = sample_bank();
        bank.ambience.insert(0, MapAmbience::sample(EventId(7)));
        let err = bank.encode().expect_err("must reject an unknown event");
        assert_eq!(err, AudioError::InvalidFormat("ambient event out of range"));
    }

    #[test]
    fn sound_bank_prunes_uncompiled_binding_rows_per_row() {
        let mut bank = sample_bank();
        bank.bindings
            .rows
            .get_mut(&Trigger::AbilityCast)
            .unwrap()
            .get_mut("axe_berserkers_call")
            .unwrap()
            .push(Binding {
                origin: Origin::Target,
                event: "Hero.Uncompiled".into(),
                evidence: Evidence::Observed,
            });
        let bytes = bank.encode().expect("encode");
        let decoded = SoundBank::decode(&bytes).expect("decode");
        let rows = decoded
            .bindings
            .bindings(Trigger::AbilityCast, "axe_berserkers_call");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event, "Hero.Cast");
    }

    #[test]
    fn a_graph_that_names_a_cell_beyond_its_heap_is_refused() {
        let cell = MixValue::Heap(1);
        let copy = |target, gain| MixCommand::Copy {
            source: 0,
            target,
            gain,
        };
        let control = |source, target| MixCommand::ControlCopy {
            source,
            target,
            only_negative: false,
        };
        for (command, fits) in [
            (copy(0, MixValue::Heap(0)), true),
            (copy(0, cell), false),
            (control(cell, 0), false),
            (control(MixValue::Heap(0), 1), false),
            (control(MixValue::Heap(0), 0), true),
        ] {
            let mut bank = sample_bank();
            let catalog = Arc::get_mut(&mut bank.catalog).unwrap();
            let routing = Arc::get_mut(&mut catalog.routing).unwrap();
            let graph = routing.graph.as_mut().unwrap();
            assert_eq!(graph.heap.len(), 1);
            graph.commands.insert(0, command);
            let checked = validate_routing(routing).map_err(|e| e.to_string());
            let refused = "VMIX heap cell out of range";
            assert_eq!(checked, if fits { Ok(()) } else { Err(refused.into()) });
        }
    }
}
