//! One resolved appearance for a visible form and its explicitly selected
//! cosmetics. Consumers share the same body, equipment, tags and replacements.
use crate::{
    Error, HeroId, Link, Material, Model, NamedParticle, ParticleSet, Placement, Result, Scale,
    TemplateId, Tier,
    schema::Id,
    wire::{wire, wire_enum},
};

/// Styles are keys in an ordered KV block. Some shipped keys are nonnumeric.
/// A named key is distinct from any numeric index, including zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StyleId {
    token: [u8; 16],
}
wire!(StyleId { token });
impl StyleId {
    pub fn named(key: &str) -> Self {
        Self {
            token: *blake3::hash(key.as_bytes())
                .as_bytes()
                .first_chunk()
                .expect("128 bits"),
        }
    }
    pub fn index(id: u16) -> Self {
        Self::named(&id.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Selection {
    id: u32,
    style: StyleId,
}
wire!(Selection { id, style });
impl Selection {
    pub fn new(id: u32, style: u16) -> Option<Self> {
        Self::with_style(id, StyleId::index(style))
    }
    pub fn with_style(id: u32, style: StyleId) -> Option<Self> {
        (id != 0).then_some(Self { id, style })
    }
    pub fn id(self) -> u32 {
        self.id
    }
    pub fn style(self) -> StyleId {
        self.style
    }
}

/// Cooked threshold modifier tier (`AttackRangeActivityModifiers` / `AttackSpeedActivityModifiers`)
/// stored in Q16.16 fixed-point units so runtime builds `AttackBinding` without KV parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModifierTier {
    pub threshold_q16: u32,
    pub modifier: String,
}
wire!(ModifierTier {
    threshold_q16,
    modifier
});

/// Cooked per-template attack animation point and threshold tiers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AttackAnimData {
    pub point_us: Option<u32>,
    pub range_tiers: Vec<ModifierTier>,
    pub speed_tiers: Vec<ModifierTier>,
}
wire!(AttackAnimData {
    point_us,
    range_tiers,
    speed_tiers
});

/// Cooked per-ability cast/channel animation binding resolved from Valve NPC KV scripts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CastAnimData {
    pub ability: String,
    pub cast: Option<String>,
    pub behavior: Option<String>,
    pub channel: Option<String>,
    /// `0 = Default`, `1 = Absolute`, `2 = Attack`, `None = Base slot`.
    pub gesture: Option<u8>,
    /// `AnimationPlaybackRate` numerator over `1_000_000` (`1_000_000 = Rate::NORMAL`).
    pub playback_millionths: u32,
    pub ignores_model_scale: bool,
    pub points_us: Vec<u32>,
}
wire!(CastAnimData {
    ability,
    cast,
    behavior,
    channel,
    gesture,
    playback_millionths,
    ignores_model_scale,
    points_us
});

/// Cooked per-template attack and cast/channel animation bindings (zero runtime KV parsing).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnimBindings {
    pub attack: AttackAnimData,
    pub casts: Vec<CastAnimData>,
}
wire!(AnimBindings { attack, casts });

#[derive(Clone, Debug)]
pub struct Appearance {
    pub template: TemplateId,
    pub hero: Option<HeroId>,
    pub placement: Option<Placement>,
    pub scale: Scale,
    pub base: Part,
    pub equipment: Vec<Equipment>,
    pub changes: Vec<Visual>,
    /// What its items have about them, such as the glow of eyes.
    pub worn_effects: Vec<WornEffect>,
    pub portrait: Option<Portrait>,
    /// How its face moves on the portrait by itself, blinking and all.
    pub expression: Option<Expression>,
    pub anim: AnimBindings,
}
wire!(Appearance {
    template,
    hero,
    placement,
    scale,
    base,
    equipment,
    changes,
    worn_effects,
    portrait,
    expression,
    anim
});

/// A particle system that goes on for as long as the body it is on is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct WornEffect {
    pub system: NamedParticle,
    /// Where its control points are.
    pub points: Vec<BodyPoint>,
}
wire!(WornEffect { system, points });

#[derive(Clone, Debug, PartialEq)]
pub struct BodyPoint {
    /// Which control point it is.
    pub index: u8,
    pub place: BodyPlace,
    /// It moves on with the body.
    pub follows: bool,
    /// How far from its place it is, along the axes of that.
    pub offset: [f32; 3],
    /// How it is turned there, a quaternion.
    pub turn: [f32; 4],
}
wire!(BodyPoint {
    index,
    place,
    follows,
    offset,
    turn
});

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodyPlace {
    /// The middle of the world: such a point carries numbers.
    World,
    /// Where the body stands.
    Origin,
    /// Where the body stands for as long as the system does not put it elsewhere. It is of no body, so
    /// nothing can lie on one there.
    Loose,
    /// An attachment of its model.
    Attachment(String),
    /// A bone of its model, which an attachment of something it wears hangs on.
    Bone(String),
}
wire_enum!(BodyPlace {
    0 => World,
    1 => Origin,
    2 => Attachment(name),
    3 => Bone(name),
    4 => Loose,
});

