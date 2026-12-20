//! Block-compressed GPU images. Extents distinguish authored content, display
//! rectangles and physical storage rounded up to a whole compression block.
use crate::{
    Error, Result, Tier,
    schema::Id,
    wire::{tags, wire},
};

tags! {pub enum Class { Interface = 1, Hero = 2, World = 3 }}
tags! {pub enum Role { Colour = 1, Normal = 2, Data = 3, Lookup = 4 }}
tags! {pub enum Format {
    Bc1 = 1, Bc3 = 2, Bc4 = 3, Bc5 = 4, Bc6h = 5, Bc7 = 6,
    Astc4 = 7, Astc6 = 8, Etc2Rgba = 9, Etc2Rgb = 10,
}}
tags! {pub enum Packing {
    Plain = 0, YCoCg = 1, Dxt5Normal = 2, HemiOct = 3, HemiOctBlueToAlpha = 4, NormalRg = 5,
}}

impl Format {
    pub fn block(self) -> u32 {
        if self == Self::Astc6 { 6 } else { 4 }
    }
    pub fn block_bytes(self) -> usize {
        if matches!(self, Self::Bc1 | Self::Bc4 | Self::Etc2Rgb) {
            8
        } else {
            16
        }
    }
    pub fn tier(self) -> Tier {
        match self {
            Self::Astc4 | Self::Astc6 => Tier::Astc,
            Self::Etc2Rgba | Self::Etc2Rgb => Tier::Etc2,
            _ => Tier::Bc,
        }
    }
    #[must_use]
    pub fn storage(self, extent: [u32; 2]) -> [u32; 2] {
        extent.map(|v| v.next_multiple_of(self.block()))
    }
}

/// Validated constructor arguments for [`Texture::new`].
#[derive(Debug)]
pub struct TextureParts {
    pub format: Format,
    pub packing: Packing,
    pub srgb: bool,
    pub extent: [u32; 2],
    pub display: [u32; 2],
    pub layers: u16,
    pub cube: bool,
    pub volume: bool,
    pub levels: Vec<Vec<u8>>,
    pub sequences: Vec<Sequence>,
}

#[derive(Debug, PartialEq)]
pub struct Texture {
    format: Format,
    packing: Packing,
    srgb: bool,
    extent: [u32; 2],
    display: [u32; 2],
    layers: u16,
    cube: bool,
    volume: bool,
    levels: Vec<Vec<u8>>,
    sequences: Vec<Sequence>,
}
wire!(Texture {
    format,
    packing,
    srgb,
    extent,
    display,
    layers,
    cube,
    volume,
    levels,
    sequences
});

impl Texture {
    /// Construct a validated GPU texture, checking transfer rules (`srgb` vs packing/format),
    /// dimensions, mip lengths, and sprite sheet bounds at creation time. Target-tier
    /// membership is checked against the active pack tier on insert and decode.
    pub fn new(parts: TextureParts) -> Result<Self> {
        let texture = Self {
            format: parts.format,
            packing: parts.packing,
            srgb: parts.srgb,
            extent: parts.extent,
            display: parts.display,
            layers: parts.layers,
            cube: parts.cube,
            volume: parts.volume,
            levels: parts.levels,
            sequences: parts.sequences,
        };
        texture.validate(texture.format.tier())?;
        Ok(texture)
    }

    pub fn format(&self) -> Format {
        self.format
    }
    pub fn packing(&self) -> Packing {
        self.packing
    }
    pub fn srgb(&self) -> bool {
        self.srgb
    }
    pub fn extent(&self) -> [u32; 2] {
        self.extent
    }
    pub fn display(&self) -> [u32; 2] {
        self.display
    }
    pub fn storage(&self) -> [u32; 2] {
        self.format.storage(self.extent)
    }
    /// Includes all six faces for each cube.
    pub fn layers(&self) -> u16 {
        self.layers
    }
    /// Volume slices are stored in depth order. For WebGPU adapters without
    /// sliced 3D compression, upload one 2D array per mip and interpolate depth.
    pub fn volume(&self) -> bool {
        self.volume
    }
    fn level_layers(&self, level: usize) -> usize {
        if self.volume {
            (usize::from(self.layers) >> level).max(1)
        } else {
            usize::from(self.layers)
        }
    }
    pub fn cube(&self) -> bool {
        self.cube
    }
    pub fn sequences(&self) -> &[Sequence] {
        &self.sequences
    }
    pub fn levels(&self) -> &[Vec<u8>] {
        &self.levels
    }
    pub fn gpu_bytes(&self) -> usize {
        self.levels.iter().map(Vec::len).sum()
    }

    fn layout(&self, level: usize) -> (usize, usize) {
        let [x, y] = self
            .storage()
            .map(|v| (v >> level).max(1).div_ceil(self.format.block()) as usize);
        (x * self.format.block_bytes(), y)
    }

