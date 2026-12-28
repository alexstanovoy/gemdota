//! Particle and procedural metaball (`C_OP_RenderBlobs`) staging, dispatch, and GPU residency
//! admission helpers for `GpuScene`.
use crate::{
    Client, GpuScene, IDENTITY_PALETTE, PresentError, TransitionBudget, UPLOAD_STAGING_BYTES,
    blobs,
    bodies::{ModelAdmission, ModelPoolSpec},
    gpu, is_recoverable_residency_error,
};
use gemdota2_assets::{AssetState, Assets, Link, Material, Model, Pack, Texture};
use gemdota2_client::{effects::LiveEffect, hydrate::mesh_groups};
use gemdota2_draw::{
    Bone, Instance, OffscreenPasses, SpriteDraw, TextureLayer, Transform as DrawTransform,
};
use gemdota2_engine::api::{GameTime, InstanceKey, Transform};
use gemdota2_render::{
    Body, Identity, LiveDispatchOutcome, LiveEffectInput, LiveModel, LiveSystemSprite,
    MAX_ANIM_BONES, ModelId, ParticleEffectId, Projection, RenderDevice, SheetFrame, SheetSequence,
    Upload, pack_texture_residency_key, texture_page,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Instances of one model all particles share.
const PARTICLE_MODEL_POOL_CAPACITY: usize = 32;

/// The instance generation of the models particles draw, which no unit's slot ever reaches.
const PARTICLE_INSTANCE_GENERATION: u32 = u32::MAX;

/// The parts of a model one pool of particles draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ParticleModelKey {
    pub(crate) link: Link<Model>,
    /// What all of it is drawn with instead of its own materials.
    pub(crate) material: Option<Link<Material>>,
    pub(crate) skin: u16,
    /// The mesh groups shown.
    pub(crate) mask: u64,
    /// It is under what effects lay on the ground.
    pub(crate) is_laid: bool,
    /// One can see through it.
    pub(crate) is_faint: bool,
}

impl ParticleModelKey {
    fn identity(self, graph: [u8; 32]) -> Identity {
        let mut buf = [0u8; 43];
        buf[..16].copy_from_slice(&self.link.digest());
        buf[16..18].copy_from_slice(&self.skin.to_le_bytes());
        buf[18..26].copy_from_slice(&self.mask.to_le_bytes());
        buf[26] = u8::from(self.is_laid) | u8::from(self.is_faint) << 1;
        let Some(material) = self.material else {
            return Identity::in_pack(b"particle.model.", graph, &buf[..27]);
        };
        buf[27..].copy_from_slice(&material.digest());
        Identity::in_pack(b"particle.model.", graph, &buf)
    }
}

/// The instances of a model particles draw.
pub(crate) struct ParticleModelPool {
    pub(crate) model: ModelId,
    pub(crate) bones: usize,
    /// How far the shown meshes extend from the model's origin.
    pub(crate) reach: f32,
    /// Axis-aligned bounding-box center of the shown meshes in model space (for `m_bCenterOffset`).
    pub(crate) center: [f32; 3],
    /// All parts of the model use additive `hero.vfx` materials.
    pub(crate) is_all_light: bool,
    /// The token of the variable that tells how opaque a part of it has to be to be there. Particles
    /// wear their models away by that.
    pub(crate) cut: Option<u32>,
}

/// Unique renderer key for a live procedural `C_OP_RenderBlobs` emitter.
pub(crate) type BlobKey = (ParticleEffectId, u32, u32);

/// A resident procedural metaball mesh admitted for one `(effect, system, renderer)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BlobPool {
    pub(crate) model: ModelId,
    pub(crate) identity: Identity,
    pub(crate) material: Link<Material>,
    pub(crate) sig: u64,
    pub(crate) origin: [i32; 3],
    pub(crate) reach: f32,
    pub(crate) tint: [f32; 4],
}

