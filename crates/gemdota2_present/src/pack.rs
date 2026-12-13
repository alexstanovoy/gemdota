//! Runtime hydration of terrain, Panorama HUD, audio, and particles directly from
//! a mounted `gemdota2_assets::Pack` + `Assets` + verified `Descriptor` (zero disk I/O).
use bota_proto::{AbilityId, Fixed, HeroId, ItemId, Vec2};
use gemdota2_assets::{
    Appearance, AssetKey, AssetState, Assets, Census, Completion, Descriptor, Epoch, Link,
    Material, Pack, Request, SourcePanorama, SourceParticle, SourceSound, TemplateId, Texture,
    World,
    texture::{Class, Packing, Role},
};
use gemdota2_audio::{
    Bindings, Catalog, Clip, Cooker, Media, Perspective as AudioPerspective, Routing, Seed,
};
use gemdota2_engine::api::{
    Instant, MatchHud, PaintRegion, Perspective, Soundtrack, TerrainGrid, TickRate,
};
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
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const TERRAIN_SAMPLES: u32 = 129;
const MAX_ACTIVE_EFFECTS: usize = 48;
/// Shift from Source 2 centered world coordinates (`[-MAP_SIZE/2 .. +MAP_SIZE/2]`)
/// to `bota`'s simulation frame (`[0 .. MAP_SIZE]`).
pub(crate) const WORLD_OFFSET: i32 = bota_core::rules::MAP_SIZE / 2;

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

/// Pack residency owned by `Presenter` for both Live and Replay sessions.
pub(crate) struct MountedPack {
    pub pack: Arc<Pack>,
    pub assets: Assets,
    pub descriptor: Option<Descriptor>,
    pub appearances: BTreeMap<TemplateId, AssetKey<Appearance>>,
    pub terrain_hydrated: bool,
    pub hud_hydrated: bool,
    pub audio_hydrated: bool,
    pub particles_hydrated: bool,
    pub hud_image_links: BTreeMap<String, Link<Texture>>,
    pub hud_paths: Vec<String>,
    pub particle_textures: BTreeSet<Link<Texture>>,
}

impl MountedPack {
    pub fn new(pack: Arc<Pack>, descriptor: Option<Descriptor>, epoch: Epoch) -> Self {
        let assets = Assets::new(&pack, epoch);
        Self {
            pack,
            assets,
            descriptor,
            appearances: BTreeMap::new(),
            terrain_hydrated: false,
            hud_hydrated: false,
            audio_hydrated: false,
            particles_hydrated: false,
            hud_image_links: BTreeMap::new(),
            hud_paths: Vec::new(),
            particle_textures: BTreeSet::new(),
        }
    }

    pub fn publish(&mut self, completion: Completion) -> Result<(), gemdota2_assets::Error> {
        self.assets.publish(completion)?;
        self.index_ready_appearances();
        Ok(())
    }

    pub fn failed(
        &mut self,
        request: Request,
        rejected: bool,
    ) -> Result<(), gemdota2_assets::Error> {
        self.assets.failed(&self.pack, request, rejected)
    }

    pub fn index_ready_appearances(&mut self) {
        for key in self.pack.keys::<Appearance>() {
            if let AssetState::Ready(appearance) = self.assets.get(key) {
                self.appearances.entry(appearance.template).or_insert(key);
            }
        }
    }

    pub fn world(&self) -> Option<&World> {
        let key = self
            .descriptor
            .as_ref()
            .and_then(|d| d.map_world)
            .and_then(|link| self.pack.key(link))
            .or_else(|| self.pack.keys::<World>().next())?;
        match self.assets.get(key) {
            AssetState::Ready(world) => Some(world),
            _ => None,
        }
    }

    pub fn water_flow(&self) -> Option<Link<Texture>> {
        let link = self.descriptor.as_ref()?.water_flow?;
        let key = self.pack.key(link)?;
        matches!(self.assets.get(key), AssetState::Ready(_)).then_some(link)
    }

