//! Bounded particle storage. All public slices share a dense, stable birth order.

use glam::Vec3;
use std::collections::VecDeque;

use crate::{
    cp::CpIndex,
    events::ParticleEvent,
    geometry::Landing,
    ops::{SCRATCH_FIELDS, ScalarField, VectorField},
    scalar::{Attributes, Place, VectorAttributes},
};

pub const MAX_PARTICLES: usize = heatel::particle::MAX_PARTICLES as usize;

/// A birth index within a system. An index is never reassigned when the pool compacts.
pub type ParticleId = u64;

#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct ParticleDefaults {
    pub velocity: Vec3,
    pub color_rgb: Vec3,
    pub alpha: f32,
    pub radius: f32,
    pub rotation: f32,
    pub rot_speed: f32,
    pub lifetime: f32,
    pub sequence: u32,
    pub second_sequence: u32,
    pub trail_length: f32,
    pub normal: Vec3,
    /// A particle's number over the count reaches 1 at the last slot (behaviour version 12 and on).
    pub last_slot_is_one: bool,
}

impl Default for ParticleDefaults {
    fn default() -> Self {
        Self {
            velocity: Vec3::ZERO,
            color_rgb: Vec3::ONE,
            alpha: 1.0,
            radius: 1.0,
            rotation: 0.0,
            rot_speed: 0.0,
            lifetime: 1.0,
            sequence: 0,
            second_sequence: 0,
            trail_length: 1.0,
            normal: Vec3::Z,
            last_slot_is_one: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Departure {
    pub age: f32,
    pub id: ParticleId,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub color: Vec3,
    pub normal: Vec3,
    pub sequence: u32,
    pub glow: Vec3,
    pub scratch: [Vec3; crate::SCRATCH_VECTORS],
    pub attributes: Attributes,
    pub tie: BoneTie,
}

/// The bone a particle is tied to, and where on it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BoneTie {
    pub point: Option<CpIndex>,
    pub bone: Option<u16>,
    pub position: Vec3,
    pub normal: Vec3,
}

// One column list keeps insertion, stable compaction and truncation in sync.
macro_rules! columns {
    ($($public:ident: $public_type:ty),+; $($internal:ident: $internal_type:ty),+ $(,)?) => {
        #[derive(Default)]
        pub(crate) struct Particle {
            $(pub(crate) $public: $public_type,)+
            $(pub(crate) $internal: $internal_type,)+
            /// Where in the box it was placed in it is, from the middle of that.
            pub(crate) from_middle: Vec3,
            /// Where it comes down, and how many such places its pool remembers.
            pub(crate) landing: Option<(Landing, usize)>,
        }

        #[derive(Debug)]
        pub struct ParticlePool {
            limit: usize,
            next_id: ParticleId,
            pub(crate) heard: Vec<crate::events::Heard>,
            ground:Vec<(usize,Vec<Option<crate::geometry::GroundSample>>)>,
            landings: VecDeque<Landing>,
            pub(crate) exhausted: bool,
            $(pub(crate) $public: Vec<$public_type>,)+
            $(pub(crate) $internal: Vec<$internal_type>,)+
        }

        impl Clone for ParticlePool {
            fn clone(&self)->Self {
                let mut copy=Self::new(self.limit);
                copy.ground.clone_from(&self.ground);
                copy.landings.clone_from(&self.landings);
                copy.next_id=self.next_id;
                copy.exhausted=self.exhausted;
                copy.heard=self.heard.iter().map(crate::events::Heard::copy).collect();
                $(copy.$public.extend_from_slice(&self.$public);)+
                $(copy.$internal.extend_from_slice(&self.$internal);)+
                copy
            }
        }

        impl ParticlePool {
            pub(crate) fn new(capacity: usize) -> Self {
                assert!(capacity <= MAX_PARTICLES);
                let limit = capacity;
                Self {
                    limit,
                    next_id: 0,ground:Vec::new(),landings:VecDeque::new(),heard:Vec::new(),exhausted:false,
                    $($public: Vec::with_capacity(limit),)+
                    $($internal: Vec::with_capacity(limit),)+
                }
            }


            $(pub fn $public(&self) -> &[$public_type] { &self.$public })+

            pub fn storage_bytes(&self) -> usize {
                self.ground.capacity()*size_of::<(usize,Vec<Option<crate::geometry::GroundSample>>)>()+
                self.ground.iter().map(|(_,v)|v.capacity()*size_of::<Option<crate::geometry::GroundSample>>()).sum::<usize>()+
                self.landings.capacity()*size_of::<Landing>()+
                self.heard.iter().map(crate::events::Heard::storage_bytes).sum::<usize>() $(+ self.$public.capacity() * size_of::<$public_type>())+
                  $(+ self.$internal.capacity() * size_of::<$internal_type>())+
            }

            pub fn emitted(&self) -> u64 { self.next_id }

            /// The longest step a live particle last took. Those born within it took less.
            pub fn longest_step(&self) -> f32 {
                self.step_time.iter().copied().fold(0., f32::max)
            }

            pub(crate) fn push(&mut self, particle: Particle) {
                assert!(self.len() < self.limit, "particle pool reservation is full");
                for (_,v) in &mut self.ground {v.push(None);}
                if let Some((landing, remembered)) = particle.landing {
                    self.remember(landing, remembered);
                }
                $(self.$public.push(particle.$public);)+
                $(self.$internal.push(particle.$internal);)+
            }

            pub(crate) fn retain_live(&mut self) -> usize {
                self.settle_events();
                let Some(mut live)=self.dead.iter().position(|&d|d) else {return 0};
                let mut index=live;
                while index<self.len() {
                    if self.dead[index] {
                        index+=1;
                        continue;
                    }
                    // Birth order makes leading runs of expired rows common.
                    // Copy each contiguous survivor run once per column.
                    let start=index;
                    while index<self.len() && !self.dead[index] {index+=1;}
                    for (_,v) in &mut self.ground{v.copy_within(start..index,live);}
                    $(self.$public.copy_within(start..index,live);)+
                    $(self.$internal.copy_within(start..index,live);)+
                    live+=index-start;
                }
                let culled = self.len() - live;
                self.truncate(live);
                culled
            }

            pub(crate) fn truncate(&mut self, len: usize) {
                for (_,v) in &mut self.ground{v.truncate(len);}
                $(self.$public.truncate(len);)+
                $(self.$internal.truncate(len);)+
            }
        }
    };
}

columns!(
    id: ParticleId, draw_key:u64, pos: Vec3, prev_pos: Vec3, vel: Vec3, color_rgb: Vec3,glow:Vec3,
    alpha: f32, alpha2: f32, radius: f32, rotation: f32, rot_speed: f32, yaw: f32, pitch: f32,
    age: f32, lifetime: f32, sequence: u32, second_sequence:u32, trail_length: f32, scratch: [f32; SCRATCH_FIELDS],
    parent_index: Option<ParticleId>, snapshot_index: Option<usize>, normal: Vec3;
    path_position:Vec3,path_fraction:Option<f32>,birth: f64, missing_input: bool, dead: bool, fade:f32, step_time: f32, snapshot_cp: Option<CpIndex>, normal_offset: f32,
    bone_cp: Option<CpIndex>, bone_index: Option<u16>, bone_local_pos: Vec3, bone_local_normal: Vec3,
    start_radius: f32, start_alpha: f32, start_rotation: f32, start_rot_speed: f32,
    start_yaw: f32, start_pitch: f32,
    start_lifetime: f32, start_trail_length: f32, start_color: Vec3, unfaded_alpha: f32, faded_alpha: f32,
    start_alpha2: f32, previous_given: bool, previous_offset: Vec3, start_scratch: [f32; SCRATCH_FIELDS],
    birth_place: Place, is_past_edge: bool, has_collided: bool, second_number: f32, start_second_number: f32,
    scratch_vectors: [Vec3; crate::SCRATCH_VECTORS], start_scratch_vectors: [Vec3; crate::SCRATCH_VECTORS], start_pos: Vec3,
);

impl Particle {
    pub(crate) fn new(defaults: ParticleDefaults, position: Vec3, id: ParticleId) -> Self {
        Self {
            id,
            fade: 1.0,
            pos: position,
            vel: defaults.velocity,
            color_rgb: defaults.color_rgb,
            alpha: defaults.alpha,
            alpha2: 1.0,
            radius: defaults.radius,
            rotation: defaults.rotation,
            rot_speed: defaults.rot_speed,
            lifetime: defaults.lifetime,
            sequence: defaults.sequence,
            second_sequence: defaults.second_sequence,
            second_number: defaults.second_sequence as f32,
            trail_length: defaults.trail_length,
            normal: defaults.normal,
            ..Self::default()
        }
    }

    pub(crate) fn attributes(&self) -> Attributes {
        Attributes {
            alpha: self.alpha,
            alpha_alternate: self.alpha2,
            radius: self.radius,
            rotation: self.rotation,
            rot_speed: self.rot_speed,
            yaw: self.yaw,
            pitch: self.pitch,
            lifetime: self.lifetime,
            trail_length: self.trail_length,
            scratch: self.scratch,
            sequence: self.sequence as f32,
            second_sequence: self.second_number,
        }
    }

    pub(crate) fn vector_attributes(&self) -> VectorAttributes {
        VectorAttributes {
            position: self.pos,
            previous_position: self.prev_pos,
            color: self.color_rgb,
            normal: self.normal,
            velocity: self.vel,
            glow: self.glow,
            scratch: self.scratch_vectors,
        }
    }

    pub(crate) fn write_scalar(&mut self, field: ScalarField, value: f32) {
        match field {
            ScalarField::Alpha => self.alpha = value.clamp(0.0, 1.0),
            ScalarField::AlphaAlternate => self.alpha2 = value.clamp(0.0, 1.0),
            ScalarField::Radius => self.radius = value.max(0.0),
            ScalarField::Rotation => self.rotation = value,
            ScalarField::RotationSpeed => self.rot_speed = value,
            ScalarField::Yaw => self.yaw = value,
            ScalarField::Pitch => self.pitch = value,
            ScalarField::Lifetime => self.lifetime = value,
            ScalarField::TrailLength => self.trail_length = value.max(0.0),
            ScalarField::Scratch(slot) => self.scratch[slot.index()] = value,
            ScalarField::Sequence => self.sequence = value.max(0.0) as u32,
            ScalarField::SecondSequence => {
                self.second_number = value;
                self.second_sequence = value.max(0.0) as u32;
            }
        }
    }

    pub(crate) fn write_vector(&mut self, field: VectorField, value: Vec3) {
        match field {
            VectorField::Position => self.pos = value,
            VectorField::PreviousPosition => {
                self.prev_pos = value;
                self.previous_given = true;
            }
            VectorField::Color => self.color_rgb = value,
            VectorField::Normal => self.normal = value,
            VectorField::Glow => self.glow = value,
            VectorField::Scratch(slot) => self.scratch_vectors[slot.index()] = value,
        }
    }

    /// `flown` is for how long it has come at its velocity to where it is born.
    pub(crate) fn record_birth(&mut self, age: f32, flown: f32) {
        // A previous position an initializer gave stands: the gap to the position is the
        // particle's first step, which renders as a streak along it.
        if !self.previous_given {
            self.prev_pos = self.pos - self.vel * flown + self.previous_offset;
        }
        self.unfaded_alpha = self.alpha;
        self.faded_alpha = self.alpha;
        self.start_alpha = self.alpha;
        self.start_alpha2 = self.alpha2;
        self.start_radius = self.radius;
        self.start_rotation = self.rotation;
        self.start_rot_speed = self.rot_speed;
        self.start_yaw = self.yaw;
        self.start_pitch = self.pitch;
        self.start_lifetime = self.lifetime;
        self.start_trail_length = self.trail_length;
        self.start_scratch = self.scratch;
        self.start_second_number = self.second_number;
        self.start_scratch_vectors = self.scratch_vectors;
        self.start_pos = self.pos;
        self.start_color = self.color_rgb;
        self.step_time = age;
        self.birth -= f64::from(self.age);
        self.age += age;
    }
}

impl ParticlePool {
    fn remember(&mut self, landing: Landing, most: usize) {
        while self.landings.len() >= most.max(1) {
            self.landings.pop_front();
        }
        self.landings.push_back(landing);
    }

    /// One of the places where its particles come down, by a random number.
    pub(crate) fn landing(&self, draw: u64) -> Option<Landing> {
        let count = self.landings.len() as u64;
        let slot = ((draw >> 32) * count) >> 32;
        self.landings.get(slot as usize).copied()
    }

    pub(crate) fn ground_sample(
        &mut self,
        ordinal: usize,
        index: usize,
    ) -> &mut Option<crate::geometry::GroundSample> {
        let slot = self
            .ground
            .iter()
            .position(|(n, _)| *n == ordinal)
            .unwrap_or_else(|| {
                let mut v = Vec::with_capacity(self.limit);
                v.resize(self.len(), None);
                self.ground.push((ordinal, v));
                self.ground.len() - 1
            });
        &mut self.ground[slot].1[index]
    }

    pub(crate) fn parent_sample(&self, i: usize) -> Departure {
        Departure {
            age: self.age[i],
            id: self.id[i],
            position: self.pos[i],
            previous: self.prev_pos[i],
            velocity: self.vel[i],
            color: self.color_rgb[i],
            normal: self.normal[i],
            sequence: self.sequence[i],
            glow: self.glow[i],
            scratch: self.scratch_vectors[i],
            attributes: Attributes {
                alpha: self.alpha[i],
                ..self.attributes(i)
            },
            tie: BoneTie {
                point: self.bone_cp[i],
                bone: self.bone_index[i],
                position: self.bone_local_pos[i],
                normal: self.bone_local_normal[i],
            },
        }
    }

    pub(crate) fn departed_parent(&self, id: ParticleId) -> Option<Departure> {
        let departed = self.told_of(ParticleEvent::Killed);
        let i = departed
            .binary_search_by_key(&id, |sample| sample.id)
            .ok()?;
        Some(departed[i])
    }

    pub fn len(&self) -> usize {
        self.id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.id.is_empty()
    }

    /// The middle of the box that holds every particle's position.
    #[must_use]
    pub fn bounds_center(&self) -> Option<Vec3> {
        let (first, rest) = self.pos.split_first()?;
        let (low, high) = rest.iter().fold((*first, *first), |(low, high), position| {
            (low.min(*position), high.max(*position))
        });
        Some((low + high) * 0.5)
    }

    pub fn capacity(&self) -> usize {
        self.limit
    }

    pub(crate) fn allocate_id(&mut self) -> Option<ParticleId> {
        if self.len() == self.limit {
            return None;
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        Some(id)
    }

    /// The previous positions follow when the particles are to move on from where they are.
    pub(crate) fn begin_step(&mut self, dt: f32, at: f64, moves: bool) {
        if moves {
            self.prev_pos.copy_from_slice(&self.pos);
        }
        self.faded_alpha.copy_from_slice(&self.alpha);
        self.alpha.copy_from_slice(&self.unfaded_alpha);
        self.fade.fill(1.0);
        self.step_time.fill(dt);
        for (age, birth) in self.age.iter_mut().zip(&self.birth) {
            *age = (at - birth).max(0.) as f32;
        }
    }

    /// What is only being born has not begun to fade in or to grow, and is not to die of it.
    pub(crate) fn has_begun(&self, index: usize) -> bool {
        const MOMENT: f32 = 1e-6;
        self.age[index] > self.step_time[index] + MOMENT
    }

    pub(crate) fn is_valid(&self, index: usize) -> bool {
        self.pos[index].is_finite()
            && self.prev_pos[index].is_finite()
            && self.vel[index].is_finite()
            && self.color_rgb[index].is_finite()
            && self.normal[index].is_finite()
            && [
                self.alpha[index],
                self.alpha2[index],
                self.unfaded_alpha[index],
                self.radius[index],
                self.rotation[index],
                self.rot_speed[index],
                self.age[index],
                self.lifetime[index],
                self.trail_length[index],
                self.second_number[index],
            ]
            .into_iter()
            .chain(self.scratch[index])
            .all(f32::is_finite)
    }
}
