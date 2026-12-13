//! Transitions are anchored by the event that changed the cascade. Only live
//! tracks are sampled. An interrupted track starts from its value at that event.
mod keyframes;
use crate::{
    LayoutUnit as U, Length, Ratio, Style, Transform, Ui, Work, geometry::div_round, style::decimal,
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

#[derive(Clone, Copy, Debug)]
enum Easing {
    Linear,
    Cubic([Ratio; 4]),
    Steps(i32, bool),
}

impl Easing {
    fn parse(s: &str) -> Option<Self> {
        let points = match s {
            "linear" => return Some(Self::Linear),
            "ease" => [25, 10, 25, 100],
            "ease-in" => [42, 0, 100, 100],
            "ease-out" => [0, 0, 58, 100],
            "ease-in-out" => [42, 0, 58, 100],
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
                let mut c = [Ratio::ZERO; 4];
                for item in &mut c {
                    *item = Ratio::parse(args.next()?)?;
                }
                return Some(Self::Cubic(c));
            }
        };
        Some(Self::Cubic(
            points.map(|p| Ratio(div_round(p * 65536, 100))),
        ))
    }

    fn at(self, x: Ratio) -> Ratio {
        match self {
            Self::Linear => x,
            Self::Steps(n, start) => {
                let step = ((i64::from(x.0) * i64::from(n)) >> 16) + i64::from(start);
                Ratio(div_round(step * 65536, i64::from(n))).min(Ratio::ONE)
            }
            Self::Cubic([x1, y1, x2, y2]) => {
                if x == Ratio::ZERO || x == Ratio::ONE {
                    return x;
                }
                let (mut lo, mut hi) = (0, 65536);
                for _ in 0..16 {
                    let mid = (lo + hi) / 2;
                    if cubic(x1, x2, Ratio(mid)) < x {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                cubic(y1, y2, Ratio(hi))
            }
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
}

impl Value {
    fn read(style: &Style) -> [(&'static str, Self); 11] {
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
            (Self::Transform(a), Self::Transform(b)) => {
                s.transform = Transform {
                    translation: std::array::from_fn(|i| {
                        length(a.translation[i], b.translation[i], t)
                    }),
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

fn separated(s: &str, by_space: bool) -> impl Iterator<Item = &str> {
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

fn timing(style: &Style, property: &str) -> Option<Timing> {
    let mut result = Timing {
        duration: 0,
        delay: 0,
        easing: Easing::parse("ease")?,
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
            if target == property || target == "all" {
                result = entry;
            }
        }
    } else {
        let properties = style.property("transition-property").unwrap_or("all");
        let index = separated(properties, false)
            .enumerate()
            .filter(|(_, p)| *p == property || *p == "all")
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

    pub(crate) fn retarget(&mut self, i: usize, style: &mut Style) {
        let node = &mut self.nodes[i];
        let was_active = node.moving();
        if !node.shown {
            node.animation = None;
            node.tracks.clear();
            return;
        }
        let old = &self.rows[i].style;
        let sequence = style
            .property("animation-name")
            .and_then(|name| self.css.sequence(name, self.rows[i].scope));
        let spec = sequence
            .and_then(|seq| Animation::new(seq, self.time, style, node.animation.as_deref()));
        node.animation = spec;
        if let Some(anim) = &mut node.animation {
            anim.sample(self.time, style);
        }
        let tracks = &mut node.tracks;
        if self.initialized
            && (!tracks.is_empty()
                || style.property("transition").is_some()
                || style.property("transition-duration").is_some())
        {
            for ((name, from), (_, to)) in Value::read(old).into_iter().zip(Value::read(style)) {
                let existing = tracks.iter().position(|tr| tr.property == name);
                if from == to && existing.is_none() {
                    continue;
                }
                let spec = timing(style, name);
                if let Some(index) = existing {
                    if tracks[index].to == to && spec.is_some() {
                        continue;
                    }
                    tracks.swap_remove(index);
                }
                if from != to
                    && let Some(timing) = spec
                {
                    tracks.push(Track {
                        property: name,
                        from,
                        to,
                        trigger: self.time,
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
            let row = &mut self.rows[i];
            let before = row.style.layout;
            let prev = Value::read(&row.style);
            if let Some(anim) = &mut self.nodes[i].animation {
                anim.sample(self.time, &mut row.style);
            }
            self.nodes[i]
                .tracks
                .retain(|tr| tr.apply(self.time, &mut row.style));
            work.animated += 1;
            if prev == Value::read(&row.style) {
                continue;
            }
            let measure = before != row.style.layout;
            self.changed.push(row.id);
            self.invalidate(i, measure);
        }
        self.active.retain(|&i| self.nodes[i].moving());
    }
}
