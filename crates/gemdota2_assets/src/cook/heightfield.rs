//! Pure fixed-point (`i64`/`i128`) cook-time terrain heightfield rasterizer.
//! Produces deterministic Q16.16 Z elevation samples in simulation coordinates
//! with zero floating-point arithmetic.
use super::{Install, fields::wide, install::compiled};
use crate::{Model, model::VertexBuffer, texture::Class, world::HeightField};
use heatel::{
    Budget,
    world::{EntityLump, PlacementSource, WorldDescriptors},
};
use std::collections::BTreeMap;

pub(super) const TERRAIN_SAMPLES: u32 = 129;
const UNVISITED: i32 = i32::MIN;

struct CachedModel {
    model: Model,
    terrain_materials: BTreeMap<crate::Link<crate::Material>, bool>,
}

/// Cook a fixed-point `HeightField` in simulation coordinates from map world placements.
pub(super) fn cook_heightfield(
    install: &Install,
    data: &WorldDescriptors,
    lumps: &[EntityLump],
    source_bounds: [i32; 4],
    sim_offset: [i32; 2],
) -> Option<HeightField> {
    let [min_x, min_y, span_x, span_y] = source_bounds;
    let span = span_x.max(span_y).max(1024);
    let side = TERRAIN_SAMPLES as usize;
    let intervals = (side - 1) as i64;
    let cell_raw = ((i64::from(span) << 16) + (intervals >> 1)) / intervals;
    let cell_q16 = i32::try_from(cell_raw.max(1)).ok()?;

    let mut mat_cache: BTreeMap<String, bool> = BTreeMap::new();
    let mut model_has_terrain: BTreeMap<String, bool> = BTreeMap::new();
    let mut decoded_models: BTreeMap<String, Option<CachedModel>> = BTreeMap::new();
    let mut grid = vec![UNVISITED; side * side];
    let mut hits = 0usize;

    // Pass 1: authored terrain (`multiblend` / `dota_terrain`) and `water_dota` meshes.
    // Pass 2 (fallback for maps without multiblend, e.g. hero_demo): low ground meshes.
    for terrain_only in [true, false] {
        if !terrain_only && hits > side * side / 8 {
            break;
        }
        for prop in &data.geometry.placements {
            let override_has_terrain = prop
                .material_overrides
                .iter()
                .any(|o| is_terrain_material_path(install, &mut mat_cache, &o.material));
            if terrain_only
                && !override_has_terrain
                && !model_references_terrain(
                    install,
                    &mut mat_cache,
                    &mut model_has_terrain,
                    &prop.model,
                )
            {
                continue;
            }
            let key = compiled(&prop.model);
            let cached = decoded_models
                .entry(key)
                .or_insert_with(|| decode_height_model(install, &mut mat_cache, &prop.model));
            let Some(cached) = cached.as_ref() else {
                continue;
            };
            let Some(transform) = convert_transform(prop.transform) else {
                continue;
            };
            let model = &cached.model;
            let Some(lod) = model.levels().next() else {
                continue;
            };
            let skin = resolve_skin(model, prop.skin.as_deref());
            let body = entity_body(lumps, prop.source);
            let mask = model.body_mask(body).unwrap_or(model.default_mask);

            for (mi, mesh) in model.meshes.iter().enumerate() {
                if mesh.lod_mask & (1_u64 << lod.bit()) == 0
                    || (mesh.group_mask != 0 && mesh.group_mask & mask == 0)
                {
                    continue;
                }
                for (di, primitive) in mesh.primitives.iter().enumerate() {
                    if prop.draw_call.is_some_and(|d| mi != 0 || di != d) {
                        continue;
                    }
                    let is_terrain = prop
                        .material_overrides
                        .iter()
                        .find(|o| o.mesh == mi && o.draw_call.is_none_or(|d| d == di))
                        .map(|o| is_terrain_material_path(install, &mut mat_cache, &o.material))
                        .unwrap_or_else(|| {
                            model
                                .material(primitive, skin)
                                .and_then(|link| cached.terrain_materials.get(&link).copied())
                                .unwrap_or(false)
                        });
                    if terrain_only && !is_terrain {
                        continue;
                    }
                    let Some(buffer) = mesh.buffers.get(usize::from(primitive.vertices)) else {
                        continue;
                    };
                    let mut raster = HeightRaster {
                        grid: &mut grid,
                        side,
                        min_x_q16: i128::from(min_x) << 16,
                        min_y_q16: i128::from(min_y) << 16,
                        cell_q16: i128::from(cell_q16),
                    };
                    hits += raster.triangles(buffer, &primitive.indices, transform, !terrain_only);
                }
            }
        }
    }

    if hits == 0 {
        return None;
    }

    let mut sum = 0_i128;
    let mut count = 0_i128;
    for &z in &grid {
        if z != UNVISITED {
            sum += i128::from(z);
            count += 1;
        }
    }
    let fallback = if count > 0 {
        (sum / count).clamp(i128::from(i32::MIN + 1), i128::from(i32::MAX)) as i32
    } else {
        128 << 16
    };
    fill_missing_cells(&mut grid, side, fallback);

    let hf = HeightField {
        min_xy: [
            min_x.saturating_add(sim_offset[0]),
            min_y.saturating_add(sim_offset[1]),
        ],
        cell_q16,
        size: [TERRAIN_SAMPLES, TERRAIN_SAMPLES],
        heights: grid,
    };
    hf.validate().ok()?;
    Some(hf)
}

