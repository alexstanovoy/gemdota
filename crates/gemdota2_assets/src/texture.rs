//! Block-compressed GPU images stored with ALL mip levels contiguously in GPU upload order
//! (`mip0 || mip1 || ...`) inside a bundle's 16-byte-aligned [`AlignedBuf`](crate::AlignedBuf).
//!
//! Extents distinguish authored content, display rectangles and physical storage rounded up
//! to a whole compression block.
use crate::{
    Error, Result, Tier,
    aligned::{BulkBytes, bundle_wire},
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

#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    format: Format,
    packing: Packing,
    srgb: bool,
    extent: [u32; 2],
    display: [u32; 2],
    layers: u16,
    cube: bool,
    volume: bool,
    mip_count: u8,
    /// All mip levels stored contiguously in GPU upload order (`mip0 || mip1 || ...`).
    data: BulkBytes,
    sequences: Vec<Sequence>,
}
bundle_wire!(Texture {
    format,
    packing,
    srgb,
    extent,
    display,
    layers,
    cube,
    volume,
    mip_count,
    @bulk data,
    sequences
});

impl Texture {
    /// Construct a validated GPU texture, flattening mip levels once into a single
    /// contiguous 16-byte-aligned buffer in GPU upload order (`mip0 || mip1 || ...`).
    pub fn new(parts: TextureParts) -> Result<Self> {
        let mip_count =
            u8::try_from(parts.levels.len()).map_err(|_| Error::Invalid("texture mip count"))?;
        let total_bytes: usize = parts.levels.iter().map(Vec::len).sum();
        let mut flat = Vec::with_capacity(total_bytes);
        for level in &parts.levels {
            flat.extend_from_slice(level);
        }
        let texture = Self {
            format: parts.format,
            packing: parts.packing,
            srgb: parts.srgb,
            extent: parts.extent,
            display: parts.display,
            layers: parts.layers,
            cube: parts.cube,
            volume: parts.volume,
            mip_count,
            data: BulkBytes::from_bytes(&flat),
            sequences: parts.sequences,
        };
        // Also verify every supplied per-level length matched the expected layout before flattening.
        texture.validate(texture.format.tier())?;
        for (idx, level) in parts.levels.iter().enumerate() {
            let expected = texture
                .level_byte_len(idx)
                .ok_or(Error::Invalid("texture mip length"))?;
            if level.len() != expected {
                return Err(Error::Invalid("texture mip length"));
            }
        }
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
    /// Display dimensions clamped to GPU texture storage so 1-block collapsed
    /// constant textures sample across `[0, 1]` while preserving authored CSS dimensions.
    #[must_use]
    pub fn gpu_display(&self) -> [u32; 2] {
        let storage = self.storage();
        [
            self.display[0].min(storage[0]),
            self.display[1].min(storage[1]),
        ]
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
    /// Number of mip levels stored contiguously in [`Self::data`].
    #[must_use]
    pub const fn mip_count(&self) -> usize {
        self.mip_count as usize
    }
    /// Contiguous GPU-uploadable byte slice across all mip levels (`mip0 || mip1 || ...`).
    /// Borrows directly from the bundle's 16-byte-aligned [`AlignedBuf`] with zero copies.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        self.data.as_slice()
    }
    /// Zero-copy slice for a single mip level.
    #[must_use]
    pub fn level(&self, index: usize) -> Option<&[u8]> {
        if index >= self.mip_count() {
            return None;
        }
        let mut offset = 0usize;
        for lvl in 0..index {
            offset = offset.checked_add(self.level_byte_len(lvl)?)?;
        }
        let len = self.level_byte_len(index)?;
        self.data.as_slice().get(offset..offset.checked_add(len)?)
    }
    /// Iterator yielding each mip level's zero-copy byte slice in order `0..mip_count`.
    pub fn levels_iter(&self) -> impl ExactSizeIterator<Item = &[u8]> + '_ {
        let mut offset = 0usize;
        (0..self.mip_count()).map(move |lvl| {
            let len = self.level_byte_len(lvl).unwrap_or(0);
            let slice = &self.data.as_slice()[offset..offset + len];
            offset += len;
            slice
        })
    }
    #[must_use]
    pub const fn gpu_bytes(&self) -> usize {
        self.data.len()
    }

    /// Whether this texture's CPU mip payload has been released after GPU upload.
    #[must_use]
    pub const fn is_blob_released(&self) -> bool {
        self.data.is_empty() && self.mip_count > 0
    }

    /// Release the CPU mip payload while retaining dimensions, format, packing, and sprite sheet
    /// metadata so UI layout queries and resident GPU page lookups continue working cleanly.
    pub fn release_blobs(&mut self) -> usize {
        self.data.clear()
    }

    pub(crate) fn has_unreleased_blob(&self) -> bool {
        !self.data.is_empty()
    }

