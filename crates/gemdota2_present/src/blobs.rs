//! Pure-CPU metaball isosurface triangulation for `C_OP_RenderBlobs` particle renderers.
//!
//! Uses a conformal 6-tetrahedra Kuhn decomposition per grid voxel (Marching Tetrahedra) with a
//! smooth Wyvill cubic kernel `f(r) = (1 - (r / cutoff)^2)^3` and analytical gradient normals,
//! yielding a watertight, outward-oriented triangle mesh with per-triangle box-projected UVs
//! (zero seam-crossing triangles) ready for `gemdota2_render`'s existing surface material pipeline
//! (including `ice_surface_dota.vfx`).

use gemdota2_assets::{Link, Material};
use gemdota2_render::{BlobPoint, LiveBlob, Vertex};
use std::collections::BTreeMap;

/// Maximum grid sample corners (`nx * ny * nz`) evaluated for one blob batch so CPU/GPU cost stays
/// strictly bounded regardless of coordinate spread.
const MAX_GRID_SAMPLES: usize = 32_768;
/// Hard upper cap on contributing points per blob batch.
const MAX_BLOB_POINTS: usize = 256;
/// World units per UV repeat for box-projected blob coordinates (matches `ice_surface_dota`
/// `g_flTexCoordScale = 0.005` -> 200 world units per tile).
const UV_TILE_UNITS: f32 = 200.0;
/// Quantization step (world units) used for content-addressed blob mesh change detection.
const POS_QUANT_STEP: f32 = 2.0;

/// Six positive-orientation Kuhn tetrahedra partitioning `[0,1]^3` along the `(0,0,0)-(1,1,1)` diagonal.
/// Corner index `ix | (iy << 1) | (iz << 2)`.
const KUHN_TETS: [(usize, usize, usize, usize); 6] = [
    (0, 1, 3, 7),
    (0, 3, 2, 7),
    (0, 2, 6, 7),
    (0, 6, 4, 7),
    (0, 4, 5, 7),
    (0, 5, 1, 7),
];

