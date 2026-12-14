//! Isolated pack-payload decoding and derived presentation caches watching
//! `ClientApp::residency_version()`.
//!
//! This module is the ONLY decoder boundary allowed to invoke `heatel::*`,
//! `read_layout`, or `SequenceGraph::read` inside `client`/`present`/`render`/`draw`/`native`/`web` (G26).
use crate::overlay_pages::OverlayPageRegistry;
use dotaoss_proto::{AbilityId, HeroId, ItemId};
use gemdota2_anim::SequenceGraph;
use gemdota2_assets::{
    AssetState, Assets, Descriptor, HeightField, Link, MapFrame, Pack, SourceModel, SourcePanorama,
    SourceParticle, SourceSound, Texture, World,
    texture::{Class, Role},
    world::WorldLighting,
};
use gemdota2_audio::{
    Bindings, Catalog, Clip, Cooker, Epoch as AudioEpoch, Media, Perspective as AudioPerspective,
    Routing, Seed,
};
use gemdota2_draw::Blend;
use gemdota2_engine::api::{
    Instant, MatchHud, MinimapSprites, PaintRegion, SelectionScreen, Soundtrack, TickRate,
};
use gemdota2_particles::bridge::{self, AssetId, AssetKind, Decoded, Resources, SystemDefinition};
use gemdota2_ui::{
    DocumentId, Fonts, Image as UiImage, LayoutIndex, Locale, Stock, TextureId, Ui, UiTime,
    Viewport,
    draw::{DrawList, Source as DrawSource},
    hud::Hud,
    menu::{Dashboard, Settings},
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Assertable hydration/parse failure counters surfaced through `MountStats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HydrationErrors {
    pub keymap: u32,
    pub terrain: u32,
    pub hud_layout: u32,
    pub font: u32,
    pub locale: u32,
    pub shop: u32,
    pub audio_manifest: u32,
    pub audio_script: u32,
    pub audio_clip: u32,
}

impl HydrationErrors {
    #[must_use]
    pub const fn total(self) -> u32 {
        self.keymap
            + self.terrain
            + self.hud_layout
            + self.font
            + self.locale
            + self.shop
            + self.audio_manifest
            + self.audio_script
            + self.audio_clip
    }

    fn merge(&mut self, other: Self) {
        self.keymap = self.keymap.saturating_add(other.keymap);
        self.terrain = self.terrain.saturating_add(other.terrain);
        self.hud_layout = self.hud_layout.saturating_add(other.hud_layout);
        self.font = self.font.saturating_add(other.font);
        self.locale = self.locale.saturating_add(other.locale);
        self.shop = self.shop.saturating_add(other.shop);
        self.audio_manifest = self.audio_manifest.saturating_add(other.audio_manifest);
        self.audio_script = self.audio_script.saturating_add(other.audio_script);
        self.audio_clip = self.audio_clip.saturating_add(other.audio_clip);
    }
}

/// Derived CPU presentation caches watching `ClientApp::residency_version()`.
/// Pack/asset residency itself lives exclusively in `engine::assets::Resources`.
#[derive(Default)]
pub struct Hydrated {
    pub last_residency_version: u64,
    pub keys_hydrated: bool,
    pub keys_failed: bool,
    pub terrain_hydrated: bool,
    pub terrain_failed: bool,
    pub hud_hydrated: bool,
    pub hud_failed: bool,
    pub menu_hydrated: bool,
    pub audio_hydrated: bool,
    pub particles_hydrated: bool,
    pub errors: HydrationErrors,
    pub sequence_graphs: BTreeMap<Link<SourceModel>, Option<Arc<SequenceGraph>>>,
    pub hud_image_links: BTreeMap<String, Link<Texture>>,
    pub hud_texture_links: Vec<Link<Texture>>,
    pub menu_texture_links: Vec<Link<Texture>>,
    pub particle_textures: BTreeSet<Link<Texture>>,
}

/// Decode and cache a `SequenceGraph` by its content-addressed `Link<SourceModel>`.
/// Returns `None` without caching while the `SourceModel` is still `Pending`.
pub fn sequence_graph(
    hydrated: &mut Hydrated,
    pack: &Pack,
    assets: &Assets,
    source: Link<SourceModel>,
) -> Option<Arc<SequenceGraph>> {
    if let Some(cached) = hydrated.sequence_graphs.get(&source) {
        return cached.as_ref().map(Arc::clone);
    }
    let key = pack.key(source)?;
    let AssetState::Ready(raw) = assets.get(key) else {
        return None;
    };
    let parsed = heatel::Resource::parse(&raw.bytes)
        .ok()
        .and_then(|resource| SequenceGraph::read(&resource).ok())
        .map(Arc::new);
    hydrated.sequence_graphs.insert(source, parsed.clone());
    parsed
}

/// Extract sprite texture path and draw blend mode from a particle renderer node.
pub fn sprite_renderer_info(renderer: &gemdota2_particles::Renderer) -> Option<(&str, Blend)> {
    let heatel::particle::Renderer::Sprites(sprite) = &renderer.class else {
        return None;
    };
    let path = sprite.look.texture.as_deref()?;
    let blend = match sprite.look.blend {
        heatel::particle::Blend::Add | heatel::particle::Blend::BlendAdd => Blend::Additive,
        _ => Blend::Alpha,
    };
    Some((path, blend))
}

#[must_use]
pub fn ready_world_link(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<Link<World>> {
    if let Some(link) = descriptor.and_then(|d| d.map_world)
        && let Some(key) = pack.key(link)
        && matches!(assets.get(key), AssetState::Ready(_))
    {
        return Some(link);
    }
    None
}

#[must_use]
pub fn ready_world<'a>(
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

#[must_use]
pub fn ready_water_flow(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<Link<Texture>> {
    let link = descriptor?.water_flow?;
    let key = pack.key(link)?;
    matches!(assets.get(key), AssetState::Ready(_)).then_some(link)
}

#[must_use]
pub fn ready_lighting<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a WorldLighting> {
    ready_world(pack, assets, descriptor)?.lighting.as_ref()
}

#[must_use]
pub fn ready_map_frame(
    pack: &Pack,
    assets: &Assets,
    descriptor: Option<&Descriptor>,
) -> Option<MapFrame> {
    descriptor
        .and_then(|d| d.map_frame)
        .or_else(|| ready_world(pack, assets, descriptor)?.map_frame)
}

#[must_use]
pub fn ready_heightfield<'a>(
    pack: &'a Pack,
    assets: &'a Assets,
    descriptor: Option<&Descriptor>,
) -> Option<&'a HeightField> {
    ready_world(pack, assets, descriptor)?.heightfield.as_ref()
}

/// Normalize a Panorama image URI (`s2r://`, `file://`, `{images}/...png`) to its cooked `.vtex_c` path.
#[must_use]
pub fn panorama_image_path(path: &str) -> String {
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

fn read_panorama_entry_checked(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    saw_pending: &Cell<bool>,
) -> Option<Vec<u8>> {
    let mut pending = false;
    for link in [
        Link::<SourcePanorama>::panorama_file(path).ok(),
        Link::<SourcePanorama>::panorama(path).ok(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Ready(src) => return Some(src.bytes.clone()),
            AssetState::Pending => pending = true,
            AssetState::Missing(_) => {}
        }
    }
    if pending {
        saw_pending.set(true);
    }
    None
}

fn read_sound_entry_checked(
    pack: &Pack,
    assets: &Assets,
    path: &str,
    saw_pending: &Cell<bool>,
) -> Result<Vec<u8>, String> {
    let mut pending = false;
    for link in [
        Link::<SourceSound>::sound_file(path).ok(),
        Link::<SourceSound>::sound(path).ok(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Ready(src) => return Ok(src.bytes.clone()),
            AssetState::Pending => pending = true,
            AssetState::Missing(_) => {}
        }
    }
    if pending {
        saw_pending.set(true);
        return Err(format!("pending pack sound resource {path}"));
    }
    Err(format!("missing pack sound resource {path}"))
}

fn stock_texture_is_pending(pack: &Pack, assets: &Assets, raw: &str) -> bool {
    let norm = panorama_image_path(raw);
    Link::<Texture>::interface_texture(&norm)
        .ok()
        .and_then(|link| pack.key(link))
        .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
}

/// Mounted Panorama HUD plus its resolved texture link tables.
pub struct BuiltHud {
    pub hud: MatchHud,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount the stock Panorama HUD from cooked pack entries (layouts, stylesheets,
/// OpenType fonts, localization tables, cooked `ShopCatalog`, and `HudArt`).
pub fn build_hud_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    viewport: [u32; 2],
    at: Instant,
    errors: &mut HydrationErrors,
) -> Option<BuiltHud> {
    if desc.hud_layouts.is_empty() || desc.fonts.is_empty() {
        return None;
    }
    let mut local_errors = HydrationErrors::default();
    let mut index = LayoutIndex::default();
    let mut observed = 0usize;
    for path in &desc.hud_layouts {
        let Ok(link) = Link::<SourcePanorama>::panorama(path) else {
            local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
            continue;
        };
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => continue,
            AssetState::Ready(src) => match heatel::panorama::read_layout(&src.bytes) {
                Ok(layout) => match index.observe(path, &layout) {
                    Ok(()) => observed += 1,
                    Err(_) => {
                        local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                    }
                },
                Err(_) => {
                    local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                }
            },
        }
    }
    if observed == 0 {
        errors.merge(local_errors);
        return None;
    }

    let mut fonts = Fonts::default();
    let mut loaded_fonts = 0usize;
    for path in &desc.fonts {
        let Ok(link) = Link::<SourcePanorama>::panorama_file(path) else {
            local_errors.font = local_errors.font.saturating_add(1);
            continue;
        };
        let Some(key) = pack.key(link) else {
            continue;
        };
        match assets.get(key) {
            AssetState::Pending => return None,
            AssetState::Missing(_) => continue,
            AssetState::Ready(src) => match fonts.add_opentype(src.bytes.clone().into()) {
                Ok(_) => loaded_fonts += 1,
                Err(_) => {
                    local_errors.font = local_errors.font.saturating_add(1);
                }
            },
        }
    }
    if loaded_fonts == 0 {
        errors.merge(local_errors);
        return None;
    }

    let saw_pending = Cell::new(false);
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
                read_panorama_entry_checked(pack, assets, p, &saw_pending)
            })
            .is_err()
    {
        if saw_pending.get() {
            return None;
        }
        local_errors.locale = local_errors.locale.saturating_add(1);
    }
    if saw_pending.get() {
        return None;
    }

    // If the descriptor omits map_frame, wait for the World shard before capturing minimap_bounds.
    if desc.map_frame.is_none()
        && let Some(world_key) = desc
            .map_world
            .and_then(|link| pack.key(link))
            .or_else(|| pack.keys::<World>().next())
        && matches!(assets.get(world_key), AssetState::Pending)
    {
        return None;
    }

    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| -> Result<Option<UiImage>, ()> {
        if let Some(&(id, display)) = seen_links.get(&link) {
            return Ok(UiImage::loaded(id, display));
        }
        let Some(key) = pack.key(link) else {
            return Ok(None);
        };
        let tex = match assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => return Err(()),
            AssetState::Missing(_) => return Ok(None),
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        texture_links.push(link);
        let Some(id) = TextureId::new(texture_links.len() as u32) else {
            return Ok(None);
        };
        seen_links.insert(link, (id, display));
        Ok(UiImage::loaded(id, display))
    };

    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hud_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.heroes {
        let id = HeroId(entry.hero_id);
        if let Some(link) = entry.portrait
            && let Some(img) = register_texture(link).ok()?
        {
            hero_portraits.insert(id, img);
        }
        if let Some(link) = entry.selection_portrait
            && let Some(img) = register_texture(link).ok()?
        {
            hud_portraits.insert(id, img);
        }
        if let Some(link) = entry.minimap_icon
            && let Some(img) = register_texture(link).ok()?
        {
            minimap_icons.insert(id, img);
        }
    }

    let mut ability_icons: BTreeMap<AbilityId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.abilities {
        if let Some(img) = register_texture(entry.texture).ok()? {
            ability_icons.insert(AbilityId(entry.id), img);
        }
    }

    let mut item_icons: BTreeMap<ItemId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.items {
        if let Some(img) = register_texture(entry.texture).ok()? {
            item_icons.insert(ItemId(entry.id), img);
        }
    }

    let minimap = match desc.hud_art.minimap {
        Some(link) => register_texture(link).ok()?,
        None => None,
    };
    let ma = desc.hud_art.minimap_art;
    let mut reg_opt = |opt: Option<Link<Texture>>| -> Option<Option<UiImage>> {
        match opt {
            Some(link) => register_texture(link).ok(),
            None => Some(None),
        }
    };
    let minimap_sprites = MinimapSprites {
        tower: reg_opt(ma.tower)?,
        barracks: reg_opt(ma.barracks)?,
        ancient: reg_opt(ma.ancient)?,
        building: reg_opt(ma.building)?,
        ward_obs: reg_opt(ma.ward_obs)?,
        ward_sentry: reg_opt(ma.ward_sentry)?,
        courier: reg_opt(ma.courier)?,
        rune: reg_opt(ma.rune)?,
        ping: reg_opt(ma.ping)?,
    };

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
            |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
        )
    };
    let mut match_hud = if !desc.shop_catalog.categories.is_empty() {
        match MatchHud::with_shop(make_stock(), 6, 8, &desc.shop_catalog, |id| {
            item_icons.get(&id).cloned()
        }) {
            Ok(hud) => hud,
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                local_errors.shop = local_errors.shop.saturating_add(1);
                errors.merge(local_errors);
                return None;
            }
        }
    } else {
        match Hud::with_history(make_stock(), 6, &[], 8) {
            Ok(hud) => MatchHud::new(hud),
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                local_errors.hud_layout = local_errors.hud_layout.saturating_add(1);
                errors.merge(local_errors);
                return None;
            }
        }
    };
    if saw_pending.get() {
        return None;
    }

    let map_bounds = ready_map_frame(pack, assets, Some(desc)).map(|f| f.minimap_bounds);
    match_hud.set_art(hero_portraits, ability_icons, minimap);
    match_hud.set_extra_art(hud_portraits, minimap_icons, item_icons, map_bounds);
    match_hud.set_minimap_sprites(minimap_sprites);
    match_hud.set_ability_specials(desc.ability_specials.clone());

    let stock_paths = match_hud.stock_image_paths();
    if stock_paths
        .iter()
        .any(|raw| stock_texture_is_pending(pack, assets, raw))
    {
        return None;
    }
    let initial_list = match_hud.ui().draw_list();
    if draw_list_has_pending_stock_images(pack, assets, &initial_list) {
        return None;
    }

    let mut image_links = BTreeMap::new();
    for raw in &stock_paths {
        register_stock_image_link(pack, assets, raw, &mut image_links, &mut match_hud);
    }
    collect_stock_image_links(
        pack,
        assets,
        &initial_list,
        &mut image_links,
        Some(&mut match_hud),
    );

    errors.merge(local_errors);
    Some(BuiltHud {
        hud: match_hud,
        texture_links,
        image_links,
    })
}

