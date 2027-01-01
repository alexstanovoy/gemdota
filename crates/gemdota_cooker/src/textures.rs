//! Native VTEX import. Never unpack the compiler's normal-map or YCoCg
//! swizzle on the way to a second block codec. The shader undoes it once.
use crate::{Error, Result};
use ctt_astcenc::{Context, Flags, Preset, Profile, Swizzle, bindings, config_init};
use gemdota_assets::{
    Texture, TextureParts, Tier,
    texture::{Class, Format, Packing, Role},
};
use heatel::texture::{
    EmbeddedImage, PixelFormat, Rgba8Options, TextureContent, TextureMeta, TextureMip, VTex,
    embedded_image,
};

/// The most mips a texture may have.
const MOST_LEVELS: u8 = 15;

/// Which top mips are dropped. UI and lookups always retain their authored resolution.
#[derive(Clone, Copy, Debug, Default)]
pub struct Trim {
    /// So many at least.
    pub levels: u8,
    /// As many as it takes for no side to be longer.
    pub longest: Option<u32>,
    /// But none that would leave the largest picture of a sheet smaller than this.
    pub picture: u32,
}

impl Trim {
    fn first_level(self, meta: &TextureMeta) -> Result<u8> {
        let longest = meta.width.max(meta.height);
        Ok(self.first_level_of(longest, largest_picture(meta)?, meta.mip_count))
    }

    pub(super) fn first_level_of(self, longest: u32, picture: u32, levels: u8) -> u8 {
        let is_small = |level: &u8| {
            let within = self.longest.is_none_or(|most| longest >> level <= most);
            within || picture >> (level + 1) < self.picture
        };
        let last = levels - 1;
        let first = self.levels.min(last);
        (first..last).find(is_small).unwrap_or(last)
    }
}

/// Some large sheets have no smaller level that could be taken for them, so it is made. None where
/// there is no need.
fn shrunk(
    source: &[u8],
    vtex: &VTex,
    trim: Trim,
    tier: Tier,
    class: Class,
) -> Result<Option<Texture>> {
    let meta = vtex.meta();
    let is_picture = matches!(vtex.content(), TextureContent::Colour)
        && meta.encoding_hint().is_none()
        && meta.flags.face_count() == 1
        && !meta.flags.is_volume()
        && meta.depth <= 1;
    if !is_picture || meta.mip_count != 1 || (class == Class::Interface && trim.longest.is_none()) {
        return Ok(None);
    }
    let longest = meta.width.max(meta.height);
    let halvings = trim.first_level_of(longest, largest_picture(meta)?, MOST_LEVELS);
    if halvings == 0 {
        return Ok(None);
    }
    let (mut rgba, mut extent) = decode_vtex_mip0(source)?;
    let mut meta = meta.clone();
    meta.display_rect = unpadded(extent, meta.display_rect);
    for _ in 0..halvings {
        (rgba, extent) = halved(&rgba, extent);
        let display = meta.display_rect;
        meta.display_rect = display.map(|sides| sides.map(|side| (side / 2).max(1)));
    }
    single_image(rgba, extent, Some(&meta), tier, class, Role::Colour).map(Some)
}

/// The part of a picture that is no padding, by the size its file has for it. Pictures are padded to
/// powers of two. Any other size is that of what the picture was made from, such as the one texel of
/// a plain colour that got its transparency from elsewhere, and all of the picture shows.
fn unpadded(stored: [u32; 2], shown: Option<[u32; 2]>) -> Option<[u32; 2]> {
    let sides = shown?;
    let is_padded = |(stored, shown): (u32, u32)| {
        stored == shown || shown.checked_next_power_of_two() == Some(stored)
    };
    stored
        .into_iter()
        .zip(sides)
        .all(is_padded)
        .then_some(sides)
}

/// A picture half as wide and as high, with its extent. Each of its texels is the mean of four. An odd
/// last row or column is left out.
fn halved(rgba: &[u8], [width, height]: [u32; 2]) -> (Vec<u8>, [u32; 2]) {
    let (texels, _) = rgba.as_chunks::<4>();
    let (width, height) = (width as usize, height as usize);
    let half = [width, height].map(|side| (side / 2).max(1));
    let mut out = vec![0; half[0] * half[1] * 4];
    let rows = out.as_chunks_mut::<4>().0.chunks_exact_mut(half[0]);
    for (y, row) in rows.enumerate() {
        let [above, below] = [y * 2, y * 2 + 1].map(|y| {
            let start = y.min(height - 1) * width;
            &texels[start..start + width]
        });
        for (x, texel) in row.iter_mut().enumerate() {
            let [left, right] = [x * 2, x * 2 + 1].map(|x| x.min(width - 1));
            let four = [above[left], above[right], below[left], below[right]];
            for (channel, mean) in texel.iter_mut().enumerate() {
                let sum = four.iter().map(|texel| u16::from(texel[channel]));
                *mean = ((sum.sum::<u16>() + 2) / 4) as u8;
            }
        }
    }
    (out, half.map(|side| side as u32))
}