    pub(crate) fn validate(&self, tier: Tier) -> Result<Vec<Id>> {
        if self.format.tier() != tier
            || self.srgb
                && (self.packing != Packing::Plain
                    || matches!(self.format, Format::Bc4 | Format::Bc5 | Format::Bc6h))
        {
            return Err(Error::Invalid("texture tier or transfer"));
        }
        if self.layers == 0
            || self.layers > 2048
            || self.volume && self.cube
            || self.cube && (!self.layers.is_multiple_of(6) || self.extent[0] != self.extent[1])
            || self.extent.iter().any(|v| !(1..=16384).contains(v))
            || self
                .display
                .into_iter()
                .zip(self.extent)
                .any(|(d, s)| d == 0 || d > s)
            || self.levels.is_empty()
            || self.levels.len()
                > self.extent[0]
                    .max(self.extent[1])
                    .max(if self.volume {
                        u32::from(self.layers)
                    } else {
                        1
                    })
                    .ilog2() as usize
                    + 1
        {
            return Err(Error::Invalid("texture dimensions"));
        }
        for (level, bytes) in self.levels.iter().enumerate() {
            let (stride, rows) = self.layout(level);
            if (stride * rows).checked_mul(self.level_layers(level)) != Some(bytes.len()) {
                return Err(Error::Invalid("texture mip length"));
            }
        }
        validate_sheet(&self.sequences)?;
        Ok(Vec::new())
    }

    pub fn upload(&self) -> Upload<'_> {
        Upload {
            texture: self,
            level: 0,
            layer: 0,
            row: 0,
        }
    }
}

pub struct Upload<'a> {
    texture: &'a Texture,
    level: usize,
    layer: usize,
    row: usize,
}
pub struct BlockRows<'a> {
    pub level: usize,
    pub layer: usize,
    pub first_block_row: usize,
    pub block_rows: usize,
    pub row_bytes: usize,
    pub bytes: &'a [u8],
}
impl<'a> Upload<'a> {
    pub fn done(&self) -> bool {
        self.level == self.texture.levels.len()
    }

    /// Consumes whole block rows of one mip and one face. None with work
    /// pending means the shared byte budget cannot hold the next row.
    pub fn take(&mut self, budget: &mut usize) -> Option<BlockRows<'a>> {
        let level = self.texture.levels.get(self.level)?;
        let (stride, rows) = self.texture.layout(self.level);
        let n = (*budget / stride).min(rows - self.row);
        if n == 0 {
            return None;
        }
        let start = (self.layer * rows + self.row) * stride;
        let chunk = BlockRows {
            level: self.level,
            layer: self.layer,
            first_block_row: self.row,
            block_rows: n,
            row_bytes: stride,
            bytes: &level[start..start + n * stride],
        };
        *budget -= chunk.bytes.len();
        self.row += n;
        if self.row == rows {
            self.row = 0;
            self.layer += 1;
            if self.layer == self.texture.level_layers(self.level) {
                self.layer = 0;
                self.level += 1;
            }
        }
        Some(chunk)
    }
}

/// All sheet animations and images in file order, including repeated frames.
#[derive(Debug, PartialEq)]
pub struct Sequence {
    pub id: u32,
    pub name: String,
    pub clamp: bool,
    pub alpha_crop: bool,
    pub no_colour: bool,
    pub no_alpha: bool,
    pub parameters: Vec<Parameter>,
    pub total_time_q32: u64,
    pub frames: Vec<Frame>,
}
wire!(Sequence {
    id,
    name,
    clamp,
    alpha_crop,
    no_colour,
    no_alpha,
    parameters,
    total_time_q32,
    frames
});

#[derive(Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub value: f32,
}
wire!(Parameter { name, value });

#[derive(Debug, PartialEq)]
pub struct Frame {
    /// Authored display share, unsigned fixed point with 32 fractional bits.
    pub display_q32: u64,
    pub images: Vec<Image>,
}
wire!(Frame {
    display_q32,
    images
});

#[derive(Debug, PartialEq)]
pub struct Image {
    pub cropped: [f32; 4],
    pub uncropped: [f32; 4],
}
wire!(Image { cropped, uncropped });

fn validate_sheet(sequences: &[Sequence]) -> Result<()> {
    if sequences.len() > 1024 {
        return Err(Error::Limit("sprite sequences"));
    }
    let (mut frames, mut images, mut params) = (0, 0, 0);
    for sequence in sequences {
        frames += sequence.frames.len();
        params += sequence.parameters.len();
        if sequence
            .parameters
            .iter()
            .any(|param| !param.value.is_finite())
        {
            return Err(Error::Invalid("sprite parameter"));
        }
        for frame in &sequence.frames {
            images += frame.images.len();
            if frame.images.iter().any(|image| {
                image
                    .cropped
                    .iter()
                    .chain(&image.uncropped)
                    .any(|v| !v.is_finite())
            }) {
                return Err(Error::Invalid("sprite rectangle"));
            }
        }
    }
    if frames > 16384 || images > 65536 || params > 16384 {
        return Err(Error::Limit("sprite sheet"));
    }
    Ok(())
}