/// Mounted Panorama menu screens (`Dashboard`, `Settings`, `SelectionScreen`) plus resolved texture links.
pub struct BuiltMenu {
    pub dashboard: Option<Dashboard>,
    pub settings: Option<Settings>,
    pub selection: Option<SelectionScreen>,
    pub locale: Arc<Locale>,
    pub texture_links: Vec<Link<Texture>>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount stock Dashboard, Settings, and SelectionScreen from cooked pack entries.
/// Gracefully skips any screen whose optional stock layouts are absent in a minimal pack.
pub fn build_menu_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    viewport: [u32; 2],
    at: Instant,
    can_quit: bool,
    accept_setting: impl Fn(&str) -> bool,
) -> Option<BuiltMenu> {
    if desc.hud_layouts.is_empty() || desc.fonts.is_empty() {
        return None;
    }
    let mut index = LayoutIndex::default();
    let mut observed = 0usize;
    for path in &desc.hud_layouts {
        let Ok(link) = Link::<SourcePanorama>::panorama(path) else {
            continue;
        };
        let Some(key) = pack.key(link) else {
            continue;
        };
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
        let Ok(link) = Link::<SourcePanorama>::panorama_file(path) else {
            continue;
        };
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
    let saw_pending = Cell::new(false);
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
                read_panorama_entry_checked(pack, assets, p, &saw_pending)
            })
            .is_err()
        && saw_pending.get()
    {
        return None;
    }
    if saw_pending.get() {
        return None;
    }

    let mut texture_links: Vec<Link<Texture>> = Vec::new();
    let mut seen_links: BTreeMap<Link<Texture>, (TextureId, [u16; 2])> = BTreeMap::new();
    let mut register_texture = |link: Link<Texture>| -> Result<Option<UiImage>, ()> {
        if let Some(&(id, display)) = seen_links.get(&link) {
            return Ok(UiImage::loaded(id, display));
        }
        let Some(key) = pack.key(link) else {
            return Ok(None);
        };
        let tex = match assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => return Err(()),
            AssetState::Missing(_) => return Ok(None),
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        texture_links.push(link);
        let Some(id) = TextureId::new(texture_links.len() as u32) else {
            return Ok(None);
        };
        seen_links.insert(link, (id, display));
        Ok(UiImage::loaded(id, display))
    };

    let mut selection_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for entry in &desc.hud_art.heroes {
        let id = HeroId(entry.hero_id);
        let link = entry.selection_portrait.or(entry.portrait);
        if let Some(link) = link
            && let Some(img) = register_texture(link).ok()?
        {
            selection_portraits.insert(id, img);
        }
    }

    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let fonts = Arc::new(fonts);
    let locale = Arc::new(locale);
    let make_stock = |doc_id: u32| {
        Stock::new(
            DocumentId::new(doc_id).expect("nonzero doc id"),
            vp,
            ui_time,
            &index,
            Arc::clone(&fonts),
            Arc::clone(&locale),
            |p| read_panorama_entry_checked(pack, assets, p, &saw_pending),
        )
    };

    let dashboard = if index.path("DOTADashboard").is_ok() && index.path("DOTAPlay").is_ok() {
        match Dashboard::mount(make_stock(2), 16) {
            Ok(mut dash) => {
                if dash.set_can_quit(can_quit).is_ok() {
                    dash.ui.flush();
                }
                Some(dash)
            }
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                None
            }
        }
    } else {
        None
    };

    let settings = if index.path("PopupSettingsReborn").is_ok() {
        match Settings::mount(make_stock(3), accept_setting) {
            Ok(s) => Some(s),
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                None
            }
        }
    } else {
        None
    };

    let selection = if index.path("DOTAHudPreGame").is_ok() && index.path("DOTAHeroGridNew").is_ok()
    {
        let roster: Vec<HeroId> = dotaoss_core::HEROES.iter().map(|h| h.id).collect();
        match SelectionScreen::mount(make_stock(4), &locale, &roster, |id| {
            selection_portraits.get(&id).cloned()
        }) {
            Ok(sel) => Some(sel),
            Err(_) => {
                if saw_pending.get() {
                    return None;
                }
                None
            }
        }
    } else {
        None
    };

    if saw_pending.get() {
        return None;
    }

    let mut image_links = BTreeMap::new();
    for ui_opt in [
        dashboard.as_ref().map(|d| &d.ui),
        settings.as_ref().map(|s| &s.ui),
        selection.as_ref().map(SelectionScreen::ui),
    ] {
        if let Some(ui) = ui_opt {
            let list = ui.draw_list();
            if draw_list_has_pending_stock_images(pack, assets, &list) {
                return None;
            }
            collect_stock_image_links(pack, assets, &list, &mut image_links, None);
        }
    }

    Some(BuiltMenu {
        dashboard,
        settings,
        selection,
        locale,
        texture_links,
        image_links,
    })
}

