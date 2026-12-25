//! Private, single-build fixture used by both headless and canvas hosts.
//! Archive contents, exported bytes and captures must remain on the user's machine.
use gemdota2_anim as anim;
use gemdota2_render::{
    particles::{Particle, SpriteDraw},
    *,
};
use serde::{Deserialize, Serialize};

#[cfg(not(target_arch = "wasm32"))]
pub mod cook;

pub const EPOCH: Epoch = Epoch::new(7);
const MAGIC: &[u8] = b"GD2FRAME\x05";
pub const SIZE: [u32; 2] = [1920, 1080];

#[derive(Serialize, Deserialize)]
pub struct Fixture {
    pub pages: Vec<Texture>,
    pub overlay_pages: Vec<Texture>,
    pub materials: Vec<Material>,
    pub world: Vec<Geometry>,
    pub units: Vec<Unit>,
    pub views: Vec<View>,
    #[serde(with = "serde_bytes")]
    pub rows: Vec<u8>,
    pub sprites: Vec<SpriteDraw>,
    pub hud: Vec<panorama::Publication>,
}

#[derive(Serialize, Deserialize)]
pub struct Texture {
    format: PageFormat,
    size: [u32; 2],
    display: [u32; 2],
    mips: u32,
    layers: u32,
    #[serde(with = "serde_bytes")]
    bytes: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
pub struct Geometry {
    pub material: MaterialId,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl Geometry {
    fn part(&self) -> Part<'_> {
        Part {
            material: self.material,
            vertices: &self.vertices,
            indices: &self.indices,
            near: 0,
            far: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Unit {
    #[serde(with = "serde_bytes")]
    pub body: Vec<u8>,
    pub activity: String,
    pub geometry: Vec<Geometry>,
    pub slots: Vec<Instance>,
    pub bones: u32,
}

fn actor(
    graph: &std::sync::Arc<anim::SequenceGraph>,
    action: &str,
    i: usize,
) -> Result<anim::Animator<'static>, String> {
    use anim::{
        Age, AnimIntent, DrawKey, GameTime, InstanceId, MatchId, OccurrenceId, Perspective, Phase,
        Rate, Selection, Slot, Timing,
    };
    let mut player = anim::Animator::new_shared(graph.clone());
    let activity = graph
        .activity(action)
        .ok_or_else(|| format!("no such activity {action}"))?;
    let phase = match action {
        "ACT_DOTA_RUN" => Phase::Walk,
        "ACT_DOTA_ATTACK" => Phase::Attack,
        _ => Phase::Cast,
    };
    player
        .start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Activity(activity, &[]),
                phase,
                key: DrawKey {
                    match_id: MatchId(7),
                    perspective: Perspective(1),
                    instance: InstanceId(i as u64),
                    occurrence: OccurrenceId(1),
                    role: 0,
                    path: 0,
                    ordinal: 0,
                },
                timing: Timing {
                    at: GameTime(0),
                    age: Age::from_micros(i as u64 * 1000).ok_or("pose age")?,
                    rate: Rate::NORMAL,
                },
            },
        )
        .map_err(|e| format!("{action}: {e:?}"))?;
    Ok(player)
}

impl Fixture {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(postcard::to_allocvec(self).expect("encode trusted fixture"));
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > 512 << 20 {
            return Err("fixture exceeds 512 MiB".into());
        }
        let data = bytes
            .strip_prefix(MAGIC)
            .ok_or("unknown render fixture version")?;
        let (fixture, rest) = postcard::take_from_bytes::<Self>(data).map_err(|e| e.to_string())?;
        if !rest.is_empty()
            || fixture.views.is_empty()
            || fixture.units.len() > 256
            || (!fixture.units.is_empty() && fixture.hud.len() != 240)
            || !fixture.rows.len().is_multiple_of(size_of::<Particle>())
        {
            return Err("invalid fixture shape".into());
        }
        Ok(fixture)
    }

    pub fn build(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: PageFormat,
        populated: bool,
    ) -> Result<Renderer, String> {
        self.build_size(device, queue, format, populated, SIZE)
    }