/// The longer side of the largest picture of a sheet, or of the texture if it is none, in texels.
fn largest_picture(meta: &TextureMeta) -> Result<u32> {
    let whole = meta.width.max(meta.height);
    let Some(sheet) = &meta.sheet else {
        return Ok(whole);
    };
    let frames = sheet.sequences.iter().flat_map(|sequence| &sequence.frames);
    let mut largest = 0;
    for image in frames.flat_map(|frame| &frame.images) {
        let [left, top, right, bottom] = image.uncropped;
        for (from, to, side) in [(left, right, meta.width), (top, bottom, meta.height)] {
            let share = super::fields::wide(to, 32)? - super::fields::wide(from, 32)?;
            largest = largest.max((share * i64::from(side)) >> 32);
        }
    }
    // A sheet that names no picture is drawn whole.
    let largest = u32::try_from(largest).map_err(|_| Error::Invalid("picture of a sheet"))?;
    Ok(if largest == 0 { whole } else { largest })
}

/// `skip` is the requested number of top mips to drop.
pub fn texture(source: &[u8], tier: Tier, class: Class, role: Role, skip: u8) -> Result<Texture> {
    let trim = Trim {
        levels: skip,
        longest: None,
        picture: 0,
    };
    texture_with_svg_size(source, tier, class, role, trim, None)
}

/// Like [`texture`], but rasterizes `.vsvg` sources at `svg_size` when specified
/// (honoring XML `texturewidth`/`textureheight` so vector HUD icons stay crisp).
pub fn texture_with_svg_size(
    source: &[u8],
    tier: Tier,
    class: Class,
    role: Role,
    trim: Trim,
    svg_size: Option<[u32; 2]>,
) -> Result<Texture> {
    if source.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png(source, tier, class, role);
    }
    if let Ok(embedded) = embedded_image(source) {
        if let Some(EmbeddedImage::Jpeg(jpeg)) = embedded {
            return embedded_jpeg(
                jpeg,
                TextureMeta::read(source)?,
                tier,
                class,
                role,
                svg_size,
            );
        }
    } else if let Ok(file) = heatel::Resource::parse(source)
        && let Ok(vector) = heatel::panorama::source_from_resource(
            &file,
            heatel::panorama::SourceKind::Svg,
            &mut heatel::Budget::new(4 << 20),
        )
        && vector
            .text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with('<')
    {
        return svg(vector.text, svg_size, tier, class, role);
    }
    let vtex = VTex::parse(source)?;
    let meta = vtex.meta();
    if meta.mip_count == 0 || meta.mip_count > MOST_LEVELS {
        return Err(Error::Invalid("texture mip count"));
    }
    if role == Role::Colour
        && let Some(texture) = shrunk(source, &vtex, trim, tier, class)?
    {
        return Ok(texture);
    }
    let first = if role == Role::Lookup || (class == Class::Interface && trim.longest.is_none()) {
        0
    } else {
        trim.first_level(meta)?
    };
    let smaller = svg_size.map_or(0, |target| {
        halvings([meta.width, meta.height].map(u32::from), target)
    });
    let first = first.max(smaller.min(meta.mip_count - 1));
    let extent = [meta.width, meta.height].map(|v| (v >> first).max(1));
    let display = unpadded([meta.width, meta.height], meta.display_rect)
        .map_or(extent, |size| size.map(|v| (v >> first).max(1)));
    let faces = meta.flags.face_count();
    let layers = meta
        .depth
        .max(1)
        .checked_mul(faces)
        .filter(|n| *n <= 2048)
        .ok_or(Error::Limit("layers"))?;
    let packing = match vtex.content() {
        TextureContent::Colour
            if role == Role::Normal && vtex.pixel_format() == PixelFormat::Bc5 =>
        {
            Packing::NormalRg
        }
        TextureContent::Colour => Packing::Plain,
        TextureContent::Normal => Packing::Dxt5Normal,
        TextureContent::YCoCg => Packing::YCoCg,
        TextureContent::HemiOct {
            blue_to_alpha: true,
        } => Packing::HemiOctBlueToAlpha,
        TextureContent::HemiOct {
            blue_to_alpha: false,
        } => Packing::HemiOct,
        _ => return Err(Error::Invalid("VTEX packing")),
    };
    let srgb = role == Role::Colour && packing == Packing::Plain && meta.encoding_hint().is_none();
    let original = blocks(vtex.pixel_format());
    if vtex.pixel_format() == PixelFormat::Bc6h && tier != Tier::Bc {
        return Err(Error::Invalid("HDR texture requires HDR-capable tier"));
    }
    let format = target(tier, class, original);
    let sequences = sheet(meta)?;
    let base_storage = format.storage(extent);
    let mut encoder = Encoder::new(format, srgb)?;
    let end = if role == Role::Lookup {
        1
    } else {
        meta.mip_count
    };
    if let Some(collapsed) = try_collapse_vtex(
        &VtexCollapse {
            vtex: &vtex,
            first,
            end,
            extent,
            display,
            faces,
            layers,
            volume: meta.flags.is_volume(),
            class,
            role,
            original,
            format,
            packing,
            srgb,
            sequences: &sequences,
        },
        &mut encoder,
    )? {
        return Ok(collapsed);
    }
    let mut levels = Vec::new();
    for level in first..end {
        let mip = vtex.mip(level).ok_or(Error::Invalid("missing VTEX mip"))?;
        let storage = base_storage.map(|v| (v >> (level - first)).max(1));
        let data = encoder.level(mip, original, storage, faces)?;
        levels.push(data);
    }
    encoder.finish(TextureParts {
        format,
        packing,
        srgb,
        extent,
        display,
        layers: layers as u16,
        cube: faces == 6,
        volume: meta.flags.is_volume(),
        levels,
        sequences,
    })
}