pub fn collect_stock_image_links_for_ui(
    pack: &Pack,
    assets: &Assets,
    ui: &Ui,
    out: &mut BTreeMap<String, Link<Texture>>,
) -> bool {
    let list = ui.draw_list();
    collect_stock_image_links(pack, assets, &list, out, None)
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

fn draw_list_has_pending_stock_images(pack: &Pack, assets: &Assets, list: &DrawList) -> bool {
    for quad in list
        .quads()
        .iter()
        .chain(list.blur_layers().iter().flat_map(|l| l.quads.iter()))
    {
        if let DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) = &quad.source
            && stock_texture_is_pending(pack, assets, raw)
        {
            return true;
        }
        if let Some((mask_path, _, _)) = &quad.opacity_mask
            && stock_texture_is_pending(pack, assets, mask_path)
        {
            return true;
        }
    }
    false
}

pub fn collect_stock_image_links(
    pack: &Pack,
    assets: &Assets,
    list: &DrawList,
    out: &mut BTreeMap<String, Link<Texture>>,
    mut hud: Option<&mut MatchHud>,
) -> bool {
    if draw_list_has_pending_stock_images(pack, assets, list) {
        return false;
    }
    let before = out.len();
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
    for quad in list
        .quads()
        .iter()
        .chain(list.blur_layers().iter().flat_map(|l| l.quads.iter()))
    {
        if let DrawSource::Image(gemdota2_ui::ImageSource::Stock(raw)) = &quad.source {
            record(raw);
        }
        if let Some((mask_path, _, _)) = &quad.opacity_mask {
            record(mask_path);
        }
    }
    out.len() != before
}