    pub fn lighting(&self) -> Option<&gemdota2_assets::world::WorldLighting> {
        self.world()?.lighting.as_ref()
    }

    pub fn fog_bounds(&self) -> Option<[f32; 4]> {
        let offset = WORLD_OFFSET as f32;
        if let Some(b) = self.descriptor.as_ref().and_then(|d| d.fog_bounds) {
            return Some([
                b[0] as f32 + offset,
                b[1] as f32 + offset,
                b[2] as f32,
                b[3] as f32,
            ]);
        }
        self.world()
            .and_then(|w| w.fog_bounds)
            .map(|[lo, hi]| [lo[0] + offset, lo[1] + offset, hi[0] - lo[0], hi[1] - lo[1]])
    }

    pub fn appearance_for(&self, key: &str) -> Option<&Appearance> {
        let id = TemplateId::named(key);
        let asset_key = *self.appearances.get(&id)?;
        match self.assets.get(asset_key) {
            AssetState::Ready(app) => Some(app),
            _ => None,
        }
    }
}

/// Extract a fixed-point `TerrainGrid` and camera bounds directly from the cooked
/// `World` asset's terrain/water placements. Returns `None` if no terrain mesh is ready yet.
pub(crate) fn extract_terrain_grid(
    pack: &Pack,
    assets: &Assets,
    world: &World,
    fog_bounds: Option<[i32; 4]>,
) -> Option<(TerrainGrid, Vec2, Vec2)> {
    let [min_x, min_y, span_x, span_y] = fog_bounds
        .or_else(|| {
            world.fog_bounds.map(|[lo, hi]| {
                [
                    lo[0].floor() as i32,
                    lo[1].floor() as i32,
                    (hi[0] - lo[0]).ceil() as i32,
                    (hi[1] - lo[1]).ceil() as i32,
                ]
            })
        })
        .or_else(|| placement_bounds_xy(world))?;
    let span = span_x.max(span_y).max(1024);
    let side = TERRAIN_SAMPLES as usize;
    let cell = span as f64 / (side - 1) as f64;
    let mut grid = vec![f32::NEG_INFINITY; side * side];
    let mut hits = 0usize;

    // First pass: authored terrain (`multiblend` / `dota_terrain`) and `water_dota` meshes.
    // Fallback pass if the map has no multiblend (e.g. demo arena): upward-facing low surfaces.
    for terrain_only in [true, false] {
        if !terrain_only && hits > side * side / 8 {
            break;
        }
        for placement in &world.placements {
            let Some(model_key) = pack.key(placement.model) else {
                continue;
            };
            let AssetState::Ready(model) = assets.get(model_key) else {
                continue;
            };
            let Some(lod) = model.levels().next() else {
                continue;
            };
            let skin = resolve_skin(model, placement.skin.as_deref());
            let mask = model
                .body_mask(placement.body)
                .unwrap_or(model.default_mask);
            for (mi, mesh) in model.meshes.iter().enumerate() {
                if mesh.lod_mask & (1_u64 << lod.bit()) == 0
                    || (mesh.group_mask != 0 && mesh.group_mask & mask == 0)
                {
                    continue;
                }
                for (di, primitive) in mesh.primitives.iter().enumerate() {
                    if placement.draw.is_some_and(|d| mi != 0 || di != d as usize) {
                        continue;
                    }
                    let mat_link = placement
                        .overrides
                        .iter()
                        .find(|o| o.mesh == mi as u32 && o.draw.is_none_or(|d| d == di as u32))
                        .map(|o| o.material)
                        .or_else(|| model.material(primitive, skin));
                    let is_terrain = mat_link
                        .and_then(|link| pack.key(link))
                        .and_then(|key| match assets.get(key) {
                            AssetState::Ready(m) => Some(is_terrain_material(m)),
                            _ => None,
                        })
                        .unwrap_or(false);
                    if terrain_only && !is_terrain {
                        continue;
                    }
                    let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                        continue;
                    };
                    let mut raster = HeightRaster {
                        grid: &mut grid,
                        side,
                        min_x: f64::from(min_x),
                        min_y: f64::from(min_y),
                        cell,
                    };
                    hits += raster.triangles(
                        buffer,
                        &primitive.indices,
                        placement.transform,
                        !terrain_only,
                    );
                }
            }
        }
    }

    if hits == 0 {
        return None;
    }

    // Fill unvisited boundary cells with nearest-neighbor height (bounded sweeps).
    let mut sum = 0.0_f64;
    let mut count = 0_u64;
    for &z in &grid {
        if z.is_finite() {
            sum += f64::from(z);
            count += 1;
        }
    }
    let fallback = if count > 0 {
        (sum / count as f64) as f32
    } else {
        128.0
    };
    fill_missing_cells(&mut grid, side, fallback);

    let heights: Vec<i32> = grid
        .into_iter()
        .map(|z| {
            let scaled = (f64::from(z) * 65536.0).round();
            scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        })
        .collect();
    let cell_fixed = Fixed {
        raw: ((cell * 65536.0).round() as i64).clamp(1, i64::from(i32::MAX)) as i32,
    };
    let min_xy = Vec2::from_ints(min_x + WORLD_OFFSET, min_y + WORLD_OFFSET);
    let max_xy = Vec2::from_ints(min_x + span + WORLD_OFFSET, min_y + span + WORLD_OFFSET);
    let terrain = TerrainGrid::from_heights(
        min_xy,
        cell_fixed,
        [TERRAIN_SAMPLES, TERRAIN_SAMPLES],
        heights,
    )
    .ok()?;
    Some((terrain, min_xy, max_xy))
}

