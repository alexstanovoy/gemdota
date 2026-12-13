//! Cold host-side texture resolution for the expanded CSS paints in the stock HUD.
use super::*;
use glam::Vec2;
use resvg::{tiny_skia, usvg};

fn rgba(size: [u32; 2], bytes: Vec<u8>) -> Texture {
    Texture {
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        size,
        display: size,
        mips: 1,
        layers: 1,
        bytes,
    }
}

pub fn svg(bytes: &[u8]) -> Option<Texture> {
    let file = Resource::parse(bytes).ok()?;
    let source = heatel::panorama::source_from_resource(
        &file,
        heatel::panorama::SourceKind::Svg,
        &mut heatel::Budget::new(4 << 20),
    )
    .ok()?;
    let tree = usvg::Tree::from_str(source.text, &Default::default()).ok()?;
    let size = tree.size().to_int_size();
    let size = [size.width(), size.height()];
    if size.iter().any(|&v| v > 2048) {
        return None;
    }
    let mut target = tiny_skia::Pixmap::new(size[0], size[1])?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut target.as_mut(),
    );
    let bytes = target
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Some(rgba(size, bytes))
}

fn color(text: &str) -> Option<[u8; 4]> {
    let hex = text.trim().strip_prefix('#')?;
    if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.is_ascii() {
        return None;
    }
    let mut rgba = [255; 4];
    let width = if hex.len() <= 4 { 1 } else { 2 };
    for (i, c) in rgba.iter_mut().enumerate().take(hex.len() / width) {
        *c = u8::from_str_radix(&hex[i * width..(i + 1) * width], 16).ok()?
            * if width == 1 { 17 } else { 1 };
    }
    Some(rgba)
}

fn point(s: &str) -> Option<Vec2> {
    let mut words = s.split_whitespace();
    let mut coord = || Some(words.next()?.strip_suffix('%')?.parse::<f32>().ok()? / 100.);
    Some(Vec2::new(coord()?, coord()?))
}

// The fixed workload has normalized linear ramps and centered elliptic
// radial ramps. Keep unsupported equations visible in the missing list.
pub fn gradient(expression: &str) -> Option<Texture> {
    let body = expression
        .strip_prefix("gradient(")?
        .strip_suffix(')')?
        .trim();
    let (geometry, colors) = body.split_at(body.find("from(")?);
    let mut fields = geometry.split(',').map(str::trim);
    let kind = fields.next()?;
    let start = point(fields.next()?)?;
    let second = point(fields.next()?)?;
    let axis = match kind {
        "linear" => second - start,
        "radial" if second == Vec2::ZERO => point(fields.next()?)?,
        _ => return None,
    };
    if !axis.is_finite()
        || axis.length_squared() == 0.
        || (kind == "radial" && axis.min_element() <= 0.)
    {
        return None;
    }
    let mut stops = Vec::new();
    for call in colors.split_terminator(')') {
        let (op, arg) = call.trim_start_matches([',', ' ']).split_once('(')?;
        let (t, rgb) = match op {
            "from" => (0., arg),
            "to" => (1., arg),
            "color-stop" => {
                let (t, c) = arg.split_once(',')?;
                (t.trim().parse::<f32>().ok()?, c)
            }
            _ => return None,
        };
        if !(0.0..=1.0).contains(&t) {
            return None;
        }
        stops.push((t, color(rgb)?));
    }
    if stops.first()?.0 != 0. || stops.last()?.0 != 1. || stops.windows(2).any(|s| s[0].0 >= s[1].0)
    {
        return None;
    }
    let size = if kind == "linear" && axis.x == 0. {
        [1, 256]
    } else if kind == "linear" && axis.y == 0. {
        [256, 1]
    } else {
        [256, 256]
    };
    let [w, h] = size;
    let mut bytes = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let p = Vec2::new((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32) - start;
            let d = if kind == "linear" {
                p.dot(axis) / axis.length_squared()
            } else {
                (p / axis).length()
            };
            let t = d.clamp(0., 1.);
            let i = stops.partition_point(|&(pos, _)| pos < t).max(1);
            let (a, c) = stops[i - 1];
            let (b, e) = stops[i];
            let f = (t - a) / (b - a);
            bytes.extend(
                c.into_iter()
                    .zip(e)
                    .map(|(c, e)| (f32::from(c) * (1. - f) + f32::from(e) * f).round() as u8),
            );
        }
    }
    Some(rgba(size, bytes))
}
