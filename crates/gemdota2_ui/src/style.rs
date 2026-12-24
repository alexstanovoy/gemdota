//! CSS values in the 1080-high design space. Keep property values the renderer
//! may use even when they have no layout semantics, e.g. gradients and masks.
use std::{collections::BTreeMap, sync::Arc};

use gemdota2_gpu_types::overlay::{BlendMode, ShadowMode};

use crate::{
    LayoutUnit as U, Viewport,
    geometry::div_round,
    gradient::{Gradient, parse_gradient},
    hud::Edge,
};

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

    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    pub fn apply(self, v: U) -> U {
        v.scaled(self.0, Self::ONE.0)
    }

    pub(crate) fn product(self, other: Self) -> Self {
        Self(div_round(i64::from(self.0) * i64::from(other.0), 1 << 16))
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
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

pub(crate) fn px(s: &str) -> Option<U> {
    decimal(s.strip_suffix("px").unwrap_or(s), 64, 1).map(U::from_raw)
}

fn call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let head = s.get(..name.len())?;
    if !head.eq_ignore_ascii_case(name) {
        return None;
    }
    let rest = s[name.len()..].trim_start();
    Some(rest.strip_prefix('(')?.strip_suffix(')')?.trim())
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
        let s = s.trim();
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

    /// The size at the start of `s`. Some stock rules lack the semicolon after it, and the game
    /// takes the size and leaves out the rest.
    fn leading(s: &str) -> Option<Self> {
        Self::parse(s).or_else(|| Self::parse(s.split_whitespace().next()?))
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackgroundAxis {
    #[default]
    Auto,
    Px(U),
    Percent(Ratio),
}

impl BackgroundAxis {
    fn scaled(self, factor: Ratio) -> Self {
        if let Self::Px(p) = self {
            Self::Px(factor.apply(p))
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackgroundSize {
    #[default]
    Stretch,
    Contain,
    Cover,
    Explicit([BackgroundAxis; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackgroundPos {
    Percent(Ratio),
    Px(U),
    /// How far the near edge of the picture is from the far edge of its box (`right 24px`).
    FromEnd(U),
}

impl Default for BackgroundPos {
    fn default() -> Self {
        Self::Percent(Ratio::ZERO)
    }
}

impl BackgroundPos {
    fn scaled(self, factor: Ratio) -> Self {
        match self {
            Self::Px(p) => Self::Px(factor.apply(p)),
            Self::FromEnd(p) => Self::FromEnd(factor.apply(p)),
            Self::Percent(r) => Self::Percent(r),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderStyle {
    #[default]
    Solid,
    Dashed,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brush {
    Solid(Color),
    Gradient(Gradient),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AnimationDirection {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl AnimationDirection {
    fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "reverse" => Self::Reverse,
            "alternate" => Self::Alternate,
            "alternate-reverse" => Self::AlternateReverse,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AnimationFill {
    #[default]
    None,
    Forwards,
    Backwards,
    Both,
}

impl AnimationFill {
    fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "none" => Self::None,
            "forwards" => Self::Forwards,
            "backwards" => Self::Backwards,
            "both" => Self::Both,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AnimationStyle {
    pub name: Option<Arc<str>>,
    pub duration: i32,
    pub delay: i32,
    pub easing: crate::motion::Easing,
    pub iterations: Option<u32>,
    pub direction: AnimationDirection,
    pub fill: AnimationFill,
    pub paused: bool,
}

impl Default for AnimationStyle {
    fn default() -> Self {
        Self {
            name: None,
            duration: 0,
            delay: 0,
            easing: crate::motion::Easing::EASE,
            iterations: Some(1),
            direction: AnimationDirection::Normal,
            fill: AnimationFill::None,
            paused: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoxShadow {
    pub color: Color,
    pub offset: [U; 2],
    pub blur: U,
    pub spread: U,
    pub mode: ShadowMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropShadow {
    pub color: Color,
    pub offset: [U; 2],
    pub blur: U,
    pub strength: Ratio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpacityMask {
    pub path: Arc<str>,
    pub strength: Ratio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssClip {
    Radial {
        center: [Length; 2],
        start_turn: i32,
        sweep_turn: i32,
    },
    Rect([Length; 4]),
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
    pub fixed_position: bool,
    pub visibility: Visibility,
    pub overflow: [Overflow; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextStyle {
    pub family: Arc<str>,
    pub size: U,
    pub weight: u16,
    pub italic: bool,
    pub underline: bool,
    pub spacing: U,
    pub line_height: Length,
    pub paragraph_spacing: U,
    pub case: Case,
    pub color: Color,
    pub color_gradient: Option<Gradient>,
    pub align: Align,
    pub wrap: bool,
    pub shrink: bool,
    pub ellipsis: bool,
    pub shadow: Option<DropShadow>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            family: Arc::from(""),
            size: U::px(16),
            weight: 400,
            italic: false,
            underline: false,
            spacing: U::ZERO,
            line_height: Length::Fit,
            paragraph_spacing: U::ZERO,
            case: Case::None,
            color: [255; 4],
            color_gradient: None,
            align: Align::Start,
            wrap: true,
            shrink: false,
            ellipsis: false,
            shadow: None,
        }
    }
}

/// Deviation of the Gaussian blur of `blur: gaussian(σx[, σy[, passes]])`, in 1080p design pixels.
/// The game blurs both ways alike and only once: all of its numbers just make that one blur stronger.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blur(pub U);

impl Blur {
    pub const NONE: Self = Self(U::ZERO);
    /// However strong it is, the game never blurs wider than six pixels of the screen, in Q26.6.
    const WIDEST_Q6: i32 = 6 * 64;

    fn gaussian(across: U, down: U, passes: u32) -> Self {
        let both = i64::from(across.raw()) + i64::from(down.raw());
        Self(U::from_raw(div_round(
            both.saturating_mul(3 * i64::from(passes)),
            5,
        )))
    }

    #[must_use]
    pub fn is_active(self) -> bool {
        self.0 > U::ZERO
    }

    /// The deviation in pixels of a screen, in Q26.6.
    pub(crate) fn on(self, viewport: Viewport) -> i32 {
        viewport.scale(self.0).raw().min(Self::WIDEST_Q6)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub transform: crate::Transform,
    pub pre_scale: Ratio,
    pub pre_rotate: i32,
    pub transform_origin: [Length; 2],
    pub radius: Length,
    pub radii: [Length; 4],
    pub layout: LayoutStyle,
    pub text: TextStyle,
    pub scale: [Ratio; 2],
    pub opacity: Ratio,
    pub brightness: Ratio,
    pub saturation: Ratio,
    pub contrast: Ratio,
    pub hue_rotation: i32,
    pub blur: Blur,
    pub(crate) animation: AnimationStyle,
    pub blend: BlendMode,
    pub background: Option<Color>,
    pub background_gradient: Option<Gradient>,
    pub background_size: BackgroundSize,
    pub background_position: [BackgroundPos; 2],
    pub background_repeat: [bool; 2],
    pub background_img_opacity: Ratio,
    pub background_texture_size: Option<[U; 2]>,
    pub border_color: [Option<Color>; 4],
    pub border_style: [BorderStyle; 4],
    pub border_brush: Option<Brush>,
    pub box_shadow: Option<BoxShadow>,
    pub img_shadow: Option<DropShadow>,
    pub opacity_mask: Option<OpacityMask>,
    pub opacity_brush: Option<Brush>,
    pub clip: Option<CssClip>,
    pub tooltip_position: Option<Edge>,
    pub tooltip_body_position: Option<[Length; 2]>,
    pub tooltip_arrow_position: Option<[Length; 2]>,
    pub alpha_only_sampling: bool,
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
            radii: [Length::ZERO; 4],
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
            hue_rotation: 0,
            blur: Blur::NONE,
            animation: AnimationStyle::default(),
            blend: BlendMode::Normal,
            background: None,
            background_gradient: None,
            background_size: BackgroundSize::Stretch,
            background_position: [BackgroundPos::default(); 2],
            background_repeat: [false; 2],
            background_img_opacity: Ratio::ONE,
            background_texture_size: None,
            border_color: [None; 4],
            border_style: [BorderStyle::Solid; 4],
            border_brush: None,
            box_shadow: None,
            img_shadow: None,
            opacity_mask: None,
            opacity_brush: None,
            clip: None,
            tooltip_position: None,
            tooltip_body_position: None,
            tooltip_arrow_position: None,
            alpha_only_sampling: false,
            wash: None,
            z_index: 0,
            properties: BTreeMap::new(),
        }
    }
}

impl Style {
    /// Returns `true` if `name` is a CSS property interpreted by layout, cascade,
    /// motion, or draw compilation.
    pub(crate) fn is_supported_property(name: &str) -> bool {
        if matches!(
            name,
            "transform"
                | "pre-transform-scale2d"
                | "pre-transform-rotate2d"
                | "transform-origin"
                | "border-radius"
                | "border-top-left-radius"
                | "border-top-right-radius"
                | "border-bottom-right-radius"
                | "border-bottom-left-radius"
                | "width"
                | "height"
                | "min-width"
                | "max-width"
                | "min-height"
                | "max-height"
                | "position"
                | "layout-position"
                | "x"
                | "y"
                | "align"
                | "horizontal-align"
                | "vertical-align"
                | "margin"
                | "padding"
                | "border-width"
                | "border-color"
                | "border-style"
                | "border-brush"
                | "border"
                | "border-top"
                | "border-right"
                | "border-bottom"
                | "border-left"
                | "box-shadow"
                | "text-shadow"
                | "img-shadow"
                | "opacity-mask"
                | "opacity-brush"
                | "clip"
                | "hue-rotation"
                | "blur"
                | "animation"
                | "animation-name"
                | "animation-duration"
                | "animation-delay"
                | "animation-timing-function"
                | "animation-iteration-count"
                | "animation-direction"
                | "animation-fill-mode"
                | "animation-play-state"
                | "-s2-mix-blend-mode"
                | "mix-blend-mode"
                | "texture-sampling"
                | "background-image"
                | "background-size"
                | "background-position"
                | "background-repeat"
                | "background-img-opacity"
                | "background-texture-size"
                | "tooltip-position"
                | "tooltip-body-position"
                | "tooltip-arrow-position"
                | "overflow"
                | "ignore-parent-flow"
                | "visibility"
                | "flow-children"
                | "ui-scale"
                | "ui-scale-x"
                | "ui-scale-y"
                | "z-index"
                | "opacity"
                | "brightness"
                | "contrast"
                | "saturation"
                | "wash-color"
                | "background-color"
                | "color"
                | "font-family"
                | "font-size"
                | "font-style"
                | "font-weight"
                | "text-align"
                | "letter-spacing"
                | "paragraph-spacing"
                | "line-height"
                | "white-space"
                | "text-overflow"
                | "text-decoration"
                | "text-transform"
                | "transition"
                | "transition-property"
                | "transition-duration"
                | "transition-delay"
                | "transition-timing-function"
                | "sound"
                | "sound-out"
        ) {
            return true;
        }
        let Some((key, rest)) = name.split_once('-') else {
            return false;
        };
        if key == "border" {
            if let Some((side, prop)) = rest.split_once('-') {
                return side_index(side).is_some() && matches!(prop, "width" | "color" | "style");
            }
            return side_index(rest).is_some();
        }
        side_index(rest).is_some() && matches!(key, "padding" | "margin")
    }

    /// Winning declaration after @define substitution. Shorthands are
    /// expanded in the typed fields above.
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties.get(name).map(AsRef::as_ref)
    }
    /// A soundevent these rules name, as authored. An empty name is a rule for silence.
    pub(crate) fn sound(&self, property: &str) -> Option<&Arc<str>> {
        let value = self.properties.get(property)?;
        let named = value.contains(|c: char| c.is_ascii_alphanumeric());
        named.then_some(value)
    }
    pub(crate) fn apply(&mut self, name: &Arc<str>, value: &Arc<str>) {
        self.properties.insert(name.clone(), value.clone());
        let v = value.as_ref().trim();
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
            "border-radius" => {
                let before_slash = v.split('/').next().unwrap_or(v);
                if let Some(corners) = four(before_slash, Length::parse) {
                    self.radii = corners;
                    self.radius = corners[0];
                }
            }
            "border-top-left-radius" => {
                if let Some(r) = parts.next().and_then(Length::parse) {
                    self.radii[0] = r;
                    self.radius = r;
                }
            }
            "border-top-right-radius" => {
                if let Some(r) = parts.next().and_then(Length::parse) {
                    self.radii[1] = r;
                }
            }
            "border-bottom-right-radius" => {
                if let Some(r) = parts.next().and_then(Length::parse) {
                    self.radii[2] = r;
                }
            }
            "border-bottom-left-radius" => {
                if let Some(r) = parts.next().and_then(Length::parse) {
                    self.radii[3] = r;
                }
            }
            "width" => set(&mut layout.size[0], Length::leading(v)),
            "height" => set(&mut layout.size[1], Length::leading(v)),
            "min-width" => set(&mut layout.min[0], Length::leading(v)),
            "max-width" => set(&mut layout.max[0], Length::leading(v)),
            "min-height" => set(&mut layout.min[1], Length::leading(v)),
            "max-height" => set(&mut layout.max[1], Length::leading(v)),
            "position" => {
                for (slot, word) in layout.offset.iter_mut().zip(parts) {
                    set(slot, Length::parse(word));
                }
            }
            "layout-position" => {
                layout.fixed_position = v.eq_ignore_ascii_case("fixed");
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
            "border-color" => {
                if v.eq_ignore_ascii_case("none") {
                    self.border_color = [None; 4];
                } else if let Some(colors) = four_tokens(v, color) {
                    self.border_color = colors.map(Some);
                }
            }
            "border-style" => {
                if let Some(styles) = four(v, border_style) {
                    self.border_style = styles;
                }
            }
            "border-brush" => self.border_brush = parse_brush(v),
            "border" => {
                let parsed = parse_border_shorthand(v);
                if let Some(w) = parsed.width {
                    layout.border = [w; 4];
                }
                if let Some(st) = parsed.style {
                    self.border_style = [st; 4];
                }
                if parsed.clear_color {
                    self.border_color = [None; 4];
                } else if let Some(c) = parsed.color {
                    self.border_color = [Some(c); 4];
                }
            }
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                let idx = match name.as_ref() {
                    "border-top" => 0,
                    "border-right" => 1,
                    "border-bottom" => 2,
                    _ => 3,
                };
                let parsed = parse_border_shorthand(v);
                if let Some(w) = parsed.width {
                    layout.border[idx] = w;
                }
                if let Some(st) = parsed.style {
                    self.border_style[idx] = st;
                }
                if parsed.clear_color {
                    self.border_color[idx] = None;
                } else if let Some(c) = parsed.color {
                    self.border_color[idx] = Some(c);
                }
            }
            "box-shadow" => self.box_shadow = parse_box_shadow(v),
            "text-shadow" => self.text.shadow = parse_drop_shadow(v),
            "img-shadow" => self.img_shadow = parse_drop_shadow(v),
            "opacity-mask" => self.opacity_mask = parse_opacity_mask(v),
            "opacity-brush" => self.opacity_brush = parse_brush(v),
            "clip" => self.clip = parse_clip(v),
            "hue-rotation" => set(&mut self.hue_rotation, crate::transform::angle(v)),
            "blur" => set(&mut self.blur, parse_blur(v)),
            "animation" => {
                self.animation = parse_animation_shorthand(v);
            }
            "animation-name" => {
                let first = crate::motion::separated(v, false)
                    .next()
                    .unwrap_or(v)
                    .trim_matches(['\'', '"']);
                self.animation.name = (!first.is_empty() && !first.eq_ignore_ascii_case("none"))
                    .then(|| first.into());
            }
            "animation-duration" => {
                if let Some(d) = crate::motion::separated(v, false)
                    .next()
                    .and_then(crate::motion::micros)
                {
                    self.animation.duration = d.max(0);
                }
            }
            "animation-delay" => {
                if let Some(d) = crate::motion::separated(v, false)
                    .next()
                    .and_then(crate::motion::micros)
                {
                    self.animation.delay = d;
                }
            }
            "animation-timing-function" => {
                if let Some(easing) = crate::motion::separated(v, false)
                    .next()
                    .and_then(crate::motion::Easing::parse)
                {
                    self.animation.easing = easing;
                }
            }
            "animation-iteration-count" => {
                if let Some(word) = crate::motion::separated(v, false).next() {
                    if word.eq_ignore_ascii_case("infinite") {
                        self.animation.iterations = None;
                    } else if let Some(n) = parse_iteration_count(word) {
                        self.animation.iterations = Some(n);
                    }
                }
            }
            "animation-direction" => {
                if let Some(dir) = crate::motion::separated(v, false)
                    .next()
                    .and_then(AnimationDirection::parse)
                {
                    self.animation.direction = dir;
                }
            }
            "animation-fill-mode" => {
                if let Some(fill) = crate::motion::separated(v, false)
                    .next()
                    .and_then(AnimationFill::parse)
                {
                    self.animation.fill = fill;
                }
            }
            "animation-play-state" => {
                if let Some(word) = crate::motion::separated(v, false).next() {
                    if word.eq_ignore_ascii_case("paused") {
                        self.animation.paused = true;
                    } else if word.eq_ignore_ascii_case("running") {
                        self.animation.paused = false;
                    }
                }
            }
            "-s2-mix-blend-mode" | "mix-blend-mode" => {
                self.blend = match v.to_ascii_lowercase().as_str() {
                    "screen" => BlendMode::Screen,
                    "overlay" => BlendMode::Overlay,
                    _ => BlendMode::Normal,
                };
            }
            "texture-sampling" => {
                self.alpha_only_sampling = v.eq_ignore_ascii_case("alpha-only");
            }
            "background-size" => set(&mut self.background_size, parse_background_size(v)),
            "background-position" => {
                set(&mut self.background_position, parse_background_position(v));
            }
            "background-repeat" => set(&mut self.background_repeat, parse_background_repeat(v)),
            "background-img-opacity" => set(
                &mut self.background_img_opacity,
                Ratio::parse(v).map(|f| f.clamp(Ratio::ZERO, Ratio::ONE)),
            ),
            "background-texture-size" => {
                self.background_texture_size = parse_texture_size(v);
            }
            "tooltip-position" => {
                self.tooltip_position = match v.to_ascii_lowercase().as_str() {
                    "left" => Some(Edge::Left),
                    "right" => Some(Edge::Right),
                    "top" => Some(Edge::Above),
                    "bottom" => Some(Edge::Below),
                    _ => None,
                };
            }
            "tooltip-body-position" => {
                let mut pair = [Length::Percent(Ratio(32768)); 2];
                if let Some(first) = parts.next().and_then(Length::parse) {
                    pair[0] = first;
                    pair[1] = parts.next().and_then(Length::parse).unwrap_or(first);
                    self.tooltip_body_position = Some(pair);
                }
            }
            "tooltip-arrow-position" => {
                let mut pair = [Length::Percent(Ratio(32768)); 2];
                if let Some(first) = parts.next().and_then(Length::parse) {
                    pair[0] = first;
                    pair[1] = parts.next().and_then(Length::parse).unwrap_or(first);
                    self.tooltip_arrow_position = Some(pair);
                }
            }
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
            "background-color" => {
                if v.eq_ignore_ascii_case("none") {
                    self.background = None;
                    self.background_gradient = None;
                } else if let Some(grad) = parse_gradient(v) {
                    self.background = None;
                    self.background_gradient = Some(grad);
                } else if let Some(c) = color(v) {
                    self.background = Some(c);
                    self.background_gradient = None;
                } else {
                    self.background = None;
                    self.background_gradient = None;
                }
            }
            "color" => {
                if let Some(grad) = parse_gradient(v) {
                    self.text.color_gradient = Some(grad);
                    self.text.color = grad.first();
                } else if let Some(c) = color(v) {
                    self.text.color = c;
                    self.text.color_gradient = None;
                }
            }
            "font-family" => self.text.family = value.clone(),
            "font-size" => set(&mut self.text.size, px(v).filter(|p| *p > U::ZERO)),
            "font-style" => {
                self.text.italic =
                    v.eq_ignore_ascii_case("italic") || v.eq_ignore_ascii_case("italics");
            }
            "font-weight" => {
                self.text.weight = match v.to_ascii_lowercase().as_str() {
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
            "paragraph-spacing" => set(&mut self.text.paragraph_spacing, px(v)),
            "line-height" if v.ends_with("px") => set(&mut self.text.line_height, Length::parse(v)),
            "line-height" => set(
                &mut self.text.line_height,
                Ratio::parse(v).map(Length::Percent),
            ),
            "white-space" => self.text.wrap = !v.eq_ignore_ascii_case("nowrap"),
            "text-overflow" => {
                self.text.shrink = v.eq_ignore_ascii_case("shrink");
                self.text.ellipsis = v.eq_ignore_ascii_case("ellipsis");
            }
            "text-decoration" => {
                self.text.underline = v
                    .split_ascii_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("underline"));
            }
            "text-transform" => {
                self.text.case = match v {
                    "uppercase" => Case::Upper,
                    "lowercase" => Case::Lower,
                    _ => Case::None,
                }
            }
            _ => {
                let Some((key, rest)) = name.split_once('-') else {
                    return;
                };
                if key == "border" {
                    if let Some((side, prop)) = rest.split_once('-') {
                        let Some(i) = side_index(side) else {
                            return;
                        };
                        match prop {
                            "width" => set(&mut layout.border[i], px(v)),
                            "color" => {
                                if v.eq_ignore_ascii_case("none") {
                                    self.border_color[i] = None;
                                } else if let Some(c) = color(v) {
                                    self.border_color[i] = Some(c);
                                }
                            }
                            "style" => set(&mut self.border_style[i], border_style(v)),
                            _ => (),
                        }
                        return;
                    }
                    let Some(i) = side_index(rest) else {
                        return;
                    };
                    let parsed = parse_border_shorthand(v);
                    if let Some(w) = parsed.width {
                        layout.border[i] = w;
                    }
                    if let Some(st) = parsed.style {
                        self.border_style[i] = st;
                    }
                    if parsed.clear_color {
                        self.border_color[i] = None;
                    } else if let Some(c) = parsed.color {
                        self.border_color[i] = Some(c);
                    }
                    return;
                }
                let Some(i) = side_index(rest) else {
                    return;
                };
                match key {
                    "padding" => set(&mut layout.padding[i], Length::parse(v)),
                    "margin" => set(&mut layout.margin[i], Length::parse(v)),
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
            self.background_position[axis] = self.background_position[axis].scaled(inner);
            if let BackgroundSize::Explicit(axes) = &mut self.background_size {
                axes[axis] = axes[axis].scaled(inner);
            }
            if let Some(size) = &mut self.background_texture_size {
                size[axis] = inner.apply(size[axis]);
            }
            if let Some(position) = &mut self.tooltip_body_position {
                position[axis] = position[axis].scaled(outer);
            }
        }
        let sx = self.scale[0];
        let sy = self.scale[1];
        if let Some(shadow) = &mut self.box_shadow {
            shadow.offset[0] = sx.apply(shadow.offset[0]);
            shadow.offset[1] = sy.apply(shadow.offset[1]);
            shadow.blur = sx.apply(shadow.blur);
            shadow.spread = sx.apply(shadow.spread);
        }
        if let Some(shadow) = &mut self.img_shadow {
            shadow.offset[0] = sx.apply(shadow.offset[0]);
            shadow.offset[1] = sy.apply(shadow.offset[1]);
            shadow.blur = sx.apply(shadow.blur);
        }
        if let Some(shadow) = &mut self.text.shadow {
            shadow.offset[0] = sx.apply(shadow.offset[0]);
            shadow.offset[1] = sy.apply(shadow.offset[1]);
            shadow.blur = sx.apply(shadow.blur);
        }
        self.blur.0 = sx.apply(self.blur.0);
        self.text.paragraph_spacing = sy.apply(self.text.paragraph_spacing);
    }
}

pub(crate) fn parse_blur(v: &str) -> Option<Blur> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("none") {
        return Some(Blur::NONE);
    }
    let args = call(v, "gaussian")?;
    let mut tokens = args.split([',', ' ', '\t']).filter(|tok| !tok.is_empty());
    let sx = px(tokens.next()?)?.max(U::ZERO);
    let sy = match tokens.next() {
        Some(tok) => px(tok)?.max(U::ZERO),
        None => sx,
    };
    let passes = tokens.next().map_or(Some(1), parse_iteration_count)?;
    if tokens.next().is_some() {
        return None;
    }
    Some(Blur::gaussian(sx, sy, passes))
}

fn parse_iteration_count(word: &str) -> Option<u32> {
    if let Ok(n) = word.parse::<u32>() {
        return Some(n);
    }
    let rounded = decimal(word, 1, 1)?;
    u32::try_from(rounded).ok()
}

pub(crate) fn parse_animation_shorthand(v: &str) -> AnimationStyle {
    let mut spec = AnimationStyle::default();
    let v = v.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("none") {
        return spec;
    }
    let Some(entry) = crate::motion::separated(v, false).next() else {
        return spec;
    };
    let mut time_count = 0u8;
    let mut seen_easing = false;
    let mut seen_direction = false;
    let mut seen_fill = false;
    let mut seen_iterations = false;
    let mut seen_play_state = false;
    for word in crate::motion::separated(entry, true) {
        if let Some(time) = crate::motion::micros(word) {
            if time_count == 0 {
                spec.duration = time.max(0);
            } else if time_count == 1 {
                spec.delay = time;
            }
            time_count = time_count.saturating_add(1);
        } else if !seen_easing && let Some(easing) = crate::motion::Easing::parse(word) {
            spec.easing = easing;
            seen_easing = true;
        } else if !seen_direction && let Some(dir) = AnimationDirection::parse(word) {
            spec.direction = dir;
            seen_direction = true;
        } else if !seen_fill
            && !word.eq_ignore_ascii_case("none")
            && let Some(fill) = AnimationFill::parse(word)
        {
            spec.fill = fill;
            seen_fill = true;
        } else if !seen_iterations && word.eq_ignore_ascii_case("infinite") {
            spec.iterations = None;
            seen_iterations = true;
        } else if !seen_iterations && let Some(n) = parse_iteration_count(word) {
            spec.iterations = Some(n);
            seen_iterations = true;
        } else if !seen_play_state && word.eq_ignore_ascii_case("paused") {
            spec.paused = true;
            seen_play_state = true;
        } else if !seen_play_state && word.eq_ignore_ascii_case("running") {
            spec.paused = false;
            seen_play_state = true;
        } else if word.eq_ignore_ascii_case("none") {
            if !seen_fill && spec.name.is_some() {
                spec.fill = AnimationFill::None;
                seen_fill = true;
            } else {
                spec.name = None;
            }
        } else if spec.name.is_none() {
            let trimmed = word.trim_matches(['\'', '"']);
            if !trimmed.is_empty() {
                spec.name = Some(trimmed.into());
            }
        }
    }
    spec
}

fn side_index(side: &str) -> Option<usize> {
    ["top", "right", "bottom", "left"]
        .iter()
        .position(|&s| side == s)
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

pub(crate) fn overflow_scroll_axes(v: &str) -> [bool; 2] {
    let mut parts = v.split_whitespace();
    let Some(first) = parts.next().and_then(overflow) else {
        return [false, false];
    };
    let second = parts.next().and_then(overflow).unwrap_or(first);
    [first == Overflow::Scroll, second == Overflow::Scroll]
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

fn border_style(s: &str) -> Option<BorderStyle> {
    Some(match s.to_ascii_lowercase().as_str() {
        "solid" => BorderStyle::Solid,
        "dashed" => BorderStyle::Dashed,
        "none" => BorderStyle::None,
        _ => return None,
    })
}

#[derive(Default)]
struct ParsedBorder {
    width: Option<U>,
    style: Option<BorderStyle>,
    color: Option<Color>,
    clear_color: bool,
}

fn parse_border_shorthand(s: &str) -> ParsedBorder {
    let mut out = ParsedBorder::default();
    let trimmed = s.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        out.width = Some(U::ZERO);
        out.style = Some(BorderStyle::None);
        out.clear_color = true;
        return out;
    }
    for tok in split_space_tokens(trimmed) {
        if tok.eq_ignore_ascii_case("none") {
            out.style = Some(BorderStyle::None);
            out.width.get_or_insert(U::ZERO);
        } else if let Some(st) = border_style(tok) {
            out.style = Some(st);
        } else if let Some(w) = px(tok) {
            out.width = Some(w);
        } else if let Some(c) = color(tok) {
            out.color = Some(c);
        }
    }
    out
}

fn parse_brush(s: &str) -> Option<Brush> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return None;
    }
    if let Some(grad) = parse_gradient(s) {
        return Some(Brush::Gradient(grad));
    }
    color(s).map(Brush::Solid)
}

fn parse_background_axis(s: &str) -> Option<BackgroundAxis> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("auto") {
        Some(BackgroundAxis::Auto)
    } else if s.ends_with('%') {
        Ratio::parse(s).map(BackgroundAxis::Percent)
    } else {
        px(s).map(BackgroundAxis::Px)
    }
}

fn parse_background_size(s: &str) -> Option<BackgroundSize> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("contain") {
        return Some(BackgroundSize::Contain);
    }
    if s.eq_ignore_ascii_case("cover") {
        return Some(BackgroundSize::Cover);
    }
    let mut words = s.split_ascii_whitespace();
    let w = parse_background_axis(words.next()?)?;
    let h = match words.next() {
        Some(second) => parse_background_axis(second)?,
        None => w,
    };
    if words.next().is_some() {
        return None;
    }
    Some(BackgroundSize::Explicit([w, h]))
}

fn parse_background_position(s: &str) -> Option<[BackgroundPos; 2]> {
    let cleaned = s.replace(',', " ");
    let words: Vec<&str> = cleaned.split_ascii_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let parse_one = |tok: &str| -> Option<BackgroundPos> {
        match tok.to_ascii_lowercase().as_str() {
            "left" | "top" => Some(BackgroundPos::Percent(Ratio::ZERO)),
            "center" | "middle" => Some(BackgroundPos::Percent(Ratio(32768))),
            "right" | "bottom" => Some(BackgroundPos::Percent(Ratio::ONE)),
            _ if tok.ends_with('%') => Ratio::parse(tok).map(BackgroundPos::Percent),
            _ => px(tok).map(BackgroundPos::Px),
        }
    };
    // Handle 3-token syntax used in stock CSS: `right 24px 50%` or `left 10px center`.
    if words.len() == 3 {
        let edge = words[0].to_ascii_lowercase();
        if let Some(off) = px(words[1])
            && let Some(y) = parse_one(words[2])
        {
            if edge == "right" {
                return Some([BackgroundPos::FromEnd(off), y]);
            }
            if edge == "left" {
                return Some([BackgroundPos::Px(off), y]);
            }
        }
    }
    if words.len() == 1 {
        let low = words[0].to_ascii_lowercase();
        return Some(match low.as_str() {
            "top" => [
                BackgroundPos::Percent(Ratio(32768)),
                BackgroundPos::Percent(Ratio::ZERO),
            ],
            "bottom" => [
                BackgroundPos::Percent(Ratio(32768)),
                BackgroundPos::Percent(Ratio::ONE),
            ],
            "left" => [
                BackgroundPos::Percent(Ratio::ZERO),
                BackgroundPos::Percent(Ratio(32768)),
            ],
            "right" => [
                BackgroundPos::Percent(Ratio::ONE),
                BackgroundPos::Percent(Ratio(32768)),
            ],
            "center" | "middle" => [BackgroundPos::Percent(Ratio(32768)); 2],
            _ => [parse_one(words[0])?, BackgroundPos::Percent(Ratio(32768))],
        });
    }
    let x = parse_one(words[0])?;
    let y = parse_one(words[1])?;
    Some([x, y])
}

fn parse_background_repeat(s: &str) -> Option<[bool; 2]> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "no-repeat" => [false, false],
        "repeat" | "space" | "round" => [true, true],
        "repeat-x" => [true, false],
        "repeat-y" => [false, true],
        _ => return None,
    })
}

fn parse_texture_size(s: &str) -> Option<[U; 2]> {
    let mut words = s.split_ascii_whitespace();
    let w = px(words.next()?)?;
    let h = words.next().map_or(Some(w), px)?;
    (w > U::ZERO && h > U::ZERO).then_some([w, h])
}

fn parse_box_shadow(s: &str) -> Option<BoxShadow> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut mode = ShadowMode::OuterHollow;
    let mut col = None;
    let mut lengths = Vec::new();
    for tok in split_space_tokens(s) {
        if tok.eq_ignore_ascii_case("inset") {
            mode = ShadowMode::Inset;
        } else if tok.eq_ignore_ascii_case("fill") {
            mode = ShadowMode::OuterFill;
        } else if let Some(c) = color(tok) {
            col = Some(c);
        } else if let Some(v) = px(tok) {
            lengths.push(v);
        }
    }
    let color = col?;
    if color[3] == 0 || lengths.len() < 2 {
        return None;
    }
    let offset = [lengths[0], lengths[1]];
    let blur = lengths.get(2).copied().unwrap_or(U::ZERO).max(U::ZERO);
    let spread = lengths.get(3).copied().unwrap_or(U::ZERO);
    Some(BoxShadow {
        color,
        offset,
        blur,
        spread,
        mode,
    })
}

fn parse_drop_shadow(s: &str) -> Option<DropShadow> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut col = None;
    let mut nums: Vec<&str> = Vec::new();
    for tok in split_space_tokens(s) {
        if let Some(c) = color(tok) {
            col = Some(c);
        } else {
            nums.push(tok);
        }
    }
    let color = col?;
    if color[3] == 0 || nums.len() < 2 {
        return None;
    }
    let x = px(nums[0])?;
    let y = px(nums[1])?;
    let blur = nums
        .get(2)
        .and_then(|t| px(t))
        .unwrap_or(U::ZERO)
        .max(U::ZERO);
    let strength = nums
        .get(3)
        .and_then(|t| Ratio::parse(t))
        .unwrap_or(Ratio::ONE)
        .max(Ratio::ZERO);
    Some(DropShadow {
        color,
        offset: [x, y],
        blur,
        strength,
    })
}

fn parse_opacity_mask(s: &str) -> Option<OpacityMask> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return None;
    }
    let after = s.strip_prefix("url(")?;
    let (raw_path, tail) = after.split_once(')')?;
    let path = raw_path.trim().trim_matches(['\'', '"']);
    let path = path.strip_prefix("s2r://").unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    let tail = tail.trim();
    let strength = if tail.is_empty() {
        Ratio::ONE
    } else {
        Ratio::parse(tail)
            .unwrap_or(Ratio::ONE)
            .clamp(Ratio::ZERO, Ratio::ONE)
    };
    if strength == Ratio::ZERO {
        return None;
    }
    Some(OpacityMask {
        path: path.into(),
        strength,
    })
}

fn parse_clip(s: &str) -> Option<CssClip> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return None;
    }
    if let Some(args) = call(s, "radial") {
        let mut parts = args.split(',').map(str::trim);
        let mut center_words = parts.next()?.split_ascii_whitespace();
        let cx = Length::parse(center_words.next()?)?;
        let cy = center_words.next().map_or(Some(cx), Length::parse)?;
        let start_turn = crate::transform::angle(parts.next()?)?;
        let sweep_turn = crate::transform::angle(parts.next()?)?;
        return Some(CssClip::Radial {
            center: [cx, cy],
            start_turn,
            sweep_turn,
        });
    }
    if let Some(args) = call(s, "rect") {
        let mut parts = args
            .split([',', ' ', '\t'])
            .map(str::trim)
            .filter(|w| !w.is_empty());
        let top = Length::parse(parts.next()?)?;
        let right = Length::parse(parts.next()?)?;
        let bottom = Length::parse(parts.next()?)?;
        let left = Length::parse(parts.next()?)?;
        return Some(CssClip::Rect([top, right, bottom, left]));
    }
    None
}

/// Split a CSS value on whitespace while preserving parenthesized calls like `rgba(0, 0, 0, 0.5)`.
fn split_space_tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => {
                start.get_or_insert(i);
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(begin) = start.take() {
                    out.push(&s[begin..i]);
                }
            }
            _ => {
                start.get_or_insert(i);
            }
        }
    }
    if let Some(begin) = start {
        out.push(&s[begin..]);
    }
    out
}

fn four<T: Copy>(s: &str, parse: impl Fn(&str) -> Option<T>) -> Option<[T; 4]> {
    let mut words = s.split_ascii_whitespace();
    let top = parse(words.next()?)?;
    let right = words.next().map_or(Some(top), &parse)?;
    let bottom = words.next().map_or(Some(top), &parse)?;
    let left = words.next().map_or(Some(right), &parse)?;
    words.next().is_none().then_some([top, right, bottom, left])
}

fn four_tokens<T: Copy>(s: &str, parse: impl Fn(&str) -> Option<T>) -> Option<[T; 4]> {
    let tokens = split_space_tokens(s);
    let mut words = tokens.into_iter();
    let top = parse(words.next()?)?;
    let right = words.next().map_or(Some(top), &parse)?;
    let bottom = words.next().map_or(Some(top), &parse)?;
    let left = words.next().map_or(Some(right), &parse)?;
    words.next().is_none().then_some([top, right, bottom, left])
}

pub(crate) fn color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some((base, alpha_hex)) = s.rsplit_once('&')
        && !alpha_hex.is_empty()
        && alpha_hex.len() <= 2
        && alpha_hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let mut rgba = color_base(base.trim())?;
        let raw = u8::from_str_radix(alpha_hex, 16).ok()?;
        rgba[3] = if alpha_hex.len() == 1 { raw * 17 } else { raw };
        return Some(rgba);
    }
    color_base(s)
}

fn color_base(s: &str) -> Option<Color> {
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
    Some(match s.to_ascii_lowercase().as_str() {
        "black" => [0, 0, 0, 255],
        "white" => [255, 255, 255, 255],
        "transparent" => [0, 0, 0, 0],
        "red" => [255, 0, 0, 255],
        "green" => [0, 128, 0, 255],
        "blue" => [0, 0, 255, 255],
        "yellow" => [255, 255, 0, 255],
        "grey" | "gray" => [128, 128, 128, 255],
        "gold" => [255, 215, 0, 255],
        "lightblue" => [173, 216, 230, 255],
        "orange" => [255, 165, 0, 255],
        "whitesmoke" => [245, 245, 245, 255],
        "silver" => [192, 192, 192, 255],
        "maroon" => [128, 0, 0, 255],
        "olive" => [128, 128, 0, 255],
        "lime" => [0, 255, 0, 255],
        "aqua" | "cyan" => [0, 255, 255, 255],
        "teal" => [0, 128, 128, 255],
        "navy" => [0, 0, 128, 255],
        "fuchsia" | "magenta" => [255, 0, 255, 255],
        "purple" => [128, 0, 128, 255],
        "pink" => [255, 192, 203, 255],
        "brown" => [165, 42, 42, 255],
        "coral" => [255, 127, 80, 255],
        "cornflowerblue" => [100, 149, 237, 255],
        "crimson" => [220, 20, 60, 255],
        "darkblue" => [0, 0, 139, 255],
        "darkcyan" => [0, 139, 139, 255],
        "darkgray" | "darkgrey" => [169, 169, 169, 255],
        "darkgreen" => [0, 100, 0, 255],
        "darkorange" => [255, 140, 0, 255],
        "darkred" => [139, 0, 0, 255],
        "darkslategray" | "darkslategrey" => [47, 79, 79, 255],
        "deepskyblue" => [0, 191, 255, 255],
        "dimgray" | "dimgrey" => [105, 105, 105, 255],
        "dodgerblue" => [30, 144, 255, 255],
        "firebrick" => [178, 34, 34, 255],
        "forestgreen" => [34, 139, 34, 255],
        "goldenrod" => [218, 165, 32, 255],
        "greenyellow" => [173, 255, 47, 255],
        "hotpink" => [255, 105, 180, 255],
        "indianred" => [205, 92, 92, 255],
        "indigo" => [75, 0, 130, 255],
        "ivory" => [255, 255, 240, 255],
        "khaki" => [240, 230, 140, 255],
        "lavender" => [230, 230, 250, 255],
        "lightgray" | "lightgrey" => [211, 211, 211, 255],
        "lightgreen" => [144, 238, 144, 255],
        "limegreen" => [50, 205, 50, 255],
        "mediumturquoise" => [72, 209, 204, 255],
        "midnightblue" => [25, 25, 112, 255],
        "orangered" => [255, 69, 0, 255],
        "orchid" => [218, 112, 214, 255],
        "plum" => [221, 160, 221, 255],
        "royalblue" => [65, 105, 225, 255],
        "salmon" => [250, 128, 114, 255],
        "seagreen" => [46, 139, 87, 255],
        "skyblue" => [135, 206, 235, 255],
        "slateblue" => [106, 90, 205, 255],
        "slategray" | "slategrey" => [112, 128, 144, 255],
        "snow" => [255, 250, 250, 255],
        "springgreen" => [0, 255, 127, 255],
        "steelblue" => [70, 130, 180, 255],
        "tan" => [210, 180, 140, 255],
        "thistle" => [216, 191, 216, 255],
        "tomato" => [255, 99, 71, 255],
        "turquoise" => [64, 224, 208, 255],
        "violet" => [238, 130, 238, 255],
        "wheat" => [245, 222, 179, 255],
        "yellowgreen" => [154, 205, 50, 255],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        AnimationDirection, AnimationFill, Blur, U, Viewport, color, parse_animation_shorthand,
        parse_blur,
    };

    #[test]
    fn a_colour_has_the_value_that_css_gives_its_name() {
        for (name, value) in [
            ("grey", "#808080"),
            ("lightgray", "#d3d3d3"),
            ("firebrick", "#b22222"),
            ("aqua", "#00ffff"),
            ("darkgray", "#a9a9a9"),
            ("darkcyan", "#008b8b"),
            ("darkslategray", "#2f4f4f"),
            ("greenyellow", "#adff2f"),
            ("cornflowerblue", "#6495ed"),
            ("darkorange", "#ff8c00"),
            ("deepskyblue", "#00bfff"),
            ("dimgray", "#696969"),
            ("hotpink", "#ff69b4"),
            ("indianred", "#cd5c5c"),
        ] {
            assert!(color(value).is_some());
            assert_eq!(color(name), color(value), "{name}");
        }
    }

    #[test]
    fn the_numbers_of_a_blur_add_up_to_one_deviation() {
        let wide = |tenths: i32| Some(Blur(U::from_raw((tenths * 64 + 5) / 10)));
        assert_eq!(parse_blur("none"), Some(Blur::NONE));
        assert_eq!(parse_blur("gaussian(5)"), wide(60));
        assert_eq!(parse_blur("gaussian(6px)"), wide(72));
        assert_eq!(parse_blur("gaussian(3, 2)"), wide(30));
        assert_eq!(parse_blur("gaussian(3, 2, 2)"), wide(60));
        assert_eq!(parse_blur("gaussian(0)"), Some(Blur::NONE));
        assert_eq!(parse_blur("gaussian(4, 4, 0)"), Some(Blur::NONE));
        assert_eq!(parse_blur("gaussian(1, 2, 3, 4)"), None);
        assert_eq!(parse_blur("box(4)"), None);
    }

    #[test]
    fn a_blur_grows_with_the_screen_but_never_over_six_of_its_pixels() {
        let on = |css: &str, width, height| {
            let viewport = Viewport::new(width, height).unwrap();
            parse_blur(css).unwrap().on(viewport)
        };
        assert_eq!(on("gaussian(2)", 1920, 1080), 154);
        assert_eq!(on("gaussian(2)", 3840, 2160), 308);
        for (width, height) in [(1280, 720), (1920, 1080), (3840, 2160)] {
            assert_eq!(on("gaussian(12px)", width, height), 6 * 64, "{width}");
        }
    }

    #[test]
    fn parse_animation_shorthand_parses_all_fields() {
        let none = parse_animation_shorthand("none");
        assert!(none.name.is_none());
        assert_eq!(none.duration, 0);

        let full = parse_animation_shorthand(
            "PulseGlow 1.5s ease-in-out 250ms 3 alternate-reverse both paused",
        );
        assert_eq!(full.name.as_deref(), Some("PulseGlow"));
        assert_eq!(full.duration, 1_500_000);
        assert_eq!(full.delay, 250_000);
        assert_eq!(full.iterations, Some(3));
        assert_eq!(full.direction, AnimationDirection::AlternateReverse);
        assert_eq!(full.fill, AnimationFill::Both);
        assert!(full.paused);

        let inf = parse_animation_shorthand("0.4s linear infinite forwards running Spin");
        assert_eq!(inf.name.as_deref(), Some("Spin"));
        assert_eq!(inf.duration, 400_000);
        assert_eq!(inf.delay, 0);
        assert_eq!(inf.iterations, None);
        assert_eq!(inf.fill, AnimationFill::Forwards);
        assert!(!inf.paused);
    }
}
