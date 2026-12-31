//! Actor model admission, status paints, face morph updates, and consumed match blob reclamation
//! helpers for `Presenter` and `GpuScene`.
use crate::{
    Client, GpuScene, PresentError, Presenter, UPLOAD_STAGING_BYTES, ambient::unbuilt, gpu,
    is_recoverable_residency_error,
};
use gemdota_assets::{
    AssetState, Assets, BucketId, BucketRole, Kind, Link, Material, Model, Pack, Texture,
};
use gemdota_client::{
    cast::{HERO_MODEL_POOL_CAPACITY, UNIT_MODEL_POOL_CAPACITY},
    hydrate::SystemPaint,
    overlay_pages::OverlayPageSource,
};
use gemdota_draw::{ActorDraw, DrawKey, ResidencyKey};
use gemdota_engine::api::{InstanceKey, Instant};
use gemdota_render::{
    Dress, Identity, MAX_STATUS_LOOKS, ModelId, StatusDetail, StatusDraw, StatusLook,
    StatusPicture, Upload, pack_texture_residency_key, status_page,
};
use std::collections::{BTreeMap, BTreeSet};

/// Extra slots reserved per GPU actor model pool so isolated offscreen portraits
/// never contend with live match hero clones or illusions.
pub(crate) const PORTRAIT_POOL_RESERVE: usize = 2;

/// Deterministic GPU actor pool capacity derived strictly from hero vs unit template class
/// (reserving `PORTRAIT_POOL_RESERVE` slots for isolated offscreen portraits).
const fn actor_pool_capacity(is_hero: bool) -> usize {
    if is_hero {
        HERO_MODEL_POOL_CAPACITY + PORTRAIT_POOL_RESERVE
    } else {
        UNIT_MODEL_POOL_CAPACITY + PORTRAIT_POOL_RESERVE
    }
}

/// A model to upload as a pool of `capacity` instances.
#[derive(Clone, Copy)]
pub(crate) struct ModelPoolSpec {
    pub(crate) identity: Identity,
    pub(crate) link: Link<Model>,
    /// What all of it is drawn with instead of its own materials.
    pub(crate) material: Option<Link<Material>>,
    /// One can see through it.
    pub(crate) is_faint: bool,
    pub(crate) skin: u16,
    /// The mesh groups shown. None shows the model's usual ones.
    pub(crate) mask: Option<u64>,
    pub(crate) capacity: usize,
}

/// What came of asking for a model on the GPU.
pub(crate) enum ModelAdmission {
    /// Its data is still on the way.
    Pending,
    /// There was no more room than this.
    Refused(u64),
    /// No room would help it.
    Broken,
    /// It has nothing to draw, as what only marks a place does.
    Empty,
    Resident(ModelId),
}