/// Triangulated metaball surface centered around `origin` (Q16.16 world coordinates).
#[derive(Clone, Debug)]
pub(crate) struct BlobMesh {
    pub origin: [i32; 3],
    pub reach: f32,
    pub tint: [f32; 4],
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

/// Content-addressed signature of a blob batch so stationary walls reuse their resident GPU mesh
/// without rebuilding buffers on unchanged frames.
pub(crate) fn signature(material: Link<Material>, blob: &LiveBlob) -> u64 {
    let points = &blob.points[..blob.points.len().min(MAX_BLOB_POINTS)];
    let mut hasher = blake3::Hasher::new();
    hasher.update(&material.digest());
    hasher.update(&quant_i32(blob.cube_width, 0.5).to_le_bytes());
    hasher.update(&quant_i32(blob.cutoff_radius, 0.5).to_le_bytes());
    hasher.update(&quant_i32(blob.render_radius, 0.5).to_le_bytes());
    hasher.update(&(points.len() as u32).to_le_bytes());
    for pt in points {
        for c in pt.position {
            hasher.update(&quant_i32(c, POS_QUANT_STEP).to_le_bytes());
        }
        let alpha_q = (pt.alpha.clamp(0.0, 1.0) * 16.0).round() as u8;
        hasher.update(&[alpha_q]);
    }
    let bytes = hasher.finalize();
    u64::from_le_bytes(bytes.as_bytes()[..8].try_into().expect("eight bytes"))
}

fn quant_i32(v: f32, step: f32) -> i32 {
    if !v.is_finite() {
        return 0;
    }
    (v / step).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
}

/// Choose `(step, cells)` so the grid sample count `(cells[0]+1)*(cells[1]+1)*(cells[2]+1)` is
/// strictly `<= MAX_GRID_SAMPLES`, looping across degenerate 1D/2D/3D spans or cleanly refusing.
fn grid_dimensions(span: [f32; 3], initial_step: f32) -> Option<(f32, [usize; 3])> {
    if !initial_step.is_finite()
        || initial_step <= 0.0
        || !span.iter().all(|v| v.is_finite() && *v >= 0.0)
    {
        return None;
    }
    let cell_counts = |step: f32| -> Option<[usize; 3]> {
        let mut out = [1usize; 3];
        for a in 0..3 {
            let raw = (span[a] / step).ceil();
            if !raw.is_finite() {
                return None;
            }
            let cap = (MAX_GRID_SAMPLES * 4) as f32;
            out[a] = raw.clamp(1.0, cap) as usize;
        }
        Some(out)
    };
    let sample_count = |cells: [usize; 3]| -> usize {
        cells[0]
            .saturating_add(1)
            .saturating_mul(cells[1].saturating_add(1))
            .saturating_mul(cells[2].saturating_add(1))
    };

    let mut step = initial_step;
    let mut cells = cell_counts(step)?;
    for _ in 0..48 {
        let samples = sample_count(cells);
        if samples <= MAX_GRID_SAMPLES {
            return Some((step, cells));
        }
        let active_axes = cells.iter().filter(|&&c| c > 1).count();
        if active_axes == 0 {
            return None;
        }
        let ratio = samples as f32 / MAX_GRID_SAMPLES as f32;
        let root = match active_axes {
            1 => ratio,
            2 => ratio.sqrt(),
            _ => {
                // Deterministic cube root via Newton iterations (exact IEEE-754 arithmetic).
                let mut x = ratio.sqrt().max(1.0);
                for _ in 0..4 {
                    x = (2.0 * x + ratio / (x * x)) / 3.0;
                }
                x
            }
        };
        let scale = root.max(1.08);
        let mut next = step * scale;
        if active_axes == 1 {
            let max_span = span[0].max(span[1]).max(span[2]);
            let min_1d = max_span / ((MAX_GRID_SAMPLES / 4).saturating_sub(1) as f32);
            next = next.max(min_1d);
        }
        if !(next > step && next.is_finite()) {
            return None;
        }
        step = next;
        cells = cell_counts(step)?;
    }
    (sample_count(cells) <= MAX_GRID_SAMPLES).then_some((step, cells))
}

/// Evaluate the Wyvill metaball scalar field and its analytical gradient at world point `p`.
fn field_and_grad(p: [f32; 3], points: &[BlobPoint], inv_r2: f32) -> (f32, [f32; 3]) {
    let mut sum = 0.0_f32;
    let mut grad = [0.0_f32; 3];
    for pt in points {
        let dx = p[0] - pt.position[0];
        let dy = p[1] - pt.position[1];
        let dz = p[2] - pt.position[2];
        let d2 = dx * dx + dy * dy + dz * dz;
        let q = d2 * inv_r2;
        if q < 1.0 {
            let u = 1.0 - q;
            let u2 = u * u;
            let weight = pt.alpha;
            sum += weight * u2 * u;
            let factor = -6.0 * weight * u2 * inv_r2;
            grad[0] += factor * dx;
            grad[1] += factor * dy;
            grad[2] += factor * dz;
        }
    }
    (sum, grad)
}

/// Evaluate only the scalar field at world point `p`.
fn field_only(p: [f32; 3], points: &[BlobPoint], inv_r2: f32) -> f32 {
    let mut sum = 0.0_f32;
    for pt in points {
        let dx = p[0] - pt.position[0];
        let dy = p[1] - pt.position[1];
        let dz = p[2] - pt.position[2];
        let q = (dx * dx + dy * dy + dz * dz) * inv_r2;
        if q < 1.0 {
            let u = 1.0 - q;
            sum += pt.alpha * u * u * u;
        }
    }
    sum
}

/// Triangulate a `LiveBlob` batch into a centered, smooth, outward-oriented triangle mesh.
/// Returns `None` when the isosurface is empty, non-finite, or degenerate.
pub(crate) fn build_mesh(blob: &LiveBlob) -> Option<BlobMesh> {
    let points = &blob.points[..blob.points.len().min(MAX_BLOB_POINTS)];
    if points.is_empty() {
        return None;
    }
    if !blob.cutoff_radius.is_finite()
        || !blob.render_radius.is_finite()
        || !blob.cube_width.is_finite()
    {
        return None;
    }
    let cutoff = blob.cutoff_radius.max(4.0);
    let render = blob.render_radius.clamp(1.0, cutoff * 0.95);
    let ratio = (render / cutoff).clamp(0.05, 0.95);
    let q = 1.0 - ratio * ratio;
    let iso = q * q * q;
    let inv_r2 = 1.0 / (cutoff * cutoff);

    // Compute world-space bounds and mean color/alpha.
    let mut bmin = [f32::INFINITY; 3];
    let mut bmax = [f32::NEG_INFINITY; 3];
    let mut mean_color = [0.0_f32; 3];
    let mut max_alpha = 0.0_f32;
    for pt in points {
        for a in 0..3 {
            bmin[a] = bmin[a].min(pt.position[a]);
            bmax[a] = bmax[a].max(pt.position[a]);
            mean_color[a] += pt.color[a];
        }
        max_alpha = max_alpha.max(pt.alpha);
    }
    if !bmin.iter().all(|v| v.is_finite())
        || !bmax.iter().all(|v| v.is_finite())
        || !mean_color.iter().all(|v| v.is_finite())
        || !max_alpha.is_finite()
        || max_alpha <= 0.0
    {
        return None;
    }
    let inv_n = 1.0 / points.len() as f32;
    let tint = [
        (mean_color[0] * inv_n).clamp(0.0, 1.0),
        (mean_color[1] * inv_n).clamp(0.0, 1.0),
        (mean_color[2] * inv_n).clamp(0.0, 1.0),
        max_alpha.clamp(0.0, 1.0),
    ];

    let initial_step = blob.cube_width.clamp(6.0, cutoff * 0.8);
    let pad = cutoff + initial_step;
    let lo = [bmin[0] - pad, bmin[1] - pad, bmin[2] - pad];
    let hi = [bmax[0] + pad, bmax[1] + pad, bmax[2] + pad];
    let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let (step, cells) = grid_dimensions(span, initial_step)?;

    let nx = cells[0] + 1;
    let ny = cells[1] + 1;
    let nz = cells[2] + 1;
    let corner_idx = |ix: usize, iy: usize, iz: usize| -> usize { (iz * ny + iy) * nx + ix };

    // Sample the scalar field on grid corners.
    let mut field = vec![0.0_f32; nx * ny * nz];
    for iz in 0..nz {
        let z = lo[2] + iz as f32 * step;
        for iy in 0..ny {
            let y = lo[1] + iy as f32 * step;
            for ix in 0..nx {
                let x = lo[0] + ix as f32 * step;
                field[corner_idx(ix, iy, iz)] = field_only([x, y, z], points, inv_r2);
            }
        }
    }

    let centroid = [
        0.5 * (bmin[0] + bmax[0]),
        0.5 * (bmin[1] + bmax[1]),
        0.5 * (bmin[2] + bmax[2]),
    ];
    if !centroid.iter().all(|v| v.is_finite()) {
        return None;
    }

    #[derive(Clone, Copy)]
    struct GeomVertex {
        wp: [f32; 3],
        rel: [f32; 3],
        qpos: [i32; 3],
        normal: [f32; 3],
    }

    struct MeshBuilder<'a> {
        points: &'a [BlobPoint],
        centroid: [f32; 3],
        iso: f32,
        inv_r2: f32,
        geom: Vec<GeomVertex>,
        edge_cache: BTreeMap<(u32, u32), u32>,
        vertices: Vec<Vertex>,
        seam_cache: BTreeMap<(u32, u8), u32>,
        indices: Vec<u32>,
        reach_sq: f32,
    }

