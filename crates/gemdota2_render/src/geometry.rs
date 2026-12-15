use crate::{Blend, Error, Material, Page, Surface, Vertex, cull::with_w, gpu::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Shadow,
    Opaque,
    Water,
    Transparent,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PageMeta {
    pub size: [u32; 2],
    pub display: [u32; 2],
    pub layers: u32,
    pub format: crate::PageFormat,
}

impl PageMeta {
    pub(crate) fn from_page(page: &Page<'_>) -> Self {
        Self {
            size: page.size,
            display: page.display,
            layers: page.layers,
            format: page.format,
        }
    }
}

pub(crate) const MAX_DRAWS: usize = gemdota2_draw::MAX_SURFACE_BUCKETS;

/// Compact 32-byte GPU static world / prop vertex matching `StaticVertexIn` in `surface.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Zeroable, bytemuck::Pod)]
pub(crate) struct GpuStaticVertex {
    pub position: [f32; 3],
    pub normal_oct: [i16; 2],
    pub tangent_oct: [i16; 2],
    pub uv: [f32; 2],
    pub color: [u8; 4],
}
const _: () = {
    assert!(size_of::<GpuStaticVertex>() == 32);
    assert!(std::mem::offset_of!(GpuStaticVertex, position) == 0);
    assert!(std::mem::offset_of!(GpuStaticVertex, normal_oct) == 12);
    assert!(std::mem::offset_of!(GpuStaticVertex, tangent_oct) == 16);
    assert!(std::mem::offset_of!(GpuStaticVertex, uv) == 20);
    assert!(std::mem::offset_of!(GpuStaticVertex, color) == 28);
};

impl From<gemdota2_assets::StaticVertex> for GpuStaticVertex {
    fn from(v: gemdota2_assets::StaticVertex) -> Self {
        Self {
            position: v.position,
            normal_oct: v.normal_oct,
            tangent_oct: v.tangent_oct,
            uv: v.uv,
            color: v.color,
        }
    }
}

/// Compact 40-byte GPU terrain vertex matching `TerrainVertexIn` in `surface.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Zeroable, bytemuck::Pod)]
pub(crate) struct GpuTerrainVertex {
    pub base: GpuStaticVertex,
    pub blend: [u8; 4],
    pub softness: [u8; 4],
}
const _: () = {
    assert!(size_of::<GpuTerrainVertex>() == 40);
    assert!(std::mem::offset_of!(GpuTerrainVertex, base) == 0);
    assert!(std::mem::offset_of!(GpuTerrainVertex, blend) == 32);
    assert!(std::mem::offset_of!(GpuTerrainVertex, softness) == 36);
};

impl From<gemdota2_assets::TerrainVertex> for GpuTerrainVertex {
    fn from(v: gemdota2_assets::TerrainVertex) -> Self {
        Self {
            base: GpuStaticVertex::from(v.base),
            blend: v.blend,
            softness: v.softness,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Pool {
    pub first: u32,
    pub count: u32,
    pub palette: u32,
    pub bones: u32,
    pub extent: [u32; 3],
    #[cfg(feature = "snapshot")]
    pub vertex_chunk: u16,
    #[cfg(feature = "snapshot")]
    pub vertices: [u32; 2],
}

pub(crate) fn bounded<T>(size: u64, limit: u64, field: &'static str) -> Result<u32, Error> {
    if size > limit / size_of::<T>() as u64 || size > u64::from(u32::MAX) {
        return Err(Error::Limit(field));
    }
    Ok(size as u32)
}

pub(crate) fn pack_vertex(vertex: Vertex, pool: &mut Pool) -> Result<GpuVertex, Error> {
    let weight: u32 = vertex.weights.into_iter().map(u32::from).sum();
    if !matches!(weight, 0 | 32768)
        || vertex
            .joints
            .into_iter()
            .zip(vertex.weights)
            .any(|(joint, weight)| weight > 0 && u32::from(joint) >= pool.bones)
    {
        return Err(Error::Invalid("vertex skin weights or joint"));
    }
    if vertex
        .normal
        .iter()
        .chain(&vertex.tangent)
        .chain(&vertex.uv)
        .chain(&vertex.blend)
        .chain(&vertex.paint)
        .chain(&vertex.softness)
        .any(|x| !x.is_finite())
    {
        return Err(Error::Invalid("non-finite vertex"));
    }
    if weight != 0 {
        for (extent, position) in pool.extent.iter_mut().zip(vertex.position) {
            *extent = (*extent).max(position.unsigned_abs());
        }
    }
    Ok(GpuVertex {
        position: with_w(vertex.position, 0),
        normal: with_w(vertex.normal, 0.),
        tangent: vertex.tangent,
        uv: vertex.uv,
        blend: vertex.blend,
        paint: vertex.paint,
        softness: vertex.softness,
        joints: bytemuck::cast(vertex.joints),
        weights: bytemuck::cast(vertex.weights),
        padding: [0; 2],
    })
}

pub(crate) fn pack_material_meta(
    material: Material,
    pages: &[PageMeta],
) -> Result<GpuMaterial, Error> {
    if material.fresnel.is_some() && material.scroll_mask.is_some() {
        return Err(Error::Invalid("material fresnel and scroll_mask conflict"));
    }
    let images = [
        Some(material.color),
        material.normal.map(|n| n.0),
        material.masks[0],
        material.masks[1],
        material.fresnel.or(material.scroll_mask),
        material.diffuse_warp,
    ];
    let mut scales = [[1.; 2]; 6];
    for (i, image) in images.iter().enumerate() {
        let Some(image) = image else { continue };
        let page = pages
            .get(image.page.get() as usize)
            .ok_or(Error::Page(image.page, "missing page"))?;
        let layers =
            if i == 0 && material.surface == Surface::MultiBlend && material.terrain.is_none() {
                4
            } else {
                1
            };
        if image
            .layer
            .checked_add(layers)
            .is_none_or(|end| end > page.layers)
        {
            return Err(Error::Page(image.page, "layer range"));
        }
        scales[i] = std::array::from_fn(|j| page.display[j] as f32 / page.size[j] as f32);
        if (i != 0 && i != 5 || material.ycocg) && page.format.is_srgb() {
            return Err(Error::Page(image.page, "sRGB data map"));
        }
    }
    if !(0.0..=1.0).contains(&material.cutoff)
        || !material.ambient_scale.is_finite()
        || material.floors.iter().any(|x| !(0.0..=1.0).contains(x))
        || material
            .tint
            .iter()
            .chain(&material.specular)
            .chain(&material.secondary_tint)
            .chain(&material.rim)
            .chain(&material.emission)
            .chain([&material.exponent])
            .any(|v| !v.is_finite())
        || material.blend != Blend::Opaque && material.casts_shadow
    {
        return Err(Error::Invalid("material parameters or translucent caster"));
    }
    let pair = |i: usize| {
        [
            scales[i][0],
            scales[i][1],
            scales[i + 1][0],
            scales[i + 1][1],
        ]
    };
    let [warp, metal, glow, specular, exponent] = material.floors;
    let mut uv_transform = [[0.; 4]; 4];
    let mut terrain_tint = [[1.; 4]; 4];
    let mut indices = [0; 4];
    let mut terrain_secondary = [[0.; 4]; 4];
    let mut terrain_scroll = [[0.; 4]; 4];
    let mut terrain_normal = [[0.; 4]; 4];
    let mut terrain_spec_uv = [[0.; 4]; 4];
    let mut terrain_spec_layers = [0u32; 4];
    if let Some(layers) = material.terrain {
        if material.surface != Surface::MultiBlend || layers[0].color != material.color {
            return Err(Error::Invalid("terrain family"));
        }
        for (i, layer) in layers.iter().enumerate() {
            let page = pages
                .get(layer.color.page.get() as usize)
                .ok_or(Error::Invalid("terrain page"))?;
            if layer.color.layer >= page.layers
                || layer.scale <= 0.
                || !layer.scale.is_finite()
                || !layer.rotation_degrees.is_finite()
                || layer.tint.iter().any(|x| !x.is_finite())
                || (page.format.is_srgb() && layer.ycocg)
            {
                return Err(Error::Invalid("terrain layer"));
            }
            let (s, c) = libm::sincosf(layer.rotation_degrees.to_radians());
            uv_transform[i] = [
                c / layer.scale,
                s / layer.scale,
                page.display[0] as f32 / page.size[0] as f32,
                page.display[1] as f32 / page.size[1] as f32,
            ];
            terrain_tint[i] = with_w(layer.tint, if layer.ycocg { 1. } else { 0. });
            terrain_secondary[i] = with_w(layer.secondary, 0.);
            terrain_scroll[i] = [
                layer.offset[0],
                layer.offset[1],
                layer.scroll[0],
                layer.scroll[1],
            ];
            if let Some((image, packing)) = layer.normal {
                let normal = pages
                    .get(image.page.get() as usize)
                    .ok_or(Error::Invalid("terrain normal page"))?;
                if normal.format.is_srgb() || image.layer >= normal.layers {
                    return Err(Error::Invalid("terrain normal layer"));
                }
                terrain_normal[i] = [
                    normal.display[0] as f32 / normal.size[0] as f32,
                    normal.display[1] as f32 / normal.size[1] as f32,
                    packing as u32 as f32,
                    image.layer as f32,
                ];
            }
            if let Some(image) = layer.specular {
                let spec = pages
                    .get(image.page.get() as usize)
                    .ok_or(Error::Invalid("terrain specular page"))?;
                if spec.format.is_srgb() || image.layer >= spec.layers {
                    return Err(Error::Invalid("terrain specular layer"));
                }
                terrain_spec_uv[i] = [
                    spec.display[0] as f32 / spec.size[0] as f32,
                    spec.display[1] as f32 / spec.size[1] as f32,
                    1.0,
                    0.0,
                ];
                terrain_spec_layers[i] = image.layer;
            }
            indices[i] = layer.color.layer;
        }
    }
    let mut uv_detail = [1.0, 1.0, 0.0, 0.0];
    let mut detail_layer = 0u32;
    if let Some(image) = material.detail {
        let page = pages
            .get(image.page.get() as usize)
            .ok_or(Error::Page(image.page, "missing detail page"))?;
        if image.layer >= page.layers {
            return Err(Error::Page(image.page, "detail layer range"));
        }
        uv_detail = [
            page.display[0] as f32 / page.size[0] as f32,
            page.display[1] as f32 / page.size[1] as f32,
            0.0,
            0.0,
        ];
        detail_layer = image.layer;
    }
    let mut water = [[0.; 4]; 8];
    let mut water_force_override = 0.0_f32;
    let mut water_override_range = [0.0_f32; 2];
    if material.water.is_some() != (material.surface == Surface::Water) {
        return Err(Error::Invalid("water family"));
    }
    if let Some(w) = material.water {
        water = [
            [w.normal_scale, w.interval, w.scroll, w.bump],
            [
                w.noise_scale,
                w.noise_strength,
                w.reflectance,
                f32::from(w.fresnel),
            ],
            w.reflection,
            w.refraction,
            w.fog,
            [
                w.world_scale,
                w.time_scale,
                w.flow_exponent,
                w.shadow_factor,
            ],
            w.glint,
            with_w(w.reflection_tint, f32::from(w.shade_fog)),
        ];
        water_force_override = f32::from(w.force_fog_override);
        water_override_range = [w.fog_override_min, w.fog_override_max];
        if water
            .iter()
            .flatten()
            .chain(&water_override_range)
            .any(|v| !v.is_finite())
            || w.interval <= 0.
            || w.normal_scale <= 0.
            || w.fog[3] <= 0.
            || material.normal.is_none()
            || material.masks[0].is_none()
        {
            return Err(Error::Invalid("water parameters"));
        }
    }
    let hero = if material.surface == Surface::Hero {
        [
            material.specular_scale,
            material.rim_floor,
            f32::from(material.warp_rows),
            f32::from(material.warp_after_shadow),
        ]
    } else {
        material.scroll_uv
    };
    if terrain_scroll
        .iter()
        .flatten()
        .chain(terrain_secondary.iter().flatten())
        .chain(&hero)
        .chain(&material.detail_params)
        .chain(&material.detail_offset_rot_mode)
        .chain(&material.detail_tint)
        .chain(&material.env_params)
        .chain([&material.bump_strength])
        .any(|n| !n.is_finite())
        || material.bump_strength < 0.0
    {
        return Err(Error::Invalid("material response"));
    }
    let extra_bits = u32::from(material.worldspace_uvs)
        | (u32::from(material.modulate_specular_by_alpha) << 1)
        | (u32::from(material.detail.is_some()) << 2)
        | (u32::from(material.cube_map_exterior.is_some()) << 3)
        | (u32::from(material.cube_map_interior.is_some()) << 4);
    Ok(GpuMaterial {
        hero,
        detail_params: material.detail_params,
        detail_uv: material.detail_offset_rot_mode,
        detail_tint_bump: with_w(material.detail_tint, material.bump_strength),
        env_params: material.env_params,
        uv_detail,
        terrain_secondary,
        terrain_scroll,
        terrain_normal,
        terrain_spec_uv,
        terrain_spec_layers,
        uv_transform,
        terrain_tint,
        indices,
        water,
        tint: material.tint,
        secondary_cutoff: with_w(material.secondary_tint, material.cutoff),
        specular_exponent: with_w(material.specular, material.exponent),
        rim: with_w(material.rim, water_force_override),
        emission: with_w(material.emission, 0.),
        floors: [metal, glow, specular, exponent],
        factors: [
            warp,
            material.ambient_scale,
            water_override_range[0],
            water_override_range[1],
        ],
        uv_main: pair(0),
        uv_masks: pair(2),
        uv_warps: pair(4),
        lookups: [
            images[4].map_or(u32::MAX, |i| i.layer),
            material.diffuse_warp.map_or(u32::MAX, |i| i.layer),
            u32::from(material.ycocg),
            match material.blend {
                Blend::Alpha => 0,
                Blend::Opaque => 1,
                Blend::Additive => 2,
            },
        ],
        layers: std::array::from_fn(|k| images[k].map_or(0, |i| i.layer)),
        flags: [
            material.surface as u32,
            material.normal.map_or(0, |(_, p)| p as u32),
            u32::from(material.masks[0].is_some()),
            u32::from(material.masks[1].is_some()),
        ],
        extra_flags: [extra_bits, detail_layer, 0, 0],
    })
}