/// Register HUD texture links and stock image links into the client-wide append-only
/// `OverlayPageRegistry`, returning resolved `PaintRegion` mappings without renumbering
/// any previously assigned page.
pub fn register_overlay_textures(
    registry: &mut OverlayPageRegistry,
    pack: &Pack,
    assets: &Assets,
    hud_texture_links: &[Link<Texture>],
    hud_image_links: &BTreeMap<String, Link<Texture>>,
) -> (Vec<Option<PaintRegion>>, BTreeMap<String, PaintRegion>) {
    let texture_regions = hud_texture_links
        .iter()
        .map(|&link| registry.register_pack_texture(pack, assets, link))
        .collect();
    let mut regions = BTreeMap::new();
    for (path, &link) in hud_image_links {
        if let Some(region) = registry.register_pack_texture(pack, assets, link) {
            regions.insert(path.clone(), region);
        }
    }
    (texture_regions, regions)
}

pub struct AudioInit {
    pub rate: TickRate,
    pub epoch: AudioEpoch,
    pub perspective: AudioPerspective,
    pub seed: Seed,
    pub game_tick: i64,
}

/// Hydrate `Routing`, `Catalog`, `Media`, and `Soundtrack` strictly from a mounted pack.
/// Returns `None` while any required sound resource in the pack is still `Pending`.
pub fn build_audio_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    init: AudioInit,
    errors: &mut HydrationErrors,
) -> Option<(Arc<Routing>, Media, Soundtrack)> {
    if pack
        .keys::<SourceSound>()
        .any(|key| matches!(assets.get(key), AssetState::Pending))
    {
        return None;
    }
    let mut local_errors = HydrationErrors::default();
    let saw_pending = Cell::new(false);
    let mixers_path = desc.sound_mixers.as_deref()?;
    let mixers_bytes = read_sound_entry_checked(pack, assets, mixers_path, &saw_pending).ok()?;
    let vmix_bytes = desc
        .sound_vmix
        .as_deref()
        .and_then(|p| read_sound_entry_checked(pack, assets, p, &saw_pending).ok());
    if saw_pending.get() {
        return None;
    }
    let routing = Routing::read(&mixers_bytes, vmix_bytes.as_deref()).ok()?;

    let mut read = |path: &str| read_sound_entry_checked(pack, assets, path, &saw_pending);
    let mut cooker = Cooker::default();
    for manifest in &desc.sound_manifests {
        if cooker.load(&mut read, manifest).is_err() {
            if saw_pending.get() {
                return None;
            }
            local_errors.audio_manifest = local_errors.audio_manifest.saturating_add(1);
            continue;
        }
    }
    for hero in &desc.hero_scripts {
        if cooker.npc(&mut read, &hero.path, &hero.name).is_err() {
            if saw_pending.get() {
                return None;
            }
            local_errors.audio_script = local_errors.audio_script.saturating_add(1);
            continue;
        }
    }

    let mut bindings = Bindings::read(&mut read).ok()?;
    if saw_pending.get() {
        return None;
    }
    bindings.resolve(&cooker);

    let known_events: BTreeSet<String> = cooker.graph.event_names().map(str::to_owned).collect();
    let mut bound_abilities = Vec::new();
    let mut event_names = BTreeSet::new();
    for def in &dotaoss_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if let Some(ab_def) = dotaoss_core::ability_def(ab) {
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
        errors.merge(local_errors);
        return None;
    }

    let roots: Vec<&str> = event_names.iter().map(String::as_str).collect();
    let catalog = Arc::new(Catalog::compile(&cooker.graph, routing, roots).ok()?);
    let shared_routing = catalog.routing().clone();
    let mut media = Media::new(64 << 20);
    for clip_id in catalog.clips() {
        match read_sound_entry_checked(pack, assets, catalog.path(clip_id), &saw_pending) {
            Ok(bytes) => match Clip::decode(&bytes) {
                Ok(clip) => {
                    if media.insert(clip_id, clip).is_err() {
                        local_errors.audio_clip = local_errors.audio_clip.saturating_add(1);
                        break;
                    }
                }
                Err(_) => {
                    local_errors.audio_clip = local_errors.audio_clip.saturating_add(1);
                }
            },
            Err(_) if saw_pending.get() => return None,
            Err(_) => {
                local_errors.audio_clip = local_errors.audio_clip.saturating_add(1);
            }
        }
    }
    if saw_pending.get() {
        return None;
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
    errors.merge(local_errors);
    Some((shared_routing, media, soundtrack))
}

struct PackParticleResources<'a> {
    pack: &'a Pack,
    assets: &'a Assets,
    table: RefCell<Vec<String>>,
    saw_pending: Cell<bool>,
}