/// A model a particle of the last dispatch draws, on the GPU or not yet.
pub(crate) struct DrawnModel {
    pub(crate) live: LiveModel,
    pub(crate) key: ParticleModelKey,
    /// None where it has no animation.
    pub(crate) pose: Option<Vec<Bone>>,
}

/// The bodies of the procedural metaball meshes the last dispatch's `C_OP_RenderBlobs` draw.
pub(crate) fn blob_bodies<'a>(
    drawn: &[BlobKey],
    pools: &BTreeMap<BlobKey, BlobPool>,
    used_per_model: &mut BTreeMap<ModelId, usize>,
) -> Vec<Body<'a>> {
    drawn
        .iter()
        .filter_map(|blob_key| {
            let pool = pools.get(blob_key)?;
            let used = used_per_model.entry(pool.model).or_insert(0);
            if *used >= 1 {
                return None;
            }
            *used += 1;
            let key = InstanceKey {
                slot: pool.model.get(),
                generation: PARTICLE_INSTANCE_GENERATION - 1,
            };
            let at = DrawTransform {
                origin: pool.origin,
                ..DrawTransform::IDENTITY
            };
            let place = Transform {
                xy: [pool.origin[0], pool.origin[1]],
                facing: 0,
            };
            Some(Body {
                key,
                part: 0,
                model: pool.model,
                offscreen: false,
                bracket: [place; 2],
                instance: Instance {
                    from: at,
                    to: at,
                    radius: pool.reach.ceil() as u16,
                    tint: pool.tint,
                    cut: None,
                },
                palette: &[],
                look: None,
                style: Default::default(),
            })
        })
        .collect()
}

/// The bodies of the models the last dispatch's particles draw.
pub(crate) fn particle_bodies<'a>(
    drawn: &'a [DrawnModel],
    pools: &BTreeMap<ParticleModelKey, ParticleModelPool>,
    projection: &Projection,
    used_per_model: &mut BTreeMap<ModelId, usize>,
) -> Vec<Body<'a>> {
    let bodies = drawn.iter().enumerate().filter_map(|(index, drawn)| {
        let pool = pools.get(&drawn.key)?;
        let used = used_per_model.entry(pool.model).or_insert(0);
        if *used >= PARTICLE_MODEL_POOL_CAPACITY || pool.bones > MAX_ANIM_BONES {
            return None;
        }
        *used += 1;
        let key = InstanceKey {
            slot: index as u32,
            generation: PARTICLE_INSTANCE_GENERATION,
        };
        // An instance keeps the bones it was given last.
        let palette = match &drawn.pose {
            Some(pose) if pose.len() == pool.bones => pose.as_slice(),
            _ if projection.has_live_part(false, key, 0, pool.model) => &[],
            _ => &IDENTITY_PALETTE[..pool.bones],
        };
        Some(particle_body(&drawn.live, key, pool, palette))
    });
    bodies.collect()
}

pub(crate) fn rotate_by_quat(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let [qx, qy, qz, qw] = q;
    let [vx, vy, vz] = v;
    let tx = 2.0 * (qy * vz - qz * vy);
    let ty = 2.0 * (qz * vx - qx * vz);
    let tz = 2.0 * (qx * vy - qy * vx);
    [
        vx + qw * tx + (qy * tz - qz * ty),
        vy + qw * ty + (qz * tx - qx * tz),
        vz + qw * tz + (qx * ty - qy * tx),
    ]
}

