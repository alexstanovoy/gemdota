use crate::{Error, OverlayPageId, Page, PageFormat, PageId, device::Limits};
use wgpu::{Features, TextureFormat as Format, TextureUsages as Usage, util::DeviceExt};

/// Convert a pure `PageFormat` into the corresponding `wgpu::TextureFormat`.
#[must_use]
pub const fn to_wgpu_format(format: PageFormat) -> Format {
    match format {
        PageFormat::R8Unorm => Format::R8Unorm,
        PageFormat::Rg8Unorm => Format::Rg8Unorm,
        PageFormat::Rgba8Unorm => Format::Rgba8Unorm,
        PageFormat::Rgba8UnormSrgb => Format::Rgba8UnormSrgb,
        PageFormat::Bgra8Unorm => Format::Bgra8Unorm,
        PageFormat::Bgra8UnormSrgb => Format::Bgra8UnormSrgb,
        PageFormat::Rgba16Float => Format::Rgba16Float,
        PageFormat::Bc1RgbaUnorm => Format::Bc1RgbaUnorm,
        PageFormat::Bc1RgbaUnormSrgb => Format::Bc1RgbaUnormSrgb,
        PageFormat::Bc3RgbaUnorm => Format::Bc3RgbaUnorm,
        PageFormat::Bc3RgbaUnormSrgb => Format::Bc3RgbaUnormSrgb,
        PageFormat::Bc4RUnorm => Format::Bc4RUnorm,
        PageFormat::Bc5RgUnorm => Format::Bc5RgUnorm,
        PageFormat::Bc6hRgbUfloat => Format::Bc6hRgbUfloat,
        PageFormat::Bc7RgbaUnorm => Format::Bc7RgbaUnorm,
        PageFormat::Bc7RgbaUnormSrgb => Format::Bc7RgbaUnormSrgb,
        PageFormat::Etc2Rgb8Unorm => Format::Etc2Rgb8Unorm,
        PageFormat::Etc2Rgb8UnormSrgb => Format::Etc2Rgb8UnormSrgb,
        PageFormat::Etc2Rgba8Unorm => Format::Etc2Rgba8Unorm,
        PageFormat::Etc2Rgba8UnormSrgb => Format::Etc2Rgba8UnormSrgb,
        PageFormat::Astc4x4Unorm => Format::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::Unorm,
        },
        PageFormat::Astc4x4UnormSrgb => Format::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        PageFormat::Astc6x6Unorm => Format::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::Unorm,
        },
        PageFormat::Astc6x6UnormSrgb => Format::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
    }
}

/// Convert a supported `wgpu::TextureFormat` into a pure `PageFormat`.
pub fn from_wgpu_format(format: Format) -> Result<PageFormat, Error> {
    match format {
        Format::R8Unorm => Ok(PageFormat::R8Unorm),
        Format::Rg8Unorm => Ok(PageFormat::Rg8Unorm),
        Format::Rgba8Unorm => Ok(PageFormat::Rgba8Unorm),
        Format::Rgba8UnormSrgb => Ok(PageFormat::Rgba8UnormSrgb),
        Format::Bgra8Unorm => Ok(PageFormat::Bgra8Unorm),
        Format::Bgra8UnormSrgb => Ok(PageFormat::Bgra8UnormSrgb),
        Format::Rgba16Float => Ok(PageFormat::Rgba16Float),
        Format::Bc1RgbaUnorm => Ok(PageFormat::Bc1RgbaUnorm),
        Format::Bc1RgbaUnormSrgb => Ok(PageFormat::Bc1RgbaUnormSrgb),
        Format::Bc3RgbaUnorm => Ok(PageFormat::Bc3RgbaUnorm),
        Format::Bc3RgbaUnormSrgb => Ok(PageFormat::Bc3RgbaUnormSrgb),
        Format::Bc4RUnorm => Ok(PageFormat::Bc4RUnorm),
        Format::Bc5RgUnorm => Ok(PageFormat::Bc5RgUnorm),
        Format::Bc6hRgbUfloat => Ok(PageFormat::Bc6hRgbUfloat),
        Format::Bc7RgbaUnorm => Ok(PageFormat::Bc7RgbaUnorm),
        Format::Bc7RgbaUnormSrgb => Ok(PageFormat::Bc7RgbaUnormSrgb),
        Format::Etc2Rgb8Unorm => Ok(PageFormat::Etc2Rgb8Unorm),
        Format::Etc2Rgb8UnormSrgb => Ok(PageFormat::Etc2Rgb8UnormSrgb),
        Format::Etc2Rgba8Unorm => Ok(PageFormat::Etc2Rgba8Unorm),
        Format::Etc2Rgba8UnormSrgb => Ok(PageFormat::Etc2Rgba8UnormSrgb),
        Format::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::Unorm,
        } => Ok(PageFormat::Astc4x4Unorm),
        Format::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        } => Ok(PageFormat::Astc4x4UnormSrgb),
        Format::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::Unorm,
        } => Ok(PageFormat::Astc6x6Unorm),
        Format::Astc {
            block: wgpu::AstcBlock::B6x6,
            channel: wgpu::AstcChannel::UnormSrgb,
        } => Ok(PageFormat::Astc6x6UnormSrgb),
        _ => Err(Error::Invalid("unsupported texture format")),
    }
}

