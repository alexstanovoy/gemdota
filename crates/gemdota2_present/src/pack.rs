//! Runtime hydration of terrain, Panorama HUD, audio, and particles directly from
//! a mounted `gemdota2_assets::Pack` + `Assets` + verified `Descriptor` (zero disk I/O).
use bota_proto::{AbilityId, HeroId, ItemId};
use gemdota2_assets::{
    AssetState, Assets, Census, Descriptor, HeightField, Link, MapFrame, Pack, SourcePanorama,
    SourceParticle, SourceSound, Texture, World,
    texture::{Class, Packing, Role},
    world::WorldLighting,
};
use gemdota2_audio::{
    Bindings, Catalog, Clip, Cooker, Epoch as AudioEpoch, Media, Perspective as AudioPerspective,
    Routing, Seed,
};
use gemdota2_engine::api::{Instant, MatchHud, PaintRegion, Soundtrack, TickRate};
use gemdota2_particles::{
    ControlPoints, CpIndex, CpuParticleSim, GameTime as FxTime, Quat, Start as FxStart,
    Vec3 as FxVec3,
    bridge::{self, AssetId, AssetKind, Decoded, Resources},
    gpu::{Particle, State as FxGpuState},
};
use gemdota2_render::{Blend, PageId, Upload, particles::SpriteDraw};
use gemdota2_ui::{
    DocumentId, Fonts, Image as UiImage, LayoutIndex, Locale, Stock, TextureId, UiTime, Viewport,
    draw::{DrawList, Source as DrawSource},
    hud::Hud,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

const MAX_ACTIVE_EFFECTS: usize = 48;

/// Diagnostic summary of subsystems hydrated from the mounted pack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MountStats {
    pub has_pack: bool,
    pub census: Census,
    pub has_world: bool,
    pub has_terrain_grid: bool,
    pub actor_count: usize,
    pub has_hud: bool,
    pub has_audio: bool,
    pub particle_defs: usize,
    pub active_particles: usize,
}

/// Derived presentation caches watching `ClientApp::residency_version()`.
/// Pack/asset residency itself lives exclusively in `engine::assets::Resources`.
#[derive(Default)]
pub(crate) struct Hydrated {
    pub last_residency_version: u64,
    pub keys_hydrated: bool,
    pub terrain_hydrated: bool,
    pub hud_hydrated: bool,
    pub audio_hydrated: bool,
    pub particles_hydrated: bool,
    pub hud_image_links: BTreeMap<String, Link<Texture>>,
    pub hud_texture_links: Vec<Link<Texture>>,
    pub particle_textures: BTreeSet<Link<Texture>>,
}

pub(crate) fn ready_world<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a World> {
    let key = descriptor
        .and_then(|d| d.map_world)
        .and_then(|link| pack.key(link))
        .or_else(|| pack.keys::<World>().next())?;
    match assets.get(key) {
        AssetState::Ready(world) => Some(world),
        _ => None,
    }
}