/// A particle's model where and as it is this instant, with the bones to give the instance.
fn particle_body<'a>(
    drawn: &LiveModel,
    key: InstanceKey,
    pool: &ParticleModelPool,
    palette: &'a [Bone],
) -> Body<'a> {
    let mut position = drawn.position;
    if drawn.center_offset {
        let scaled = pool.center.map(|c| c * drawn.scale);
        let shift = rotate_by_quat(drawn.rotation, scaled);
        for axis in 0..3 {
            position[axis] -= shift[axis];
        }
    }
    let origin = position.map(|v| (v * 65536.0) as i32);
    let at = DrawTransform {
        origin,
        rotation: drawn.rotation,
        scale: drawn.scale,
        ..DrawTransform::IDENTITY
    };
    let place = Transform {
        xy: [origin[0], origin[1]],
        facing: 0,
    };
    Body {
        key,
        part: 0,
        model: pool.model,
        offscreen: false,
        bracket: [place; 2],
        instance: Instance {
            from: at,
            to: at,
            radius: (pool.reach * drawn.scale).ceil() as u16,
            tint: match drawn.tint {
                [r, g, b, _] if pool.is_all_light && (!drawn.is_laid || !drawn.uses_alpha) => {
                    [r, g, b, 1.0]
                }
                tint => tint,
            },
            cut: pool.cut.and_then(|cut| drawn.variables.get(cut)),
        },
        palette,
        look: None,
        style: Default::default(),
    }
}

/// The materials of all that a pool shows. None for one that is not there.
fn materials_shown<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    model: &'a Model,
    key: &ParticleModelKey,
) -> Vec<Option<&'a Material>> {
    let ready = |link: Link<Material>| match pack.key(link).map(|key| assets.get(key)) {
        Some(AssetState::Ready(material)) => Some(material),
        _ => None,
    };
    if let Some(cover) = key.material {
        return vec![ready(cover)];
    }
    let shown = model.levels().next().into_iter();
    let shown = shown.flat_map(|lod| model.visible(lod, key.mask));
    let parts = shown.flat_map(|mesh| &mesh.primitives);
    let own = parts.map(|part| model.material(part, usize::from(key.skin)));
    own.map(|link| link.and_then(ready)).collect()
}

/// The token of the variable a material cuts what it covers by.
fn cut_by(material: &Material) -> Option<u32> {
    let is_cut = material.flag("F_ALPHA_TEST") == Some(true);
    material
        .variable("g_flAlphaTestReference")
        .filter(|_| is_cut)
}

/// Whether a material only adds light to the picture. In the pass that build 7029 draws the models of
/// the scene in, `hero.vfx` takes no opacity for that.
fn only_adds_light(material: &Material) -> bool {
    material.shader == "hero.vfx" && material.int("F_ADDITIVE_BLEND") == Some(1)
}

/// Whether a material shows only what is behind it, bent. Cards are drawn with such, models not yet.
fn only_bends_the_view(material: &Material) -> bool {
    material.shader == "refract.vfx"
}

/// The distance from a model's origin to the farthest vertex of the meshes `mask` shows.
fn model_bounds(model: &Model, mask: u64) -> (f32, [f32; 3]) {
    let mut farthest = 0.0_f32;
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut any = false;
    for p in model
        .levels()
        .next()
        .into_iter()
        .flat_map(|lod| model.visible(lod, mask))
        .flat_map(|mesh| &mesh.buffers)
        .flat_map(|buffer| (0..buffer.positions.len()).filter_map(|i| buffer.positions.get(i)))
    {
        any = true;
        let coords = p.map(|v| v as f32 / 65536.0);
        let sq = coords[0] * coords[0] + coords[1] * coords[1] + coords[2] * coords[2];
        farthest = farthest.max(sq);
        for axis in 0..3 {
            min[axis] = min[axis].min(coords[axis]);
            max[axis] = max[axis].max(coords[axis]);
        }
    }
    let center = if any {
        [
            0.5 * (min[0] + max[0]),
            0.5 * (min[1] + max[1]),
            0.5 * (min[2] + max[2]),
        ]
    } else {
        [0.0; 3]
    };
    (farthest.sqrt(), center)
}

/// What the particles of the panels are drawn with.
pub(crate) fn particle_textures_of(
    offscreen: &OffscreenPasses,
) -> impl Iterator<Item = Link<Texture>> {
    let on_bodies = offscreen.scene_panels.iter().map(|panel| &panel.effect);
    let alone = offscreen.particle_scenes.iter();
    let particles = on_bodies.chain(alone.map(|scene| &scene.particles));
    particles.flat_map(|particles| particles.draws.iter().map(|draw| draw.texture))
}