struct VtexCollapse<'a> {
    vtex: &'a VTex,
    first: u8,
    end: u8,
    extent: [u32; 2],
    display: [u32; 2],
    faces: u32,
    layers: u32,
    volume: bool,
    class: Class,
    role: Role,
    original: Option<Format>,
    format: Format,
    packing: Packing,
    srgb: bool,
    sequences: &'a [gemdota_assets::texture::Sequence],
}

fn try_collapse_vtex(ctx: &VtexCollapse<'_>, encoder: &mut Encoder) -> Result<Option<Texture>> {
    let VtexCollapse {
        vtex,
        first,
        end,
        extent,
        display,
        faces,
        layers,
        volume,
        class,
        role,
        original,
        format,
        packing,
        srgb,
        sequences,
    } = *ctx;
    let block = format.block();
    if volume
        || faces != 1
        || layers != 1
        || role == Role::Lookup
        || !sequences.is_empty()
        || format == Format::Bc6h
        || (extent[0] <= block && extent[1] <= block)
        || u64::from(extent[0]).saturating_mul(u64::from(extent[1])) > 4096 * 4096
    {
        return Ok(None);
    }
    let mip0 = vtex.mip(first).ok_or(Error::Invalid("missing VTEX mip"))?;
    let [w, h, depth] = mip0.dimensions();
    if depth != 1 {
        return Ok(None);
    }
    let max_delta = collapse_threshold(class);
    let block_bytes = format.block_bytes();
    let base_storage = format.storage(extent);
    let expected_mip0_bytes = usize::try_from(
        u64::from(base_storage[0].div_ceil(block))
            * u64::from(base_storage[1].div_ceil(block))
            * block_bytes as u64,
    )
    .ok();

    let allow_transparent_collapse =
        class == Class::Interface && role == Role::Colour && packing == Packing::Plain;
    // Fast path for native block passthrough (covers BC1/BC3/BC4/BC5/BC7 + packed normals/YCoCg
    // without re-encoding).
    if original == Some(format)
        && expected_mip0_bytes == Some(mip0.data().len())
        && mip0.data().len() >= block_bytes
    {
        let raw = mip0.data();
        let all_blocks_identical = raw
            .chunks_exact(block_bytes)
            .all(|chunk| chunk == &raw[..block_bytes]);
        let color = if all_blocks_identical {
            let one = unpack(&raw[..block_bytes], format, block as usize, block as usize)?;
            collapsed_solid_color(&one, max_delta, allow_transparent_collapse)
        } else if is_surely_not_solid(raw, format, [w, h], max_delta, allow_transparent_collapse)? {
            None
        } else {
            let rgba = unpack(raw, format, w as usize, h as usize)?;
            collapsed_solid_color(&rgba, max_delta, allow_transparent_collapse)
        };
        let Some(mean) = color else {
            return Ok(None);
        };
        if !tail_mip_matches(
            vtex,
            first,
            end,
            original,
            mean,
            max_delta,
            allow_transparent_collapse && mean[3] == 0,
        )? {
            return Ok(None);
        }
        let single_block = if allow_transparent_collapse && mean[3] == 0 && format == Format::Bc3 {
            encoder.encode(
                solid_rgba_tile([0, 0, 0, 0], block),
                [block, block],
                [block, block],
            )?
        } else {
            let bx = (base_storage[0] / block) as usize;
            let by = (base_storage[1] / block) as usize;
            let pick_x = ((w / 2) / block).min((bx as u32).saturating_sub(1)) as usize;
            let pick_y = ((h / 2) / block).min((by as u32).saturating_sub(1)) as usize;
            let off = (pick_y * bx + pick_x) * block_bytes;
            raw[off..off + block_bytes].to_vec()
        };
        return Ok(Some(Texture::new(TextureParts {
            format,
            packing,
            srgb,
            extent: [block, block],
            display,
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![single_block],
            sequences: Vec::new(),
        })?));
    }

    // Transcoded / uncompressed VTEX path (RGBA8 -> BC3 / ETC2 / ASTC).
    let rgba = match original {
        Some(src_fmt) => {
            let data = mip0.image(0, 0).ok_or(Error::Invalid("VTEX face"))?;
            unpack(data, src_fmt, w as usize, h as usize)?
        }
        None => mip0.decode_rgba8(0, 0, Rgba8Options::default())?,
    };
    let Some(mean) = collapsed_solid_color(&rgba, max_delta, allow_transparent_collapse) else {
        return Ok(None);
    };
    if !tail_mip_matches(
        vtex,
        first,
        end,
        original,
        mean,
        max_delta,
        allow_transparent_collapse && mean[3] == 0,
    )? {
        return Ok(None);
    }
    let tile = solid_rgba_tile(mean, block);
    let encoded = encoder.encode(tile, [block, block], [block, block])?;
    let tex = Texture::new(TextureParts {
        format: if format == Format::Etc2Rgba && mean[3] == 255 {
            Format::Etc2Rgb
        } else {
            format
        },
        packing,
        srgb,
        extent: [block, block],
        display,
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![if format == Format::Etc2Rgba && mean[3] == 255 {
            encoded[8..].to_vec()
        } else {
            encoded
        }],
        sequences: Vec::new(),
    })?;
    Ok(Some(tex))
}