    impl MeshBuilder<'_> {
        fn edge_vertex(
            &mut self,
            c0: usize,
            p0: [f32; 3],
            f0: f32,
            c1: usize,
            p1: [f32; 3],
            f1: f32,
        ) -> u32 {
            let key = if c0 < c1 {
                (c0 as u32, c1 as u32)
            } else {
                (c1 as u32, c0 as u32)
            };
            if let Some(&idx) = self.edge_cache.get(&key) {
                return idx;
            }
            let denom = f1 - f0;
            let t = if denom.abs() > 1e-6 {
                ((self.iso - f0) / denom).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let wp = [
                p0[0] + (p1[0] - p0[0]) * t,
                p1[1] * t + p0[1] * (1.0 - t),
                p0[2] + (p1[2] - p0[2]) * t,
            ];
            let (_, grad) = field_and_grad(wp, self.points, self.inv_r2);
            let normal = normalize_or([-grad[0], -grad[1], -grad[2]], [0.0, 0.0, 1.0]);
            let rel = [
                wp[0] - self.centroid[0],
                wp[1] - self.centroid[1],
                wp[2] - self.centroid[2],
            ];
            self.reach_sq = self
                .reach_sq
                .max(rel[0] * rel[0] + rel[1] * rel[1] + rel[2] * rel[2]);
            let qpos = [
                (rel[0] * 65536.0).round() as i32,
                (rel[1] * 65536.0).round() as i32,
                (rel[2] * 65536.0).round() as i32,
            ];
            let idx = self.geom.len() as u32;
            self.geom.push(GeomVertex {
                wp,
                rel,
                qpos,
                normal,
            });
            self.edge_cache.insert(key, idx);
            idx
        }

        /// Emit or reuse a vertex projected onto `axis` so no triangle ever crosses a UV seam.
        fn projected_vertex(&mut self, geom_idx: u32, axis: u8) -> u32 {
            if let Some(&idx) = self.seam_cache.get(&(geom_idx, axis)) {
                return idx;
            }
            let gv = self.geom[geom_idx as usize];
            let (uv, u_dir, v_dir) = project_uv_frame(gv.wp, axis);
            // Orthogonalize tangent to vertex normal and compute consistent bitangent sign.
            let n = gv.normal;
            let d = dot(u_dir, n);
            let tang = normalize_or(
                [
                    u_dir[0] - n[0] * d,
                    u_dir[1] - n[1] * d,
                    u_dir[2] - n[2] * d,
                ],
                [1.0, 0.0, 0.0],
            );
            let sign = if dot(cross(n, tang), v_dir) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            let idx = self.vertices.len() as u32;
            self.vertices.push(Vertex {
                position: gv.qpos,
                normal: n,
                tangent: [tang[0], tang[1], tang[2], sign],
                uv,
                joints: [0; 8],
                weights: [0; 8],
                blend: [0.0; 4],
                softness: [0.0; 4],
                paint: [1.0; 4],
                face: 0,
            });
            self.seam_cache.insert((geom_idx, axis), idx);
            idx
        }

        fn push_oriented_tri(&mut self, g0: u32, g1: u32, g2: u32) {
            if g0 == g1 || g1 == g2 || g2 == g0 {
                return;
            }
            let a = self.geom[g0 as usize].rel;
            let b = self.geom[g1 as usize].rel;
            let c = self.geom[g2 as usize].rel;
            let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let face_n = cross(e1, e2);
            let n0 = self.geom[g0 as usize].normal;
            let n1 = self.geom[g1 as usize].normal;
            let n2 = self.geom[g2 as usize].normal;
            let avg_n = [
                n0[0] + n1[0] + n2[0],
                n0[1] + n1[1] + n2[1],
                n0[2] + n1[2] + n2[2],
            ];
            let axis = dominant_axis(avg_n);
            let v0 = self.projected_vertex(g0, axis);
            let v1 = self.projected_vertex(g1, axis);
            let v2 = self.projected_vertex(g2, axis);
            if dot(face_n, avg_n) >= 0.0 {
                self.indices.extend_from_slice(&[v0, v1, v2]);
            } else {
                self.indices.extend_from_slice(&[v0, v2, v1]);
            }
        }
    }