impl GpuScene {
    pub(crate) fn is_particle_model_settled(&self, key: &ParticleModelKey) -> bool {
        self.particle_models.contains_key(key)
            || self.refused_particle_models.stands(key, self.room())
    }

    /// Whether every loaded picture the match's effects draw with is on the GPU, as far as there is
    /// room for it.
    pub(crate) fn has_pages_of_effects(&self, client: &Client) -> bool {
        let mut links = client.particle_texture_links().iter();
        links.all(|link| self.is_page_settled(*link))
    }

    /// Evaluate at `time` the live effects that have started by then, on the GPU where
    /// `Renderer::draw_evaluated` reads them.
    pub(crate) fn dispatch_particles(
        &mut self,
        client: &mut Client,
        render_device: &RenderDevice,
        time: GameTime,
        residency_failures: &mut u64,
    ) -> Result<LiveDispatchOutcome, PresentError> {
        let mut actions = std::mem::take(&mut self.untold);
        actions.extend(client.take_effect_actions_at(time.micros()));
        let effects = client.live_effects();
        let started: Vec<_> = effects
            .filter(|effect| effect.start.at.micros() <= time.micros())
            .map(|effect| (effect, self.resident_sprites(effect)))
            .collect();
        let inputs: Vec<LiveEffectInput<'_>> = started
            .iter()
            .map(|(effect, sprites)| LiveEffectInput {
                start: effect.start,
                definition: Arc::clone(&effect.tree.definition),
                launch: effect.launch.as_deref(),
                points: &effect.points,
                sprites,
                is_let_go: effect.is_let_go(),
            })
            .collect();
        let eval_bytes = self.live_particles.storage_bytes();
        let draw_copy_bytes = self.renderer.particle_draw_bytes();
        let free_for_live = self.renderer.max_bytes().saturating_sub(
            self.renderer
                .resident_bytes()
                .saturating_sub(eval_bytes)
                .saturating_sub(draw_copy_bytes),
        );
        // Reserve 25% of live particle headroom for `copy_live` draw buffers (never below
        // already-allocated evaluator bytes) so evaluator growth cannot starve draw copies.
        let copy_reserve = (free_for_live / 4)
            .max(draw_copy_bytes)
            .min(free_for_live.saturating_sub(eval_bytes));
        let eval_headroom = free_for_live.saturating_sub(copy_reserve);
        let outcome = match self.live_particles.dispatch(
            render_device,
            time,
            &inputs,
            &actions,
            eval_headroom,
        ) {
            Ok(outcome) => {
                self.lacks_room_for_effects = false;
                outcome
            }
            Err(err) if is_recoverable_residency_error(&err) => {
                // It may stay so for many frames, and is one failure.
                if !std::mem::replace(&mut self.lacks_room_for_effects, true) {
                    *residency_failures = residency_failures.saturating_add(1);
                }
                actions.retain(|cue| inputs.iter().any(|input| input.start.id == cue.effect));
                self.untold = actions;
                LiveDispatchOutcome::default()
            }
            Err(err) => return Err(err.into()),
        };
        if let Err(err) = self
            .renderer
            .set_external_particle_bytes(self.live_particles.storage_bytes())
        {
            if is_recoverable_residency_error(&err) {
                *residency_failures = residency_failures.saturating_add(1);
            } else {
                return Err(err.into());
            }
        }
        self.drawn_models = self.find_drawn_models(client);
        let admitted_models = self.admit_drawn_models(client, residency_failures)?;
        let admitted_blobs = self.sync_drawn_blobs(client, residency_failures)?;
        let admitted = admitted_models || admitted_blobs;
        #[cfg(feature = "snapshot")]
        if admitted {
            self.signature = None;
        }
        #[cfg(not(feature = "snapshot"))]
        let _ = admitted;
        Ok(outcome)
    }

