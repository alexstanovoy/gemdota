//! What status effects paint bodies with: frost, stone, the blue of an illusion.
use crate::{
    Error, Page, PageId,
    device::{Limits, RenderDevice},
    gpu::{GpuStatusLook, WARP_SIDE},
    texture,
};
use gemdota2_draw::{ResidencyKey, StatusDraw};
use wgpu::{TextureFormat, TextureUsages, TextureView};

/// The most bodies that are painted at once.
pub const MAX_STATUS_LOOKS: usize = 256;
/// The most different tables of colours at once, and the most pictures laid over bodies.
const LAYERS: u32 = 16;
/// Of a picture that is laid over a body.
const DETAIL_SIDE: u32 = 256;
const DETAIL_LEVELS: u32 = DETAIL_SIDE.ilog2() + 1;
const FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;
/// What the pictures take. The levels of one come to a third more than the first of them.
pub(crate) const SHELF_BYTES: u64 = {
    let warp = WARP_SIDE as u64 * WARP_SIDE as u64 * WARP_SIDE as u64;
    let detail = (DETAIL_SIDE as u64 * DETAIL_SIDE as u64 * 4).div_ceil(3);
    (warp + detail) * 4 * LAYERS as u64
};
pub(crate) const LOOK_BYTES: u64 = (MAX_STATUS_LOOKS * size_of::<GpuStatusLook>()) as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusPicture {
    /// A table of colours by the colour a body has.
    Warp,
    /// Laid over the body.
    Detail,
}

#[derive(Clone, Copy)]
struct Held {
    key: ResidencyKey,
    /// When it was asked for last.
    asked: u64,
    /// The most of the picture one look at it may take in, in widths of it: a texel of the smallest
    /// level it has. Most pictures have but one level and are sharp from afar.
    coarsest: f32,
}

/// Pictures of one kind, each in a layer of its own.
struct Shelf {
    texture: wgpu::Texture,
    view: TextureView,
    /// By layer.
    held: Vec<Option<Held>>,
}

impl Shelf {
    fn new(device: &wgpu::Device, label: &str, size: [u32; 2], levels: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: LAYERS,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        Self {
            texture,
            view,
            held: vec![None; LAYERS as usize],
        }
    }

    fn layer_of(&self, key: ResidencyKey) -> Option<usize> {
        let mut held = self.held.iter();
        held.position(|held| held.is_some_and(|held| held.key == key))
    }

    /// The layer for another picture: a free one, or that of the one nobody has asked for the longest.
    /// None while all are asked for `now`.
    fn free_layer(&self, now: u64) -> Option<usize> {
        let layers = self.held.iter().enumerate();
        let age = |held: &Option<Held>| held.map_or(0, |held| held.asked + 1);
        let (layer, oldest) = layers.min_by_key(|(_, held)| age(held))?;
        oldest.is_none_or(|held| held.asked < now).then_some(layer)
    }
}

pub(crate) struct StatusLooks {
    /// By [`StatusPicture`]. There are none until a body is painted.
    shelves: Option<[Shelf; 2]>,
    /// What stands in for them.
    nothing: TextureView,
    pub looks: wgpu::Buffer,
    shown: Vec<GpuStatusLook>,
    /// Counts the frames that had any.
    now: u64,
}