/// Choose a pack before requesting a device. Only the selected compression
/// feature is required. Timestamp queries are optional on both platforms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tier {
    Bc,
    Astc,
    Etc2,
}

impl Tier {
    pub fn choose(available: Features) -> Result<Self, Error> {
        [Self::Bc, Self::Astc, Self::Etc2]
            .into_iter()
            .find(|tier| available.contains(tier.feature()))
            .ok_or(Error::Compression)
    }

    #[must_use]
    pub fn feature(self) -> Features {
        match self {
            Self::Bc => Features::TEXTURE_COMPRESSION_BC,
            Self::Astc => Features::TEXTURE_COMPRESSION_ASTC,
            Self::Etc2 => Features::TEXTURE_COMPRESSION_ETC2,
        }
    }
}

pub(crate) fn extent([width, height]: [u32; 2], layers: u32) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: layers,
    }
}

pub(crate) fn dimensions([x, y]: [u32; 2], limits: &Limits) -> bool {
    x.min(y) > 0 && x.max(y) <= limits.max_texture_2d()
}

pub(crate) fn validate_page(
    page: &Page<'_>,
    id: PageId,
    device: &wgpu::Device,
    limits: &Limits,
) -> Result<(), Error> {
    validate_with(page, device, limits, |msg| Error::Page(id, msg))
}

pub(crate) fn validate_overlay_page(
    page: &Page<'_>,
    id: OverlayPageId,
    device: &wgpu::Device,
    limits: &Limits,
) -> Result<(), Error> {
    validate_with(page, device, limits, |msg| Error::OverlayPage(id, msg))
}

pub(crate) fn validate_cube_page(
    page: &Page<'_>,
    device: &wgpu::Device,
    limits: &Limits,
) -> Result<(), Error> {
    if page.layers != 6 || page.size[0] != page.size[1] {
        return Err(Error::Invalid("cubemap must be square with 6 faces"));
    }
    validate_with(page, device, limits, Error::Invalid)
}

fn validate_with(
    page: &Page<'_>,
    device: &wgpu::Device,
    limits: &Limits,
    err: impl Fn(&'static str) -> Error,
) -> Result<(), Error> {
    let wgpu_format = to_wgpu_format(page.format);
    let [x, y] = page.size;
    let (bw, bh) = wgpu_format.block_dimensions();
    let allowed = wgpu_format.is_bcn()
        || wgpu_format.is_astc()
        || wgpu_format.required_features() == Features::TEXTURE_COMPRESSION_ETC2
        || matches!(
            wgpu_format,
            Format::R8Unorm | Format::Rg8Unorm | Format::Rgba8Unorm | Format::Rgba8UnormSrgb
        );
    if !allowed || !device.features().contains(wgpu_format.required_features()) {
        return Err(err("unsupported texture format or device tier"));
    }
    if page
        .display
        .into_iter()
        .zip(page.size)
        .any(|(v, max)| v == 0 || v > max)
        || !dimensions(page.size, limits)
        || !x.is_multiple_of(bw)
        || !y.is_multiple_of(bh)
        || !(1..=limits.max_array_layers()).contains(&page.layers)
        || !(1..=x.max(y).ilog2() + 1).contains(&page.mips)
    {
        return Err(err("invalid layer, mip or block dimensions"));
    }
    let block = wgpu_format
        .block_copy_size(None)
        .ok_or_else(|| err("unknown block size"))?;
    let mut bytes = 0_u64;
    for level in 0..page.mips {
        let width = (x >> level).max(1).div_ceil(bw);
        let height = (y >> level).max(1).div_ceil(bh);
        let level_size = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(block))
            .ok_or_else(|| err("mip size overflow"))?;
        bytes += u64::from(level_size) * u64::from(page.layers);
    }
    if page.data.len() as u64 != bytes {
        return Err(err("wrong byte length for mip chain"));
    }
    Ok(())
}