impl Resources for PackParticleResources<'_> {
    fn system(&self, path: &str) -> Result<Decoded, String> {
        let link = Link::<SourceParticle>::source_particle(path).map_err(|e| e.to_string())?;
        let key = self
            .pack
            .key(link)
            .ok_or_else(|| format!("unknown particle {path}"))?;
        let src = match self.assets.get(key) {
            AssetState::Ready(src) => src,
            AssetState::Pending => {
                self.saw_pending.set(true);
                return Err(format!("particle pending {path}"));
            }
            AssetState::Missing(_) => return Err(format!("particle missing {path}")),
        };
        let resource = heatel::Resource::parse(&src.bytes).map_err(|e| e.to_string())?;
        Decoded::read(&resource).map_err(|e| e.to_string())
    }

    fn resolve(&self, _kind: AssetKind, path: &str) -> Option<AssetId> {
        let link = Link::<Texture>::texture(path, Class::Hero, Role::Colour).ok()?;
        let key = self.pack.key(link)?;
        match self.assets.get(key) {
            AssetState::Ready(_) => {}
            AssetState::Pending => {
                self.saw_pending.set(true);
                return None;
            }
            AssetState::Missing(_) => return None,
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
        let tex = match self.assets.get(key) {
            AssetState::Ready(tex) => tex,
            AssetState::Pending => {
                self.saw_pending.set(true);
                return None;
            }
            AssetState::Missing(_) => return None,
        };
        Some(
            tex.sequences()
                .iter()
                .map(|s| s.frames.len() as u32)
                .collect(),
        )
    }
}