    pub(crate) fn collect_bulk<'a>(&'a mut self, out: &mut Vec<&'a mut BulkBytes>) {
        if !self.data.is_empty() {
            out.push(&mut self.data);
        }
    }

    fn layout(&self, level: usize) -> (usize, usize) {
        let [x, y] = self
            .storage()
            .map(|v| (v >> level).max(1).div_ceil(self.format.block()) as usize);
        (x * self.format.block_bytes(), y)
    }

    fn level_byte_len(&self, level: usize) -> Option<usize> {
        let (stride, rows) = self.layout(level);
        stride
            .checked_mul(rows)?
            .checked_mul(self.level_layers(level))
    }

    pub(crate) fn validate(&self, tier: Tier) -> Result<Vec<Id>> {
        if self.format.tier() != tier
            || self.srgb
                && (self.packing != Packing::Plain
                    || matches!(self.format, Format::Bc4 | Format::Bc5 | Format::Bc6h))
        {
            return Err(Error::Invalid("texture tier or transfer"));
        }
        let is_collapsed_solid = self.extent == [self.format.block(), self.format.block()]
            && self.mip_count == 1
            && self.layers == 1
            && !self.cube
            && !self.volume
            && self.sequences.is_empty();
        // Bound collapsed-solid display extents safely so a 64-byte texture cannot claim huge UI
        // dimensions (every real collapsed Dota 7029 texture fits well within 4096x4096).
        const MAX_COLLAPSED_DISPLAY: u32 = 4096;
        let display_ok = if is_collapsed_solid {
            self.display
                .iter()
                .all(|v| (1..=MAX_COLLAPSED_DISPLAY).contains(v))
        } else {
            self.display
                .into_iter()
                .zip(self.extent)
                .all(|(d, s)| d > 0 && d <= s)
        };
        if self.layers == 0
            || self.layers > 2048
            || self.volume && self.cube
            || self.cube && (!self.layers.is_multiple_of(6) || self.extent[0] != self.extent[1])
            || self.extent.iter().any(|v| !(1..=16384).contains(v))
            || !display_ok
            || self.mip_count == 0
        {
            return Err(Error::Invalid("texture dimensions"));
        }
        let max_dim = self.extent[0].max(self.extent[1]).max(if self.volume {
            u32::from(self.layers)
        } else {
            1
        });
        let max_mips = max_dim
            .checked_ilog2()
            .ok_or(Error::Invalid("texture dimensions"))? as usize
            + 1;
        if self.mip_count() > max_mips {
            return Err(Error::Invalid("texture dimensions"));
        }
        let mut total = 0usize;
        for level in 0..self.mip_count() {
            let len = self
                .level_byte_len(level)
                .ok_or(Error::Invalid("texture mip length"))?;
            total = total
                .checked_add(len)
                .ok_or(Error::Invalid("texture mip length"))?;
        }
        if total != self.data.len() {
            return Err(Error::Invalid("texture mip length"));
        }
        validate_sheet(&self.sequences)?;
        Ok(Vec::new())
    }

    pub fn upload(&self) -> Upload<'_> {
        Upload {
            texture: self,
            level: 0,
            level_offset: 0,
            layer: 0,
            row: 0,
        }
    }
}

pub struct Upload<'a> {
    texture: &'a Texture,
    level: usize,
    level_offset: usize,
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
        self.level == self.texture.mip_count()
    }

    /// Consumes whole block rows of one mip and one face. None with work
    /// pending means the shared byte budget cannot hold the next row.
    pub fn take(&mut self, budget: &mut usize) -> Option<BlockRows<'a>> {
        if self.level >= self.texture.mip_count() {
            return None;
        }
        let level_len = self.texture.level_byte_len(self.level)?;
        let level_bytes = &self.texture.data()[self.level_offset..self.level_offset + level_len];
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
            bytes: &level_bytes[start..start + n * stride],
        };
        *budget -= chunk.bytes.len();
        self.row += n;
        if self.row == rows {
            self.row = 0;
            self.layer += 1;
            if self.layer == self.texture.level_layers(self.level) {
                self.layer = 0;
                self.level_offset += level_len;
                self.level += 1;
            }
        }
        Some(chunk)
    }
}

/// All sheet animations and images in file order, including repeated frames.
#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub value: f32,
}
wire!(Parameter { name, value });

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Authored display share, unsigned fixed point with 32 fractional bits.
    pub display_q32: u64,
    pub images: Vec<Image>,
}
wire!(Frame {
    display_q32,
    images
});

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub cropped: [f32; 4],
    pub uncropped: [f32; 4],
}
wire!(Image { cropped, uncropped });

fn validate_sheet(sequences: &[Sequence]) -> Result<()> {
    if sequences.len() > 1024 {
        return Err(Error::Limit("sprite sequences"));
    }
    let (mut frames, mut images, mut params) = (0usize, 0usize, 0usize);
    for sequence in sequences {
        frames = frames.saturating_add(sequence.frames.len());
        params = params.saturating_add(sequence.parameters.len());
        if frames > 16384 || params > 16384 {
            return Err(Error::Limit("sprite sheet"));
        }
        if sequence
            .parameters
            .iter()
            .any(|param| !param.value.is_finite())
        {
            return Err(Error::Invalid("sprite parameter"));
        }
        for frame in &sequence.frames {
            images = images.saturating_add(frame.images.len());
            if images > 65536 {
                return Err(Error::Limit("sprite sheet"));
            }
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
    Ok(())
}