fn tail_mip_matches(
    vtex: &VTex,
    first: u8,
    end: u8,
    original: Option<Format>,
    mean: [u8; 4],
    max_delta: u8,
    transparent_only: bool,
) -> Result<bool> {
    if end <= first + 1 {
        return Ok(true);
    }
    let tail_idx = end - 1;
    let Some(tail) = vtex.mip(tail_idx) else {
        return Ok(true);
    };
    let [tw, th, _] = tail.dimensions();
    let rgba = match original {
        Some(src_fmt) => {
            let Some(data) = tail.image(0, 0) else {
                return Ok(true);
            };
            unpack(data, src_fmt, tw as usize, th as usize)?
        }
        None => tail.decode_rgba8(0, 0, Rgba8Options::default())?,
    };
    let slack = max_delta.saturating_add(2);
    if transparent_only {
        return Ok(rgba.as_chunks::<4>().0.iter().all(|px| px[3] <= slack));
    }
    Ok(rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px.iter().zip(mean).all(|(&a, b)| a.abs_diff(b) <= slack)))
}

fn collapse_threshold(class: Class) -> u8 {
    match class {
        Class::Interface => 1,
        Class::Hero | Class::World => 2,
    }
}

fn collapsed_solid_color(
    rgba: &[u8],
    max_delta: u8,
    allow_all_transparent: bool,
) -> Option<[u8; 4]> {
    let (pixels, rem) = rgba.as_chunks::<4>();
    if pixels.is_empty() || !rem.is_empty() {
        return None;
    }
    if allow_all_transparent && pixels.iter().all(|px| px[3] == 0) {
        return Some([0, 0, 0, 0]);
    }
    let mut lo = pixels[0];
    let mut hi = pixels[0];
    for &px in &pixels[1..] {
        for c in 0..4 {
            lo[c] = lo[c].min(px[c]);
            hi[c] = hi[c].max(px[c]);
            if hi[c] - lo[c] > max_delta {
                return None;
            }
        }
    }
    Some([
        ((u16::from(lo[0]) + u16::from(hi[0])) / 2) as u8,
        ((u16::from(lo[1]) + u16::from(hi[1])) / 2) as u8,
        ((u16::from(lo[2]) + u16::from(hi[2])) / 2) as u8,
        ((u16::from(lo[3]) + u16::from(hi[3])) / 2) as u8,
    ])
}

fn solid_rgba_tile(color: [u8; 4], block: u32) -> Vec<u8> {
    let count = (block * block) as usize;
    let mut out = Vec::with_capacity(count * 4);
    for _ in 0..count {
        out.extend_from_slice(&color);
    }
    out
}

fn blocks(pixel: PixelFormat) -> Option<Format> {
    match pixel {
        PixelFormat::Bc1 => Some(Format::Bc1),
        PixelFormat::Bc3 => Some(Format::Bc3),
        PixelFormat::Bc4 => Some(Format::Bc4),
        PixelFormat::Bc5 => Some(Format::Bc5),
        PixelFormat::Bc6h => Some(Format::Bc6h),
        PixelFormat::Bc7 => Some(Format::Bc7),
        PixelFormat::Etc2Rgba => Some(Format::Etc2Rgba),
        _ => None,
    }
}

fn target(tier: Tier, class: Class, original: Option<Format>) -> Format {
    match tier {
        Tier::Bc => original
            .filter(|format| format.tier() == Tier::Bc)
            .unwrap_or(Format::Bc3),
        Tier::Astc if class == Class::World => Format::Astc6,
        Tier::Astc => Format::Astc4,
        Tier::Etc2 => Format::Etc2Rgba,
    }
}

fn embedded_jpeg(
    jpeg: &[u8],
    mut meta: TextureMeta,
    tier: Tier,
    class: Class,
    role: Role,
    target_size: Option<[u32; 2]>,
) -> Result<Texture> {
    use zune_jpeg::{
        JpegDecoder,
        zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    };
    let options = DecoderOptions::default()
        .set_max_width(8192)
        .set_max_height(8192)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let mut rgba = decoder
        .decode()
        .map_err(|_| Error::Invalid("JPEG pixels"))?;
    let info = decoder.info().ok_or(Error::Invalid("JPEG dimensions"))?;
    let mut extent = [u32::from(info.width), u32::from(info.height)];
    let display = unpadded(extent, meta.display_rect).unwrap_or(extent);
    let times = target_size.map_or(0, |target| halvings(extent, target));
    for _ in 0..times {
        (rgba, extent) = halved(&rgba, extent);
    }
    meta.display_rect = Some(display.map(|side| (side >> times).max(1)));
    single_image(rgba, extent, Some(&meta), tier, class, role)
}

