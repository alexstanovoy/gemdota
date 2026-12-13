use crate::{Blend, Error, Material, Model, Page, Scene, Surface, Vertex, cull::with_w, gpu::*};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Shadow,
    Opaque,
    Water,
    Transparent,
}

pub(crate) const MAX_DRAWS: usize = 250;

#[derive(Clone, Copy)]
pub(crate) struct Pool {
    pub first: u32,
    pub count: u32,
    pub palette: u32,
    pub bones: u32,
    pub extent: [u32; 3],
    #[cfg(feature = "snapshot")]
    pub vertices: [u32; 2],
}

#[derive(Default)]
pub(crate) struct Geometry {
    pub pools: Vec<Pool>,
    pub slots: u32,
    pub bones: u32,
    pub vertices: Vec<GpuVertex>,
    pub indices: Vec<u32>,
    pub materials: Vec<GpuMaterial>,
    pub draws: Vec<GpuDraw>,
    pub buckets: Vec<GpuBucket>,
    pub visible: u32,
    pub shadows: usize,
    pub water: Option<usize>,
}

pub(crate) fn bounded<T>(size: u64, limit: u64, field: &'static str) -> Result<u32, Error> {
    if size > limit / size_of::<T>() as u64 || size > u64::from(u32::MAX) {
        return Err(Error::Limit(field));
    }
    Ok(size as u32)
}

impl Geometry {
    pub fn new(scene: &Scene<'_>, limits: &wgpu::Limits) -> Result<Self, Error> {
        let mut g = Self::default();
        let storage = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        bounded::<GpuMaterial>(scene.materials.len() as u64, storage, "material table")?;
        for material in scene.materials {
            g.materials.push(material.pack(scene.pages)?);
        }
        for model in scene.models {
            g.add_model(model, scene.materials, limits, storage)?;
        }
        // Build a stable list per stage. A later opaque material must never
        // overwrite earlier transparent geometry that didn't write depth.
        let buckets = std::mem::take(&mut g.buckets);
        let draws = std::mem::take(&mut g.draws);
        for stage in [
            Stage::Shadow,
            Stage::Opaque,
            Stage::Water,
            Stage::Transparent,
        ] {
            for (&bucket, &draw) in buckets.iter().zip(&draws) {
                let material = &scene.materials[bucket.material as usize];
                let include = match stage {
                    Stage::Shadow => material.casts_shadow,
                    Stage::Opaque => {
                        material.blend == Blend::Opaque && material.surface != Surface::Water
                    }
                    Stage::Water => material.surface == Surface::Water,
                    Stage::Transparent => {
                        material.blend != Blend::Opaque && material.surface != Surface::Water
                    }
                };
                if include {
                    if stage == Stage::Water && g.water.is_none() {
                        g.water = Some(g.buckets.len());
                    }
                    let plane_base = if stage == Stage::Shadow {
                        g.shadows += 1;
                        6
                    } else {
                        0
                    };
                    g.buckets.push(GpuBucket {
                        plane_base,
                        ..bucket
                    });
                    g.draws.push(draw);
                }
            }
        }
        if g.buckets.len() + 1 + usize::from(scene.overlay.is_some()) > MAX_DRAWS {
            return Err(Error::Limit("draws including shadow and composite"));
        }
        for bucket in &mut g.buckets {
            bucket.output = g.visible;
            g.visible = bounded::<[u32; 2]>(
                u64::from(g.visible) + u64::from(bucket.count),
                storage,
                "visible instances",
            )?;
        }
        Ok(g)
    }

