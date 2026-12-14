//! Bounded `EffectStream` lifecycle + CPU-evaluated particle stage emitting pure
//! `gemdota2_draw::ParticleFrame` records (zero `wgpu`, zero direct `heatel`).
use crate::hydrate;
use dotaoss_proto::AbilityId;
use gemdota2_assets::{
    AssetState, Assets, Descriptor, Link, Pack, Texture,
    texture::{Class, Role},
};
use gemdota2_draw::{MAX_PARTICLE_DRAWS, ParticleDraw, ParticleFrame, ParticleRow, ResidencyKey};
use gemdota2_engine::api::{EffectStream, GameTime, TerrainGrid, TickContext};
use gemdota2_particles::{
    ControlPoints, CpIndex, CpuParticleSim, GameTime as FxTime, Quat, Start as FxStart,
    Vec3 as FxVec3,
    bridge::SystemDefinition,
    gpu::{Particle, State as FxGpuState},
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

const MAX_ACTIVE_EFFECTS: usize = 48;

struct ActiveParticle {
    sim: CpuParticleSim,
    points: ControlPoints,
}

/// CPU effect and particle presentation stage.
#[derive(Default)]
pub struct EffectStage {
    stream: EffectStream,
    compiled: BTreeMap<AbilityId, Arc<SystemDefinition>>,
    active: VecDeque<ActiveParticle>,
    birth_index: Vec<(u64, usize)>,
    draws_dropped: u64,
}

impl EffectStage {
    pub fn reset_compiled(&mut self) {
        self.compiled.clear();
        self.active.clear();
        self.draws_dropped = 0;
    }

    #[must_use]
    pub fn draws_dropped(&self) -> u64 {
        self.draws_dropped
    }

    pub fn clear_active(&mut self) {
        self.stream.clear();
        self.active.clear();
    }

    pub fn retire_before(&mut self, game_time: GameTime) {
        let _retired = self.stream.retire_before(game_time);
    }

    #[must_use]
    pub fn active_effect_count(&self) -> usize {
        self.stream.active().len()
    }

    #[must_use]
    pub fn def_count(&self) -> usize {
        self.compiled.len()
    }

    #[must_use]
    pub fn active_particle_count(&self) -> usize {
        self.active.len()
    }

    pub fn hydrate(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &Descriptor,
        cache: Option<&hydrate::HydrationCache>,
        textures_out: &mut BTreeSet<Link<Texture>>,
    ) -> bool {
        hydrate::compile_ability_particles_cached(
            pack,
            assets,
            desc,
            cache,
            &mut self.compiled,
            textures_out,
        )
    }

    pub fn observe_tick(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        if let Some(game_time) = ctx.game_time() {
            let _retired = self.stream.retire_before(game_time);
        }
        if self.compiled.is_empty() {
            return;
        }
        for cast in ctx.casts() {
            let Some(view) = ctx.view() else {
                continue;
            };
            let Some(unit) = view.unit(cast.caster()) else {
                continue;
            };
            if let Ok(Some(start)) =
                self.stream
                    .begin(cast.fact(), cast.caster(), 1, Some(4_000_000), true)
            {
                let z = terrain.height_at(unit.pos);
                let origin = [
                    unit.pos.x.raw as f32 / 65536.0,
                    unit.pos.y.raw as f32 / 65536.0,
                    z.raw as f32 / 65536.0,
                ];
                self.spawn_ability(cast.ability(), start, origin);
            }
        }
    }

    pub fn spawn_ability(&mut self, ability: AbilityId, start: FxStart, origin: [f32; 3]) {
        let Some(definition) = self.compiled.get(&ability) else {
            return;
        };
        if self.active.len() >= MAX_ACTIVE_EFFECTS {
            self.active.pop_front();
        }
        let mut points = ControlPoints::default();
        points.set_transform(
            CpIndex::ORIGIN,
            FxVec3::new(origin[0], origin[1], origin[2]),
            Quat::IDENTITY,
        );
        if let Some(cp1) = CpIndex::new(1) {
            points.set_transform(cp1, FxVec3::splat(300.0), Quat::IDENTITY);
        }
        let sim = CpuParticleSim::new(Arc::clone(definition), start, &points);
        self.active.push_back(ActiveParticle { sim, points });
    }

    /// Advance active CPU simulations to `game_micros` and emit a canonical `ParticleFrame`.
    pub fn collect(
        &mut self,
        game_micros: i64,
        pack: Option<&Pack>,
        assets: Option<&Assets>,
        tracked_textures: &BTreeSet<Link<Texture>>,
    ) -> ParticleFrame {
        if tracked_textures.is_empty() || self.active.is_empty() {
            return ParticleFrame::default();
        }
        let (Some(pack), Some(assets)) = (pack, assets) else {
            return ParticleFrame::default();
        };
        let now = FxTime::from_micros(game_micros);
        let mut rows = Vec::new();
        let mut draws = Vec::new();
        let mut state = FxGpuState::default();
        let birth_index = &mut self.birth_index;
        let draws_dropped = &mut self.draws_dropped;
        self.active.retain_mut(|item| {
            if item.sim.advance(now, &item.points).is_err() || item.sim.metrics().live == 0 {
                return false;
            }
            render_sim_into(
                &item.sim,
                pack,
                assets,
                tracked_textures,
                &mut ParticleRenderSink {
                    state: &mut state,
                    birth_index,
                    rows: &mut rows,
                    draws: &mut draws,
                    draws_dropped: Some(draws_dropped),
                },
            );
            true
        });
        ParticleFrame { rows, draws }
    }
}

pub(crate) struct ParticleRenderSink<'a> {
    pub state: &'a mut FxGpuState,
    pub birth_index: &'a mut Vec<(u64, usize)>,
    pub rows: &'a mut Vec<ParticleRow>,
    pub draws: &'a mut Vec<ParticleDraw>,
    pub draws_dropped: Option<&'a mut u64>,
}