/// How often a picture can be halved and still be as large as `target`.
fn halvings(extent: [u32; 2], target: [u32; 2]) -> u8 {
    (0..15)
        .take_while(|&times| (0..2).all(|a| extent[a] >> (times + 1) >= target[a].max(1)))
        .count() as u8
}

fn svg(
    source: &str,
    target_size: Option<[u32; 2]>,
    tier: Tier,
    class: Class,
    role: Role,
) -> Result<Texture> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(source, &usvg::Options::default())
        .map_err(|_| Error::Invalid("SVG document"))?;
    let native = tree.size();
    let int = native.to_int_size();
    let size = match target_size {
        Some([w, h]) if w > 0 && h > 0 => [w, h],
        _ => [int.width(), int.height()],
    };
    if size.iter().any(|&v| v == 0 || v > 2048) {
        return Err(Error::Limit("SVG dimensions"));
    }
    let scale_axis = |target: u32, src: f32| -> Result<f32> {
        let src_q16 = super::fields::wide(src, 16)?;
        if src_q16 <= 0 {
            return Err(Error::Invalid("SVG dimensions"));
        }
        let num = u128::from(target) << 32;
        let den = src_q16 as u128;
        let ratio_q16 = ((num + den / 2) / den).min(u128::from(u32::MAX)) as u32;
        Ok(libm::ldexpf(ratio_q16 as f32, -16))
    };
    let transform = if target_size.is_some() {
        tiny_skia::Transform::from_scale(
            scale_axis(size[0], native.width())?,
            scale_axis(size[1], native.height())?,
        )
    } else {
        tiny_skia::Transform::identity()
    };
    let mut pixmap =
        tiny_skia::Pixmap::new(size[0], size[1]).ok_or(Error::Invalid("SVG pixmap"))?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let rgba: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    single_image(rgba, size, None, tier, class, role)
}

fn png(source: &[u8], tier: Tier, class: Class, role: Role) -> Result<Texture> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(source));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|_| Error::Invalid("PNG header"))?;
    let size = reader
        .output_buffer_size()
        .filter(|&n| n <= 128 << 20)
        .ok_or(Error::Limit("PNG bytes"))?;
    let mut pixels = vec![0; size];
    let image = reader
        .next_frame(&mut pixels)
        .map_err(|_| Error::Invalid("PNG pixels"))?;
    pixels.truncate(image.buffer_size());
    let rgba = match image.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Rgb => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        png::ColorType::Grayscale => pixels.into_iter().flat_map(|v| [v, v, v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => pixels
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[v, a]| [v, v, v, a])
            .collect(),
        _ => return Err(Error::Invalid("PNG colour type")),
    };
    single_image(rgba, [image.width, image.height], None, tier, class, role)
}

/// Decode mip 0 of a 2D Source 2 `.vtex_c` resource into tightly packed RGBA8 pixels.
pub(super) fn decode_vtex_mip0(source: &[u8]) -> Result<(Vec<u8>, [u32; 2])> {
    let vtex = VTex::parse(source)?;
    let mip = vtex.mip(0).ok_or(Error::Invalid("missing VTEX mip"))?;
    let [w, h, _] = mip.dimensions();
    let rgba = match blocks(vtex.pixel_format()) {
        Some(format) => {
            let data = mip.image(0, 0).ok_or(Error::Invalid("VTEX face"))?;
            unpack(data, format, w as usize, h as usize)?
        }
        None => mip.decode_rgba8(0, 0, Rgba8Options::default())?,
    };
    Ok((rgba, [w, h]))
}

/// Encode six square RGBA8 faces (`+X, -X, +Y, -Y, +Z, -Z`) into a cooked 6-face cubemap `Texture`.
pub(super) fn cube_from_faces(
    faces: [Vec<u8>; 6],
    extent: u32,
    tier: Tier,
    class: Class,
    srgb: bool,
) -> Result<Texture> {
    if extent == 0 || extent > 4096 {
        return Err(Error::Invalid("cubemap extent"));
    }
    let format = target(tier, class, None);
    let storage = format.storage([extent, extent]);
    let mut encoder = Encoder::new(format, srgb)?;
    let mut mip0 = Vec::new();
    for face in faces {
        mip0.extend(encoder.encode(face, [extent, extent], storage)?);
    }
    encoder.finish(TextureParts {
        format,
        packing: Packing::Plain,
        srgb,
        extent: [extent, extent],
        display: [extent, extent],
        layers: 6,
        cube: true,
        volume: false,
        levels: vec![mip0],
        sequences: Vec::new(),
    })
}

fn single_image(
    rgba: Vec<u8>,
    extent: [u32; 2],
    meta: Option<&TextureMeta>,
    tier: Tier,
    class: Class,
    role: Role,
) -> Result<Texture> {
    let format = target(tier, class, None);
    let srgb = role == Role::Colour;
    let sequences = meta.map(sheet).transpose()?.unwrap_or_default();
    let display = meta.and_then(|m| m.display_rect).unwrap_or(extent);
    let block = format.block();
    let mut encoder = Encoder::new(format, srgb)?;
    if role != Role::Lookup
        && sequences.is_empty()
        && (extent[0] > block || extent[1] > block)
        && let Some(mean) = collapsed_solid_color(
            &rgba,
            collapse_threshold(class),
            class == Class::Interface && role == Role::Colour,
        )
    {
        let tile = solid_rgba_tile(mean, block);
        let image = encoder.encode(tile, [block, block], [block, block])?;
        return encoder.finish(TextureParts {
            format,
            packing: Packing::Plain,
            srgb,
            extent: [block, block],
            display,
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![image],
            sequences,
        });
    }
    let image = encoder.encode(rgba, extent, format.storage(extent))?;
    encoder.finish(TextureParts {
        format,
        packing: Packing::Plain,
        srgb,
        extent,
        display,
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![image],
        sequences,
    })
}

