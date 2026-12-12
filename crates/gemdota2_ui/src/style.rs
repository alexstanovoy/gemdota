//! CSS values in the 1080-high design space. Keep property values the renderer
//! may use even when they have no layout semantics, e.g. gradients and masks.
use std::{collections::BTreeMap, sync::Arc};

use crate::{LayoutUnit as U, geometry::div_round};

pub type Color = [u8; 4];

/// Q16.16 factor. 100% is exactly one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ratio(pub(crate) i32);

impl Ratio {
    pub const ONE: Self = Self(1 << 16);
    pub const ZERO: Self = Self(0);

    pub const fn raw(self) -> i32 {
        self.0
    }

    pub fn apply(self, v: U) -> U {
        v.scaled(self.0, Self::ONE.0)
    }

    pub(crate) fn product(self, other: Self) -> Self {
        Self(div_round(i64::from(self.0) * i64::from(other.0), 1 << 16))
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.strip_suffix('%') {
            Some(p) => decimal(p, 1 << 16, 100),
            None => decimal(value, 1 << 16, 1),
        }
        .map(Self)
    }
}

/// Convert decimal CSS numbers directly to the destination precision.
pub(crate) fn decimal(s: &str, scale: i32, divisor: i32) -> Option<i32> {
    let s = s.trim();
    let negative = s.starts_with('-');
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if (whole.is_empty() && frac.is_empty())
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let fraction = &frac[..frac.len().min(9)];
    let precision = 10_i64.pow(fraction.len() as u32);
    let int = if whole.is_empty() {
        0
    } else {
        whole.parse::<i64>().ok()?
    };
    let fract = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i64>().ok()?
    };
    let value = int.checked_mul(precision)?.checked_add(fract)?;
    let numerator = i128::from(value) * i128::from(scale);
    let denominator = i128::from(precision) * i128::from(divisor);
    let rounded = (numerator + denominator / 2) / denominator;
    i32::try_from(if negative { -rounded } else { rounded }).ok()
}

fn px(s: &str) -> Option<U> {
    decimal(s.strip_suffix("px").unwrap_or(s), 64, 1).map(U::from_raw)
}