impl ModelAdmission {
    /// What an `err` in the way of a model means, with this much room.
    const fn refused_by(err: &gemdota_render::Error, room: u64) -> Self {
        match err {
            gemdota_render::Error::Limit(_) | gemdota_render::Error::DrawBudget(_) => {
                Self::Refused(room)
            }
            _ => Self::Broken,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlobReleaseWatermark {
    pub(crate) world_admitted: bool,
    pub(crate) resident_pages: usize,
    pub(crate) particle_pages: usize,
    pub(crate) uploaded_overlays: usize,
    pub(crate) actor_models: usize,
    pub(crate) ambient_models: usize,
    pub(crate) cached_graphs: usize,
    pub(crate) pending_match_overlays: usize,
    pub(crate) ready_match_buckets: usize,
}

pub(crate) fn key_of(unit: dotaoss_proto::EntityId) -> InstanceKey {
    InstanceKey {
        slot: unit.index(),
        generation: unit.generation(),
    }
}

/// How a body is painted by the particle of a status effect, but for the pictures.
fn status_draw(look: &StatusLook) -> StatusDraw {
    const DETAIL_MODES: [StatusDetail; 6] = [
        StatusDetail::None,
        StatusDetail::Add,
        StatusDetail::AddSelfIllum,
        StatusDetail::Mod2x,
        StatusDetail::Multiply,
        StatusDetail::Crossfade,
    ];
    let mode = DETAIL_MODES.get(look.detail_mode as usize);
    StatusDraw {
        warp: None,
        warp_weight: look.warp_weight,
        detail: None,
        detail_mode: mode.copied().unwrap_or_default(),
        detail_weight: look.detail_weight,
        detail_scale: look.detail_scale,
        detail_turn: look.detail_turn.max(0.0).to_radians(),
        rim: look.rim.to_array(),
        rim_scale: look.rim_scale,
        specular: look.specular.to_array(),
        specular_scale: look.specular_scale,
        specular_exponent: look.specular_exponent,
        ambient: look.ambient,
        environment: look.environment,
        least_specular: look.least_specular,
        least_exponent: look.least_exponent,
        least_metal: look.least_metal,
        least_self_illum: look.least_self_illum,
        least_diffuse_warp: look.least_diffuse_warp,
        least_untinted: look.least_untinted,
    }
}

/// A body, the status effect that paints it, and how.
pub(crate) type Paint<'a> = (InstanceKey, &'a str, SystemPaint, StatusDraw);

fn actor_model_identity(graph: [u8; 32], link: Link<Model>, skin: u16) -> Identity {
    let mut buf = [0u8; 18];
    buf[..16].copy_from_slice(&link.digest());
    buf[16..].copy_from_slice(&skin.to_le_bytes());
    Identity::in_pack(b"actor.model.", graph, &buf)
}

impl Presenter {
    fn collect_consumed_texture_slots(
        client: &Client,
        scene: &GpuScene,
        (pack, assets): (&Pack, &Assets),
        ready_match_buckets: &[BucketId],
        mat_tex_slots: &BTreeSet<usize>,
        newly_consumed: &mut BTreeSet<usize>,
    ) {
        let graph = pack.graph();
        let mut pending_overlay_tex: BTreeSet<Link<Texture>> = BTreeSet::new();
        let mut uploaded_overlay_tex: BTreeSet<Link<Texture>> = BTreeSet::new();
        for (idx, entry) in client.overlay_page_entries().iter().enumerate() {
            if let OverlayPageSource::Pack(link) = entry {
                if scene.uploaded_overlay_slots.contains(&idx) {
                    uploaded_overlay_tex.insert(*link);
                } else {
                    pending_overlay_tex.insert(*link);
                }
            }
        }
        let mut pending_particle_tex: BTreeSet<Link<Texture>> = BTreeSet::new();
        for &link in client.particle_texture_links() {
            if !scene.is_page_settled(link) {
                pending_particle_tex.insert(link);
            }
        }
        for &bid in ready_match_buckets {
            let spec = &pack.buckets()[bid.index()];
            for slot in spec.slot_start as usize..spec.slot_end as usize {
                if !assets.has_blob(slot) {
                    continue;
                }
                let Some(id) = pack.entry_id(slot) else {
                    continue;
                };
                if id.kind() != Kind::Texture {
                    continue;
                }
                let link = Link::<Texture>::from_digest(id.digest());
                if pending_overlay_tex.contains(&link)
                    || pending_particle_tex.contains(&link)
                    || client.status_pictures().contains(&link)
                {
                    continue;
                }
                let gpu_ready = if mat_tex_slots.contains(&slot) {
                    scene.renderer.has_pack_texture_resident(graph, link)
                } else {
                    scene.renderer.has_pack_texture_resident(graph, link)
                        || scene.renderer.has_pack_env_or_sky_resident(graph, link)
                        || scene.particle_pages.contains_key(&link)
                        || scene.portrait_bg_pages.contains_key(&link)
                        || uploaded_overlay_tex.contains(&link)
                };
                if gpu_ready {
                    newly_consumed.insert(slot);
                }
            }
        }
    }

    fn collect_consumed_model_slots(
        client: &Client,
        scene: &GpuScene,
        (pack, assets): (&Pack, &Assets),
        ready_match_set: &BTreeSet<BucketId>,
        newly_consumed: &mut BTreeSet<usize>,
    ) {
        let app = client.session().app();
        let built_rigs: BTreeMap<_, _> = client.cast().ordered_rigs().collect();
        let mut unbuilt_model_slots: BTreeSet<usize> = BTreeSet::new();
        if let Some(desc) = app.boot_descriptor() {
            for entry in &desc.appearances {
                let rig = dotaoss_proto::UnitTemplateId::of_key(&entry.name)
                    .and_then(|tpl| built_rigs.get(&tpl).copied())
                    .or_else(|| client.cast().prop_rig(&entry.name));
                if let Some(rig) = rig {
                    if !scene.actor_models.contains_key(&(rig.model, rig.skin))
                        && let Some(mslot) = pack.lookup(rig.model.id())
                    {
                        unbuilt_model_slots.insert(mslot);
                    }
                    for w in &rig.wearables {
                        if !scene.actor_models.contains_key(&(w.model, w.skin))
                            && let Some(mslot) = pack.lookup(w.model.id())
                        {
                            unbuilt_model_slots.insert(mslot);
                        }
                    }
                }
                // Protect every Model referenced by unbuilt appearances or alternate visual forms
                // (`Appearance::changes`) not yet admitted to `actor_models`.
                if let Some(app_slot) = pack.lookup(entry.appearance.id()) {
                    for &r in pack.entry_refs(app_slot).unwrap_or(&[]) {
                        if r.kind() == Kind::Model
                            && let Some(mslot) = pack.lookup(r)
                        {
                            let mlink = Link::<Model>::from_digest(r.digest());
                            let admitted = rig.is_some()
                                && scene.actor_models.keys().any(|&(m, _)| m == mlink);
                            if !admitted {
                                unbuilt_model_slots.insert(mslot);
                            }
                        }
                    }
                }
            }
        }
        let awaited = Self::models_asked_for_at_any_time(client, scene, (pack, assets));
        unbuilt_model_slots.extend(awaited.filter_map(|model| pack.lookup(model.id())));
        let actors = scene.actor_models.keys().map(|&(model, _)| model);
        for model_link in actors.chain(scene.ambient_models.keys().map(|kind| kind.model)) {
            if let Some(slot) = pack.lookup(model_link.id())
                && !unbuilt_model_slots.contains(&slot)
                && assets.has_blob(slot)
                && let Some(bid) = pack.entry_bucket(slot)
                && ready_match_set.contains(&bid)
            {
                newly_consumed.insert(slot);
            }
        }
    }

    /// What may be put on the GPU later in the match, for which its files have to stay.
    fn models_asked_for_at_any_time<'a>(
        client: &'a Client,
        scene: &'a GpuScene,
        (pack, assets): (&'a Pack, &'a Assets),
    ) -> impl Iterator<Item = Link<Model>> + 'a {
        // A form may be of a model that others have, and be asked for by any unit.
        let forms = client.cast().forms().all().filter_map(move |form| {
            let AssetState::Ready(form) = assets.get(pack.key(form.appearance)?) else {
                return None;
            };
            Some(form.base.model)
        });
        // A particle may ask for any skin of its model.
        let of_effects = client.particle_models().iter().map(|model| model.link);
        let ambient = client.ambient().kinds().map(|(kind, _)| kind);
        forms
            .chain(of_effects)
            .chain(unbuilt(ambient, &scene.ambient_models))
    }

