use crate::{Error, OverlayPageId, Page, PageId};
use wgpu::{Features, TextureFormat as Format, TextureUsages as Usage, util::DeviceExt};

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

pub(crate) fn dimensions([x, y]: [u32; 2], limits: &wgpu::Limits) -> bool {
    x.min(y) > 0 && x.max(y) <= limits.max_texture_dimension_2d
}

impl Page<'_> {
    pub(crate) fn validate(&self, id: PageId, device: &wgpu::Device) -> Result<(), Error> {
        self.validate_with(device, |msg| Error::Page(id, msg))
    }

    pub(crate) fn validate_overlay(
        &self,
        id: OverlayPageId,
        device: &wgpu::Device,
    ) -> Result<(), Error> {
        self.validate_with(device, |msg| Error::OverlayPage(id, msg))
    }

    fn validate_with(
        &self,
        device: &wgpu::Device,
        err: impl Fn(&'static str) -> Error,
    ) -> Result<(), Error> {
        let limits = device.limits();
        let [x, y] = self.size;
        let (bw, bh) = self.format.block_dimensions();
        let allowed = self.format.is_bcn()
            || self.format.is_astc()
            || self.format.required_features() == Features::TEXTURE_COMPRESSION_ETC2
            || matches!(
                self.format,
                Format::R8Unorm | Format::Rg8Unorm | Format::Rgba8Unorm | Format::Rgba8UnormSrgb
            );
        if !allowed || !device.features().contains(self.format.required_features()) {
            return Err(err("unsupported texture format or device tier"));
        }
        if self
            .display
            .into_iter()
            .zip(self.size)
            .any(|(v, max)| v == 0 || v > max)
            || !dimensions(self.size, &limits)
            || !x.is_multiple_of(bw)
            || !y.is_multiple_of(bh)
            || !(1..=limits.max_texture_array_layers).contains(&self.layers)
            || !(1..=x.max(y).ilog2() + 1).contains(&self.mips)
        {
            return Err(err("invalid layer, mip or block dimensions"));
        }
        let block = self
            .format
            .block_copy_size(None)
            .ok_or_else(|| err("unknown block size"))?;
        let mut bytes = 0_u64;
        for level in 0..self.mips {
            let width = (x >> level).max(1).div_ceil(bw);
            let height = (y >> level).max(1).div_ceil(bh);
            let level_size = width
                .checked_mul(height)
                .and_then(|n| n.checked_mul(block))
                .ok_or_else(|| err("mip size overflow"))?;
            bytes += u64::from(level_size) * u64::from(self.layers);
        }
        if self.data.len() as u64 != bytes {
            return Err(err("wrong byte length for mip chain"));
        }
        Ok(())
    }

    pub(crate) fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
        self.upload_labeled(device, queue, "material page", Usage::TEXTURE_BINDING)
    }

    pub(crate) fn upload_overlay(
        &self,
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
        self.upload_labeled(device, queue, label, usage)
    }

    fn upload_labeled(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &'static str,
        usage: Usage,
    ) -> wgpu::TextureView {
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some(label),
                size: extent(self.size, self.layers),
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                mip_level_count: self.mips,
                sample_count: 1,
                usage,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::MipMajor,
            self.data,
        );
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    }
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