fn call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    Some(
        s.strip_prefix(name)?
            .strip_prefix('(')?
            .strip_suffix(')')?
            .trim(),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Length {
    #[default]
    Fit,
    Px(U),
    Percent(Ratio),
    Fill(Ratio),
    Width(Ratio),
    Height(Ratio),
}

impl Length {
    pub const ZERO: Self = Self::Px(U::ZERO);
    pub(crate) fn parse(s: &str) -> Option<Self> {
        if matches!(s, "fit-children" | "auto" | "none") {
            return Some(Self::Fit);
        }
        if let Some(weight) = call(s, "fill-parent-flow") {
            return Some(Self::Fill(Ratio::parse(weight)?.max(Ratio::ZERO)));
        }
        if let Some(share) = call(s, "width-percentage") {
            return Ratio::parse(share).map(Self::Width);
        }
        if let Some(share) = call(s, "height-percentage") {
            return Ratio::parse(share).map(Self::Height);
        }
        if s.ends_with('%') {
            Ratio::parse(s).map(Self::Percent)
        } else {
            px(s).map(Self::Px)
        }
    }

    pub(crate) fn absolute(self, basis: U) -> Option<U> {
        match self {
            Self::Px(p) => Some(p),
            Self::Percent(f) => Some(f.apply(basis)),
            _ => None,
        }
    }
    /// Resolve a CSS edge. Intrinsic lengths do not contribute an edge.
    pub fn resolve(self, basis: U) -> U {
        self.absolute(basis).unwrap_or_default()
    }

    pub(crate) fn scaled(self, factor: Ratio) -> Self {
        if let Self::Px(p) = self {
            Self::Px(factor.apply(p))
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flow {
    #[default]
    None,
    Right,
    Left,
    Up,
    Down,
    RightWrap,
    DownWrap,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overflow {
    #[default]
    Squish,
    Clip,
    Scroll,
    NoClip,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visibility {
    #[default]
    Visible,
    Collapse,
    Hidden,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Case {
    #[default]
    None,
    Upper,
    Lower,
}

/// Two-element arrays are x,y. Four edges are top,right,bottom,left.
/// Sizes are border boxes. Margins and position are relative to the parent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutStyle {
    pub size: [Length; 2],
    pub min: [Length; 2],
    pub max: [Length; 2],
    pub margin: [Length; 4],
    pub padding: [Length; 4],
    pub border: [U; 4],
    pub offset: [Length; 2],
    pub align: [Align; 2],
    pub flow: Flow,
    pub ignore_flow: bool,
    pub visibility: Visibility,
    pub overflow: [Overflow; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextStyle {
    pub family: Arc<str>,
    pub size: U,
    pub weight: u16,
    pub italic: bool,
    pub spacing: U,
    pub line_height: Length,
    pub case: Case,
    pub color: Color,
    pub align: Align,
    pub wrap: bool,
    pub shrink: bool,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            family: Arc::from(""),
            size: U::px(16),
            weight: 400,
            italic: false,
            spacing: U::ZERO,
            line_height: Length::Fit,
            case: Case::None,
            color: [255; 4],
            align: Align::Start,
            wrap: true,
            shrink: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub transform: crate::Transform,
    pub pre_scale: Ratio,
    pub pre_rotate: i32,
    pub transform_origin: [Length; 2],
    pub radius: Length,
    pub layout: LayoutStyle,
    pub text: TextStyle,
    pub scale: [Ratio; 2],
    pub opacity: Ratio,
    pub brightness: Ratio,
    pub saturation: Ratio,
    pub contrast: Ratio,
    pub background: Option<Color>,
    pub wash: Option<Color>,
    pub z_index: i32,
    properties: BTreeMap<Arc<str>, Arc<str>>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            transform: crate::Transform::default(),
            pre_scale: Ratio::ONE,
            pre_rotate: 0,
            transform_origin: [Length::Percent(Ratio(32768)); 2],
            radius: Length::ZERO,
            layout: LayoutStyle {
                padding: [Length::ZERO; 4],
                margin: [Length::ZERO; 4],
                offset: [Length::ZERO; 2],
                ..LayoutStyle::default()
            },
            text: TextStyle::default(),
            scale: [Ratio::ONE; 2],
            opacity: Ratio::ONE,
            brightness: Ratio::ONE,
            saturation: Ratio::ONE,
            contrast: Ratio::ONE,
            background: None,
            wash: None,
            z_index: 0,
            properties: BTreeMap::new(),
        }
    }
}

impl Style {
    /// Winning declaration after @define substitution. Shorthands are
    /// expanded in the typed fields above.
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties.get(name).map(AsRef::as_ref)
    }
    pub(crate) fn apply(&mut self, name: &Arc<str>, value: &Arc<str>) {
        self.properties.insert(name.clone(), value.clone());
        let v = value.as_ref();
        let layout = &mut self.layout;
        let mut parts = v.split_ascii_whitespace();
        match name.as_ref() {
            "transform" => set(&mut self.transform, crate::Transform::parse(v)),
            "pre-transform-scale2d" => set(&mut self.pre_scale, Ratio::parse(v)),
            "pre-transform-rotate2d" => set(&mut self.pre_rotate, crate::transform::angle(v)),
            "transform-origin" => {
                for (slot, word) in self.transform_origin.iter_mut().zip(parts) {
                    set(slot, Length::parse(word));
                }
            }
            "border-radius" => set(&mut self.radius, parts.next().and_then(Length::parse)),
            "width" => set(&mut layout.size[0], Length::parse(v)),
            "height" => set(&mut layout.size[1], Length::parse(v)),
            "min-width" => set(&mut layout.min[0], Length::parse(v)),
            "max-width" => set(&mut layout.max[0], Length::parse(v)),
            "min-height" => set(&mut layout.min[1], Length::parse(v)),
            "max-height" => set(&mut layout.max[1], Length::parse(v)),
            "position" => {
                for (slot, word) in layout.offset.iter_mut().zip(parts) {
                    set(slot, Length::parse(word));
                }
            }
            "x" => set(&mut layout.offset[0], Length::parse(v)),
            "y" => set(&mut layout.offset[1], Length::parse(v)),
            "align" => {
                for (slot, word) in layout.align.iter_mut().zip(parts) {
                    set(slot, align(word));
                }
            }
            "horizontal-align" => set(&mut layout.align[0], align(v)),
            "vertical-align" => set(&mut layout.align[1], align(v)),
            "margin" => set(&mut layout.margin, four(v, Length::parse)),
            "padding" => set(&mut layout.padding, four(v, Length::parse)),
            "border-width" => set(&mut layout.border, four(v, px)),
            "border" => set(&mut layout.border, border(v).map(|w| [w; 4])),
            "overflow" => {
                if let Some(first) = parts.next().and_then(overflow) {
                    layout.overflow = [first, parts.next().and_then(overflow).unwrap_or(first)];
                }
            }
            "ignore-parent-flow" => layout.ignore_flow = v.eq_ignore_ascii_case("true"),
            "visibility" => {
                layout.visibility = match v {
                    "collapse" => Visibility::Collapse,
                    "visible" => Visibility::Visible,
                    "hidden" => Visibility::Hidden,
                    _ => return,
                }
            }
            "flow-children" => {
                layout.flow = match v {
                    "right" => Flow::Right,
                    "left" => Flow::Left,
                    "up" => Flow::Up,
                    "down" => Flow::Down,
                    "right-wrap" => Flow::RightWrap,
                    "down-wrap" => Flow::DownWrap,
                    "none" => Flow::None,
                    _ => return,
                }
            }
            "ui-scale" => {
                if let Some(f) = parts.next().and_then(Ratio::parse) {
                    self.scale = [f, parts.next().and_then(Ratio::parse).unwrap_or(f)];
                }
            }
            "ui-scale-x" => set(&mut self.scale[0], Ratio::parse(v)),
            "ui-scale-y" => set(&mut self.scale[1], Ratio::parse(v)),
            "z-index" => set(&mut self.z_index, v.parse().ok()),
            "opacity" => set(
                &mut self.opacity,
                Ratio::parse(v).map(|f| f.clamp(Ratio::ZERO, Ratio::ONE)),
            ),
            "brightness" => set(&mut self.brightness, Ratio::parse(v)),
            "contrast" => set(&mut self.contrast, Ratio::parse(v)),
            "saturation" => set(&mut self.saturation, Ratio::parse(v)),
            "wash-color" => self.wash = color(v),
            "background-color" => self.background = color(v),
            "color" => set(&mut self.text.color, color(v)),
            "font-family" => self.text.family = value.clone(),
            "font-size" => set(&mut self.text.size, px(v).filter(|p| *p > U::ZERO)),
            "font-style" => self.text.italic = v == "italic",
            "font-weight" => {
                self.text.weight = match v {
                    "normal" => 400,
                    "thin" => 100,
                    "ultra-light" | "lighter" => 200,
                    "light" => 300,
                    "medium" => 500,
                    "semi-bold" | "semibold" => 600,
                    "bold" => 700,
                    "black" => 900,
                    _ => v.parse().unwrap_or(self.text.weight),
                }
            }
            "text-align" => set(&mut self.text.align, align(v)),
            "letter-spacing" => set(&mut self.text.spacing, px(v)),
            "line-height" if v.ends_with("px") => set(&mut self.text.line_height, Length::parse(v)),
            "line-height" => set(
                &mut self.text.line_height,
                Ratio::parse(v).map(Length::Percent),
            ),
            "white-space" => self.text.wrap = v != "nowrap",
            "text-overflow" => self.text.shrink = v == "shrink",
            "text-transform" => {
                self.text.case = match v {
                    "uppercase" => Case::Upper,
                    "lowercase" => Case::Lower,
                    _ => Case::None,
                }
            }
            _ => {
                let Some((key, side)) = name.split_once('-') else {
                    return;
                };
                let Some(i) = ["top", "right", "bottom", "left"]
                    .iter()
                    .position(|&s| side == s)
                else {
                    return;
                };
                match key {
                    "padding" => set(&mut layout.padding[i], Length::parse(v)),
                    "margin" => set(&mut layout.margin[i], Length::parse(v)),
                    "border" => set(&mut layout.border[i], border(v)),
                    _ => (),
                }
            }
        }
    }

    pub(crate) fn scale_lengths(&mut self, parent: [Ratio; 2]) {
        let l = &mut self.layout;
        for (axis, outer) in parent.into_iter().enumerate() {
            self.scale[axis] = self.scale[axis].product(outer);
            let inner = self.scale[axis];
            for length in [&mut l.size[axis], &mut l.min[axis], &mut l.max[axis]] {
                *length = length.scaled(inner);
            }
            l.offset[axis] = l.offset[axis].scaled(outer);
            for side in [1 - axis, 3 - axis] {
                l.margin[side] = l.margin[side].scaled(outer);
                l.padding[side] = l.padding[side].scaled(inner);
                l.border[side] = inner.apply(l.border[side]);
            }
        }
    }
}

fn set<T>(dest: &mut T, value: Option<T>) {
    if let Some(v) = value {
        *dest = v;
    }
}

fn align(s: &str) -> Option<Align> {
    Some(match s {
        "start" | "left" | "top" => Align::Start,
        "center" | "middle" => Align::Center,
        "right" | "end" | "bottom" => Align::End,
        _ => return None,
    })
}

fn overflow(s: &str) -> Option<Overflow> {
    Some(match s {
        "squish" => Overflow::Squish,
        "clip" => Overflow::Clip,
        "scroll" => Overflow::Scroll,
        "noclip" => Overflow::NoClip,
        _ => return None,
    })
}

fn border(s: &str) -> Option<U> {
    if s == "none" {
        Some(U::ZERO)
    } else {
        s.split_ascii_whitespace().find_map(px)
    }
}

fn four<T: Copy>(s: &str, parse: impl Fn(&str) -> Option<T>) -> Option<[T; 4]> {
    let mut words = s.split_ascii_whitespace();
    let top = parse(words.next()?)?;
    let right = words.next().map_or(Some(top), &parse)?;
    let bottom = words.next().map_or(Some(top), &parse)?;
    let left = words.next().map_or(Some(right), &parse)?;
    words.next().is_none().then_some([top, right, bottom, left])
}

pub(crate) fn color(s: &str) -> Option<Color> {
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() || !matches!(hex.len(), 3 | 4 | 6 | 8) {
            return None;
        }
        let width = if hex.len() <= 4 { 1 } else { 2 };
        let mut rgba = [255; 4];
        for (channel, chunk) in rgba.iter_mut().zip(hex.as_bytes().chunks_exact(width)) {
            let v = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
            *channel = if width == 1 { v * 17 } else { v };
        }
        return Some(rgba);
    }
    if let Some(args) = call(s, "rgba").or_else(|| call(s, "rgb")) {
        let mut words = args.split(',').map(str::trim);
        let mut rgba = [255; 4];
        for v in &mut rgba[..3] {
            *v = words.next()?.parse().ok()?;
        }
        if let Some(a) = words.next() {
            rgba[3] = decimal(a, 255, 1)?.clamp(0, 255) as u8;
        }
        return Some(rgba);
    }
    Some(match s {
        "black" => [0, 0, 0, 255],
        "white" => [255; 4],
        "transparent" => [0; 4],
        "red" => [255, 0, 0, 255],
        "green" => [0, 128, 0, 255],
        "blue" => [0, 0, 255, 255],
        "yellow" => [255, 255, 0, 255],
        "grey" | "gray" => [128, 128, 128, 255],
        _ => return None,
    })
}