pub(crate) fn ready_water_flow(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<Link<Texture>> {
    let link = descriptor?.water_flow?;
    let key = pack.key(link)?;
    matches!(assets.get(key), AssetState::Ready(_)).then_some(link)
}

pub(crate) fn ready_lighting<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a WorldLighting> {
    ready_world(pack, assets, descriptor)?.lighting.as_ref()
}

pub(crate) fn ready_map_frame(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<MapFrame> {
    descriptor
        .and_then(|d| d.map_frame)
        .or_else(|| ready_world(pack, assets, descriptor)?.map_frame)
}

pub(crate) fn ready_heightfield<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a HeightField> {
    ready_world(pack, assets, descriptor)?.heightfield.as_ref()
}

/// Normalize a Panorama image URI (`s2r://`, `file://`, `{images}/...png`) to its cooked `.vtex_c` path.
pub(crate) fn panorama_image_path(path: &str) -> String {
    let path = path
        .strip_prefix("s2r://")
        .or_else(|| path.strip_prefix("file://"))
        .unwrap_or(path);
    let path =
        path.replacen("{images}/", "panorama/images/", 1)
            .replacen("{resources}/", "panorama/", 1);
    let stem = path.trim_end_matches("_c");
    match stem.rsplit_once('.') {
        Some((base, ext @ ("png" | "psd" | "tga" | "jpg"))) => format!("{base}_{ext}.vtex_c"),
        _ => format!("{stem}_c"),
    }
}

fn read_panorama_entry(pack: &Pack, assets: &Assets, path: &str) -> Option<Vec<u8>> {
    if let Ok(link) = Link::<SourcePanorama>::panorama_file(path)
        && let Some(key) = pack.key(link)
        && let AssetState::Ready(src) = assets.get(key)
    {
        return Some(src.bytes.clone());
    }
    if let Ok(link) = Link::<SourcePanorama>::panorama(path)
        && let Some(key) = pack.key(link)
        && let AssetState::Ready(src) = assets.get(key)
    {
        return Some(src.bytes.clone());
    }
    None
}

fn read_sound_entry(pack: &Pack, assets: &Assets, path: &str) -> Result<Vec<u8>, String> {
    if let Ok(link) = Link::<SourceSound>::sound_file(path)
        && let Some(key) = pack.key(link)
        && let AssetState::Ready(src) = assets.get(key)
    {
        return Ok(src.bytes.clone());
    }
    if let Ok(link) = Link::<SourceSound>::sound(path)
        && let Some(key) = pack.key(link)
        && let AssetState::Ready(src) = assets.get(key)
    {
        return Ok(src.bytes.clone());
    }
    Err(format!("missing pack sound resource {path}"))
}

/// Mounted Panorama HUD plus its resolved texture link tables.
pub(crate) struct BuiltHud {
    pub hud: MatchHud,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount the stock Panorama HUD from cooked pack entries (layouts, stylesheets,
/// OpenType fonts, localization tables, cooked `ShopCatalog`, and `HudArt`).
pub(crate) fn build_hud_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    viewport: [u32; 2],
    at: Instant,
) -> Option<BuiltHud> {
    if desc.hud_layouts.is_empty() || desc.fonts.is_empty() {
        return None;
    }
    // Wait until all descriptor layouts & fonts are resident (or explicitly Missing).
    let mut index = LayoutIndex::default();
    let mut observed = 0usize;
    for path in &desc.hud_layouts {
        let link = Link::<SourcePanorama>::panorama(path).ok()?;
        let key = pack.key(link)?;
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => continue,
            AssetState::Ready(src) => {
                if let Ok(layout) = heatel::panorama::read_layout(&src.bytes)
                    && index.observe(path, &layout).is_ok()
                {
                    observed += 1;
                }
            }
        }
    }
    if observed == 0 {
        return None;
    }

    let mut fonts = Fonts::default();
    let mut loaded_fonts = 0usize;
    for path in &desc.fonts {
        let link = Link::<SourcePanorama>::panorama_file(path).ok()?;
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => continue,
            AssetState::Ready(src) => {
                if fonts.add_opentype(src.bytes.clone().into()).is_ok() {
                    loaded_fonts += 1;
                }
            }
        }
    }
    if loaded_fonts == 0 {
        return None;
    }

    let mut locale = Locale::new("en");
    let mut loc_ready = Vec::new();
    for path in &desc.locales {
        if let Ok(link) = Link::<SourcePanorama>::panorama_file(path)
            && let Some(key) = pack.key(link)
        {
            match assets.get(key) {
                AssetState::Pending => return None,
                AssetState::Missing(_) => continue,
                AssetState::Ready(_) => loc_ready.push(path.clone()),
            }
        }
    }
    if !loc_ready.is_empty()
        && locale
            .load_tables("english", loc_ready, |p| {
                read_panorama_entry(pack, assets, p)
            })
            .is_err()
    {
        // Partial or malformed localization tables fall back to token keys.
    }

    // Resolve resident portraits, icons, and minimap texture directly from the cooked `HudArt` index.
    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| -> Option<UiImage> {
        if let Some(&(id, display)) = seen_links.get(&link) {
            return UiImage::loaded(id, display);
        }
        let key = pack.key(link)?;
        let AssetState::Ready(tex) = assets.get(key) else {
            return None;
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        texture_links.push(link);
        let id = TextureId::new(texture_links.len() as u32)?;
        seen_links.insert(link, (id, display));
        UiImage::loaded(id, display)
    };

    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hud_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.heroes {
        let id = HeroId(entry.hero_id);
        if let Some(link) = entry.portrait
            && let Some(img) = register_texture(link)
        {
            hero_portraits.insert(id, img);
        }
        if let Some(link) = entry.selection_portrait
            && let Some(img) = register_texture(link)
        {
            hud_portraits.insert(id, img);
        }
        if let Some(link) = entry.minimap_icon
            && let Some(img) = register_texture(link)
        {
            minimap_icons.insert(id, img);
        }
    }

    let mut ability_icons: BTreeMap<AbilityId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.abilities {
        if let Some(img) = register_texture(entry.texture) {
            ability_icons.insert(AbilityId(entry.id), img);
        }
    }

    let mut item_icons: BTreeMap<ItemId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.items {
        if let Some(img) = register_texture(entry.texture) {
            item_icons.insert(ItemId(entry.id), img);
        }
    }

    let minimap = desc.hud_art.minimap.and_then(&mut register_texture);

    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let fonts = Arc::new(fonts);
    let locale = Arc::new(locale);
    let make_stock = || {
        Stock::new(
            DocumentId::new(1).expect("nonzero doc id"),
            vp,
            ui_time,
            &index,
            Arc::clone(&fonts),
            Arc::clone(&locale),
            |p| read_panorama_entry(pack, assets, p),
        )
    };
    let mut match_hud = if !desc.shop_catalog.categories.is_empty() {
        MatchHud::with_shop(make_stock(), 6, 8, &desc.shop_catalog, |id| {
            item_icons.get(&id).cloned()
        })
        .or_else(|_| Hud::with_history(make_stock(), 6, &[], 8).map(MatchHud::new))
        .ok()?
    } else {
        MatchHud::new(Hud::with_history(make_stock(), 6, &[], 8).ok()?)
    };

    let map_bounds = ready_map_frame(pack, assets, Some(desc)).map(|f| f.minimap_bounds);
    match_hud.set_art(hero_portraits, ability_icons, minimap);
    match_hud.set_extra_art(hud_portraits, minimap_icons, item_icons, map_bounds);

    // Record every Stock(...) image referenced by layouts, CSS, opacity masks, and hidden tooltips,
    // and register each texture's natural display dimensions for aspect-preserving CSS sizing.
    let mut image_links = BTreeMap::new();
    for raw in match_hud.stock_image_paths() {
        register_stock_image_link(pack, assets, &raw, &mut image_links, &mut match_hud);
    }
    collect_stock_image_links(
        pack,
        assets,
        &match_hud.ui().draw_list(),
        &mut image_links,
        Some(&mut match_hud),
    );

    Some(BuiltHud {
        hud: match_hud,
        texture_links,
        image_links,
    })
}

fn register_stock_image_link(
    pack: &Pack,
    assets: &Assets,
    raw: &str,
    out: &mut BTreeMap<String, Link<Texture>>,
    hud: &mut MatchHud,
) {
    let norm = panorama_image_path(raw);
    if let Ok(link) = Link::<Texture>::interface_texture(&norm)
        && let Some(key) = pack.key(link)
        && let AssetState::Ready(tex) = assets.get(key)
    {
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        hud.register_image_size(raw, display);
        hud.register_image_size(&norm, display);
        out.entry(norm).or_insert(link);
    }
}

pub(crate) fn collect_stock_image_links(
    pack: &Pack,
    assets: &Assets,
    list: &DrawList,
    out: &mut BTreeMap<String, Link<Texture>>,
    mut hud: Option<&mut MatchHud>,
) {
    let mut record = |raw: &str| {
        let norm = panorama_image_path(raw);
        if let Ok(link) = Link::<Texture>::interface_texture(&norm)
            && let Some(key) = pack.key(link)
            && let AssetState::Ready(tex) = assets.get(key)
        {
            if let Some(h) = hud.as_deref_mut() {
                let display = tex
                    .display()
                    .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
                h.register_image_size(raw, display);
                h.register_image_size(&norm, display);
            }
            out.entry(norm).or_insert(link);
        }
    };
    for quad in list.quads() {
        if let DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) = &quad.source {
            record(raw);
        }
        if let Some((mask_path, _, _)) = &quad.opacity_mask {
            record(mask_path);
        }
    }
}

/// Bind indexed `HudArt` texture links onto isolated overlay pages (`OverlayPageId(1..)`)
/// preserving 1-based `TextureId` order.
pub(crate) fn bind_hud_texture_regions(
    upload: &mut Upload<'_>,
    links: &[Link<Texture>],
) -> Vec<Option<PaintRegion>> {
    links
        .iter()
        .map(|&link| {
            upload.overlay_image(link).ok().map(|(image, packing)| {
                let ycocg = matches!(packing, Packing::YCoCg);
                PaintRegion::full(image.page.get(), image.layer, ycocg)
            })
        })
        .collect()
}

/// Bind resident stock HUD texture links onto isolated overlay pages (`OverlayPageId(1..)`)
/// and return `PaintRegion`s.
pub(crate) fn bind_hud_regions(
    upload: &mut Upload<'_>,
    image_links: &BTreeMap<String, Link<Texture>>,
) -> BTreeMap<String, PaintRegion> {
    let mut regions = BTreeMap::new();
    for (path, &link) in image_links {
        if let Ok((image, packing)) = upload.overlay_image(link) {
            let ycocg = matches!(packing, Packing::YCoCg);
            regions.insert(
                path.clone(),
                PaintRegion::full(image.page.get(), image.layer, ycocg),
            );
        }
    }
    regions
}

pub(crate) struct AudioInit {
    pub rate: TickRate,
    pub epoch: AudioEpoch,
    pub perspective: AudioPerspective,
    pub seed: Seed,
    pub game_tick: i64,
}

/// Hydrate `Routing`, `Catalog`, `Media`, and `Soundtrack` strictly from a mounted pack.
pub(crate) fn build_audio_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    init: AudioInit,
) -> Option<(Arc<Routing>, Media, Soundtrack)> {
    let mixers_path = desc.sound_mixers.as_deref()?;
    let mixers_bytes = read_sound_entry(pack, assets, mixers_path).ok()?;
    let vmix_bytes = desc
        .sound_vmix
        .as_deref()
        .and_then(|p| read_sound_entry(pack, assets, p).ok());
    let routing = Routing::read(&mixers_bytes, vmix_bytes.as_deref()).ok()?;

    let mut read = |path: &str| read_sound_entry(pack, assets, path);
    let mut cooker = Cooker::default();
    for manifest in &desc.sound_manifests {
        if cooker.load(&mut read, manifest).is_err() {
            continue;
        }
    }
    for hero in &desc.hero_scripts {
        if cooker.npc(&mut read, &hero.path, &hero.name).is_err() {
            continue;
        }
    }

    let mut bindings = Bindings::read(&mut read).ok()?;
    bindings.resolve(&cooker);

    let known_events: BTreeSet<String> = cooker.graph.event_names().map(str::to_owned).collect();
    // Collect ability cast events that resolved in this pack's sound graph.
    let mut bound_abilities = Vec::new();
    let mut event_names = BTreeSet::new();
    for def in &bota_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if let Some(ab_def) = bota_core::ability_def(ab) {
                let mut found = false;
                for name in bindings.events(gemdota2_audio::Trigger::AbilityCast, ab_def.key) {
                    if known_events.contains(name) {
                        event_names.insert(name.to_owned());
                        found = true;
                    }
                }
                if found && !bound_abilities.contains(&ab) {
                    bound_abilities.push(ab);
                }
            }
        }
    }
    if event_names.is_empty() {
        return None;
    }

    let roots: Vec<&str> = event_names.iter().map(String::as_str).collect();
    let catalog = Arc::new(Catalog::compile(&cooker.graph, routing, roots).ok()?);
    let shared_routing = catalog.routing().clone();
    let mut media = Media::new(64 << 20);
    for clip_id in catalog.clips() {
        if let Ok(bytes) = read_sound_entry(pack, assets, catalog.path(clip_id))
            && let Ok(clip) = Clip::decode(&bytes)
            && media.insert(clip_id, clip).is_err()
        {
            break;
        }
    }

    let mut soundtrack = Soundtrack::new(
        catalog,
        init.epoch,
        init.perspective,
        init.seed,
        init.rate,
        init.game_tick,
    );
    soundtrack.bind_casts(&bindings, &bound_abilities).ok()?;
    Some((shared_routing, media, soundtrack))
}