fn placement_bounds_xy(world: &World) -> Option<[i32; 4]> {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in &world.placements {
        let x = p.transform[0][3];
        let y = p.transform[1][3];
        if x.is_finite() && y.is_finite() {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !(min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite()) {
        return None;
    }
    let span_x = (max_x - min_x).ceil().max(1024.0) as i32;
    let span_y = (max_y - min_y).ceil().max(1024.0) as i32;
    Some([min_x.floor() as i32, min_y.floor() as i32, span_x, span_y])
}

fn is_terrain_material(mat: &Material) -> bool {
    matches!(
        mat.shader.trim_end_matches(".vfx"),
        "multiblend" | "dota_terrain" | "water_dota"
    )
}

fn resolve_skin(model: &gemdota2_assets::Model, skin: Option<&str>) -> usize {
    let Some(name) = skin else {
        return 0;
    };
    model
        .skins
        .iter()
        .position(|s| s.name == name)
        .or_else(|| {
            name.parse::<usize>()
                .ok()
                .filter(|&i| i < model.skins.len())
        })
        .unwrap_or(0)
}

#[derive(Clone, Copy)]
struct Tri2D {
    p: [[f64; 3]; 3],
}

fn transform_point(m: [[f32; 4]; 3], raw: [i64; 3]) -> [f64; 3] {
    let x = raw[0] as f64 / 65536.0;
    let y = raw[1] as f64 / 65536.0;
    let z = raw[2] as f64 / 65536.0;
    [
        f64::from(m[0][0]) * x
            + f64::from(m[0][1]) * y
            + f64::from(m[0][2]) * z
            + f64::from(m[0][3]),
        f64::from(m[1][0]) * x
            + f64::from(m[1][1]) * y
            + f64::from(m[1][2]) * z
            + f64::from(m[1][3]),
        f64::from(m[2][0]) * x
            + f64::from(m[2][1]) * y
            + f64::from(m[2][2]) * z
            + f64::from(m[2][3]),
    ]
}

struct HeightRaster<'a> {
    grid: &'a mut [f32],
    side: usize,
    min_x: f64,
    min_y: f64,
    cell: f64,
}

impl HeightRaster<'_> {
    fn triangles(
        &mut self,
        buffer: &gemdota2_assets::model::VertexBuffer,
        indices: &[u32],
        transform: [[f32; 4]; 3],
        filter_ground: bool,
    ) -> usize {
        let mut hits = 0usize;
        let side = self.side;
        let inv_cell = self.cell.recip();
        for &[a, b, c] in indices.as_chunks::<3>().0 {
            let (Some(pa), Some(pb), Some(pc)) = (
                buffer.positions.get(a as usize),
                buffer.positions.get(b as usize),
                buffer.positions.get(c as usize),
            ) else {
                continue;
            };
            let tri = Tri2D {
                p: [
                    transform_point(transform, pa),
                    transform_point(transform, pb),
                    transform_point(transform, pc),
                ],
            };
            if filter_ground {
                let max_z = tri.p[0][2].max(tri.p[1][2]).max(tri.p[2][2]);
                let min_z = tri.p[0][2].min(tri.p[1][2]).min(tri.p[2][2]);
                if max_z > 768.0 || min_z < -512.0 {
                    continue;
                }
            }
            let ux = tri.p[1][0] - tri.p[0][0];
            let uy = tri.p[1][1] - tri.p[0][1];
            let vx = tri.p[2][0] - tri.p[0][0];
            let vy = tri.p[2][1] - tri.p[0][1];
            let denom = ux * vy - uy * vx;
            if denom.abs() < 1e-3 {
                continue;
            }
            let inv_denom = denom.recip();
            let gx0 = ((tri.p[0][0].min(tri.p[1][0]).min(tri.p[2][0]) - self.min_x) * inv_cell)
                .floor()
                .max(0.0) as usize;
            let gx1 = ((tri.p[0][0].max(tri.p[1][0]).max(tri.p[2][0]) - self.min_x) * inv_cell)
                .ceil()
                .min((side - 1) as f64) as usize;
            let gy0 = ((tri.p[0][1].min(tri.p[1][1]).min(tri.p[2][1]) - self.min_y) * inv_cell)
                .floor()
                .max(0.0) as usize;
            let gy1 = ((tri.p[0][1].max(tri.p[1][1]).max(tri.p[2][1]) - self.min_y) * inv_cell)
                .ceil()
                .min((side - 1) as f64) as usize;
            if gx0 >= side || gy0 >= side {
                continue;
            }
            for gy in gy0..=gy1.min(side - 1) {
                let py = self.min_y + gy as f64 * self.cell;
                for gx in gx0..=gx1.min(side - 1) {
                    let px = self.min_x + gx as f64 * self.cell;
                    let wx = px - tri.p[0][0];
                    let wy = py - tri.p[0][1];
                    let s = (wx * vy - wy * vx) * inv_denom;
                    let t = (ux * wy - uy * wx) * inv_denom;
                    if s >= -1e-4 && t >= -1e-4 && s + t <= 1.0001 {
                        let z = (tri.p[0][2]
                            + s * (tri.p[1][2] - tri.p[0][2])
                            + t * (tri.p[2][2] - tri.p[0][2]))
                            as f32;
                        let slot = &mut self.grid[gy * side + gx];
                        if z.is_finite() && z > *slot {
                            if !slot.is_finite() {
                                hits += 1;
                            }
                            *slot = z;
                        }
                    }
                }
            }
        }
        hits
    }
}