pub(crate) fn upload_page(
    page: &Page<'_>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> wgpu::TextureView {
    upload_labeled(
        page,
        device,
        queue,
        "material page",
        Usage::TEXTURE_BINDING,
        wgpu::TextureViewDimension::D2Array,
    )
}

pub(crate) fn upload_cube_page(
    page: &Page<'_>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> wgpu::TextureView {
    upload_labeled(
        page,
        device,
        queue,
        "cubemap page",
        Usage::TEXTURE_BINDING,
        wgpu::TextureViewDimension::Cube,
    )
}

pub(crate) fn upload_overlay_page(
    page: &Page<'_>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mutable: bool,
) -> wgpu::TextureView {
    let usage = if mutable {
        Usage::TEXTURE_BINDING | Usage::COPY_DST
    } else {
        Usage::TEXTURE_BINDING
    };
    let label = if mutable {
        "overlay atlas"
    } else {
        "overlay page"
    };
    upload_labeled(
        page,
        device,
        queue,
        label,
        usage,
        wgpu::TextureViewDimension::D2Array,
    )
}

fn upload_labeled(
    page: &Page<'_>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    usage: Usage,
    dimension: wgpu::TextureViewDimension,
) -> wgpu::TextureView {
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: extent(page.size, page.layers),
            dimension: wgpu::TextureDimension::D2,
            format: to_wgpu_format(page.format),
            mip_level_count: page.mips,
            sample_count: 1,
            usage,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::MipMajor,
        page.data,
    );
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dimension),
        ..Default::default()
    })
}

pub(crate) const HDR: Format = Format::Rgba16Float;
pub(crate) const DEPTH: Format = Format::Depth32Float;

pub(crate) fn texture(
    device: &wgpu::Device,
    name: &str,
    size: [u32; 2],
    format: Format,
    usage: Usage,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(name),
        size: extent(size, 1),
        format,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        usage,
        view_formats: &[],
    })
}

pub(crate) struct Patch<'a> {
    pub texture: &'a wgpu::Texture,
    pub layer: u32,
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub bytes: &'a [u8],
}

impl Patch<'_> {
    fn row(&self) -> u32 {
        let format = self.texture.format();
        self.size[0] / format.block_dimensions().0
            * format.block_copy_size(None).expect("validated format")
    }

    pub fn validate(&self, field: &'static str) -> Result<(), Error> {
        let [x, y] = self.origin;
        let [width, height] = self.size;
        let (bw, bh) = self.texture.format().block_dimensions();
        if width == 0
            || height == 0
            || self.texture.mip_level_count() != 1
            || self.layer >= self.texture.depth_or_array_layers()
            || x.checked_add(width)
                .is_none_or(|n| n > self.texture.width())
            || y.checked_add(height)
                .is_none_or(|n| n > self.texture.height())
            || !x.is_multiple_of(bw)
            || !y.is_multiple_of(bh)
            || !width.is_multiple_of(bw)
            || !height.is_multiple_of(bh)
            || u64::from(self.row()) * u64::from(height / bh) != self.bytes.len() as u64
        {
            return Err(Error::Invalid(field));
        }
        Ok(())
    }

    pub fn upload(self, queue: &wgpu::Queue) -> u64 {
        let [x, y] = self.origin;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x,
                    y,
                    z: self.layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            self.bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.row()),
                rows_per_image: None,
            },
            extent(self.size, 1),
        );
        self.bytes.len() as u64
    }
}
