//! Activity references in the installed scripts. The caller supplies *disclosed* identities.
use crate::{DecodeError, Rate, Span};
use heatel::keyvalues::Kv;

/// Authored placement. Omission is represented by None, including on channelled spells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureSlot {
    Default,
    Absolute,
    Attack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbilityAnimation<'a> {
    pub cast: Option<&'a str>,
    /// Default behavior only. Upgrades and actual execution belong to gameplay.
    pub behavior: Option<&'a str>,
    pub channel: Option<&'a str>,
    /// Played instead of the cast's gesture once what it let go of comes back.
    pub returning: Option<&'a str>,
    pub gesture: Option<GestureSlot>,
    pub playback: Rate,
    pub ignores_model_scale: bool,
    pub points: Vec<Span>,
}

// Definition names use ASCII case folding. Field names keep their KV spelling.
fn definition<'a>(table: &'a Kv, key: &str) -> Option<&'a Kv> {
    table.get(key).or_else(|| {
        table
            .block()?
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, row)| row)
    })
}

fn parent(row: &Kv) -> Option<&str> {
    ["_base", "BaseClass"].into_iter().find_map(|field| {
        row.get(field)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

impl<'a> AbilityAnimation<'a> {
    /// Resolve a key in a DOTAAbilities block and the unit's AbilityDefinitions.
    /// Local fields override shared definitions, then the declared class and ability_base.
    /// An explicitly empty field clears an inherited one.
    pub fn read(global: &'a Kv, unit: &'a Kv, key: &str) -> Result<Option<Self>, DecodeError> {
        let definitions = unit.get("AbilityDefinitions");
        let mut cursor = key;
        // Each level may have a local overlay and a shared definition. Keep
        // both before consulting the next class. Bound the chain as in the KV reader.
        let mut rows: [Option<&Kv>; 32] = [None; 32];
        let mut used = 0;
        while !cursor.is_empty() {
            let local = definitions.and_then(|d| definition(d, cursor));
            let shared = definition(global, cursor);
            if local.is_none() && shared.is_none() {
                break;
            }
            if used == rows.len() {
                return Err(DecodeError::BaseClassDepthExceeded {
                    key: key.to_owned(),
                });
            }
            for row in [local, shared].into_iter().flatten() {
                if rows[..used]
                    .iter()
                    .flatten()
                    .any(|&r| std::ptr::eq::<Kv>(r, row))
                {
                    return Err(DecodeError::CyclicBaseClass {
                        key: key.to_owned(),
                        cursor: cursor.to_owned(),
                    });
                }
            }
            rows[used..used + 2].copy_from_slice(&[local, shared]);
            used += 2;
            cursor = [local, shared]
                .into_iter()
                .flatten()
                .find_map(parent)
                .unwrap_or_default();
        }
        if used == 0 {
            return Ok(None);
        }
        let field = |name: &str| {
            rows[..used]
                .iter()
                .copied()
                .flatten()
                .chain(global.get("ability_base"))
                .find_map(|row| row.get(name)?.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
        };
        let gesture = match field("AbilityCastGestureSlot") {
            None => None,
            Some("DEFAULT") => Some(GestureSlot::Default),
            Some("ABSOLUTE") => Some(GestureSlot::Absolute),
            Some("ATTACK") => Some(GestureSlot::Attack),
            Some(value) => {
                return Err(DecodeError::UnknownGestureSlot {
                    key: key.to_owned(),
                    value: value.to_owned(),
                });
            }
        };
        let points = field("AbilityCastPoint")
            .unwrap_or_default()
            .split_ascii_whitespace()
            .map(seconds)
            .collect::<Result<_, _>>()?;
        let playback = match field("AnimationPlaybackRate") {
            None => Rate::NORMAL,
            Some(s) => Rate::ratio(u64::from(millionths(s)?), 1_000_000).ok_or(
                DecodeError::InvalidFormat("invalid animation playback rate"),
            )?,
        };
        Ok(Some(Self {
            playback,
            ignores_model_scale: field("AnimationIgnoresModelScale") == Some("1"),
            cast: field("AbilityCastAnimation"),
            behavior: field("AbilityBehavior"),
            channel: field("AbilityChannelAnimation"),
            returning: None,
            gesture,
            points,
        }))
    }

    /// One-based ability level. A single point applies at every trained level.
    pub fn cast_point(&self, level: u32) -> Option<Span> {
        point_at(&self.points, level)
    }
}

/// The original animation's point, before the simulator applied attack modifiers.
pub fn attack_point(unit: &Kv, defaults: Option<&Kv>) -> Result<Option<Span>, DecodeError> {
    [Some(unit), defaults]
        .into_iter()
        .flatten()
        .find_map(|row| row.get("AttackAnimationPoint")?.as_str())
        .map(|s| seconds(s.trim()))
        .transpose()
}

pub(crate) fn point_at(points: &[Span], level: u32) -> Option<Span> {
    let index = level.checked_sub(1)? as usize;
    points
        .get(if points.len() == 1 { 0 } else { index })
        .copied()
}

fn seconds(value: &str) -> Result<Span, DecodeError> {
    millionths(value).map(Span)
}

fn millionths(value: &str) -> Result<u32, DecodeError> {
    let invalid = || DecodeError::InvalidPoint {
        value: value.to_owned(),
    };
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if value.is_empty() || value == "." || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<u32>().map_err(|_| invalid())?
    };
    let micros = fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(6)
        .fold(0, |n, b| n * 10 + u32::from(b - b'0'));
    let round = u32::from(fraction.as_bytes().get(6).is_some_and(|&b| b >= b'5'));
    whole
        .checked_mul(1_000_000)
        .and_then(|n| n.checked_add(micros + round))
        .ok_or_else(invalid)
}