struct Encoder {
    format: Format,
    astc: Option<Context>,
    opaque: bool,
}

impl Encoder {
    fn new(format: Format, srgb: bool) -> Result<Self> {
        let mut astc = None;
        if format.tier() == Tier::Astc {
            let profile = if srgb { Profile::LdrSrgb } else { Profile::Ldr };
            let block = format.block();
            let config = config_init(profile, block, block, 1, Preset::Fast, Flags::empty())
                .map_err(|_| Error::Invalid("ASTC configuration"))?;
            astc = Some(Context::new(&config).map_err(|_| Error::Invalid("ASTC context"))?);
        }
        Ok(Self {
            format,
            astc,
            opaque: true,
        })
    }

    fn finish(self, mut parts: TextureParts) -> Result<Texture> {
        // ETC2 RGBA8 is an EAC alpha block followed by an independent RGB
        // block. Only drop alpha after checking every source mip, layer and face.
        if self.format == Format::Etc2Rgba && self.opaque {
            parts.format = Format::Etc2Rgb;
            for mip in &mut parts.levels {
                let (blocks, tail) = mip.as_chunks::<16>();
                if !tail.is_empty() {
                    return Err(Error::Invalid("ETC2 block length"));
                }
                let mut rgb = Vec::with_capacity(mip.len() / 2);
                for block in blocks {
                    rgb.extend_from_slice(&block[8..]);
                }
                *mip = rgb;
            }
        }
        Ok(Texture::new(parts)?)
    }

    fn level(
        &mut self,
        mip: TextureMip<'_>,
        original: Option<Format>,
        storage: [u32; 2],
        faces: u32,
    ) -> Result<Vec<u8>> {
        let [w, h, depth] = mip.dimensions();
        let block = self.format.block();
        let size = u64::from(storage[0].div_ceil(block))
            * u64::from(storage[1].div_ceil(block))
            * self.format.block_bytes() as u64
            * u64::from(depth)
            * u64::from(faces);
        if size > 64 << 20 {
            return Err(Error::Limit("texture mip"));
        }
        if original == Some(self.format) && size == mip.data().len() as u64 {
            self.opaque = false; // Native ETC2 passes through without decoding.
            return Ok(mip.data().to_vec());
        }
        let mut bytes = Vec::with_capacity(size as usize);
        for layer in 0..depth {
            for face in 0..faces {
                let pixels = match original {
                    Some(format) => {
                        let data = mip.image(layer, face).ok_or(Error::Invalid("VTEX face"))?;
                        unpack(data, format, w as usize, h as usize)?
                    }
                    None => mip.decode_rgba8(layer, face, Rgba8Options::default())?,
                };
                bytes.extend(self.encode(pixels, [w, h], storage)?);
            }
        }
        Ok(bytes)
    }

    fn encode(&mut self, rgba: Vec<u8>, extent: [u32; 2], storage: [u32; 2]) -> Result<Vec<u8>> {
        let [w, h] = self.format.storage(storage);
        let mut pixels = pad(rgba, extent, [w, h])?;
        if let Some(astc) = &mut self.astc {
            let block = self.format.block();
            let mut bytes = vec![0; (w / block * (h / block)) as usize * 16];
            let mut slice = pixels.as_mut_ptr().cast();
            let mut image = bindings::astcenc_image {
                dim_x: w,
                dim_y: h,
                dim_z: 1,
                data_type: bindings::astcenc_type_ASTCENC_TYPE_U8,
                data: &mut slice,
            };
            astc.compress(&mut image, Swizzle::IDENTITY, &mut bytes)
                .and_then(|()| astc.compress_reset())
                .map_err(|_| Error::Invalid("ASTC encoding"))?;
            return Ok(bytes);
        }
        if self.format == Format::Etc2Rgba {
            for texel in pixels.as_chunks_mut::<4>().0 {
                self.opaque &= texel[3] == 255;
                texel.swap(0, 2);
            }
            return Ok(ctt_etcpak::etc2_rgba::compress_blocks(
                &ctt_etcpak::Surface::new(&pixels, w, h),
                false,
            ));
        }
        if self.format == Format::Bc3 {
            return Ok(ctt_etcpak::bc3::compress_blocks(&ctt_etcpak::Surface::new(
                &pixels, w, h,
            )));
        }
        Err(Error::Invalid("native block extent"))
    }
}