    fn collect_consumed_match_slots(
        &mut self,
        pending_match_overlays: usize,
    ) -> Option<(Vec<usize>, Vec<BucketId>, bool)> {
        let is_release_role = |role: BucketRole| {
            matches!(
                role,
                BucketRole::Menu
                    | BucketRole::Scene
                    | BucketRole::HudIcons
                    | BucketRole::Settings
                    | BucketRole::MatchCore
                    | BucketRole::MapCommon
                    | BucketRole::MapDemo
                    | BucketRole::MapDota
                    | BucketRole::UnitsCommon
                    | BucketRole::UnitsRoshan
                    | BucketRole::UnitsLane
                    | BucketRole::UnitsNeutrals
                    | BucketRole::UnitsExtras
                    | BucketRole::Hero
                    | BucketRole::HeroShared
                    | BucketRole::Item
            )
        };

        let scene = self.scene.as_mut()?;
        let app = self.client.session().app();
        let (pack, assets) = (app.pack()?, app.assets()?);
        let has_pending_repacks = assets.has_pending_repacks();
        let graph = pack.graph();
        let ready_match_buckets: Vec<BucketId> = pack
            .buckets()
            .iter()
            .enumerate()
            .filter_map(|(i, spec)| {
                let bid = BucketId(i as u16);
                (is_release_role(spec.role) && assets.is_bucket_ready(bid)).then_some(bid)
            })
            .collect();
        let watermark = BlobReleaseWatermark {
            world_admitted: scene.world_admitted,
            resident_pages: scene.renderer.resident_page_count(),
            particle_pages: scene.particle_pages.len(),
            uploaded_overlays: scene.uploaded_overlay_slots.len(),
            actor_models: scene.actor_models.len(),
            ambient_models: scene.ambient_models.len(),
            cached_graphs: self.client.cached_sequence_graph_count(),
            pending_match_overlays,
            ready_match_buckets: ready_match_buckets.len(),
        };
        if scene.last_release_watermark == Some(watermark) {
            return has_pending_repacks.then(|| (Vec::new(), Vec::new(), true));
        }
        scene.last_release_watermark = Some(watermark);

        // Cache every Texture slot referenced by any 3D Material once per pack graph.
        if scene
            .material_texture_slots
            .as_ref()
            .is_none_or(|(g, _)| *g != graph)
        {
            let mut set = BTreeSet::new();
            for slot in 0..pack.entry_count() {
                if pack
                    .entry_id(slot)
                    .is_some_and(|id| id.kind() == Kind::Material)
                {
                    for &r in pack.entry_refs(slot).unwrap_or(&[]) {
                        if r.kind() == Kind::Texture
                            && let Some(tslot) = pack.lookup(r)
                        {
                            set.insert(tslot);
                        }
                    }
                }
            }
            scene.material_texture_slots = Some((graph, set));
        }
        let mat_tex_slots = &scene
            .material_texture_slots
            .as_ref()
            .expect("material_texture_slots initialized")
            .1;
        let ready_match_set: BTreeSet<BucketId> = ready_match_buckets.iter().copied().collect();
        let mut newly_consumed: BTreeSet<usize> = BTreeSet::new();
        let try_mark = |slot: usize, out: &mut BTreeSet<usize>| {
            if assets.has_blob(slot)
                && let Some(bid) = pack.entry_bucket(slot)
                && ready_match_set.contains(&bid)
            {
                out.insert(slot);
            }
        };

        // (a) WorldChunks & prop parts of admitted Worlds.
        for slot in scene.world_part_slots(pack, assets) {
            try_mark(slot, &mut newly_consumed);
        }

        // (b) GPU-resident Textures not pending in overlay/particle queues.
        Self::collect_consumed_texture_slots(
            &self.client,
            scene,
            (pack, assets),
            &ready_match_buckets,
            mat_tex_slots,
            &mut newly_consumed,
        );

        // (c) SourceModels whose SequenceGraph is already cached.
        for source_link in self.client.cached_sequence_graph_sources() {
            if let Some(slot) = pack.lookup(source_link.id()) {
                try_mark(slot, &mut newly_consumed);
            }
        }

        // (d) Admitted Models not referenced by any unbuilt appearance/form.
        Self::collect_consumed_model_slots(
            &self.client,
            scene,
            (pack, assets),
            &ready_match_set,
            &mut newly_consumed,
        );

        if newly_consumed.is_empty() && !has_pending_repacks {
            return None;
        }
        let touched: Vec<BucketId> = newly_consumed
            .iter()
            .filter_map(|&slot| pack.entry_bucket(slot))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Some((
            newly_consumed.into_iter().collect::<Vec<_>>(),
            touched,
            has_pending_repacks,
        ))
    }

