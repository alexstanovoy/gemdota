//! Transitions are anchored by the event that changed the cascade. Only live
//! tracks are sampled. An interrupted track starts from its value at that event.
mod keyframes;
use crate::{
    Blur, BoxShadow, Color, LayoutUnit as U, Length, Ratio, Style, Transform, Ui, Work,
    geometry::div_round, style::decimal,
};
pub(crate) use keyframes::{Animation, Sequence};

/// Absolute microseconds on the engine's UI timeline, including game pauses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct UiTime(u64);

impl UiTime {
    pub const ZERO: Self = Self(0);
    pub const fn from_micros(micros: u64) -> Self {
        Self(micros)
    }
    pub const fn as_micros(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Easing {
    Linear,
    /// How far the middle two points of the curve have come.
    Cubic([Ratio; 2]),
    Steps(i32, bool),
}

impl Easing {
    pub(crate) const EASE: Self = Self::Cubic([Ratio(6554), Ratio::ONE]);

    pub(crate) fn parse(s: &str) -> Option<Self> {
        let points = match s {
            "linear" => return Some(Self::Linear),
            "ease" => return Some(Self::EASE),
            // The game reads no more of these than where their middle points are in height.
            "ease-in" | "ease-out" | "ease-in-out" => [Ratio::ZERO, Ratio::ONE],
            _ => {
                let (kind, values) = s.strip_suffix(')')?.split_once('(')?;
                let mut args = values.split(',').map(str::trim);
                if kind == "steps" {
                    let n = args.next()?.parse::<i32>().ok()?.clamp(1, 65536);
                    return Some(Self::Steps(n, args.next() == Some("start")));
                }
                if kind != "cubic-bezier" {
                    return None;
                }
                let mut point = || Ratio::parse(args.next()?);
                let [_, first, _, second] = [point()?, point()?, point()?, point()?];
                [first, second]
            }
        };
        Some(Self::Cubic(points))
    }

    fn at(self, x: Ratio) -> Ratio {
        match self {
            Self::Linear => x,
            Self::Steps(n, start) => {
                let step = ((i64::from(x.0) * i64::from(n)) >> 16) + i64::from(start);
                Ratio(div_round(step * 65536, i64::from(n))).min(Ratio::ONE)
            }
            // Time runs along the curve itself. A browser would look up where the curve is at that
            // time; the game does not, so its easings are gentler than their names in a browser.
            Self::Cubic([first, second]) => cubic(first, second, x),
        }
    }
}

fn cubic(a: Ratio, b: Ratio, t: Ratio) -> Ratio {
    let left = lerp(0, a.0, t);
    let mid = lerp(a.0, b.0, t);
    let right = lerp(b.0, 65536, t);
    Ratio(lerp(lerp(left, mid, t), lerp(mid, right, t), t))
}

fn lerp(a: i32, b: i32, f: Ratio) -> i32 {
    let start = i64::from(a);
    let delta = i64::from(b) - start;
    div_round((start << 16).saturating_add(delta * i64::from(f.0)), 65536)
}

fn length(a: Length, b: Length, f: Ratio) -> Length {
    let ratio = |x: Ratio, y: Ratio| Ratio(lerp(x.0, y.0, f));
    match (a, b) {
        (Length::Px(x), Length::Px(y)) => Length::Px(U::from_raw(lerp(x.raw(), y.raw(), f))),
        (Length::Percent(x), Length::Percent(y)) => Length::Percent(ratio(x, y)),
        (Length::Fill(x), Length::Fill(y)) => Length::Fill(ratio(x, y)),
        (Length::Width(x), Length::Width(y)) => Length::Width(ratio(x, y)),
        (Length::Height(x), Length::Height(y)) => Length::Height(ratio(x, y)),
        (Length::ZERO, Length::Percent(y)) => Length::Percent(ratio(Ratio::ZERO, y)),
        (Length::Percent(x), Length::ZERO) => Length::Percent(ratio(x, Ratio::ZERO)),
        _ => b,
    }
}

fn lerp_u(a: U, b: U, f: Ratio) -> U {
    U::from_raw(lerp(a.raw(), b.raw(), f))
}

pub(crate) fn lerp_color(a: Color, b: Color, f: Ratio) -> Color {
    if f == Ratio::ZERO || a == b {
        return a;
    }
    if f == Ratio::ONE {
        return b;
    }
    let a0 = i64::from(a[3]);
    let a1 = i64::from(b[3]);
    let pa_q16 = (a0 << 16) + (a1 - a0) * i64::from(f.0);
    if pa_q16 <= 0 {
        return [0, 0, 0, 0];
    }
    let pa = div_round(pa_q16, 65536).clamp(0, 255) as u8;
    if pa == 0 {
        return [0, 0, 0, 0];
    }
    let ch = |i: usize| {
        let p0 = i64::from(a[i]) * a0;
        let p1 = i64::from(b[i]) * a1;
        let pm_q16 = (p0 << 16) + (p1 - p0) * i64::from(f.0);
        div_round(pm_q16, pa_q16).clamp(0, 255) as u8
    };
    [ch(0), ch(1), ch(2), pa]
}

fn lerp_opt_color(a: Option<Color>, b: Option<Color>, fallback: Color, f: Ratio) -> Option<Color> {
    match (a, b) {
        (None, None) => None,
        _ if f == Ratio::ZERO => a,
        _ if f == Ratio::ONE => b,
        _ => Some(lerp_color(a.unwrap_or(fallback), b.unwrap_or(fallback), f)),
    }
}

fn lerp_box_shadow(a: Option<BoxShadow>, b: Option<BoxShadow>, f: Ratio) -> Option<BoxShadow> {
    if f == Ratio::ZERO {
        return a;
    }
    if f == Ratio::ONE {
        return b;
    }
    let zero = |mode| BoxShadow {
        color: [0, 0, 0, 0],
        offset: [U::ZERO; 2],
        blur: U::ZERO,
        spread: U::ZERO,
        mode,
    };
    let (x, y) = match (a, b) {
        (None, None) => return None,
        (Some(x), Some(y)) => (x, y),
        (None, Some(y)) => (zero(y.mode), y),
        (Some(x), None) => (x, zero(x.mode)),
    };
    Some(BoxShadow {
        color: lerp_color(x.color, y.color, f),
        offset: [
            lerp_u(x.offset[0], y.offset[0], f),
            lerp_u(x.offset[1], y.offset[1], f),
        ],
        blur: lerp_u(x.blur, y.blur, f).max(U::ZERO),
        spread: lerp_u(x.spread, y.spread, f),
        mode: if f.0 < 32768 { x.mode } else { y.mode },
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Width(Length),
    Height(Length),
    X(Length),
    Y(Length),
    Opacity(Ratio),
    Brightness(Ratio),
    Saturation(Ratio),
    Contrast(Ratio),
    Transform(Transform),
    Scale(Ratio),
    Rotate(i32),
    Color(Color),
    BackgroundColor(Option<Color>),
    WashColor(Option<Color>),
    BorderColor([Option<Color>; 4]),
    HueRotation(i32),
    BoxShadow(Option<BoxShadow>),
    Blur(Blur),
}

impl Value {
    fn read(style: &Style) -> [(&'static str, Self); 18] {
        let l = style.layout;
        [
            ("width", Self::Width(l.size[0])),
            ("height", Self::Height(l.size[1])),
            ("x", Self::X(l.offset[0])),
            ("y", Self::Y(l.offset[1])),
            ("opacity", Self::Opacity(style.opacity)),
            ("brightness", Self::Brightness(style.brightness)),
            ("saturation", Self::Saturation(style.saturation)),
            ("contrast", Self::Contrast(style.contrast)),
            ("transform", Self::Transform(style.transform)),
            ("pre-transform-scale2d", Self::Scale(style.pre_scale)),
            ("pre-transform-rotate2d", Self::Rotate(style.pre_rotate)),
            ("color", Self::Color(style.text.color)),
            ("background-color", Self::BackgroundColor(style.background)),
            ("wash-color", Self::WashColor(style.wash)),
            ("border-color", Self::BorderColor(style.border_color)),
            ("hue-rotation", Self::HueRotation(style.hue_rotation)),
            ("box-shadow", Self::BoxShadow(style.box_shadow)),
            ("blur", Self::Blur(style.blur)),
        ]
    }

    fn write(self, to: Self, t: Ratio, s: &mut Style) {
        let ratio = |x: Ratio, y: Ratio| Ratio(lerp(x.0, y.0, t));
        match (self, to) {
            (Self::Width(a), Self::Width(b)) => s.layout.size[0] = length(a, b, t),
            (Self::Height(a), Self::Height(b)) => s.layout.size[1] = length(a, b, t),
            (Self::X(a), Self::X(b)) => s.layout.offset[0] = length(a, b, t),
            (Self::Y(a), Self::Y(b)) => s.layout.offset[1] = length(a, b, t),
            (Self::Opacity(a), Self::Opacity(b)) => {
                s.opacity = ratio(a, b).clamp(Ratio::ZERO, Ratio::ONE)
            }
            (Self::Brightness(a), Self::Brightness(b)) => s.brightness = ratio(a, b),
            (Self::Contrast(a), Self::Contrast(b)) => s.contrast = ratio(a, b),
            (Self::Saturation(a), Self::Saturation(b)) => s.saturation = ratio(a, b),
            (Self::Scale(a), Self::Scale(b)) => s.pre_scale = ratio(a, b),
            (Self::Rotate(a), Self::Rotate(b)) => s.pre_rotate = lerp(a, b, t),
            (Self::Color(a), Self::Color(b)) => s.text.color = lerp_color(a, b, t),
            (Self::BackgroundColor(a), Self::BackgroundColor(b)) => {
                s.background = lerp_opt_color(a, b, [0, 0, 0, 0], t);
            }
            (Self::WashColor(a), Self::WashColor(b)) => {
                s.wash = lerp_opt_color(a, b, [255, 255, 255, 255], t);
            }
            (Self::BorderColor(a), Self::BorderColor(b)) => {
                s.border_color =
                    std::array::from_fn(|i| lerp_opt_color(a[i], b[i], [0, 0, 0, 0], t));
            }
            (Self::HueRotation(a), Self::HueRotation(b)) => s.hue_rotation = lerp(a, b, t),
            (Self::BoxShadow(a), Self::BoxShadow(b)) => s.box_shadow = lerp_box_shadow(a, b, t),
            (Self::Blur(a), Self::Blur(b)) => s.blur = Blur(lerp_u(a.0, b.0, t)),
            (Self::Transform(a), Self::Transform(b)) => {
                s.transform = Transform {
                    translation: std::array::from_fn(|i| {
                        length(a.translation[i], b.translation[i], t)
                    }),
                    depth: lerp_u(a.depth, b.depth, t),
                    scale: std::array::from_fn(|i| ratio(a.scale[i], b.scale[i])),
                    rotation: lerp(a.rotation, b.rotation, t),
                    skew: std::array::from_fn(|i| lerp(a.skew[i], b.skew[i], t)),
                }
            }
            _ => unreachable!("a CSS track has one property"),
        }
    }
}

#[derive(Clone, Copy)]
struct Timing {
    duration: i32,
    delay: i32,
    easing: Easing,
}

pub(crate) fn micros(s: &str) -> Option<i32> {
    if let Some(n) = s.strip_suffix("ms") {
        decimal(n, 1000, 1)
    } else {
        decimal(s.strip_suffix('s')?, 1_000_000, 1)
    }
}

pub(crate) fn separated(s: &str, by_space: bool) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    s.split(move |c: char| {
        if c == '(' {
            depth += 1;
        }
        if c == ')' {
            depth = depth.saturating_sub(1);
        }
        depth == 0
            && if by_space {
                c.is_ascii_whitespace()
            } else {
                c == ','
            }
    })
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

fn matches_property(target: &str, property: &str) -> bool {
    target == "all"
        || target == property
        || (target == "position" && matches!(property, "x" | "y"))
        || (target == "border" && property == "border-color")
}

fn timing(style: &Style, property: &str) -> Option<Timing> {
    let mut result = Timing {
        duration: 0,
        delay: 0,
        easing: Easing::EASE,
    };
    if let Some(short) = style.property("transition") {
        for part in separated(short, false) {
            let mut count = 0;
            let mut target = "all";
            let mut entry = result;
            for word in separated(part, true) {
                if let Some(value) = micros(word) {
                    if count == 0 {
                        entry.duration = value;
                    } else {
                        entry.delay = value;
                    }
                    count += 1;
                } else if let Some(easing) = Easing::parse(word) {
                    entry.easing = easing;
                } else {
                    target = word;
                }
            }
            if matches_property(target, property) {
                result = entry;
            }
        }
    } else {
        let properties = style.property("transition-property").unwrap_or("all");
        let index = separated(properties, false)
            .enumerate()
            .filter(|(_, p)| matches_property(p, property))
            .map(|(i, _)| i)
            .last()?;
        let get = |key| {
            let list = style.property(key)?;
            let count = separated(list, false).count();
            separated(list, false).nth(index.checked_rem(count)?)
        };
        result.duration = micros(get("transition-duration")?)?;
        result.delay = get("transition-delay").and_then(micros).unwrap_or(0);
        if let Some(easing) = get("transition-timing-function").and_then(Easing::parse) {
            result.easing = easing;
        }
    }
    (result.duration > 0).then_some(result)
}

#[derive(Clone, Copy)]
pub(crate) struct Track {
    property: &'static str,
    from: Value,
    to: Value,
    trigger: UiTime,
    timing: Timing,
}

impl Track {
    fn apply(self, now: UiTime, style: &mut Style) -> bool {
        let elapsed =
            i128::from(now.0) - i128::from(self.trigger.0) - i128::from(self.timing.delay);
        let done = elapsed >= i128::from(self.timing.duration);
        let value = if done {
            Ratio::ONE
        } else if elapsed < 0 {
            Ratio::ZERO
        } else {
            let t = Ratio(div_round(
                (elapsed as i64) << 16,
                i64::from(self.timing.duration),
            ));
            self.timing.easing.at(t)
        };
        if done {
            self.to.write(self.to, value, style);
        } else {
            self.from.write(self.to, value, style);
        }
        !done
    }
}

impl Ui {
    pub fn has_motion(&self) -> bool {
        !self.active.is_empty()
    }
    pub fn time(&self) -> UiTime {
        self.time
    }

    pub(crate) fn retarget(&mut self, i: usize, style: &mut Style, was_resolved: bool) {
        let node = &mut self.nodes[i];
        let was_active = node.moving();
        if !node.shown {
            node.animation = None;
            node.tracks.clear();
            node.pending_transition = None;
            node.snap_transition = false;
            node.leaves = false;
            return;
        }
        let transition_override = node.pending_transition.take();
        let snap = std::mem::take(&mut node.snap_transition);
        let leaves = std::mem::take(&mut node.leaves);
        let old = &self.rows[i].style;
        let sequence = style
            .animation
            .name
            .as_deref()
            .and_then(|name| self.css.sequence(name, self.rows[i].scope));
        let spec = sequence
            .and_then(|seq| Animation::new(seq, self.time, style, node.animation.as_deref()));
        node.animation = spec;
        if let Some(anim) = &mut node.animation {
            anim.sample(self.time, style);
        }
        let tracks = &mut node.tracks;
        if snap {
            tracks.clear();
        } else if self.initialized
            && was_resolved
            && (!tracks.is_empty()
                || style.property("transition").is_some()
                || style.property("transition-duration").is_some())
        {
            for ((name, from), (_, to)) in Value::read(old).into_iter().zip(Value::read(style)) {
                let existing = tracks.iter().position(|tr| tr.property == name);
                if from == to && existing.is_none() {
                    continue;
                }
                // Panorama gradients live in `style.background_gradient` rather than the flat
                // RGBA `background` channel; interpolating `background` while either side uses a
                // gradient overwrites the gradient with a stale flat color mid-transition.
                // Snap gradient transitions immediately and clear any in-flight flat track.
                if name == "background-color"
                    && (old.background_gradient.is_some() || style.background_gradient.is_some())
                {
                    if let Some(index) = existing {
                        tracks.swap_remove(index);
                    }
                    continue;
                }
                let mut spec = timing(if leaves { old } else { style }, name);
                if let (Some(timing), Some((_, extra_delay))) = (&mut spec, transition_override) {
                    timing.delay = timing.delay.max(extra_delay);
                }
                if let Some(index) = existing {
                    if tracks[index].to == to && spec.is_some() {
                        continue;
                    }
                    tracks.swap_remove(index);
                }
                if from != to
                    && let Some(timing) = spec
                {
                    let trigger = transition_override.map_or(self.time, |(t, _)| t.min(self.time));
                    tracks.push(Track {
                        property: name,
                        from,
                        to,
                        trigger,
                        timing,
                    });
                }
            }
            tracks.retain(|tr| tr.apply(self.time, style));
        }
        if !was_active && node.moving() {
            self.active.push(i);
        }
    }

    pub(crate) fn sample_tracks(&mut self, work: &mut Work) {
        for n in 0..self.active.len() {
            let i = self.active[n];
            let before = self.rows[i].style.layout;
            let before_color = self.rows[i].style.text.color;
            let prev = Value::read(&self.rows[i].style);
            if let Some(anim) = &mut self.nodes[i].animation {
                anim.sample(self.time, &mut self.rows[i].style);
            }
            self.nodes[i]
                .tracks
                .retain(|tr| tr.apply(self.time, &mut self.rows[i].style));
            work.animated += 1;
            if prev == Value::read(&self.rows[i].style) {
                continue;
            }
            let new_color = self.rows[i].style.text.color;
            if new_color != before_color {
                if self.nodes[i].binding.rich || !self.rows[i].runs.is_empty() {
                    self.dirty_text.push(i);
                }
                let end = self.nodes[i].end;
                let mut skip_end = 0;
                for j in (i + 1)..end {
                    if j < skip_end {
                        continue;
                    }
                    if self.rows[j].style.property("color").is_some() {
                        skip_end = self.nodes[j].end;
                        continue;
                    }
                    self.rows[j].style.text.color = new_color;
                    self.changed.push(self.rows[j].id);
                    if self.nodes[j].binding.rich || !self.rows[j].runs.is_empty() {
                        self.dirty_text.push(j);
                    }
                }
            }
            let measure = before != self.rows[i].style.layout;
            self.changed.push(self.rows[i].id);
            self.invalidate(i, measure);
        }
        for n in 0..self.active.len() {
            let i = self.active[n];
            let next_children_shown = self.nodes[i].shown
                && (self.rows[i].style.opacity > Ratio::ZERO || self.nodes[i].moving());
            if next_children_shown != self.nodes[i].children_shown {
                self.nodes[i].children_shown = next_children_shown;
                for &child in &self.nodes[i].children.clone() {
                    self.mark_style(child);
                }
            }
        }
        self.active.retain(|&i| self.nodes[i].moving());
    }
}

#[cfg(test)]
mod tests {
    use super::{Easing, lerp_color};
    use crate::{DocumentId, Ratio, Ui, UiTime, Viewport};
    use heatel::panorama::{Layout, Panel, StyleInclude, parse_css};

    /// How far an easing has come at each quarter of its time, in thousandths.
    fn quarters(easing: &str) -> [i32; 3] {
        let easing = Easing::parse(easing).unwrap();
        [16384, 32768, 49152].map(|at| (easing.at(Ratio(at)).0 * 1000 + 32768) / 65536)
    }

    #[test]
    fn easing_follows_the_height_of_its_curve_whatever_its_middle_points_are_in_time() {
        for easing in ["ease-in", "ease-out", "ease-in-out"] {
            assert_eq!(quarters(easing), [156, 500, 844], "{easing}");
        }
        assert_eq!(quarters("ease"), [198, 538, 858]);
        assert_eq!(quarters("cubic-bezier(0, 0.9, 0, 0.9)"), [522, 800, 928]);
        assert_eq!(quarters("linear"), [250, 500, 750]);
    }

    #[test]
    fn a_panel_that_leaves_keeps_its_own_pace_and_one_that_changes_takes_the_new_one() {
        let css = "#Root { width: 640px; height: 360px; }
            #Window { opacity: 1; transition-property: opacity; transition-duration: 0.2s;
                transition-timing-function: linear; }
            #Window.Hidden { opacity: 0; transition-duration: 0.4s; }";
        let panel = |id: &str, children| Panel {
            kind: "Panel".into(),
            id: Some(id.into()),
            children,
            ..Panel::default()
        };
        let sheet = parse_css(css).unwrap();
        let halfway = |leaves: bool| {
            let layout = Layout {
                styles: vec![StyleInclude {
                    path: "test.css".into(),
                }],
                root: Some(panel("Root", vec![panel("Window", Vec::new())])),
                ..Layout::default()
            };
            let id = DocumentId::new(404).unwrap();
            let size = Viewport::new(640, 360).unwrap();
            let mut ui = Ui::from_styles(id, size, layout, |_| Ok(sheet.clone())).unwrap();
            ui.present(UiTime::ZERO).unwrap();
            let window = ui.resolve(ui.root(), "Window").unwrap();
            if leaves {
                ui.leave(window, "Hidden").unwrap();
            } else {
                ui.toggle(window, "Hidden", true).unwrap();
            }
            ui.flush();
            ui.present(UiTime::from_micros(100_000)).unwrap();
            ui.panel(window).unwrap().style.opacity
        };
        assert_eq!(halfway(true), Ratio(32768));
        assert_eq!(halfway(false), Ratio(49152));
    }

    #[test]
    fn lerp_color_uses_premultiplied_alpha_without_dark_fringe() {
        let transparent_black = [0, 0, 0, 0];
        let opaque_red = [255, 0, 0, 255];
        assert_eq!(
            lerp_color(transparent_black, opaque_red, Ratio::ZERO),
            transparent_black
        );
        assert_eq!(
            lerp_color(transparent_black, opaque_red, Ratio::ONE),
            opaque_red
        );
        let mid = lerp_color(transparent_black, opaque_red, Ratio(32768));
        assert_eq!(mid, [255, 0, 0, 128]);
        assert_eq!(
            lerp_color(transparent_black, transparent_black, Ratio(32768)),
            [0, 0, 0, 0]
        );
        assert_eq!(
            lerp_color([255, 0, 0, 255], [0, 0, 255, 255], Ratio(32768)),
            [128, 0, 128, 255]
        );
    }

    #[test]
    fn background_color_transition_skips_when_either_side_is_gradient() {
        let css = r#"
            #Root { width: 640px; height: 360px; }
            #Box {
                width: 100px; height: 40px;
                background-color: #141e28ff;
                transition-property: background-color;
                transition-duration: 0.2s;
                transition-timing-function: linear;
            }
            #Box.Solid2 { background-color: #c8c8c8ff; }
            #Box.Grad { background-color: gradient(linear, 0% 0%, 0% 100%, from(#0a141eff), to(#505a64ff)); }
        "#;
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "test.css".into(),
            }],
            root: Some(Panel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![Panel {
                    kind: "Panel".into(),
                    id: Some("Box".into()),
                    ..Panel::default()
                }],
                ..Panel::default()
            }),
            ..Layout::default()
        };
        let sheet = parse_css(css).unwrap();
        let mut ui = Ui::from_styles(
            DocumentId::new(403).unwrap(),
            Viewport::new(640, 360).unwrap(),
            layout,
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        ui.flush();
        let bx = ui.resolve(ui.root(), "Box").unwrap();
        ui.present(UiTime::from_micros(0)).unwrap();

        // 1. Solid -> gradient must not spawn a flat-color interpolation track.
        ui.toggle(bx, "Grad", true).unwrap();
        ui.present(UiTime::from_micros(100_000)).unwrap();
        assert!(
            !ui.has_motion(),
            "expected no flat background-color track for solid -> gradient"
        );
        assert!(ui.panel(bx).unwrap().style.background_gradient.is_some());

        // 2. Gradient -> solid snaps immediately instead of interpolating stale fallback RGB.
        ui.toggle(bx, "Grad", false).unwrap();
        ui.present(UiTime::from_micros(200_000)).unwrap();
        assert!(
            !ui.has_motion(),
            "expected no flat background-color track for gradient -> solid"
        );
        assert_eq!(
            ui.panel(bx).unwrap().style.background,
            Some([20, 30, 40, 255])
        );

        // 3. Solid -> solid2 spawns a transition track; switching to gradient cancels it immediately.
        ui.toggle(bx, "Solid2", true).unwrap();
        ui.present(UiTime::from_micros(300_000)).unwrap();
        assert!(ui.has_motion(), "solid -> solid2 should start a transition");
        ui.toggle(bx, "Grad", true).unwrap();
        ui.present(UiTime::from_micros(350_000)).unwrap();
        assert!(
            !ui.has_motion(),
            "in-flight flat background-color track must clear when target uses a gradient"
        );
        assert!(ui.panel(bx).unwrap().style.background_gradient.is_some());
    }
}
