//! Fixed-point parser for Valve Panorama CSS `gradient(linear, ...)` and `gradient(radial, ...)`.
use crate::{
    Color, LayoutUnit as U, Length, Panel, Rect,
    geometry::div_round,
    style::{Ratio, color},
};
use gemdota2_gpu_types::overlay::{GradientStop, MAX_GRADIENT_STOPS, OverlayGradient};

/// A gradient as a sheet tells it. A place in it may be so many pixels from the corner, which is a
/// share of a panel only once the panel has a size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gradient {
    /// What it is on a panel without a size.
    pub shares: OverlayGradient,
    /// What each of the points and radii has in pixels.
    pixels: [Place; 3],
}

/// A place across and down a panel, in pixels or as Q16.16 shares.
type Place<T = U> = [T; 2];

impl Gradient {
    /// The colour it starts with.
    pub(crate) fn first(&self) -> Color {
        self.shares.stops[0].srgb
    }

    /// The gradient on a panel, all of it in shares.
    pub(crate) fn on(&self, panel: &Panel) -> OverlayGradient {
        let mut shares = self.shares;
        let places = shares
            .points_q16
            .iter_mut()
            .chain(&mut shares.radii_q16)
            .zip(self.pixels.as_flattened());
        for (index, (share, pixels)) in places.enumerate() {
            let axis = index % 2;
            let pixels = i64::from(panel.style.scale[axis].apply(*pixels).raw());
            let side = i64::from(panel.geometry.rect.size[axis].raw()).max(1);
            *share = share.saturating_add(div_round(pixels << 16, side));
        }
        shares
    }

    /// The same in shares of a `part` that is drawn by itself, where the panel takes up `whole`.
    pub(crate) fn on_part(&self, panel: &Panel, whole: Rect, part: Rect) -> OverlayGradient {
        let mut shares = self.on(panel);
        let of_part = |axis: usize, share: i32, from: U| {
            let place = i64::from(share) * i64::from(whole.size[axis].raw());
            let from = i64::from(from.raw()) << 16;
            div_round(place - from, i64::from(part.size[axis].raw()).max(1))
        };
        for (index, point) in shares.points_q16.iter_mut().enumerate() {
            let axis = index % 2;
            // The second point of a radial one is told from its first.
            let is_told_from_corner = !shares.radial || index < 2;
            let from = if is_told_from_corner {
                part.origin[axis] - whole.origin[axis]
            } else {
                U::ZERO
            };
            *point = of_part(axis, *point, from);
        }
        for (axis, radius) in shares.radii_q16.iter_mut().enumerate() {
            *radius = of_part(axis, *radius, U::ZERO);
        }
        shares
    }
}

/// Parse a Panorama `gradient(...)` expression.
/// Handles Valve `.vcss_c` quirks including negative coordinates, space before `(`,
/// leading-dot decimals, `color-stop`-only radial gradients, `&XX` alpha suffixes,
/// and occasional missing closing parentheses in stock stylesheets.
pub fn parse_gradient(raw: &str) -> Option<Gradient> {
    let s = raw.trim();
    let rest = strip_ci_prefix(s, "gradient")?.trim_start();
    let inner = rest.strip_prefix('(')?;
    let inner = inner.trim();
    let inner = inner.strip_suffix(')').unwrap_or(inner).trim();

    let stop_pos = find_first_stop(inner)?;
    let header = inner[..stop_pos].trim().trim_end_matches(',').trim();
    let stops_src = &inner[stop_pos..];

    let mut parts = header.split(',').map(str::trim).filter(|p| !p.is_empty());
    let kind = parts.next()?;
    let radial = if kind.eq_ignore_ascii_case("linear") {
        false
    } else if kind.eq_ignore_ascii_case("radial") {
        true
    } else {
        return None;
    };

    let from = parse_point(parts.next()?)?;
    let to = parse_point(parts.next()?)?;
    let places = match parts.next() {
        _ if !radial => [from, to, [Length::ZERO; 2]],
        Some(radii) => [from, to, parse_point(radii)?],
        None => [from, [Length::ZERO; 2], to],
    };
    let shares = places.map(|place| {
        place.map(|along| match along {
            Length::Percent(share) => share.raw(),
            _ => 0,
        })
    });
    let pixels = places.map(|place| {
        place.map(|along| match along {
            Length::Px(pixels) => pixels,
            _ => U::ZERO,
        })
    });

    let mut stops = parse_stops(stops_src);
    if stops.is_empty() {
        return None;
    }
    stops.sort_by_key(|stop| stop.offset_q16);
    if stops.len() == 1 {
        let single = stops[0];
        stops.push(GradientStop {
            offset_q16: 65536,
            srgb: single.srgb,
        });
    }

    let mut fixed_stops = [GradientStop::default(); MAX_GRADIENT_STOPS];
    let count = if stops.len() <= MAX_GRADIENT_STOPS {
        for (dst, src) in fixed_stops.iter_mut().zip(&stops) {
            *dst = *src;
        }
        stops.len()
    } else {
        let last = stops.len() - 1;
        for (i, dst) in fixed_stops.iter_mut().enumerate() {
            let idx = (i * last + (MAX_GRADIENT_STOPS - 1) / 2) / (MAX_GRADIENT_STOPS - 1);
            *dst = stops[idx];
        }
        MAX_GRADIENT_STOPS
    };

    Some(Gradient {
        shares: OverlayGradient {
            radial,
            points_q16: [shares[0][0], shares[0][1], shares[1][0], shares[1][1]],
            radii_q16: shares[2],
            stop_count: count as u8,
            stops: fixed_stops,
        },
        pixels,
    })
}