    pub(crate) fn release_consumed_match_blobs(&mut self, at: Instant) {
        const MAX_BLOB_REPACK_BYTES_PER_FRAME: usize = 16 << 20;

        let pending_match_overlays = self.drain_deferred_match_overlays();
        let Some((consumed_slots, touched_buckets, has_pending_repacks)) =
            self.collect_consumed_match_slots(pending_match_overlays)
        else {
            return;
        };
        if !consumed_slots.is_empty() || has_pending_repacks {
            let _ = self.client.release_consumed_blobs(
                at,
                consumed_slots,
                touched_buckets,
                MAX_BLOB_REPACK_BYTES_PER_FRAME,
            );
        }
    }
}

impl GpuScene {
    pub(crate) fn admit_actor_model(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        link: Link<Model>,
        skin: u16,
        is_hero: bool,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        let map_key = (link, skin);
        if self.actor_models.contains_key(&map_key) || self.has_failed(link, skin) {
            return Ok(false);
        }
        let capacity = actor_pool_capacity(is_hero);
        let spec = ModelPoolSpec {
            identity: actor_model_identity(pack.graph(), link, skin),
            link,
            material: None,
            is_faint: false,
            skin,
            mask: None,
            capacity,
        };
        match self.admit_model(pack, assets, spec, residency_failures)? {
            ModelAdmission::Pending => Ok(false),
            ModelAdmission::Refused(room) => {
                if self.refused_actors.refuse(map_key, room) {
                    let model = link;
                    tracing::warn!(
                        ?model,
                        skin,
                        room,
                        "no room for a model, its units stay unseen"
                    );
                }
                Ok(false)
            }
            ModelAdmission::Broken => {
                self.refused_actors.give_up(map_key);
                tracing::warn!(model = ?link, skin, "a model is broken, its units stay unseen");
                Ok(false)
            }
            ModelAdmission::Empty => {
                self.refused_actors.give_up(map_key);
                Ok(false)
            }
            ModelAdmission::Resident(resident_id) => {
                self.refused_actors.forget(&map_key);
                self.actor_models.insert(map_key, resident_id);
                self.actor_pool_caps.insert(resident_id, capacity);
                Ok(true)
            }
        }
    }

