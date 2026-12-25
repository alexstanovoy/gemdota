//! What a status effect paints its bearer with. The game keeps all of it in the attributes of the
//! one particle that the effect has, whatever they are for elsewhere, so that every function which
//! moves an attribute moves the paint.
use crate::{Particle, ParticlePool, ScratchVector, Vec3};

/// The numbers of a paint. One below nothing is not given, and leaves the bearer's material its own.
/// [source: 7.42a, build 7029]
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct StatusLook {
    /// How the picture is laid over the body, by the place its mode has among them.
    pub detail_mode: u32,
    pub detail_scale: f32,
    /// In degrees.
    pub detail_turn: f32,
    pub detail_weight: f32,
    /// How much shows of the table of colours.
    pub warp_weight: f32,
    pub environment: f32,
    pub ambient: f32,
    pub specular_scale: f32,
    pub specular_exponent: f32,
    pub rim_scale: f32,
    /// The least of what the masks of the material say.
    pub least_diffuse_warp: f32,
    pub least_exponent: f32,
    pub least_specular: f32,
    pub least_untinted: f32,
    pub least_metal: f32,
    pub least_self_illum: f32,
    /// As they are written, which is how the material takes them.
    pub specular: Vec3,
    pub rim: Vec3,
}

impl StatusLook {
    pub(crate) fn write(&self, particle: &mut Particle) {
        particle.sequence = self.detail_mode;
        particle.radius = self.detail_scale;
        particle.rot_speed = self.detail_turn;
        particle.alpha = self.detail_weight;
        particle.rotation = self.warp_weight;
        particle.trail_length = self.environment;
        particle.yaw = self.ambient;
        particle.second_number = self.rim_scale;
        particle.pos = Vec3::new(self.specular_scale, 0.0, self.least_diffuse_warp);
        particle.prev_pos = Vec3::new(
            self.specular_exponent,
            self.least_exponent,
            self.least_specular,
        );
        particle.previous_given = true;
        particle.scratch_vectors[ScratchVector::HitboxOffset.index()] =
            Vec3::new(self.least_untinted, self.least_metal, self.least_self_illum);
        particle.color_rgb = self.specular;
        particle.glow = self.rim;
    }

    pub(crate) fn read(pool: &ParticlePool, index: usize) -> Self {
        let place = pool.pos[index];
        let previous = pool.prev_pos[index];
        let offset = pool.scratch_vectors[index][ScratchVector::HitboxOffset.index()];
        Self {
            detail_mode: pool.sequence[index],
            detail_scale: pool.radius[index],
            detail_turn: pool.rot_speed[index],
            detail_weight: pool.alpha[index],
            warp_weight: pool.rotation[index],
            environment: pool.trail_length[index],
            ambient: pool.yaw[index],
            specular_scale: place.x,
            specular_exponent: previous.x,
            rim_scale: pool.second_number[index],
            least_diffuse_warp: place.z,
            least_exponent: previous.y,
            least_specular: previous.z,
            least_untinted: offset.x,
            least_metal: offset.y,
            least_self_illum: offset.z,
            specular: pool.color_rgb[index],
            rim: pool.glow[index],
        }
    }
}