impl StatusLooks {
    pub fn new(rd: &RenderDevice) -> Self {
        let looks = rd.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("status looks"),
            size: LOOK_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            shelves: None,
            nothing: rd.white_2d_array.clone(),
            looks,
            shown: Vec::new(),
            now: 1,
        }
    }

    pub fn has_shelves(&self) -> bool {
        self.shelves.is_some()
    }

    /// Makes room for pictures, which takes [`SHELF_BYTES`] from then on. All that has a
    /// [`Self::view`] of them needs a new one.
    pub fn set_up_shelves(&mut self, device: &wgpu::Device) {
        let warp = [WARP_SIDE * WARP_SIDE, WARP_SIDE];
        let detail = [DETAIL_SIDE; 2];
        self.shelves = Some([
            Shelf::new(device, "status warps", warp, 1),
            Shelf::new(device, "status details", detail, DETAIL_LEVELS),
        ]);
    }

    /// The pictures of a kind side by side.
    pub fn view(&self, of: StatusPicture) -> &TextureView {
        let shelves = self.shelves.as_ref();
        shelves.map_or(&self.nothing, |shelves| &shelves[of as usize].view)
    }

    fn held(&self, of: StatusPicture, key: ResidencyKey) -> Option<(usize, Held)> {
        let shelf = &self.shelves.as_ref()?[of as usize];
        let layer = shelf.layer_of(key)?;
        Some((layer, shelf.held[layer]?))
    }

    /// Whether a picture is there, which it then stays for this frame.
    pub fn has(&mut self, of: StatusPicture, key: ResidencyKey) -> bool {
        let Some((layer, held)) = self.held(of, key) else {
            return false;
        };
        let asked = self.now;
        if let Some(shelves) = &mut self.shelves {
            shelves[of as usize].held[layer] = Some(Held { asked, ..held });
        }
        true
    }

    /// Take in a picture. False when there is no layer left for it in this frame, or no shelf at all.
    pub fn admit(
        &mut self,
        rd: &RenderDevice,
        of: StatusPicture,
        key: ResidencyKey,
        (page, is_packed): (&Page<'_>, bool),
    ) -> Result<bool, Error> {
        if self.has(of, key) {
            return Ok(true);
        }
        let now = self.now;
        let Some(shelves) = &mut self.shelves else {
            return Ok(false);
        };
        let shelf = &mut shelves[of as usize];
        let Some(layer) = shelf.free_layer(now) else {
            return Ok(false);
        };
        texture::validate_page(page, PageId::new(0), rd.device(), &Limits::portable())?;
        let source = texture::upload_page(page, rd.device(), rd.queue());
        let packed = u32::from(is_packed);
        let side = page.size[0].max(page.size[1]);
        let mut encoder = rd.device().create_command_encoder(&Default::default());
        for level in 0..shelf.texture.mip_level_count() {
            let wide = side / (DETAIL_SIDE >> level).max(1);
            let read = wide.max(1).ilog2().min(page.mips - 1);
            let read = if of == StatusPicture::Warp { 0 } else { read };
            let target = shelf.texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_mip_level: level,
                mip_level_count: Some(1),
                base_array_layer: layer as u32,
                array_layer_count: Some(1),
                ..Default::default()
            });
            rd.lay_status_picture(&mut encoder, of, &source, &target, packed | read << 1);
        }
        rd.queue().submit([encoder.finish()]);
        shelf.held[layer] = Some(Held {
            key,
            asked: now,
            coarsest: (1 << (page.mips - 1)) as f32 / side as f32,
        });
        Ok(true)
    }

    /// Show bodies with these looks from now on, each by its place here. What a look has no picture
    /// for is left out of it. Returns whether that changes anything.
    pub fn show(&mut self, queue: &wgpu::Queue, looks: &[StatusDraw]) -> bool {
        let rows = looks.iter().take(MAX_STATUS_LOOKS);
        let rows: Vec<_> = rows.map(|look| self.row(look)).collect();
        self.now += 1;
        let is_news = rows != self.shown;
        if is_news {
            queue.write_buffer(&self.looks, 0, bytemuck::cast_slice(&rows));
            self.shown = rows;
        }
        is_news
    }

    fn row(&self, look: &StatusDraw) -> GpuStatusLook {
        let warp = look
            .warp
            .and_then(|key| self.held(StatusPicture::Warp, key));
        let detail = look
            .detail
            .and_then(|key| self.held(StatusPicture::Detail, key));
        let coarsest = detail.map_or(0.0, |(_, held)| held.coarsest);
        let layer = |picture: Option<(usize, Held)>| picture.map_or(0, |(layer, _)| layer as u32);
        let weight = |there: bool, weight: f32| if there { weight.max(0.0) } else { 0.0 };
        let (sin, cos) = libm::sincosf(look.detail_turn);
        let scale = if look.detail_scale < 0.0 {
            1.0
        } else {
            look.detail_scale
        };
        let with = |[x, y, z]: [f32; 3], w: f32| [x, y, z, w];
        GpuStatusLook {
            layers: [layer(warp), layer(detail), look.detail_mode as u32, 0],
            weights: [
                weight(warp.is_some(), look.warp_weight),
                weight(detail.is_some(), look.detail_weight),
                look.ambient,
                look.least_metal,
            ],
            detail: [cos * scale, sin * scale, look.least_untinted, coarsest],
            rim: with(look.rim, look.least_specular),
            specular: with(look.specular, look.specular_scale),
            shine: [
                look.specular_exponent,
                look.least_exponent,
                look.rim_scale,
                look.least_self_illum,
            ],
            surroundings: [look.environment, look.least_diffuse_warp, 0.0, 0.0],
        }
    }
}

/// Draws one kind of picture into its layer by the fragment shader `entry`.
pub(crate) fn create_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    entry: &str,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("status_vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}