/// Compile any newly-ready ability `ParticleSet`s from the mounted pack and track
/// sprite textures needed for rendering. Never seals an ability set while any of
/// its particle definitions or sprite textures is still `Pending`. Returns `true`
/// if any binding still awaits pending assets.
pub fn compile_ability_particles(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    compiled: &mut BTreeMap<AbilityId, Arc<SystemDefinition>>,
    textures_out: &mut BTreeSet<Link<Texture>>,
) -> bool {
    let mut ability_by_key: BTreeMap<&'static str, AbilityId> = BTreeMap::new();
    for def in &dotaoss_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if let Some(ab_def) = dotaoss_core::ability_def(ab) {
                ability_by_key.insert(ab_def.key, ab);
            }
        }
    }
    let mut any_pending = false;
    for binding in &desc.ability_particles {
        let Some(&ab_id) = ability_by_key.get(binding.ability.as_str()) else {
            continue;
        };
        if compiled.contains_key(&ab_id) {
            continue;
        }
        let Some(set_key) = pack.key(binding.set) else {
            continue;
        };
        let set = match assets.get(set_key) {
            AssetState::Ready(set) => set,
            AssetState::Pending => {
                any_pending = true;
                continue;
            }
            AssetState::Missing(_) => continue,
        };
        if set.textures.iter().any(|&tex_link| {
            pack.key(tex_link)
                .is_some_and(|key| matches!(assets.get(key), AssetState::Pending))
        }) {
            any_pending = true;
            continue;
        }
        let bridge_res = PackParticleResources {
            pack,
            assets,
            table: RefCell::new(Vec::new()),
            saw_pending: Cell::new(false),
        };
        let root_path = binding.path.trim_end_matches("_c");
        let program = bridge::compile(root_path, &bridge_res);
        if bridge_res.saw_pending.get() {
            any_pending = true;
            continue;
        }
        if let Ok(program) = program {
            for &tex_link in &set.textures {
                if let Some(key) = pack.key(tex_link)
                    && matches!(assets.get(key), AssetState::Ready(_))
                {
                    textures_out.insert(tex_link);
                }
            }
            for path in bridge_res.table.borrow().iter() {
                if let Ok(link) = Link::<Texture>::texture(path, Class::Hero, Role::Colour)
                    && let Some(key) = pack.key(link)
                    && matches!(assets.get(key), AssetState::Ready(_))
                {
                    textures_out.insert(link);
                }
            }
            compiled.insert(ab_id, program.definition);
        }
    }
    any_pending
}