    pub(crate) fn admit_model(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        spec: ModelPoolSpec,
        residency_failures: &mut u64,
    ) -> Result<ModelAdmission, PresentError> {
        let Some(asset_key) = pack.key(spec.link) else {
            return Ok(ModelAdmission::Pending);
        };
        let AssetState::Ready(model) = assets.get(asset_key) else {
            return Ok(ModelAdmission::Pending);
        };
        let is_dressed = spec.material.is_none_or(|link| {
            let key = pack.key(link);
            key.is_some_and(|key| assets.is_closure_resolved(pack, key))
        });
        if !is_dressed || !assets.is_closure_resolved(pack, asset_key) {
            return Ok(ModelAdmission::Pending);
        }
        let Some(lod) = model.levels().next() else {
            return Ok(ModelAdmission::Pending);
        };
        let mask = spec.mask.unwrap_or(model.default_mask);
        if model
            .visible(lod, mask)
            .all(|mesh| mesh.primitives.is_empty())
        {
            return Ok(ModelAdmission::Empty);
        }
        let avail = self.renderer.available_budget();
        let staging_bytes = UPLOAD_STAGING_BYTES.min(avail.remaining_payload_bytes as usize);
        let mut upload = Upload::new(pack, assets, staging_bytes);
        if avail.remaining_buckets == 0 || staging_bytes == 0 {
            *residency_failures = residency_failures.saturating_add(1);
            return Ok(ModelAdmission::Refused(avail.remaining_payload_bytes));
        }
        let staged = upload.model_for_renderer(
            &self.renderer,
            model,
            lod,
            mask,
            Dress {
                skin: usize::from(spec.skin),
                material: spec.material,
                is_faint: spec.is_faint,
            },
            spec.capacity as u32,
        );
        if let Err(err) = staged {
            *residency_failures = residency_failures.saturating_add(1);
            return Ok(ModelAdmission::refused_by(
                &err,
                avail.remaining_payload_bytes,
            ));
        }
        match upload.admit_into(
            &mut self.renderer,
            &mut self.projection,
            &gpu::limits(),
            &[spec.identity],
        ) {
            Ok(mapped) => Ok(mapped
                .first()
                .map_or(ModelAdmission::Pending, |&id| ModelAdmission::Resident(id))),
            Err(err) if is_recoverable_residency_error(&err) => {
                *residency_failures = residency_failures.saturating_add(1);
                Ok(ModelAdmission::refused_by(&err, self.room()))
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Move the face of every actor that speaks, and rest those that have stopped. Returns how many
    /// did not fit their model. Those rest as well, for a frame is worth more than a face.
    pub(crate) fn move_faces<'a>(
        &mut self,
        actors: impl Iterator<Item = &'a ActorDraw>,
    ) -> Result<u64, PresentError> {
        let before = std::mem::take(&mut self.speaking);
        let mut refused = 0;
        for actor in actors.filter(|actor| !actor.face.is_empty()) {
            let DrawKey {
                instance_key, part, ..
            } = actor.draw_key;
            let instance =
                self.projection
                    .instance_id_for_part(actor.offscreen, instance_key, part);
            if let Some(id) = instance {
                match self.renderer.set_face(id, &actor.face) {
                    Ok(()) => self.speaking.push(id),
                    Err(gemdota_render::Error::Invalid(_)) => refused += 1,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        for id in before {
            if !self.speaking.contains(&id) {
                match self.renderer.set_face(id, &[]) {
                    // Whoever left takes its face along.
                    Ok(()) | Err(gemdota_render::Error::Instance(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(refused)
    }

    /// Has the bodies of units painted as the status effects of the last dispatch paint them. Returns
    /// the number of the look of each unit that has one.
    pub(crate) fn show_paints(
        &mut self,
        client: &Client,
    ) -> Result<BTreeMap<InstanceKey, u16>, PresentError> {
        let app = client.session().app();
        let (Some(pack), Some(assets)) = (app.pack(), app.assets()) else {
            return Ok(BTreeMap::new());
        };
        let mut looks = Vec::new();
        let mut numbers = BTreeMap::new();
        for (bearer, _, paint, mut draw) in self.find_paints(client) {
            let pictures = [
                (StatusPicture::Warp, paint.warp, &mut draw.warp),
                (StatusPicture::Detail, paint.detail, &mut draw.detail),
            ];
            for (of, link, shown) in pictures {
                if let Some(link) = link {
                    *shown = self.admit_status_picture(pack, assets, of, link)?;
                }
            }
            numbers.insert(bearer, looks.len() as u16);
            looks.push(draw);
        }
        self.renderer.set_status_looks(&looks);
        Ok(numbers)
    }

    /// What paints each unit, without its pictures: the effect, and how. Of all that does only the
    /// foremost shows.
    pub(crate) fn find_paints<'a>(&self, client: &'a Client) -> Vec<Paint<'a>> {
        type Foremost<'a> = ((bool, bool, i64), &'a str, SystemPaint, StatusDraw);
        let mut foremost: BTreeMap<InstanceKey, Foremost<'_>> = BTreeMap::new();
        for live in self.live_particles.paints() {
            let mut effects = client.live_effects();
            let effect = effects.find(|effect| effect.start.id == live.key.effect);
            let Some((effect, (bearer, rank))) = effect.and_then(|one| Some((one, one.worn_by()?)))
            else {
                continue;
            };
            let place = (live.key.system, live.key.renderer);
            let mut paints = effect.tree.paints.iter();
            let paint = paints.find(|paint| (paint.system, paint.renderer) == place);
            let Some(paint) = paint else {
                continue;
            };
            let draw = status_draw(&live.look);
            let key = key_of(bearer);
            if foremost
                .get(&key)
                .is_none_or(|(before, ..)| *before <= rank)
            {
                foremost.insert(key, (rank, &effect.tree.definition.path, *paint, draw));
            }
        }
        let shown = foremost.into_iter().take(MAX_STATUS_LOOKS);
        let shown = shown.map(|(key, (_, effect, paint, draw))| (key, effect, paint, draw));
        shown.collect()
    }

    /// The key of a picture of a status effect, once it is on the GPU.
    fn admit_status_picture(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        of: StatusPicture,
        link: Link<Texture>,
    ) -> Result<Option<ResidencyKey>, PresentError> {
        let key = pack_texture_residency_key(pack.graph(), link);
        if self.renderer.has_status_picture(of, key) {
            return Ok(Some(key));
        }
        // One that is still on its way is asked for again in the next frame.
        let Ok((page, is_packed)) = status_page(pack, assets, link) else {
            return Ok(None);
        };
        let page = (&page, is_packed);
        let is_there = self.renderer.admit_status_picture(of, key, page)?;
        Ok(is_there.then_some(key))
    }
}
