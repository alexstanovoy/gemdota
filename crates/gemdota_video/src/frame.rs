//! Pictures as they are decoded: a plane of brightness and two of colour at half its size.
use std::sync::LazyLock;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plane {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Plane {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width * height],
        }
    }
}

/// A picture. Its planes hold whole macroblocks, so they may be larger than what is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// What is shown of it.
    pub size: [usize; 2],
    pub(crate) planes: [Plane; 3],
}

impl Frame {
    pub(crate) fn new(size: [usize; 2]) -> Self {
        let [across, down] = size.map(|side| side.div_ceil(16));
        Self {
            size,
            planes: [
                Plane::new(across * 16, down * 16),
                Plane::new(across * 8, down * 8),
                Plane::new(across * 8, down * 8),
            ],
        }
    }

    /// The shown part of the planes one after another, brightness first.
    #[must_use]
    pub fn yuv(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (index, plane) in self.planes.iter().enumerate() {
            let halved = usize::from(index > 0);
            let [width, height] = self.size.map(|side| (side + halved) >> halved);
            for row in plane.pixels.chunks_exact(plane.width).take(height) {
                out.extend_from_slice(&row[..width]);
            }
        }
        out
    }

    /// The shown part in sRGB, four bytes a pixel, in the colours the game gives it.
    #[must_use]
    pub fn rgba(&self) -> Vec<u8> {
        let [width, height] = self.size;
        let [luma, blue, red] = &self.planes;
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let colour = y / 2 * blue.width + x / 2;
                let light = (i32::from(luma.pixels[y * luma.width + x]) - 16) * 76_309;
                let u = i32::from(blue.pixels[colour]) - 128;
                let v = i32::from(red.pixels[colour]) - 128;
                // BT.601 of a limited range, in parts of 65536.
                let channel = |sum: i32| {
                    let value = ((light + sum + 32_768) >> 16).clamp(0, 255);
                    TONES[value as usize]
                };
                out.extend([
                    channel(104_597 * v),
                    channel(-25_675 * u - 53_279 * v),
                    channel(132_201 * u),
                    255,
                ]);
            }
        }
        out
    }
}

/// The game takes a film for one of gamma 2.2 and shows it in sRGB, which darkens its shadows.
static TONES: LazyLock<[u8; 256]> = LazyLock::new(|| {
    core::array::from_fn(|value| {
        let light = libm::pow(value as f64 / 255.0, 2.2);
        let shown = if light <= 0.003_130_8 {
            light * 12.92
        } else {
            1.055 * libm::pow(light, 1.0 / 2.4) - 0.055
        };
        libm::round(shown * 255.0) as u8
    })
});