    /// The sprites of an effect whose textures are on the GPU, with their pages filled in.
    fn resident_sprites(&self, effect: &LiveEffect) -> Vec<LiveSystemSprite> {
        let sprites = effect.tree.sprites.iter();
        let resident = sprites.filter_map(|sprite| {
            let draw = self.on_pages(sprite.texture, sprite.layer, sprite.draw)?;
            Some(LiveSystemSprite {
                system: sprite.system,
                renderer: sprite.renderer,
                draw: SpriteDraw {
                    // What marks a unit shows also where nothing else is seen.
                    ignore_fow: effect.is_selection() || effect.is_marker(),
                    ..draw
                },
            })
        });
        resident.collect()
    }

    /// `draw` with the pages of its textures filled in, or None while the first is not on the
    /// GPU. It goes without the second until that is.
    pub(crate) fn on_pages(
        &self,
        texture: Link<Texture>,
        layer: Option<Link<Texture>>,
        draw: SpriteDraw,
    ) -> Option<SpriteDraw> {
        let page = |link| self.particle_pages.get(&link).copied();
        let mut draw = SpriteDraw {
            page: page(texture)?,
            ..draw
        };
        let over = draw.look.layer.zip(layer.and_then(page));
        draw.look.layer = over.map(|(layer, page)| TextureLayer { page, ..layer });
        Some(draw)
    }

    /// The loaded model each particle of the last dispatch draws. One that picked parts which are
    /// empty draws none.
    fn find_drawn_models(&self, client: &Client) -> Vec<DrawnModel> {
        let live = self.live_particles.models().iter();
        let drawn = live.filter_map(|live| {
            let mut effects = client.live_effects();
            let effect = effects.find(|effect| effect.start.id == live.key.effect)?;
            let mut models = effect.tree.models.iter();
            let slots = (live.asset, live.material);
            let (_, listed) = models.find(|(own, _)| *own == slots)?;
            let model = client.model(listed.link)?;
            Some(DrawnModel {
                live: *live,
                key: ParticleModelKey {
                    link: listed.link,
                    material: listed.material,
                    skin: model.picked_skin(live.skin),
                    mask: mesh_groups(model, live.parts)?,
                    is_laid: live.is_laid,
                    is_faint: live.is_faint,
                },
                pose: client.particle_pose(model, live.playing),
            })
        });
        drawn.collect()
    }