/// Particle resource bridge reading strictly from a mounted `Pack` + `Assets`.
struct PackParticleResources<'a> {
    pack: &'a Pack,
    assets: &'a Assets,
    table: RefCell<Vec<String>>,
}

impl Resources for PackParticleResources<'_> {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let link = Link::<SourceParticle>::source_particle(path).map_err(|e| e.to_string())?;
        let key = self
            .pack
            .key(link)
            .ok_or_else(|| format!("unknown particle {path}"))?;
        let AssetState::Ready(src) = self.assets.get(key) else {
            return Err(format!("particle not resident {path}"));
        };
        let resource = heatel::Resource::parse(&src.bytes).map_err(|e| e.to_string())?;
        Decoded::read(&resource).map_err(|e| e.to_string())
    }

    fn resolve(&self, _kind: AssetKind, path: &str) -> Option<AssetId> {
        let link = Link::<Texture>::texture(path, Class::Hero, Role::Colour).ok()?;
        let key = self.pack.key(link)?;
        if !matches!(self.assets.get(key), AssetState::Ready(_)) {
            return None;
        }
        let mut table = self.table.borrow_mut();
        let idx = table.iter().position(|p| p == path).unwrap_or_else(|| {
            table.push(path.to_owned());
            table.len() - 1
        });
        AssetId::new(idx as u32 + 1)
    }

    fn sequence_frames(&self, path: &str) -> Option<Vec<u32>> {
        let link = Link::<Texture>::texture(path, Class::Hero, Role::Colour).ok()?;
        let key = self.pack.key(link)?;
        let AssetState::Ready(tex) = self.assets.get(key) else {
            return None;
        };
        Some(
            tex.sequences()
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }
}