    let mut builder = MeshBuilder {
        points,
        centroid,
        iso,
        inv_r2,
        geom: Vec::new(),
        edge_cache: BTreeMap::new(),
        vertices: Vec::new(),
        seam_cache: BTreeMap::new(),
        indices: Vec::new(),
        reach_sq: 0.0,
    };

    for iz in 0..cells[2] {
        let z0 = lo[2] + iz as f32 * step;
        let z1 = z0 + step;
        for iy in 0..cells[1] {
            let y0 = lo[1] + iy as f32 * step;
            let y1 = y0 + step;
            for ix in 0..cells[0] {
                let c = [
                    corner_idx(ix, iy, iz),
                    corner_idx(ix + 1, iy, iz),
                    corner_idx(ix, iy + 1, iz),
                    corner_idx(ix + 1, iy + 1, iz),
                    corner_idx(ix, iy, iz + 1),
                    corner_idx(ix + 1, iy, iz + 1),
                    corner_idx(ix, iy + 1, iz + 1),
                    corner_idx(ix + 1, iy + 1, iz + 1),
                ];
                let fv = c.map(|idx| field[idx]);
                let mut inside_mask = 0_u8;
                for (bit, &v) in fv.iter().enumerate() {
                    if v >= iso {
                        inside_mask |= 1 << bit;
                    }
                }
                if inside_mask == 0 || inside_mask == 0xFF {
                    continue;
                }
                let x0 = lo[0] + ix as f32 * step;
                let x1 = x0 + step;
                let cp = [
                    [x0, y0, z0],
                    [x1, y0, z0],
                    [x0, y1, z0],
                    [x1, y1, z0],
                    [x0, y0, z1],
                    [x1, y0, z1],
                    [x0, y1, z1],
                    [x1, y1, z1],
                ];
                for (t0, t1, t2, t3) in KUHN_TETS {
                    let mut inside = [0_usize; 4];
                    let mut outside = [0_usize; 4];
                    let (mut n_in, mut n_out) = (0_usize, 0_usize);
                    for corner in [t0, t1, t2, t3] {
                        if fv[corner] >= iso {
                            inside[n_in] = corner;
                            n_in += 1;
                        } else {
                            outside[n_out] = corner;
                            n_out += 1;
                        }
                    }
                    match n_in {
                        1 => {
                            let a = inside[0];
                            let v0 = builder.edge_vertex(
                                c[a],
                                cp[a],
                                fv[a],
                                c[outside[0]],
                                cp[outside[0]],
                                fv[outside[0]],
                            );
                            let v1 = builder.edge_vertex(
                                c[a],
                                cp[a],
                                fv[a],
                                c[outside[1]],
                                cp[outside[1]],
                                fv[outside[1]],
                            );
                            let v2 = builder.edge_vertex(
                                c[a],
                                cp[a],
                                fv[a],
                                c[outside[2]],
                                cp[outside[2]],
                                fv[outside[2]],
                            );
                            builder.push_oriented_tri(v0, v1, v2);
                        }
                        3 => {
                            let a = outside[0];
                            let v0 = builder.edge_vertex(
                                c[a],
                                cp[a],
                                fv[a],
                                c[inside[0]],
                                cp[inside[0]],
                                fv[inside[0]],
                            );
                            let v1 = builder.edge_vertex(
                                c[a],
                                cp[a],
                                fv[a],
                                c[inside[1]],
                                cp[inside[1]],
                                fv[inside[1]],
                            );
                            let v2 = builder.edge_vertex(
                                c[a],
                                cp[a],
                                fv[a],
                                c[inside[2]],
                                cp[inside[2]],
                                fv[inside[2]],
                            );
                            builder.push_oriented_tri(v0, v1, v2);
                        }
                        2 => {
                            let (i0, i1) = (inside[0], inside[1]);
                            let (o0, o1) = (outside[0], outside[1]);
                            let e00 =
                                builder.edge_vertex(c[i0], cp[i0], fv[i0], c[o0], cp[o0], fv[o0]);
                            let e01 =
                                builder.edge_vertex(c[i0], cp[i0], fv[i0], c[o1], cp[o1], fv[o1]);
                            let e10 =
                                builder.edge_vertex(c[i1], cp[i1], fv[i1], c[o0], cp[o0], fv[o0]);
                            let e11 =
                                builder.edge_vertex(c[i1], cp[i1], fv[i1], c[o1], cp[o1], fv[o1]);
                            builder.push_oriented_tri(e00, e01, e11);
                            builder.push_oriented_tri(e00, e11, e10);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    if builder.indices.is_empty() {
        return None;
    }
    let origin = centroid.map(|v| (v * 65536.0).round() as i32);
    Some(BlobMesh {
        origin,
        reach: builder.reach_sq.sqrt().max(1.0),
        tint,
        vertices: builder.vertices,
        indices: builder.indices,
    })
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalize_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = dot(v, v);
    if len_sq > 1e-12 && len_sq.is_finite() {
        let inv = len_sq.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

fn dominant_axis(normal: [f32; 3]) -> u8 {
    let (ax, ay, az) = (normal[0].abs(), normal[1].abs(), normal[2].abs());
    if az >= ax && az >= ay {
        2
    } else if ax >= ay {
        0
    } else {
        1
    }
}

fn project_uv_frame(wp: [f32; 3], axis: u8) -> ([f32; 2], [f32; 3], [f32; 3]) {
    let (u, v, u_dir, v_dir) = match axis {
        2 => (wp[0], wp[1], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        0 => (wp[1], wp[2], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        _ => (wp[0], wp[2], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    };
    ([u / UV_TILE_UNITS, v / UV_TILE_UNITS], u_dir, v_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_render::{ParticleAssetId as AssetId, ParticleEffectId};

    #[test]
    fn metaball_line_fuses_into_watertight_outward_mesh() {
        let mut points = Vec::new();
        for i in 0..46 {
            points.push(BlobPoint {
                position: [-3900.0 + i as f32 * 25.0, -3500.0, 128.0],
                radius: 1.0,
                color: [0.8, 0.9, 1.0],
                alpha: 1.0,
            });
        }
        let blob = LiveBlob {
            effect: ParticleEffectId::new(1).unwrap(),
            system: 0,
            renderer: 0,
            material: AssetId::new(1).unwrap(),
            cube_width: 34.0,
            cutoff_radius: 68.0,
            render_radius: 25.0,
            points,
        };
        let mesh = build_mesh(&blob).expect("non-empty metaball mesh");
        assert!(mesh.vertices.len() > 200, "verts={}", mesh.vertices.len());
        assert_eq!(mesh.indices.len() % 3, 0);
        assert!(mesh.reach > 500.0, "reach={}", mesh.reach);

        // 1. Every triangle faces outward along the vertex normal average and has zero UV seam jumps.
        // 2. Every geometric edge is shared by exactly two triangles (watertight 2-manifold).
        let mut edge_counts: BTreeMap<([i32; 3], [i32; 3]), usize> = BTreeMap::new();
        let mut max_uv_span = 0.0_f32;
        for tri in mesh.indices.as_chunks::<3>().0 {
            let p = |i: u32| {
                mesh.vertices[i as usize]
                    .position
                    .map(|c| c as f32 / 65536.0)
            };
            let a = p(tri[0]);
            let b = p(tri[1]);
            let c = p(tri[2]);
            let n = cross(
                [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
                [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
            );
            let avg = [
                mesh.vertices[tri[0] as usize].normal[0]
                    + mesh.vertices[tri[1] as usize].normal[0]
                    + mesh.vertices[tri[2] as usize].normal[0],
                mesh.vertices[tri[0] as usize].normal[1]
                    + mesh.vertices[tri[1] as usize].normal[1]
                    + mesh.vertices[tri[2] as usize].normal[1],
                mesh.vertices[tri[0] as usize].normal[2]
                    + mesh.vertices[tri[1] as usize].normal[2]
                    + mesh.vertices[tri[2] as usize].normal[2],
            ];
            assert!(dot(n, avg) >= 0.0);

            for &(u, v) in &[(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let du = (mesh.vertices[u as usize].uv[0] - mesh.vertices[v as usize].uv[0]).abs();
                let dv = (mesh.vertices[u as usize].uv[1] - mesh.vertices[v as usize].uv[1]).abs();
                max_uv_span = max_uv_span.max(du.max(dv));

                let pu = mesh.vertices[u as usize].position;
                let pv = mesh.vertices[v as usize].position;
                let key = if pu < pv { (pu, pv) } else { (pv, pu) };
                *edge_counts.entry(key).or_insert(0) += 1;
            }
        }
        assert!(
            max_uv_span < 0.5,
            "expected zero seam-crossing triangles, got max UV edge span {max_uv_span}"
        );
        assert!(!edge_counts.is_empty());
        let non_manifold = edge_counts.values().filter(|&&c| c != 2).count();
        assert_eq!(
            non_manifold,
            0,
            "expected watertight mesh with every edge shared by 2 triangles (edges={})",
            edge_counts.len()
        );
    }

    #[test]
    fn grid_dimensions_strictly_bounded_on_extreme_spans_and_point_cap() {
        for (span, step) in [
            ([16_000.0, 150.0, 150.0], 10.0),
            ([1e8, 150.0, 150.0], 10.0),
            ([1e8, 1e8, 150.0], 10.0),
            ([1e8, 1e8, 1e8], 10.0),
        ] {
            let (chosen, cells) = grid_dimensions(span, step).expect("bounded grid");
            assert!(chosen.is_finite() && chosen >= step);
            let samples = (cells[0] + 1) * (cells[1] + 1) * (cells[2] + 1);
            assert!(
                samples <= MAX_GRID_SAMPLES,
                "span={span:?} produced {samples} > {MAX_GRID_SAMPLES} (cells={cells:?})"
            );
        }
        assert!(grid_dimensions([f32::INFINITY, 10.0, 10.0], 10.0).is_none());
        assert!(grid_dimensions([f32::NAN, 10.0, 10.0], 10.0).is_none());

        // Extreme coordinate span + over-cap point count must stay bounded and never panic/OOM.
        let mut pts = Vec::with_capacity(MAX_BLOB_POINTS + 100);
        pts.push(BlobPoint {
            position: [0.0, 0.0, 0.0],
            radius: 1.0,
            color: [1.0; 3],
            alpha: 1.0,
        });
        for i in 1..(MAX_BLOB_POINTS + 100) {
            pts.push(BlobPoint {
                position: [if i == 1 { 1e8 } else { i as f32 * 5.0 }, 0.0, 0.0],
                radius: 1.0,
                color: [1.0; 3],
                alpha: 1.0,
            });
        }
        let blob = LiveBlob {
            effect: ParticleEffectId::new(2).unwrap(),
            system: 0,
            renderer: 0,
            material: AssetId::new(1).unwrap(),
            cube_width: 10.0,
            cutoff_radius: 68.0,
            render_radius: 25.0,
            points: pts,
        };
        let _ = build_mesh(&blob);
    }
}