    pub fn build_size(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: PageFormat,
        populated: bool,
        size: [u32; 2],
    ) -> Result<Renderer, String> {
        let config = Config {
            size,
            format,
            shadow_size: 2048,
            batching: Batching::Indirect,
            timestamps: true,
            max_bytes: 1 << 30,
        };
        let pages: Vec<_> = self
            .pages
            .iter()
            .map(|p| Page {
                size: p.size,
                display: p.display,
                format: p.format,
                data: &p.bytes,
                mips: p.mips,
                layers: p.layers,
            })
            .collect();
        let overlay_pages: Vec<_> = self
            .overlay_pages
            .iter()
            .map(|p| Page {
                size: p.size,
                display: p.display,
                format: p.format,
                data: &p.bytes,
                mips: p.mips,
                layers: p.layers,
            })
            .collect();
        let units = if populated {
            self.units.as_slice()
        } else {
            &[]
        };
        let map: Vec<_> = self.world.iter().map(Geometry::part).collect();
        let pieces: Vec<Vec<_>> = units
            .iter()
            .map(|u| u.geometry.iter().map(Geometry::part).collect())
            .collect();
        let mut models = vec![Model {
            capacity: 1,
            bones: 0,
            faces: 0,
            parts: &map,
        }];
        for (u, parts) in units.iter().zip(&pieces) {
            models.push(Model {
                capacity: u.slots.len() as u32,
                bones: u.bones,
                faces: 0,
                parts,
            });
        }
        let mut renderer = Renderer::new(
            device,
            queue,
            config,
            &Scene {
                epoch: EPOCH,
                first_sequence: 0,
                pages: &pages,
                materials: &self.materials,
                models: &models,
                fog_size: [1, 1],
                overlay: if populated {
                    if overlay_pages.is_empty() {
                        return Err("HUD page".into());
                    }
                    Some(Overlay {
                        pages: &overlay_pages,
                        capacity: self
                            .hud
                            .iter()
                            .map(|p| p.length)
                            .max()
                            .ok_or("HUD baseline")?,
                    })
                } else {
                    None
                },
            },
        )
        .map_err(|e| e.to_string())?;
        let id = |i: usize, j: usize| InstanceId {
            model: ModelId::new(i as u32),
            slot: j as u32,
            generation: 1,
        };
        let map_instance = Instance {
            from: Transform::IDENTITY,
            to: Transform::IDENTITY,
            tint: [1.; 4],
            cut: None,
            radius: u16::MAX,
        };
        let mut changes = vec![
            Delta::Spawn(id(0, 0), map_instance, &[]),
            Delta::Fog {
                origin: [0; 2],
                size: [1; 2],
                visibility: &[255],
            },
        ];
        if populated {
            changes.extend(self.hud[0].changes());
        }
        let mut graphs = Vec::new();
        let identity = [Bone::IDENTITY; anim::gpu::MAX_BONES];
        for (i, u) in units.iter().enumerate() {
            let graph = anim::SequenceGraph::read(
                &heatel::Resource::parse(&u.body).map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("{e:?}"))?;
            graphs.push(std::sync::Arc::new(graph));
            let palette = identity.get(..u.bones as usize).ok_or("palette length")?;
            for (j, &slot) in u.slots.iter().enumerate() {
                changes.push(Delta::Spawn(id(i + 1, j), slot, palette));
            }
        }
        renderer
            .apply(Batch {
                epoch: EPOCH,
                sequence: 0,
                changes: &changes,
            })
            .map_err(|e| e.to_string())?;
        if !populated {
            return Ok(renderer);
        }
        let mut animators = Vec::new();
        for (i, (graph, u)) in graphs.iter().zip(units).enumerate() {
            for j in 0..u.slots.len() {
                animators.push((id(i + 1, j), actor(graph, &u.activity, animators.len())?));
            }
        }
        let owners: Vec<_> = animators.iter().map(|(id, a)| (*id, a)).collect();
        renderer
            .set_animation(EPOCH, GameTime::from_micros(0), &owners)
            .map_err(|e| e.to_string())?;
        let rows: Vec<Particle> = self
            .rows
            .as_chunks::<{ size_of::<Particle>() }>()
            .0
            .iter()
            .map(|bytes| bytemuck::pod_read_unaligned(bytes))
            .collect();
        renderer
            .set_particles(EPOCH, &rows, &self.sprites)
            .map_err(|e| e.to_string())?;
        Ok(renderer)
    }
}

pub fn sample(
    renderer: &mut Renderer,
    mut view: View,
    target: &wgpu::TextureView,
    index: u32,
    hud: &[panorama::Publication],
) -> Result<FrameStats, Error> {
    // One scripted 1 s bracket at 240 evenly spaced sample instants. The
    // display driver can consume it at a different rate without changing it.
    let position = index % 240;
    let cut = &hud[position as usize];
    renderer.apply_ui(EPOCH, u64::from(index) + 1, cut)?;
    view.sample = Sample::from_q16((position * 65536 / 240) as u16);
    renderer.draw_at(
        view,
        GameTime::from_micros(i64::from(position) * 1_000_000 / 240),
        target,
    )
}