fn strip_ci_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then_some(&s[prefix.len()..])
}

/// A number without a unit is a share.
fn parse_coord(token: &str) -> Option<Length> {
    if token.ends_with("px") {
        return Length::parse(token);
    }
    Ratio::parse(token).map(Length::Percent)
}

fn parse_point(s: &str) -> Option<[Length; 2]> {
    let mut words = s.split_ascii_whitespace();
    let x = parse_coord(words.next()?)?;
    let y = words.next().map_or(Some(x), parse_coord)?;
    Some([x, y])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopKind {
    From,
    To,
    ColorStop,
}

fn match_stop_at(s: &str, pos: usize) -> Option<(StopKind, usize)> {
    let bytes = s.as_bytes();
    if pos > 0 {
        let prev = bytes[pos - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-' {
            return None;
        }
    }
    let tail = &s[pos..];
    for (kw, kind) in [
        ("color-stop", StopKind::ColorStop),
        ("from", StopKind::From),
        ("to", StopKind::To),
    ] {
        if let Some(after_kw) = strip_ci_prefix(tail, kw) {
            let trimmed = after_kw.trim_start();
            if let Some(after_paren) = trimmed.strip_prefix('(') {
                let consumed = tail.len() - after_paren.len();
                return Some((kind, pos + consumed));
            }
        }
    }
    None
}

fn find_first_stop(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (pos, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && match_stop_at(s, pos).is_some() => return Some(pos),
            _ => {}
        }
    }
    None
}

fn parse_stops(s: &str) -> Vec<GradientStop> {
    // Collect start positions of every stop keyword outside nested color calls (`rgb(...)`/`rgba(...)`).
    let mut markers: Vec<(usize, StopKind, usize)> = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if let Some((kind, arg_start)) = match_stop_at(s, i) {
            markers.push((i, kind, arg_start));
            i = arg_start;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    let mut stops = Vec::with_capacity(markers.len());
    for (idx, &(_, kind, arg_start)) in markers.iter().enumerate() {
        let limit = markers
            .get(idx + 1)
            .map_or(s.len(), |&(next_pos, _, _)| next_pos);
        let slice = extract_stop_args(&s[arg_start..limit]);
        match kind {
            StopKind::From => {
                if let Some(rgba) = color(slice.trim()) {
                    stops.push(GradientStop {
                        offset_q16: 0,
                        srgb: rgba,
                    });
                }
            }
            StopKind::To => {
                if let Some(rgba) = color(slice.trim()) {
                    stops.push(GradientStop {
                        offset_q16: 65536,
                        srgb: rgba,
                    });
                }
            }
            StopKind::ColorStop => {
                if let Some((pos_str, col_str)) = split_top_level_comma(slice)
                    && let Some(pos) = Ratio::parse(pos_str.trim())
                    && let Some(rgba) = color(col_str.trim())
                {
                    stops.push(GradientStop {
                        offset_q16: pos.raw().clamp(0, 65536),
                        srgb: rgba,
                    });
                }
            }
        }
    }
    stops
}

/// Extract arguments of one stop call from immediately after `(` up to its matching `)`
/// or, if the closing `)` was omitted in a stock stylesheet, up to the trailing `,`.
fn extract_stop_args(s: &str) -> &str {
    let mut depth = 0usize;
    for (pos, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return s[..pos].trim();
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    s.trim().trim_end_matches(',').trim()
}

fn split_top_level_comma(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (pos, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                return Some((&s[..pos], s[pos + 1..].trim().trim_end_matches(',').trim()));
            }
            _ => {}
        }
    }
    None
}