fn fill_missing_cells(grid: &mut [f32], side: usize, fallback: f32) {
    let mut next = grid.to_vec();
    for _ in 0..16 {
        let mut remaining = 0usize;
        for y in 0..side {
            for x in 0..side {
                let idx = y * side + x;
                if grid[idx].is_finite() {
                    continue;
                }
                let mut sum = 0.0_f32;
                let mut n = 0_u32;
                for (dx, dy) in [(-1_isize, 0_isize), (1, 0), (0, -1), (0, 1)] {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < side && (ny as usize) < side {
                        let v = grid[ny as usize * side + nx as usize];
                        if v.is_finite() {
                            sum += v;
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    next[idx] = sum / n as f32;
                } else {
                    remaining += 1;
                }
            }
        }
        grid.copy_from_slice(&next);
        if remaining == 0 {
            return;
        }
    }
    for v in grid {
        if !v.is_finite() {
            *v = fallback;
        }
    }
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

/// Mounted Panorama HUD plus its resolved texture link table.
pub(crate) struct BuiltHud {
    pub hud: MatchHud,
    pub paths: Vec<String>,
    pub image_links: BTreeMap<String, Link<Texture>>,
}

/// Mount the stock Panorama HUD from cooked pack entries (layouts, stylesheets,
/// OpenType fonts, localization tables, hero portraits, spell icons, minimap).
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
    if !loc_ready.is_empty() {
        let _ = locale.load_tables("english", loc_ready, |p| {
            read_panorama_entry(pack, assets, p)
        });
    }

    let vp = Viewport::new(viewport[0].max(1) as i32, viewport[1].max(1) as i32)?;
    let ui_time = UiTime::from_micros(at.nanos() / 1000);
    let stock = Stock::new(
        DocumentId::new(1).expect("nonzero doc id"),
        vp,
        ui_time,
        &index,
        Arc::new(fonts),
        Arc::new(locale),
        |p| read_panorama_entry(pack, assets, p),
    );
    let hud = Hud::with_history(stock, 6, &[], 8).ok()?;
    let mut match_hud = MatchHud::new(hud);

    // Resolve resident portraits, spell icons, and minimap texture from the pack.
    let mut paths = Vec::new();
    let mut image_links = BTreeMap::new();
    let mut register_texture = |logical_path: String, link: Link<Texture>| -> Option<UiImage> {
        let key = pack.key(link)?;
        let AssetState::Ready(tex) = assets.get(key) else {
            return None;
        };
        let display = tex
            .display()
            .map(|v| u16::try_from(v.min(u32::from(u16::MAX))).unwrap_or(1));
        paths.push(logical_path.clone());
        image_links.insert(logical_path, link);
        UiImage::loaded(TextureId::new(paths.len() as u32)?, display)
    };

    let mut hero_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut hud_portraits: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    let mut minimap_icons: BTreeMap<HeroId, UiImage> = BTreeMap::new();
    for def in &bota_core::HEROES {
        let p = format!("panorama/images/heroes/{}_png.vtex_c", def.key);
        if let Ok(link) = Link::<Texture>::interface_texture(&p)
            && let Some(img) = register_texture(p, link)
        {
            hero_portraits.insert(def.id, img);
        }
        let sel = format!("panorama/images/heroes/selection/{}_png.vtex_c", def.key);
        if let Ok(link) = Link::<Texture>::interface_texture(&sel)
            && let Some(img) = register_texture(sel, link)
        {
            hud_portraits.insert(def.id, img);
        }
        let icon = format!("panorama/images/heroes/icons/{}_png.vtex_c", def.key);
        if let Ok(link) = Link::<Texture>::interface_texture(&icon)
            && let Some(img) = register_texture(icon, link)
        {
            minimap_icons.insert(def.id, img);
        }
    }

    let mut ability_icons: BTreeMap<AbilityId, UiImage> = BTreeMap::new();
    for def in &bota_core::HEROES {
        for &ab in def.abilities.iter().chain(&def.innate) {
            if ability_icons.contains_key(&ab) {
                continue;
            }
            if let Some(ab_def) = bota_core::ability_def(ab) {
                let p = format!("panorama/images/spellicons/{}_png.vtex_c", ab_def.key);
                if let Ok(link) = Link::<Texture>::interface_texture(&p)
                    && let Some(img) = register_texture(p, link)
                {
                    ability_icons.insert(ab, img);
                }
            }
        }
    }

    let mut item_icons: BTreeMap<ItemId, UiImage> = BTreeMap::new();
    for def in &bota_core::ITEMS {
        if def.retired || def.key.is_empty() || item_icons.contains_key(&def.id) {
            continue;
        }
        let short = def.key.strip_prefix("item_").unwrap_or(def.key);
        let p = format!("panorama/images/items/{short}_png.vtex_c");
        if let Ok(link) = Link::<Texture>::interface_texture(&p)
            && let Some(img) = register_texture(p, link)
        {
            item_icons.insert(def.id, img);
        }
    }

    let minimap = desc
        .minimap
        .and_then(|link| register_texture("panorama/images/minimap/overview_vtex_c".into(), link));
    let map_bounds = desc.fog_bounds.unwrap_or([-8192, -8192, 16384, 16384]);
    match_hud.set_art(hero_portraits, ability_icons, minimap);
    match_hud.set_extra_art(hud_portraits, minimap_icons, item_icons, map_bounds);

    // Record every Stock(...) image referenced by layouts, CSS, opacity masks, and hidden tooltips,
    // and register each texture's natural display dimensions for aspect-preserving CSS sizing.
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
        paths,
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

/// Bind resident HUD texture links onto `Upload` pages and return `PaintRegion`s.
pub(crate) fn bind_hud_regions(
    upload: &mut Upload<'_>,
    image_links: &BTreeMap<String, Link<Texture>>,
) -> BTreeMap<String, PaintRegion> {
    let mut regions = BTreeMap::new();
    for (path, &link) in image_links {
        if let Ok((image, packing)) = upload.image(link) {
            let ycocg = matches!(packing, Packing::YCoCg);
            regions.insert(
                path.clone(),
                PaintRegion::full(image.page.get(), image.layer, ycocg),
            );
        }
    }
    regions
}

/// Hydrate `Routing`, `Catalog`, `Media`, and `Soundtrack` strictly from a mounted pack.
pub(crate) fn build_audio_from_pack(
    pack: &Pack,
    assets: &Assets,
    desc: &Descriptor,
    rate: TickRate,
    perspective: Perspective,
    match_id: u64,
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
        let _ = cooker.load(&mut read, manifest);
    }
    for hero in &desc.hero_scripts {
        let _ = cooker.npc(&mut read, &hero.path, &hero.name);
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
        {
            let _ = media.insert(clip_id, clip);
        }
    }

    let audio_view = match perspective {
        Perspective::Spectator => AudioPerspective::Spectator,
        Perspective::Team(team) => AudioPerspective::Player {
            seat: 0,
            team: u16::from(team == bota_proto::Team::Dire),
        },
    };
    let mut soundtrack = Soundtrack::new(
        catalog,
        gemdota2_audio::Epoch::default(),
        audio_view,
        Seed {
            match_id,
            perspective: match perspective {
                Perspective::Team(bota_proto::Team::Radiant) => 0,
                Perspective::Team(bota_proto::Team::Dire) => 1,
                _ => 2,
            },
        },
        rate,
        0,
    );
    let _ = soundtrack.bind_casts(&bindings, &bound_abilities);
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
    active: Vec<ActiveParticle>,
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
            self.active.remove(0);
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
        self.active.push(ActiveParticle { sim, points });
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
        self.active.retain_mut(|item| {
            let _ = item.sim.advance(now, &item.points);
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
                let start_len = rows.len();
                for sample in batch.samples() {
                    let Some(original) = state
                        .particles
                        .iter()
                        .take(batch.particles.len())
                        .find(|p| u64::from(p.id[0]) | (u64::from(p.id[1]) << 32) == sample.birth)
                    else {
                        continue;
                    };
                    let mut row = *original;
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