    fn add_model(
        &mut self,
        model: &Model<'_>,
        materials: &[Material],
        limits: &wgpu::Limits,
        storage: u64,
    ) -> Result<(), Error> {
        if model.capacity == 0 || model.parts.is_empty() || model.bones > 65536 {
            return Err(Error::Invalid("model pool or joint count"));
        }
        let mut pool = Pool {
            first: self.slots,
            count: model.capacity,
            palette: self.bones,
            bones: model.bones,
            extent: [0; 3],
            #[cfg(feature = "snapshot")]
            vertices: [self.vertices.len() as u32, 0],
        };
        self.slots = bounded::<GpuSlot>(
            u64::from(self.slots) + u64::from(model.capacity),
            storage,
            "instance table",
        )?;
        self.bones = bounded::<GpuBone>(
            u64::from(self.bones) + u64::from(model.bones) * u64::from(model.capacity),
            storage,
            "bone table",
        )?;
        for part in model.parts {
            if part.material.0 as usize >= materials.len()
                || part.near > 32768
                || part.far.is_some_and(|far| far <= part.near || far > 32768)
            {
                return Err(Error::Invalid("part material or LOD interval"));
            }
            if part.indices.is_empty()
                || !part.indices.len().is_multiple_of(3)
                || part
                    .indices
                    .iter()
                    .any(|&i| i as usize >= part.vertices.len())
            {
                return Err(Error::Invalid("triangle indices"));
            }
            bounded::<GpuVertex>(
                self.vertices.len() as u64 + part.vertices.len() as u64,
                limits.max_buffer_size,
                "vertex buffer",
            )?;
            bounded::<u32>(
                self.indices.len() as u64 + part.indices.len() as u64,
                limits.max_buffer_size,
                "index buffer",
            )?;
            let base = self.vertices.len() as u32;
            let first_index = self.indices.len() as u32;
            for vertex in part.vertices {
                self.vertices.push(vertex.pack(&mut pool)?);
            }
            self.indices
                .extend(part.indices.iter().map(|index| index + base));
            let bucket = GpuBucket {
                first: pool.first,
                count: pool.count,
                material: part.material.0,
                near_squared: u32::from(part.near).pow(2),
                far_squared: part.far.map_or(u32::MAX, |far| u32::from(far).pow(2)),
                ..Default::default()
            };
            let index_count = part.indices.len() as u32;
            if materials[part.material.0 as usize].blend == Blend::Opaque
                && self.buckets.last() == Some(&bucket)
            {
                self.draws.last_mut().expect("paired draw").index_count += index_count;
            } else {
                if self.buckets.len() >= MAX_DRAWS {
                    return Err(Error::Limit("draw buckets"));
                }
                self.buckets.push(bucket);
                self.draws.push(GpuDraw {
                    first_index,
                    index_count,
                    ..Default::default()
                });
            }
        }
        #[cfg(feature = "snapshot")]
        {
            pool.vertices[1] = self.vertices.len() as u32 - pool.vertices[0];
        }
        self.pools.push(pool);
        Ok(())
    }
}

impl Vertex {
    fn pack(self, pool: &mut Pool) -> Result<GpuVertex, Error> {
        let weight: u32 = self.weights.into_iter().map(u32::from).sum();
        if !matches!(weight, 0 | 32768)
            || self
                .joints
                .into_iter()
                .zip(self.weights)
                .any(|(joint, weight)| weight > 0 && u32::from(joint) >= pool.bones)
        {
            return Err(Error::Invalid("vertex skin weights or joint"));
        }
        if self
            .normal
            .iter()
            .chain(&self.tangent)
            .chain(&self.uv)
            .chain(&self.blend)
            .chain(&self.paint)
            .chain(&self.softness)
            .any(|x| !x.is_finite())
        {
            return Err(Error::Invalid("non-finite vertex"));
        }
        if weight != 0 {
            for (extent, position) in pool.extent.iter_mut().zip(self.position) {
                *extent = (*extent).max(position.unsigned_abs());
            }
        }
        Ok(GpuVertex {
            position: with_w(self.position, 0),
            normal: with_w(self.normal, 0.),
            tangent: self.tangent,
            uv: self.uv,
            blend: self.blend,
            paint: self.paint,
            softness: self.softness,
            joints: bytemuck::cast(self.joints),
            weights: bytemuck::cast(self.weights),
            padding: [0; 2],
        })
    }
}

