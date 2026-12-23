//! What a panel does to the colours of all that is in it when it is put on the screen.
use crate::{Color, Ratio, Style};

const WHITE: Color = [255; 4];

/// The filters of a panel and of the panels around it. They work on light, in the order of the
/// fields, and the wash comes last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filters {
    pub saturation: Ratio,
    pub contrast: Ratio,
    pub brightness: Ratio,
    pub hue_turn: i32,
    /// What multiplies the colours in the end.
    pub wash: Color,
}

impl Default for Filters {
    fn default() -> Self {
        Self::NONE
    }
}

impl Filters {
    pub const NONE: Self = Self {
        saturation: Ratio::ONE,
        contrast: Ratio::ONE,
        brightness: Ratio::ONE,
        hue_turn: 0,
        wash: WHITE,
    };

    pub(crate) fn of(style: &Style) -> Self {
        Self {
            saturation: style.saturation,
            contrast: style.contrast,
            brightness: style.brightness,
            hue_turn: style.hue_rotation,
            wash: wash_tint(style.wash),
        }
    }

    /// These filters with those of the panel around. One saturation after another is as much as
    /// both at once, and so are the others. Only a wash cannot be told from the colour under it by
    /// the saturation of a panel further out.
    pub(crate) fn within(self, outer: Self) -> Self {
        Self {
            saturation: self.saturation.product(outer.saturation),
            contrast: self.contrast.product(outer.contrast),
            brightness: self.brightness.product(outer.brightness),
            hue_turn: self.hue_turn.wrapping_add(outer.hue_turn),
            wash: washed(self.wash, outer.wash),
        }
    }

    /// A plain colour as it is washed, and the filters that are still to come. The screen has one
    /// colour for a letter or a fill, so it cannot filter first and wash then.
    pub(crate) fn paint(self, color: Color) -> (Color, Self) {
        if self.wash == WHITE {
            return (color, self);
        }
        let by = |light: i64, ratio: Ratio| (light * i64::from(ratio.raw())) >> 16;
        let [r, g, b, alpha] = color;
        let light = [r, g, b].map(|channel| i64::from(to_light(channel)));
        let grey = light.into_iter().max().unwrap_or(0);
        let half = i64::from(FULL / 2);
        let [r, g, b] = light.map(|channel| {
            let saturated = grey + by(channel - grey, self.saturation);
            let shown = by(by(saturated - half, self.contrast) + half, self.brightness);
            from_light(shown.clamp(0, i64::from(FULL)) as u32)
        });
        let rest = Self {
            hue_turn: self.hue_turn,
            ..Self::NONE
        };
        (washed([r, g, b, alpha], self.wash), rest)
    }
}

/// A colour under a wash that multiplies it.
pub(crate) fn washed(color: Color, wash: Color) -> Color {
    if wash == WHITE {
        return color;
    }
    let [r, g, b] = [0, 1, 2].map(|i| {
        let light = u64::from(to_light(color[i])) * u64::from(to_light(wash[i]));
        from_light((light / u64::from(FULL)) as u32)
    });
    [r, g, b, color[3]]
}

/// What multiplies the colour of a panel under `wash-color`: the wash, by as much as its alpha tells.
/// The game mixes the two as light. Under a wash of `rgba(0, 0, 0, 0.85)` its pictures keep 15% of
/// their light, which is 42% of the number of a bright pixel.
fn wash_tint(wash: Option<Color>) -> Color {
    let Some([r, g, b, alpha]) = wash else {
        return WHITE;
    };
    let alpha = u64::from(alpha);
    let mix = |channel: u8| {
        let light = (255 - alpha) * u64::from(FULL) + alpha * u64::from(to_light(channel));
        from_light((light / 255) as u32)
    };
    [mix(r), mix(g), mix(b), 255]
}

/// The light of white. Light is counted in parts of it.
const FULL: u32 = 1 << 24;

/// The light that sRGB numbers stand for, from 0 to 255 in steps of a half.
static LIGHT: [u32; 511] = {
    let mut light = [0; 511];
    let mut halves = 0;
    while halves < light.len() {
        light[halves] = light_of(halves as u128);
        halves += 1;
    }
    light
};

/// The curve of sRGB without floating point: a line up to 0.04045, and `((x + 0.055) / 1.055)^2.4`
/// after that, where the power is a square times the fifth root of that square.
const fn light_of(halves: u128) -> u32 {
    if halves <= 20 {
        return (halves * FULL as u128 * 100 / (510 * 1292)) as u32;
    }
    let base = ((halves * 1000 + 28_050) << 20) / 538_050;
    let square = base * base;
    let [mut low, mut high] = [0_u128, 1 << 16];
    while low < high {
        let root = (low + high).div_ceil(2);
        if root.pow(5) <= square << 40 {
            low = root;
        } else {
            high = root - 1;
        }
    }
    ((square * low) >> 32) as u32
}

fn to_light(channel: u8) -> u32 {
    LIGHT[2 * usize::from(channel)]
}

/// The number nearest to a light.
fn from_light(light: u32) -> u8 {
    let passed = LIGHT.partition_point(|&half| half <= light);
    (passed / 2).min(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wash_color_blends_rgb_by_alpha_without_multiplying_panel_alpha() {
        assert_eq!(wash_tint(None), [255, 255, 255, 255]);
        // Dashboard PopupBackgroundBlur wash-color: #657b7baa (alpha = 170/255 = 2/3 blend strength).
        let blended = wash_tint(Some([0x65, 0x7b, 0x7b, 0xaa]));
        assert_eq!(blended[3], 255);
        assert!(blended[0] > 0x65 && blended[0] < 0xff);
        assert!(blended[1] > 0x7b && blended[1] < 0xff);
        assert_eq!(blended[1], blended[2]);
        // Black at 85% leaves 15% of the light: behind Batrider the game paints 95 as 41.
        assert_eq!(wash_tint(Some([0, 0, 0, 217])), [108, 108, 108, 255]);
        // An opaque wash turns white into the very colour that the stylesheet names.
        assert_eq!(
            wash_tint(Some([0x61, 0x6d, 0x7e, 255])),
            [0x61, 0x6d, 0x7e, 255]
        );
        // Zero alpha wash is a no-op.
        assert_eq!(wash_tint(Some([10, 20, 30, 0])), [255, 255, 255, 255]);
    }

    #[test]
    fn light_follows_the_curve_of_srgb_and_leads_back() {
        for number in 0..=255 {
            assert_eq!(from_light(to_light(number)), number);
        }
        // 2^24 times the light of these numbers by the formula of the standard.
        for (number, light) in [
            (1, 5092),
            (10, 50_923),
            (11, 56_146),
            (128, 3_621_538),
            (188, 8_437_035),
        ] {
            assert!(
                to_light(number).abs_diff(light) <= light / 4000 + 1,
                "{number}"
            );
        }
        assert_eq!([to_light(0), to_light(255)], [0, FULL]);
    }

    #[test]
    fn a_plain_colour_is_filtered_before_it_is_washed() {
        let grey_and_green = Filters {
            saturation: Ratio::ZERO,
            wash: [0, 255, 0, 255],
            ..Filters::NONE
        };
        let red = [200, 50, 100, 128];
        assert_eq!(grey_and_green.paint(red), ([0, 200, 0, 128], Filters::NONE));
        let half = Filters {
            brightness: Ratio(1 << 15),
            ..Filters::NONE
        };
        assert_eq!(
            half.paint(red),
            (red, half),
            "without a wash the screen does it"
        );
    }
}