pub(crate) fn render_sim_into(
    sim: &CpuParticleSim,
    pack: &Pack,
    assets: &Assets,
    tracked_textures: &BTreeSet<Link<Texture>>,
    sink: &mut ParticleRenderSink<'_>,
) {
    sim.root().render(|batch| {
        if sink.draws.len() >= MAX_PARTICLE_DRAWS {
            if let Some(counter) = sink.draws_dropped.as_deref_mut() {
                *counter = counter.saturating_add(1);
            }
            return;
        }
        let Some((path, blend)) = hydrate::sprite_renderer_info(batch.renderer) else {
            return;
        };
        let Ok(link) = Link::<Texture>::texture(path, Class::Hero, Role::Colour) else {
            return;
        };
        if !tracked_textures.contains(&link) {
            return;
        }
        let uv = texture_sheet_uv(pack, assets, link);
        sink.state.capture(batch.system);
        let captured =
            &sink.state.particles[..batch.particles.len().min(sink.state.particles.len())];
        sink.birth_index.clear();
        sink.birth_index.extend(
            captured
                .iter()
                .enumerate()
                .map(|(i, p)| (u64::from(p.id[0]) | (u64::from(p.id[1]) << 32), i)),
        );
        sink.birth_index.sort_unstable_by_key(|&(birth, _)| birth);
        let start_len = sink.rows.len();
        for sample in batch.samples() {
            let Ok(pos) = sink
                .birth_index
                .binary_search_by_key(&sample.birth, |&(b, _)| b)
            else {
                continue;
            };
            let mut row = captured[sink.birth_index[pos].1];
            row.position = sample.position.to_array();
            row.radius = sample.radius.clamp(0.0, 16384.0);
            row.color = sample
                .color
                .to_array()
                .map(|x| x * sample.paint.map_or(1.0, |p| p.overbright));
            row.alpha = sample.alpha;
            row.alpha2 = 1.0;
            row.rotation = sample.roll;
            if row
                .position
                .iter()
                .chain(&row.previous)
                .all(|x| (-32768.0..32768.0).contains(x))
            {
                sink.rows.push(to_particle_row(row));
            }
        }
        let added = (sink.rows.len() - start_len) as u32;
        if added > 0 {
            sink.draws.push(ParticleDraw {
                texture: link,
                texture_key: ResidencyKey::from_link(link),
                count: added,
                blend,
                uv,
            });
        }
    });
}

fn texture_sheet_uv(pack: &Pack, assets: &Assets, link: Link<Texture>) -> [f32; 4] {
    pack.key(link)
        .and_then(|key| match assets.get(key) {
            AssetState::Ready(tex) => tex
                .sequences()
                .first()
                .and_then(|s| s.frames.first())
                .and_then(|f| f.images.first())
                .map(|i| i.cropped),
            _ => None,
        })
        .unwrap_or([0.0, 0.0, 1.0, 1.0])
}

fn to_particle_row(p: Particle) -> ParticleRow {
    ParticleRow {
        id: p.id,
        parent: p.parent,
        position: p.position,
        radius: p.radius,
        previous: p.previous,
        trail_length: p.trail_length,
        velocity: p.velocity,
        age: p.age,
        color: p.color,
        alpha: p.alpha,
        normal: p.normal,
        alpha2: p.alpha2,
        rotation: p.rotation,
        roll_speed: p.roll_speed,
        yaw: p.yaw,
        pitch: p.pitch,
        sequence: p.sequence,
        second_sequence: p.second_sequence,
        lifetime: p.lifetime,
        specular: p.specular,
    }
}