fn entity_body(lumps: &[EntityLump], source: PlacementSource) -> Option<u64> {
    let PlacementSource::Entity { lump, entity } = source else {
        return None;
    };
    let value = lumps.get(lump)?.entities.get(entity)?.get("body")?;
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn is_terrain_material_path(
    install: &Install,
    cache: &mut BTreeMap<String, bool>,
    path: &str,
) -> bool {
    let key = compiled(path);
    if let Some(&hit) = cache.get(&key) {
        return hit;
    }
    let hit = install
        .resource(&key, |resource| {
            let mat = heatel::material::Source2Material::read(resource, &mut Budget::new(4 << 20))?;
            Ok(matches!(
                mat.shader_name().trim_end_matches(".vfx"),
                "multiblend" | "dota_terrain" | "water_dota"
            ))
        })
        .unwrap_or(false);
    cache.insert(key, hit);
    hit
}

fn model_references_terrain(
    install: &Install,
    mat_cache: &mut BTreeMap<String, bool>,
    model_cache: &mut BTreeMap<String, bool>,
    path: &str,
) -> bool {
    let key = compiled(path);
    if let Some(&hit) = model_cache.get(&key) {
        return hit;
    }
    let hit = install
        .resource(&key, |resource| {
            let refs = resource.external_refs()?;
            let mut found = false;
            for ext in refs {
                let target = ext.name.as_str();
                if target.ends_with(".vmat") || target.ends_with(".vmat_c") {
                    if is_terrain_material_path(install, mat_cache, target) {
                        found = true;
                        break;
                    }
                } else if (target.ends_with(".vmesh") || target.ends_with(".vmesh_c"))
                    && install
                        .resource(target, |mesh_res| {
                            let mesh_refs = mesh_res.external_refs()?;
                            Ok(mesh_refs.iter().any(|m| {
                                (m.name.ends_with(".vmat") || m.name.ends_with(".vmat_c"))
                                    && is_terrain_material_path(install, mat_cache, &m.name)
                            }))
                        })
                        .unwrap_or(false)
                {
                    found = true;
                    break;
                }
            }
            Ok(found)
        })
        .unwrap_or(false);
    model_cache.insert(key, hit);
    hit
}

fn decode_height_model(
    install: &Install,
    mat_cache: &mut BTreeMap<String, bool>,
    path: &str,
) -> Option<CachedModel> {
    let mut scratch = super::Plan::new(crate::Tier::Bc, 0);
    let model = install
        .resource(path, |resource| {
            super::models::read(install, resource, None, Class::World, &mut scratch)
        })
        .ok()?;
    let mut terrain_materials = BTreeMap::new();
    for skin in &model.skins {
        for &mat in &skin.materials {
            terrain_materials.entry(mat).or_insert_with(|| {
                scratch
                    .pending_path(mat.id())
                    .is_some_and(|p| is_terrain_material_path(install, mat_cache, p))
            });
        }
    }
    for mesh in &model.meshes {
        for prim in &mesh.primitives {
            terrain_materials.entry(prim.material).or_insert_with(|| {
                scratch
                    .pending_path(prim.material.id())
                    .is_some_and(|p| is_terrain_material_path(install, mat_cache, p))
            });
        }
    }
    Some(CachedModel {
        model,
        terrain_materials,
    })
}

fn resolve_skin(model: &Model, skin: Option<&str>) -> usize {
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

fn convert_transform(m: [[f32; 4]; 3]) -> Option<[[i64; 4]; 3]> {
    let mut out = [[0_i64; 4]; 3];
    for r in 0..3 {
        for c in 0..4 {
            out[r][c] = wide(m[r][c], 16).ok()?;
        }
    }
    Some(out)
}

fn transform_point(m: [[i64; 4]; 3], raw: [i64; 3]) -> [i128; 3] {
    let x = i128::from(raw[0]);
    let y = i128::from(raw[1]);
    let z = i128::from(raw[2]);
    let row = |r: usize| -> i128 {
        ((i128::from(m[r][0]) * x + i128::from(m[r][1]) * y + i128::from(m[r][2]) * z) >> 16)
            + i128::from(m[r][3])
    };
    [row(0), row(1), row(2)]
}

struct HeightRaster<'a> {
    grid: &'a mut [i32],
    side: usize,
    min_x_q16: i128,
    min_y_q16: i128,
    cell_q16: i128,
}

impl HeightRaster<'_> {
    fn triangles(
        &mut self,
        buffer: &VertexBuffer,
        indices: &[u32],
        transform: [[i64; 4]; 3],
        filter_ground: bool,
    ) -> usize {
        let mut hits = 0usize;
        let side = self.side;
        let last = (side - 1) as i128;
        let max_grid_x = self.min_x_q16 + last * self.cell_q16;
        let max_grid_y = self.min_y_q16 + last * self.cell_q16;
        let min_z_ground = -512_i128 << 16;
        let max_z_ground = 768_i128 << 16;

        for &[a, b, c] in indices.as_chunks::<3>().0 {
            let (Some(pa), Some(pb), Some(pc)) = (
                buffer.positions.get(a as usize),
                buffer.positions.get(b as usize),
                buffer.positions.get(c as usize),
            ) else {
                continue;
            };
            let p0 = transform_point(transform, pa);
            let p1 = transform_point(transform, pb);
            let p2 = transform_point(transform, pc);

            if filter_ground {
                let max_z = p0[2].max(p1[2]).max(p2[2]);
                let min_z = p0[2].min(p1[2]).min(p2[2]);
                if max_z > max_z_ground || min_z < min_z_ground {
                    continue;
                }
            }

            let tri_min_x = p0[0].min(p1[0]).min(p2[0]);
            let tri_max_x = p0[0].max(p1[0]).max(p2[0]);
            let tri_min_y = p0[1].min(p1[1]).min(p2[1]);
            let tri_max_y = p0[1].max(p1[1]).max(p2[1]);
            if tri_max_x < self.min_x_q16
                || tri_min_x > max_grid_x
                || tri_max_y < self.min_y_q16
                || tri_min_y > max_grid_y
            {
                continue;
            }

            // Shift XY deltas to Q8.8 (1/256 inch) so barycentric cross products never overflow i128.
            let ux = (p1[0] - p0[0]) >> 8;
            let uy = (p1[1] - p0[1]) >> 8;
            let vx = (p2[0] - p0[0]) >> 8;
            let vy = (p2[1] - p0[1]) >> 8;
            let denom = ux * vy - uy * vx;
            if denom.abs() < 64 {
                continue;
            }
            let d = denom.abs();
            let eps = d / 10_000;

            let gx0 = (tri_min_x - self.min_x_q16)
                .div_euclid(self.cell_q16)
                .clamp(0, last) as usize;
            let gx1 = (tri_max_x - self.min_x_q16 + self.cell_q16 - 1)
                .div_euclid(self.cell_q16)
                .clamp(0, last) as usize;
            let gy0 = (tri_min_y - self.min_y_q16)
                .div_euclid(self.cell_q16)
                .clamp(0, last) as usize;
            let gy1 = (tri_max_y - self.min_y_q16 + self.cell_q16 - 1)
                .div_euclid(self.cell_q16)
                .clamp(0, last) as usize;

            let dz1 = p1[2] - p0[2];
            let dz2 = p2[2] - p0[2];
            for gy in gy0..=gy1 {
                let py = self.min_y_q16 + (gy as i128) * self.cell_q16;
                let wy = (py - p0[1]) >> 8;
                for gx in gx0..=gx1 {
                    let px = self.min_x_q16 + (gx as i128) * self.cell_q16;
                    let wx = (px - p0[0]) >> 8;
                    let raw_s = wx * vy - wy * vx;
                    let raw_t = ux * wy - uy * wx;
                    let (ns, nt) = if denom > 0 {
                        (raw_s, raw_t)
                    } else {
                        (-raw_s, -raw_t)
                    };
                    if ns >= -eps && nt >= -eps && ns + nt <= d + eps {
                        let z_q16 = p0[2] + (ns * dz1 + nt * dz2) / d;
                        let z = z_q16.clamp(i128::from(i32::MIN + 1), i128::from(i32::MAX)) as i32;
                        let slot = &mut self.grid[gy * side + gx];
                        if z > *slot {
                            if *slot == UNVISITED {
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

fn fill_missing_cells(grid: &mut [i32], side: usize, fallback: i32) {
    let mut next = grid.to_vec();
    for _ in 0..16 {
        let mut remaining = 0usize;
        for y in 0..side {
            for x in 0..side {
                let idx = y * side + x;
                if grid[idx] != UNVISITED {
                    continue;
                }
                let mut sum = 0_i64;
                let mut n = 0_i64;
                for (dx, dy) in [(-1_isize, 0_isize), (1, 0), (0, -1), (0, 1)] {
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < side && (ny as usize) < side {
                        let v = grid[ny as usize * side + nx as usize];
                        if v != UNVISITED {
                            sum += i64::from(v);
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    next[idx] = (sum / n) as i32;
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
        if *v == UNVISITED {
            *v = fallback;
        }
    }
}