    /// Triangulate and admit or update at most one resident GPU mesh per live
    /// `(effect, system, renderer)` `C_OP_RenderBlobs` emitter.
    fn sync_drawn_blobs(
        &mut self,
        client: &Client,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        self.drawn_blobs.clear();
        let blobs = self.live_particles.blobs();
        if blobs.is_empty() {
            return Ok(false);
        }
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(false);
        };
        let mut wanted: Vec<(BlobKey, u64, Link<Material>, usize)> = Vec::new();
        for (idx, blob) in blobs.iter().enumerate() {
            let Some(effect) = client
                .live_effects()
                .find(|effect| effect.start.id == blob.effect)
            else {
                continue;
            };
            let Some(&(_, mat_link)) = effect
                .tree
                .blob_materials
                .iter()
                .find(|(slot, _)| *slot == blob.material)
            else {
                continue;
            };
            let key = (blob.effect, blob.system, blob.renderer);
            let sig = blobs::signature(mat_link, blob);
            wanted.push((key, sig, mat_link, idx));
        }
        let mut mutated = false;
        for (key, sig, mat_link, idx) in wanted {
            let room = self.room();
            if let Some(&existing) = self.blob_models.get(&key) {
                if existing.material != mat_link {
                    // Omit for this frame so `reap_ended_blobs` releases the old material pool.
                    continue;
                }
                if existing.sig == sig {
                    self.drawn_blobs.push(key);
                    continue;
                }
                if self.refused_blobs.stands(&key, room) {
                    self.drawn_blobs.push(key);
                    continue;
                }
                let Some(mesh) = blobs::build_mesh(&self.live_particles.blobs()[idx]) else {
                    continue;
                };
                match self.renderer.update_model_mesh(
                    existing.identity.key,
                    &mesh.vertices,
                    &mesh.indices,
                ) {
                    Ok(()) => {
                        if let Some(pool) = self.blob_models.get_mut(&key) {
                            pool.sig = sig;
                            pool.origin = mesh.origin;
                            pool.reach = mesh.reach;
                            pool.tint = mesh.tint;
                        }
                        self.refused_blobs.forget(&key);
                        self.drawn_blobs.push(key);
                        mutated = true;
                    }
                    Err(err) if is_recoverable_residency_error(&err) => {
                        if self.refused_blobs.refuse(key, room) {
                            *residency_failures = residency_failures.saturating_add(1);
                        }
                        self.drawn_blobs.push(key);
                    }
                    Err(err) => return Err(err.into()),
                }
                continue;
            }
            if self.refused_blobs.stands(&key, room) {
                continue;
            }
            let Some(mat_key) = pack.key(mat_link) else {
                continue;
            };
            if !assets.is_closure_resolved(pack, mat_key) {
                continue;
            }
            let Some(mesh) = blobs::build_mesh(&self.live_particles.blobs()[idx]) else {
                continue;
            };
            let avail = self.renderer.available_budget();
            let staging_bytes = UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
            if avail.remaining_buckets == 0 || staging_bytes == 0 {
                if self.refused_blobs.refuse(key, room) {
                    *residency_failures = residency_failures.saturating_add(1);
                }
                continue;
            }
            let mut upload = Upload::new(pack, assets, staging_bytes);
            if let Err(err) = upload.mesh_for_renderer(
                &self.renderer,
                mesh.vertices,
                mesh.indices,
                mat_link,
                true,
                1,
            ) {
                if is_recoverable_residency_error(&err) {
                    if self.refused_blobs.refuse(key, room) {
                        *residency_failures = residency_failures.saturating_add(1);
                    }
                } else {
                    self.refused_blobs.give_up(key);
                }
                continue;
            }
            let mut id_bytes = [0u8; 16];
            id_bytes[..8].copy_from_slice(&key.0.get().to_le_bytes());
            id_bytes[8..12].copy_from_slice(&key.1.to_le_bytes());
            id_bytes[12..16].copy_from_slice(&key.2.to_le_bytes());
            let identity = Identity::in_pack(b"particle.blob.", pack.graph(), &id_bytes);
            match upload.admit_into(
                &mut self.renderer,
                &mut self.projection,
                &gpu::limits(),
                &[identity],
            ) {
                Ok(mapped) => {
                    if let Some(&model) = mapped.first() {
                        self.renderer.hide_from_mirror(identity.key);
                        self.blob_models.insert(
                            key,
                            BlobPool {
                                model,
                                identity,
                                material: mat_link,
                                sig,
                                origin: mesh.origin,
                                reach: mesh.reach,
                                tint: mesh.tint,
                            },
                        );
                        self.refused_blobs.forget(&key);
                        self.drawn_blobs.push(key);
                        mutated = true;
                    }
                }
                Err(err) if is_recoverable_residency_error(&err) => {
                    if self.refused_blobs.refuse(key, room) {
                        *residency_failures = residency_failures.saturating_add(1);
                    }
                }
                Err(err) => return Err(err.into()),
            }
        }
        if mutated {
            self.renderer.prepare()?;
        }
        Ok(mutated)
    }

    /// Release resident blob pools that are no longer drawn (after `publish_with` has despawned
    /// their instances), keeping GPU geometry and draw buckets strictly bounded to live blobs.
    pub(crate) fn reap_ended_blobs(&mut self, client: &Client) -> Result<(), PresentError> {
        let live: BTreeSet<ParticleEffectId> = client
            .live_effects()
            .map(|effect| effect.start.id)
            .collect();
        self.refused_blobs.retain(|key| live.contains(&key.0));
        if self.blob_models.is_empty() {
            return Ok(());
        }
        let drawn: BTreeSet<BlobKey> = self.drawn_blobs.iter().copied().collect();
        let dead: Vec<(BlobKey, ModelId)> = self
            .blob_models
            .iter()
            .filter(|(key, _)| !drawn.contains(key))
            .map(|(&key, pool)| (key, pool.model))
            .collect();
        if dead.is_empty() {
            return Ok(());
        }
        let models: Vec<ModelId> = dead.iter().map(|&(_, id)| id).collect();
        let _ = self.renderer.release_models(&mut self.projection, &models);
        for (key, model) in dead {
            if !self.renderer.is_model_resident(model) {
                self.blob_models.remove(&key);
                self.refused_blobs.forget(&key);
            }
        }
        #[cfg(feature = "snapshot")]
        {
            self.signature = None;
        }
        self.renderer.prepare()?;
        Ok(())
    }

    /// Admit what the last dispatch draws and nothing announced, such as a skin a particle picks.
    fn admit_drawn_models(
        &mut self,
        client: &Client,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(false);
        };
        for drawn in &self.drawn_models {
            let (model, skin) = (drawn.key.link, drawn.live.skin);
            let is_missing = u32::from(drawn.key.skin) != skin;
            if is_missing && self.missing_skins.insert((model, skin)) {
                tracing::debug!(
                    ?model,
                    skin,
                    "a particle picks a skin its model does not have"
                );
            }
        }
        let wanted: BTreeSet<_> = self.drawn_models.iter().map(|drawn| drawn.key).collect();
        let mut admitted = false;
        for key in wanted {
            admitted |= self.admit_particle_model(pack, assets, key, residency_failures)?;
        }
        if admitted {
            self.renderer.prepare()?;
        }
        Ok(admitted)
    }

    /// Admit the models the match's effects may draw as far as `budget` goes. The first flag is
    /// false while any is left to do, the second true when one was added.
    pub(crate) fn admit_particle_models(
        &mut self,
        client: &Client,
        pack: &Pack,
        assets: &Assets,
        budget: &mut TransitionBudget,
        residency_failures: &mut u64,
    ) -> Result<(bool, bool), PresentError> {
        let (mut done, mut mutated) = (true, false);
        for wanted in client.particle_models() {
            let link = wanted.link;
            let Some(model) = client.model(link) else {
                continue;
            };
            for mask in wanted.masks(model) {
                let key = ParticleModelKey {
                    link,
                    material: wanted.material,
                    skin: 0,
                    mask,
                    is_laid: wanted.is_laid,
                    is_faint: false,
                };
                if self.is_particle_model_settled(&key) {
                    continue;
                }
                if budget.exhausted() {
                    return Ok((false, mutated));
                }
                let before_bytes = self.renderer.resident_bytes();
                if self.admit_particle_model(pack, assets, key, residency_failures)? {
                    mutated = true;
                    let delta = self.renderer.resident_bytes().saturating_sub(before_bytes);
                    budget.charge(delta.max(1), 1);
                } else if !self.is_particle_model_settled(&key) {
                    done = false;
                }
            }
        }
        Ok((done, mutated))
    }

    fn admit_particle_model(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        key: ParticleModelKey,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        if self.is_particle_model_settled(&key) {
            return Ok(false);
        }
        let Some(AssetState::Ready(model)) = pack.key(key.link).map(|key| assets.get(key)) else {
            return Ok(false);
        };
        let materials = materials_shown(pack, assets, model, &key);
        if materials
            .iter()
            .flatten()
            .any(|own| only_bends_the_view(own))
        {
            self.refused_particle_models.give_up(key);
            return Ok(false);
        }
        let spec = ModelPoolSpec {
            identity: key.identity(pack.graph()),
            link: key.link,
            material: key.material,
            is_faint: key.is_faint,
            skin: key.skin,
            mask: Some(key.mask),
            capacity: PARTICLE_MODEL_POOL_CAPACITY,
        };
        match self.admit_model(pack, assets, spec, residency_failures)? {
            ModelAdmission::Pending => Ok(false),
            ModelAdmission::Refused(room) => {
                if self.refused_particle_models.refuse(key, room) {
                    let model = key.link;
                    tracing::warn!(?model, room, "no room for a model that effects draw");
                }
                Ok(false)
            }
            ModelAdmission::Broken => {
                self.refused_particle_models.give_up(key);
                tracing::warn!(model = ?key.link, "a model that effects draw is broken");
                Ok(false)
            }
            ModelAdmission::Empty => {
                self.refused_particle_models.give_up(key);
                Ok(false)
            }
            ModelAdmission::Resident(resident) => {
                // Build 7029's water mirrors nothing that particles draw.
                self.renderer.hide_from_mirror(spec.identity.key);
                if key.is_laid {
                    self.renderer.lay_under_decals(spec.identity.key);
                }
                let mut each = materials.iter();
                let is_all_light = each.all(|own| own.is_some_and(only_adds_light));
                let (reach, center) = model_bounds(model, key.mask);
                let pool = ParticleModelPool {
                    model: resident,
                    bones: model.bones.len(),
                    reach,
                    center,
                    is_all_light,
                    cut: materials.into_iter().flatten().find_map(cut_by),
                };
                self.refused_particle_models.forget(&key);
                self.particle_models.insert(key, pool);
                Ok(true)
            }
        }
    }

    pub(crate) fn admit_particle_texture(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        graph: [u8; 32],
        link: Link<Texture>,
        particle_upload_failures: &mut u64,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        if self.is_page_settled(link) {
            return Ok(false);
        }
        let Some(key) = pack.key(link) else {
            self.refused_particles.give_up(link);
            *particle_upload_failures = particle_upload_failures.saturating_add(1);
            return Ok(false);
        };
        match assets.get(key) {
            AssetState::Pending => Ok(false),
            AssetState::Missing(_) => {
                self.refused_particles.give_up(link);
                *particle_upload_failures = particle_upload_failures.saturating_add(1);
                Ok(false)
            }
            AssetState::Ready(tex) => {
                let sheet: Vec<SheetSequence> = tex
                    .sequences()
                    .iter()
                    .map(|sequence| {
                        let cells = sequence.frames.iter().filter_map(|f| f.images.first());
                        let mut frames: Vec<_> = cells
                            .map(|image| SheetFrame {
                                cell: image.uncropped,
                                crop: image.cropped,
                            })
                            .collect();
                        if frames.is_empty() {
                            frames.push(SheetFrame::whole([0.0, 0.0, 1.0, 1.0]));
                        }
                        SheetSequence {
                            clamp: sequence.clamp,
                            frames,
                        }
                    })
                    .collect();
                let rkey = pack_texture_residency_key(graph, link);
                let page = if let Some(page) = self.renderer.resident_page_id(rkey) {
                    page
                } else {
                    match texture_page(pack, assets, link) {
                        Ok(page) => match self.renderer.admit_page(rkey, Some(rkey), &page) {
                            Ok(page) => page,
                            Err(err) if is_recoverable_residency_error(&err) => {
                                self.refused_particles.refuse(link, self.room());
                                *particle_upload_failures =
                                    particle_upload_failures.saturating_add(1);
                                *residency_failures = residency_failures.saturating_add(1);
                                return Ok(false);
                            }
                            Err(err) => return Err(err.into()),
                        },
                        Err(_) => {
                            self.refused_particles.give_up(link);
                            *particle_upload_failures = particle_upload_failures.saturating_add(1);
                            return Ok(false);
                        }
                    }
                };
                if !sheet.is_empty()
                    && let Err(err) = self.renderer.set_page_sheet(page, &sheet)
                {
                    if is_recoverable_residency_error(&err) {
                        *residency_failures = residency_failures.saturating_add(1);
                    } else {
                        return Err(err.into());
                    }
                }
                self.refused_particles.forget(&link);
                self.particle_pages.insert(link, page);
                Ok(true)
            }
        }
    }
}