struct CompiledParticle {
    definition: Arc<gemdota2_particles::bridge::SystemDefinition>,
}

struct ActiveParticle {
    sim: CpuParticleSim,
    points: ControlPoints,
}

/// CPU-evaluated particle stage wired to cooked `ParticleSet`s in the mounted pack.
#[derive(Default)]
pub(crate) struct ParticleStage {
    compiled: BTreeMap<AbilityId, CompiledParticle>,
    active: VecDeque<ActiveParticle>,
    birth_index: Vec<(u64, usize)>,
}

impl ParticleStage {
    pub fn clear_active(&mut self) {
        self.active.clear();
    }

    pub fn def_count(&self) -> usize {
        self.compiled.len()
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// Compile resident ability `ParticleSet`s from the mounted pack and collect
    /// sprite texture `Link<Texture>`s needed on GPU pages.
    pub fn hydrate(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        desc: &Descriptor,
        textures_out: &mut BTreeSet<Link<Texture>>,
    ) {
        let mut ability_by_key: BTreeMap<&'static str, AbilityId> = BTreeMap::new();
        for def in &bota_core::HEROES {
            for &ab in def.abilities.iter().chain(&def.innate) {
                if let Some(ab_def) = bota_core::ability_def(ab) {
                    ability_by_key.insert(ab_def.key, ab);
                }
            }
        }
        let bridge_res = PackParticleResources {
            pack,
            assets,
            table: RefCell::new(Vec::new()),
        };
        for binding in &desc.ability_particles {
            let Some(&ab_id) = ability_by_key.get(binding.ability.as_str()) else {
                continue;
            };
            if self.compiled.contains_key(&ab_id) {
                continue;
            }
            let Some(set_key) = pack.key(binding.set) else {
                continue;
            };
            let AssetState::Ready(set) = assets.get(set_key) else {
                continue;
            };
            let root_path = binding.path.trim_end_matches("_c");
            if let Ok(program) = bridge::compile(root_path, &bridge_res) {
                for &tex_link in &set.textures {
                    if let Some(key) = pack.key(tex_link)
                        && matches!(assets.get(key), AssetState::Ready(_))
                    {
                        textures_out.insert(tex_link);
                    }
                }
                self.compiled.insert(
                    ab_id,
                    CompiledParticle {
                        definition: program.definition,
                    },
                );
            }
        }
        // Also ensure any sprite texture resolved during bridge::compile is tracked.
        for path in bridge_res.table.borrow().iter() {
            if let Ok(link) = Link::<Texture>::texture(path, Class::Hero, Role::Colour)
                && let Some(key) = pack.key(link)
                && matches!(assets.get(key), AssetState::Ready(_))
            {
                textures_out.insert(link);
            }
        }
    }

    pub fn spawn_ability(&mut self, ability: AbilityId, start: FxStart, origin: [f32; 3]) {
        let Some(entry) = self.compiled.get(&ability) else {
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
        let sim = CpuParticleSim::new(entry.definition.clone(), start, &points);
        self.active.push_back(ActiveParticle { sim, points });
    }

    pub fn collect(
        &mut self,
        game_micros: i64,
        pages: &BTreeMap<Link<Texture>, (PageId, [f32; 4])>,
    ) -> (Vec<Particle>, Vec<SpriteDraw>) {
        let now = FxTime::from_micros(game_micros);
        let mut rows = Vec::new();
        let mut draws = Vec::new();
        let mut state = FxGpuState::default();
        let birth_index = &mut self.birth_index;
        self.active.retain_mut(|item| {
            if item.sim.advance(now, &item.points).is_err() {
                return false;
            }
            let live = item.sim.metrics().live;
            if live == 0 {
                return false;
            }
            item.sim.root().render(|batch| {
                let heatel::particle::Renderer::Sprites(sprite) = &batch.renderer.class else {
                    return;
                };
                let Some(path) = &sprite.look.texture else {
                    return;
                };
                let Ok(link) = Link::<Texture>::texture(path, Class::Hero, Role::Colour) else {
                    return;
                };
                let Some(&(page, uv)) = pages.get(&link) else {
                    return;
                };
                state.capture(batch.system);
                let captured = &state.particles[..batch.particles.len().min(state.particles.len())];
                birth_index.clear();
                birth_index.extend(
                    captured
                        .iter()
                        .enumerate()
                        .map(|(i, p)| (u64::from(p.id[0]) | (u64::from(p.id[1]) << 32), i)),
                );
                birth_index.sort_unstable_by_key(|&(birth, _)| birth);
                let start_len = rows.len();
                for sample in batch.samples() {
                    let Ok(pos) = birth_index.binary_search_by_key(&sample.birth, |&(b, _)| b)
                    else {
                        continue;
                    };
                    let mut row = captured[birth_index[pos].1];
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
                        rows.push(row);
                    }
                }
                let added = (rows.len() - start_len) as u32;
                if added > 0 {
                    let blend = match sprite.look.blend {
                        heatel::particle::Blend::Add | heatel::particle::Blend::BlendAdd => {
                            Blend::Additive
                        }
                        _ => Blend::Alpha,
                    };
                    draws.push(SpriteDraw {
                        page,
                        count: added,
                        blend,
                        uv,
                    });
                }
            });
            true
        });
        (rows, draws)
    }
}

/// Bind particle sprite textures onto GPU pages, preserving sheet UV crop rectangles.
pub(crate) fn bind_particle_pages(
    upload: &mut Upload<'_>,
    pack: &Pack,
    assets: &Assets,
    links: &BTreeSet<Link<Texture>>,
) -> BTreeMap<Link<Texture>, (PageId, [f32; 4])> {
    let mut out = BTreeMap::new();
    for &link in links {
        if let Ok((image, _)) = upload.image(link) {
            let uv = pack
                .key(link)
                .and_then(|key| match assets.get(key) {
                    AssetState::Ready(tex) => tex
                        .sequences()
                        .first()
                        .and_then(|s| s.frames.first())
                        .and_then(|f| f.images.first())
                        .map(|i| i.cropped),
                    _ => None,
                })
                .unwrap_or([0.0, 0.0, 1.0, 1.0]);
            out.insert(link, (image.page, uv));
        }
    }
    out
}