impl WornEffect {
    fn validate(&self) -> Result<Id> {
        let is_sound = |point: &BodyPoint| {
            let name = match &point.place {
                BodyPlace::World | BodyPlace::Origin | BodyPlace::Loose => None,
                BodyPlace::Attachment(name) | BodyPlace::Bone(name) => Some(name),
            };
            point.index < 64
                && name.is_none_or(|name| !name.is_empty() && name.len() <= 128)
                && point.offset.iter().all(|part| part.is_finite())
                && point.turn.iter().all(|part| part.is_finite())
        };
        if self.points.len() > 64 || !self.points.iter().all(is_sound) {
            return Err(Error::Invalid("points of a worn effect"));
        }
        Ok(self.system.set.id())
    }
}

/// A scene of a face alone, over and over.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Expression {
    /// It goes back to the first of these seconds on reaching the second.
    pub looping: Option<[f32; 2]>,
    pub moves: Vec<ExpressionMove>,
}
wire!(Expression { looping, moves });

/// What some controls of the face do for a while.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExpressionMove {
    /// The seconds of the scene it begins and ends at.
    pub span: [f32; 2],
    /// How much of it shows: seconds into it, the share, and the slopes in and out of there.
    pub ramp: Vec<[f32; 4]>,
    pub controls: Vec<ExpressionControl>,
}
wire!(ExpressionMove {
    span,
    ramp,
    controls
});

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExpressionControl {
    pub name: String,
    /// What a key of 0 and one of 1 stand for.
    pub range: [f32; 2],
    /// Seconds into the move, and the value there.
    pub keys: Vec<[f32; 2]>,
}
wire!(ExpressionControl { name, range, keys });

#[derive(Clone, Debug)]
pub struct Equipment {
    pub selection: Selection,
    pub slot: String,
    pub wearable: Option<Part>,
    pub additional: Vec<Part>,
}
wire!(Equipment {
    selection,
    slot,
    wearable,
    additional
});

#[derive(Clone, Debug)]
pub struct Part {
    pub model: Link<Model>,
    pub skin: u16,
    pub groups: Vec<Choice>,
    /// One entry per wearable bone. None keeps the local hierarchy.
    pub bone_merge: Vec<Option<u16>>,
}
wire!(Part {
    model,
    skin,
    groups,
    bone_merge
});

#[derive(Debug, Clone)]
pub struct Choice {
    pub group: String,
    pub selector: u32,
}
wire!(Choice { group, selector });

/// Style-filtered modifiers in registry order. Activity, sound and emitter
/// consumers own interpretation of the extra fields. Nothing fires here.
#[derive(Clone, Debug)]
pub struct Visual {
    pub item: Selection,
    pub kind: String,
    pub asset: String,
    pub modifier: String,
    pub extra: Vec<Field>,
    pub model: Option<Link<Model>>,
    pub particle: Option<Link<ParticleSet>>,
}
wire!(Visual {
    item,
    kind,
    asset,
    modifier,
    extra,
    model,
    particle
});

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub value: String,
}
wire!(Field { name, value });

#[derive(Clone, Debug, PartialEq)]
pub struct Portrait {
    pub position: [f32; 3],
    pub angles: [f32; 3],
    pub fov: f32,
    pub far: f32,
    pub light: Light,
    pub background: Option<Background>,
    pub hide_particles: bool,
    /// What the camera was set up for, and what a body that has no such sequence does instead.
    pub activity: String,
    pub fallback_activity: String,
    /// The activity modifier it does that with, if the body has a sequence for it.
    pub pose: Option<String>,
    /// What plays on whoever it shows, such as the glow of their eyes.
    pub effect: Option<NamedParticle>,
}
wire!(Portrait {
    position,
    angles,
    fov,
    far,
    light,
    background,
    hide_particles,
    activity,
    fallback_activity,
    pose,
    effect
});

#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub position: [f32; 3],
    pub angles: [f32; 3],
    pub fov: f32,
    pub distance: f32,
    pub color: [f32; 3],
    pub scale: f32,
    pub ambient: [f32; 3],
    pub ambient_direction: [f32; 3],
    pub ambient_scale: f32,
    pub shadow: [f32; 3],
    pub shadow_scale: f32,
    pub specular: [f32; 3],
}
wire!(Light {
    position,
    angles,
    fov,
    distance,
    color,
    scale,
    ambient,
    ambient_direction,
    ambient_scale,
    shadow,
    shadow_scale,
    specular
});

