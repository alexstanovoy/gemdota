//! Activity references in the installed scripts. The caller supplies *disclosed* identities.
use crate::{Rate, Span};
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
    pub channel: Option<&'a str>,
    pub gesture: Option<GestureSlot>,
    pub playback: Rate,
    pub ignores_model_scale: bool,
    pub(crate) points: Vec<Span>,
}

impl<'a> AbilityAnimation<'a> {
    /// Resolve a key in a DOTAAbilities block and the unit's AbilityDefinitions.
    /// Local fields override shared definitions, then the declared class and ability_base.
    /// An explicitly empty field clears an inherited one.
    pub fn read(global: &'a Kv, unit: &'a Kv, key: &str) -> Result<Option<Self>, String> {
        let local = unit
            .get("AbilityDefinitions")
            .and_then(|definitions| definitions.get(key));
        let shared = global.get(key);
        if local.is_none() && shared.is_none() {
            return Ok(None);
        }
        let class = [local, shared]
            .into_iter()
            .flatten()
            .find_map(|row| row.get("BaseClass")?.as_str())
            .and_then(|name| global.get(name.trim()));
        let field = |name: &str| {
            [local, shared, class, global.get("ability_base")]
                .into_iter()
                .flatten()
                .find_map(|row| row.get(name)?.as_str())
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let gesture = match field("AbilityCastGestureSlot") {
            None => None,
            Some("DEFAULT") => Some(GestureSlot::Default),
            Some("ABSOLUTE") => Some(GestureSlot::Absolute),
            Some("ATTACK") => Some(GestureSlot::Attack),
            Some(value) => return Err(format!("{key} has unknown gesture slot {value}")),
        };
        let points = field("AbilityCastPoint")
            .unwrap_or_default()
            .split_ascii_whitespace()
            .map(seconds)
            .collect::<Result<_, _>>()?;
        let playback = match field("AnimationPlaybackRate") {
            None => Rate::NORMAL,
            Some(s) => Rate::ratio(u64::from(millionths(s)?), 1_000_000)
                .ok_or("invalid animation playback rate")?,
        };
        Ok(Some(Self {
            playback,
            ignores_model_scale: field("AnimationIgnoresModelScale") == Some("1"),
            cast: field("AbilityCastAnimation"),
            channel: field("AbilityChannelAnimation"),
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
pub fn attack_point(unit: &Kv, defaults: Option<&Kv>) -> Result<Option<Span>, String> {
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

fn seconds(value: &str) -> Result<Span, String> {
    millionths(value).map(Span)
}

fn millionths(value: &str) -> Result<u32, String> {
    let invalid = || format!("invalid animation point {value:?}");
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