impl Material {
    fn pack(self, pages: &[Page<'_>]) -> Result<GpuMaterial, Error> {
        let images = [
            Some(self.color),
            self.normal.map(|n| n.0),
            self.masks[0],
            self.masks[1],
            self.fresnel,
            self.diffuse_warp,
        ];
        let mut scales = [[1.; 2]; 6];
        for (i, image) in images.iter().enumerate() {
            let Some(image) = image else { continue };
            let page = pages
                .get(image.page.0 as usize)
                .ok_or(Error::Page(image.page, "missing page"))?;
            let layers = if i == 0 && self.surface == Surface::MultiBlend && self.terrain.is_none()
            {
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
            if (i != 0 && i != 5 || self.ycocg) && page.format.is_srgb() {
                return Err(Error::Page(image.page, "sRGB data map"));
            }
        }
        if !(0.0..=1.0).contains(&self.cutoff)
            || !self.ambient_scale.is_finite()
            || self.floors.iter().any(|x| !(0.0..=1.0).contains(x))
            || self
                .tint
                .iter()
                .chain(&self.specular)
                .chain(&self.secondary_tint)
                .chain(&self.rim)
                .chain(&self.emission)
                .chain([&self.exponent])
                .any(|v| !v.is_finite())
            || self.blend != Blend::Opaque && self.casts_shadow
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
        let [warp, metal, glow, specular, exponent] = self.floors;
        let mut uv_transform = [[0.; 4]; 4];
        let mut terrain_tint = [[1.; 4]; 4];
        let mut indices = [0; 4];
        let mut terrain_secondary = [[0.; 4]; 4];
        let mut terrain_scroll = [[0.; 4]; 4];
        let mut terrain_normal = [[0.; 4]; 4];
        if let Some(layers) = self.terrain {
            if self.surface != Surface::MultiBlend || layers[0].color != self.color {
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
                indices[i] = layer.color.layer;
            }
        }
        let mut water = [[0.; 4]; 8];
        if self.water.is_some() != (self.surface == Surface::Water) {
            return Err(Error::Invalid("water family"));
        }
        if let Some(w) = self.water {
            water = [
                [w.normal_scale, w.interval, w.scroll, w.bump],
                [w.noise_scale, w.noise_strength, w.reflectance, 0.],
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
            if water.iter().flatten().any(|v| !v.is_finite())
                || w.interval <= 0.
                || w.normal_scale <= 0.
                || w.fog[3] <= 0.
                || self.normal.is_none()
                || self.masks[0].is_none()
            {
                return Err(Error::Invalid("water parameters"));
            }
        }
        let hero = [
            self.specular_scale,
            self.rim_floor,
            f32::from(self.warp_rows),
            f32::from(self.warp_after_shadow),
        ];
        if terrain_scroll
            .iter()
            .flatten()
            .chain(terrain_secondary.iter().flatten())
            .chain(&hero)
            .any(|n| !n.is_finite())
        {
            return Err(Error::Invalid("material response"));
        }
        Ok(GpuMaterial {
            hero,
            terrain_secondary,
            terrain_scroll,
            terrain_normal,
            uv_transform,
            terrain_tint,
            indices,
            water,
            tint: self.tint,
            secondary_cutoff: with_w(self.secondary_tint, self.cutoff),
            specular_exponent: with_w(self.specular, self.exponent),
            rim: with_w(self.rim, 0.),
            emission: with_w(self.emission, 0.),
            floors: [metal, glow, specular, exponent],
            factors: [warp, self.ambient_scale, 0., 0.],
            uv_main: pair(0),
            uv_masks: pair(2),
            uv_warps: pair(4),
            lookups: [
                self.fresnel.map_or(u32::MAX, |i| i.layer),
                self.diffuse_warp.map_or(u32::MAX, |i| i.layer),
                u32::from(self.ycocg),
                u32::from(self.blend == Blend::Opaque),
            ],
            layers: std::array::from_fn(|k| images[k].map_or(0, |i| i.layer)),
            flags: [
                self.surface as u32,
                self.normal.map_or(0, |(_, p)| p as u32),
                u32::from(self.masks[0].is_some()),
                u32::from(self.masks[1].is_some()),
            ],
        })
    }
}