#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    pub material: Link<Material>,
    pub tints: [[f32; 3]; 4],
}
wire!(Background { material, tints });

/// Cooked `scripts/npc/portraits_full_body_loadout.txt` full-body hero loadout
/// camera (`PortraitFOV` as vertical FOV), lighting, per-hero pedestal model,
/// default preset rotation, and `LoadoutScale` from `scripts/npc/heroes/<hero>.txt`.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadoutPortrait {
    pub portrait: Portrait,
    /// Per-hero `PortraitBackgroundModel` (`None` for hovering heroes that omit it).
    pub background_model: Option<Link<Model>>,
    /// Authored `hero_presets.Default.PortraitHeroRotation` Euler angles `[pitch, yaw, roll]` in degrees.
    pub hero_rotation: [f32; 3],
    /// Authored `LoadoutScale` (falling back to `ModelScale`) from `scripts/npc/heroes/<hero>.txt`.
    pub hero_scale: Scale,
}
wire!(LoadoutPortrait {
    portrait,
    background_model,
    hero_rotation,
    hero_scale
});

impl LoadoutPortrait {
    pub(crate) fn validate(&self) -> Result<()> {
        let _ = self.portrait.validate()?;
        if self.hero_rotation.iter().any(|v| !v.is_finite()) || self.hero_scale.q16() <= 0 {
            return Err(Error::Invalid("loadout portrait framing"));
        }
        Ok(())
    }
}

impl Portrait {
    pub(crate) fn validate(&self) -> Result<Vec<Id>> {
        let light = &self.light;
        if [
            self.position,
            self.angles,
            light.position,
            light.angles,
            light.color,
            light.ambient,
            light.ambient_direction,
            light.shadow,
            light.specular,
        ]
        .as_flattened()
        .iter()
        .any(|v| !v.is_finite())
            || [
                self.fov,
                self.far,
                light.fov,
                light.distance,
                light.scale,
                light.ambient_scale,
                light.shadow_scale,
            ]
            .iter()
            .any(|v| !v.is_finite())
            || !(1.0..=179.0).contains(&self.fov)
            || self.far <= 0.0
            || self.activity.len() > 128
            || self.activity.chars().any(char::is_control)
            || self.pose.as_ref().is_some_and(|pose| pose.len() > 128)
        {
            return Err(Error::Invalid("portrait framing"));
        }
        if let Some(background) = &self.background
            && background
                .tints
                .as_flattened()
                .iter()
                .any(|v| !v.is_finite())
        {
            return Err(Error::Invalid("portrait tint"));
        }
        let background = self
            .background
            .iter()
            .map(|background| background.material.id());
        let effect = self.effect.iter().map(|effect| effect.set.id());
        Ok(background.chain(effect).collect())
    }
}

impl Appearance {
    pub(crate) fn validate(&self, _: Tier) -> Result<Vec<Id>> {
        let mut refs = vec![self.base.model.id()];
        if self.scale.q16() <= 0
            || self.equipment.len() > 256
            || self.changes.len() > 8192
            || !self.base.bone_merge.is_empty()
        {
            return Err(Error::Invalid("appearance"));
        }
        let mut slots = std::collections::BTreeSet::new();
        for item in &self.equipment {
            if item.selection.id() == 0 || item.slot.is_empty() || !slots.insert(&item.slot) {
                return Err(Error::Invalid("equipment slot"));
            }
            for part in item.wearable.iter().chain(&item.additional) {
                if part.bone_merge.len() > 4096
                    || part.bone_merge.iter().flatten().any(|&i| i >= 4096)
                {
                    return Err(Error::Invalid("wearable bone map"));
                }
                refs.push(part.model.id());
            }
        }
        for change in &self.changes {
            if change.kind.is_empty()
                || change.extra.len() > 256
                || !self.equipment.iter().any(|e| e.selection == change.item)
            {
                return Err(Error::Invalid("cosmetic modifier"));
            }
            refs.extend(change.particle.map(Link::id));
            refs.extend(change.model.map(Link::id));
        }
        if self.worn_effects.len() > 64 {
            return Err(Error::Invalid("worn effects"));
        }
        for effect in &self.worn_effects {
            refs.push(effect.validate()?);
        }
        if let Some(portrait) = &self.portrait {
            refs.extend(portrait.validate()?);
        }
        if self.anim.attack.range_tiers.len() > 32
            || self.anim.attack.speed_tiers.len() > 32
            || self.anim.casts.len() > 256
        {
            return Err(Error::Invalid("animation bindings"));
        }
        for row in &self.anim.casts {
            if row.ability.is_empty()
                || row.ability.len() > 256
                || row.playback_millionths == 0
                || row.gesture.is_some_and(|g| g > 2)
                || row.points_us.len() > 32
            {
                return Err(Error::Invalid("cast animation binding"));
            }
        }
        Ok(refs)
    }
}