fn unpack(data: &[u8], format: Format, w: usize, h: usize) -> Result<Vec<u8>> {
    use texture2ddecoder as decode;
    let mut pixels = vec![0; w * h];
    let decoder = match format {
        Format::Bc1 => decode::decode_bc1a,
        Format::Bc3 => decode::decode_bc3,
        Format::Bc4 => decode::decode_bc4,
        Format::Bc5 => decode::decode_bc5,
        Format::Bc7 => decode::decode_bc7,
        Format::Etc2Rgba => decode::decode_etc2_rgba8,
        _ => return Err(Error::Invalid("source block format")),
    };
    decoder(data, w, h, &mut pixels).map_err(Error::Invalid)?;
    let mut rgba = vec![0; pixels.len() * 4];
    for (texel, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(&pixels) {
        let [b, g, r, a] = pixel.to_le_bytes();
        *texel = [r, g, b, a];
    }
    Ok(rgba)
}

/// Whether some blocks alone show that an image is not of one colour, so that
/// [`collapsed_solid_color`] need not see all of it.
fn is_surely_not_solid(
    data: &[u8],
    format: Format,
    [w, h]: [u32; 2],
    max_delta: u8,
    allow_all_transparent: bool,
) -> Result<bool> {
    // So many, spread over an image, hit another colour in almost every one that has any. The few
    // images that they say nothing about are looked at in full.
    const SAMPLES: usize = 64;
    let (block, size) = (format.block(), format.block_bytes());
    let across = w.div_ceil(block) as usize;
    // Blocks at the edge can hold texels that the image does not have.
    let inside = [w / block, h / block].map(|side| side as usize);
    let count = inside[0] * inside[1];
    if block != 4 || count < SAMPLES * 4 {
        return Ok(false);
    }
    let mut some = Vec::with_capacity(SAMPLES * size);
    for sample in 0..SAMPLES {
        let nth = sample * (count - 1) / (SAMPLES - 1);
        let start = (nth / inside[0] * across + nth % inside[0]) * size;
        let Some(bytes) = data.get(start..start + size) else {
            return Ok(false);
        };
        some.extend_from_slice(bytes);
    }
    let texels = unpack(&some, format, SAMPLES * 4, 4)?;
    let transparent = texels.as_chunks::<4>().0.iter().all(|px| px[3] == 0);
    Ok(!(allow_all_transparent && transparent)
        && collapsed_solid_color(&texels, max_delta, false).is_none())
}

fn pad(pixels: Vec<u8>, [w, h]: [u32; 2], [pw, ph]: [u32; 2]) -> Result<Vec<u8>> {
    if w == 0
        || h == 0
        || w > pw
        || h > ph
        || pw > 16386
        || ph > 16386
        || pixels.len() != (w * h * 4) as usize
    {
        return Err(Error::Invalid("texture storage dimensions"));
    }
    if w == pw && h == ph {
        return Ok(pixels);
    }
    let mut out = Vec::with_capacity((pw * ph * 4) as usize);
    for y in 0..ph {
        let start = (y.min(h - 1) * w * 4) as usize;
        let end = start + (w * 4) as usize;
        out.extend_from_slice(&pixels[start..end]);
        for _ in w..pw {
            out.extend_from_slice(&pixels[end - 4..end]);
        }
    }
    Ok(out)
}

fn sheet(meta: &TextureMeta) -> Result<Vec<gemdota_assets::texture::Sequence>> {
    use gemdota_assets::texture::{Frame, Image, Parameter, Sequence};
    let Some(sheet) = &meta.sheet else {
        return Ok(Vec::new());
    };
    let time = |value| {
        u64::try_from(super::fields::wide(value, 32)?).map_err(|_| Error::Invalid("sprite timing"))
    };
    sheet
        .sequences
        .iter()
        .map(|s| {
            let frames = s
                .frames
                .iter()
                .map(|f| {
                    let images = f
                        .images
                        .iter()
                        .map(|i| Image {
                            cropped: i.cropped,
                            uncropped: i.uncropped,
                        })
                        .collect();
                    Ok(Frame {
                        display_q32: time(f.display_time)?,
                        images,
                    })
                })
                .collect::<Result<_>>()?;
            let parameters = s
                .float_parameters
                .iter()
                .map(|(name, value)| Parameter {
                    name: name.clone(),
                    value: *value,
                })
                .collect();
            Ok(Sequence {
                id: s.id,
                name: s.name.clone(),
                clamp: s.clamp,
                alpha_crop: s.alpha_crop,
                no_colour: s.no_color,
                no_alpha: s.no_alpha,
                parameters,
                total_time_q32: time(s.total_time)?,
                frames,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vtex_with_utf8_data_block_is_not_misclassified_as_svg() {
        // Minimal valid Source 2 Resource wrapping a 4x4 RGBA8888 VTEX whose DATA
        // block contains only ASCII/zero bytes (reproducing 3D/black colorwarp LUTs).
        let mut data = Vec::new();
        data.extend_from_slice(&1u16.to_le_bytes()); // version = 1
        data.extend_from_slice(&0u16.to_le_bytes()); // flags = 0
        data.extend_from_slice(&[0u8; 16]); // reflectivity = [0.0; 4]
        data.extend_from_slice(&4u16.to_le_bytes()); // width = 4
        data.extend_from_slice(&4u16.to_le_bytes()); // height = 4
        data.extend_from_slice(&1u16.to_le_bytes()); // depth = 1
        data.push(4); // VTexFormat::Rgba8888
        data.push(1); // mip_count = 1
        data.extend_from_slice(&0u32.to_le_bytes()); // picmip0_res
        data.extend_from_slice(&0u32.to_le_bytes()); // extra_data offset
        data.extend_from_slice(&0u32.to_le_bytes()); // extra_data count
        assert!(std::str::from_utf8(&data[6..]).is_ok());

        let header_size = 16u32;
        let block_table_size = 12u32;
        let data_offset = header_size + block_table_size;
        let data_len = data.len() as u32;
        let pixels = vec![0x40u8; 4 * 4 * 4];
        let resource_size = data_offset + data_len;
        let mut file = Vec::new();
        file.extend_from_slice(&resource_size.to_le_bytes());
        file.extend_from_slice(&12u16.to_le_bytes()); // header_version
        file.extend_from_slice(&1u16.to_le_bytes()); // resource_version
        file.extend_from_slice(&8u32.to_le_bytes()); // block_offset (relative to pos 8)
        file.extend_from_slice(&1u32.to_le_bytes()); // block_count
        file.extend_from_slice(b"DATA");
        file.extend_from_slice(&8u32.to_le_bytes()); // block data offset (relative to pos 20)
        file.extend_from_slice(&data_len.to_le_bytes());
        file.extend_from_slice(&data);
        file.extend_from_slice(&pixels);

        let cooked = texture(&file, Tier::Bc, Class::Hero, Role::Lookup, 0)
            .expect("valid VTEX with ASCII DATA block must cook as VTEX, not SVG");
        assert_eq!(cooked.extent(), [4, 4]);
    }

    #[test]
    fn a_halved_picture_has_the_mean_of_four_texels_for_each() {
        let texel = |value: u8| [value, 0, 255, value];
        let picture: Vec<u8> = [10, 20, 0, 0, 30, 41, 0, 8]
            .into_iter()
            .flat_map(texel)
            .collect();
        let half = [texel(25), texel(2)].concat();
        assert_eq!(halved(&picture, [4, 2]), (half, [2, 1]));
        // A single row has nothing below it.
        let row: Vec<u8> = [10, 20].into_iter().flat_map(texel).collect();
        assert_eq!(halved(&row, [2, 1]), (texel(15).to_vec(), [1, 1]));
    }

    #[test]
    fn a_picture_is_cut_to_the_size_it_was_padded_from_and_to_no_other() {
        let shown = |stored, sides| unpadded(stored, Some(sides));
        assert_eq!(shown([256, 256], [256, 170]), Some([256, 170]));
        assert_eq!(shown([4096, 8192], [3200, 4800]), Some([3200, 4800]));
        assert_eq!(shown([64, 64], [64, 64]), Some([64, 64]));
        // Sizes of what they were made from.
        assert_eq!(shown([128, 128], [1, 1]), None);
        assert_eq!(shown([512, 256], [512, 60]), None);
        assert_eq!(unpadded([128, 128], None), None);
    }

    #[test]
    fn near_constant_texture_collapses_preserving_display_while_gradient_stays_full() {
        let solid = vec![64u8; 64 * 64 * 4];
        let collapsed = single_image(solid, [64, 64], None, Tier::Bc, Class::World, Role::Colour)
            .expect("collapsed solid texture");
        assert_eq!(collapsed.extent(), [4, 4]);
        assert_eq!(collapsed.display(), [64, 64]);
        assert_eq!(collapsed.gpu_display(), [4, 4]);
        assert_eq!(collapsed.mip_count(), 1);
        assert_eq!(collapsed.gpu_bytes(), 16);

        let mut grad = vec![64u8; 64 * 64 * 4];
        grad[0] = 200;
        let full = single_image(grad, [64, 64], None, Tier::Bc, Class::World, Role::Colour)
            .expect("non-constant texture stays full size");
        assert_eq!(full.extent(), [64, 64]);
        assert_eq!(full.gpu_bytes(), 16 * 16 * 16);
    }

    #[test]
    fn any_nonopaque_mip_keeps_the_alpha_plane() {
        for alpha in [255, 254] {
            let mut encoder = Encoder::new(Format::Etc2Rgba, false).unwrap();
            let mut levels = Vec::new();
            levels.push(encoder.encode(vec![255; 64], [4; 2], [4; 2]).unwrap());
            let mut last = vec![255; 16];
            last[15] = alpha;
            levels.push(encoder.encode(last, [2; 2], [2; 2]).unwrap());
            let colour = levels[0][8..].to_vec();
            let image = encoder
                .finish(TextureParts {
                    format: Format::Etc2Rgba,
                    packing: Packing::Plain,
                    srgb: false,
                    extent: [4; 2],
                    display: [4; 2],
                    layers: 1,
                    cube: false,
                    volume: false,
                    levels,
                    sequences: Vec::new(),
                })
                .unwrap();
            if alpha == 255 {
                assert_eq!(image.format(), Format::Etc2Rgb);
                assert_eq!(image.level(0), Some(colour.as_slice()));
                assert_eq!(image.gpu_bytes(), 16);
            } else {
                assert_eq!(image.format(), Format::Etc2Rgba);
                assert_eq!(image.gpu_bytes(), 32);
            }
        }
    }
}
