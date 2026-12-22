//! Only disclosed transforms enter operator inputs. Visibility is a separate grant,
//! independent of the audibility operator and the event's volume_use_FOW field.
use crate::{Epoch, EventId, Follow, Key, Point, Source, Subject, Time, time::UNIT};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Perspective {
    Player { seat: u16, team: u16 },
    Spectator,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Audience {
    Withheld,
    Player(u16),
    Team(u16),
    /// Only when the projected speech rule explicitly addresses opponents.
    EnemiesOf(u16),
    Spectators,
    Public,
    /// The person at this client, for a press, a menu or the score. It never carries a fact
    /// from the match, so every perspective hears it.
    Local,
}
impl Audience {
    pub(crate) fn includes(self, perspective: Perspective) -> bool {
        match (self, perspective) {
            (Self::Public | Self::Local, _) | (Self::Spectators, Perspective::Spectator) => true,
            (Self::Player(player), Perspective::Player { seat, .. }) => player == seat,
            (Self::Team(side), Perspective::Player { team, .. }) => side == team,
            (Self::EnemiesOf(side), Perspective::Player { team, .. }) => side != team,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub epoch: Epoch,
    pub key: Key,
    pub at: Time,
    pub audience: Audience,
    /// None when the event was not disclosed at the precision required by the binding.
    pub source: Option<Source>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cue {
    pub request: Request,
    pub event: EventId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Listener {
    pub position: Point,
    right: [i64; 3],
}
impl Listener {
    pub fn new(position: Point, right: [i32; 3]) -> Option<Self> {
        let vector = right.map(|v| i64::from(v) * UNIT);
        let norm = length(vector);
        (norm > 0).then(|| Self {
            position,
            right: vector.map(|v| div(v, norm)),
        })
    }
    /// Preserve camera XY. Correct only height toward focus.
    pub fn camera(
        eye: Point,
        focus: Point,
        right: [i32; 3],
        perspective_millionths: u32,
    ) -> Option<Self> {
        if perspective_millionths > UNIT as u32 {
            return None;
        }
        let mut pos = eye;
        let z = i64::from(eye.0[2]);
        pos.0[2] =
            (z + (i64::from(focus.0[2]) - z) * i64::from(perspective_millionths) / UNIT) as i32;
        Self::new(pos, right)
    }
    pub(crate) fn stereo(self, point: [i64; 3], radius: i64, gain: i64) -> [i64; 2] {
        let offset = difference(point, vector(self.position));
        let span = length(offset).max(radius).max(1);
        let project: i128 = offset
            .into_iter()
            .zip(self.right)
            .map(|(v, w)| i128::from(v) * i128::from(w))
            .sum();
        let pan = (project / i128::from(span)).clamp(-i128::from(UNIT), i128::from(UNIT)) as i64;
        [UNIT - pan.max(0), UNIT + pan.min(0)].map(|g| mul(gain, g))
    }
    pub(crate) fn left(self) -> [i64; 3] {
        self.right.map(|n| -n)
    }
}
impl Default for Listener {
    fn default() -> Self {
        Self {
            position: Point::default(),
            right: [UNIT, 0, 0],
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Emitter {
    pub point: Point,
    pub local: bool,
    pub player: bool,
    /// Optional authored fog mix reduction, independent of visibility permission.
    pub fogged: bool,
    pub selected: bool,
    pub speed_milli: u32,
    pub class: std::sync::Arc<str>,
    pub underwater: bool,
}

/// Replace the entire set when visibility changes. A missing attachment revokes its grant.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub listener: Listener,
    pub emitters: std::collections::BTreeMap<Follow, Emitter>,
}
impl View {
    pub(crate) fn resolve(&self, source: Source) -> Option<Emitter> {
        match source {
            Source::Listener => Some(Emitter {
                point: self.listener.position,
                ..Default::default()
            }),
            Source::WorldPoint(point) => Some(Emitter {
                point,
                ..Default::default()
            }),
            Source::Follow(key) => self.emitters.get(&key).cloned(),
        }
    }
    pub(crate) fn visible(&self, speaker: Subject) -> bool {
        self.emitters
            .iter()
            .any(|(key, emitter)| key.subject == speaker && !emitter.fogged)
    }
}

pub(crate) fn vector(p: Point) -> [i64; 3] {
    p.0.map(|v| i64::from(v) * 1000)
}
pub(crate) fn difference(a: [i64; 3], b: [i64; 3]) -> [i64; 3] {
    std::array::from_fn(|i| a[i].saturating_sub(b[i]))
}
pub(crate) fn length(v: [i64; 3]) -> i64 {
    v.iter()
        .map(|&x| i128::from(x).unsigned_abs().pow(2))
        .sum::<u128>()
        .isqrt()
        .min(i64::MAX as u128) as i64
}
pub(crate) fn mul(a: i64, b: i64) -> i64 {
    clamp(i128::from(a) * i128::from(b) / i128::from(UNIT))
}
pub(crate) fn div(a: i64, b: i64) -> i64 {
    if b == 0 {
        0
    } else {
        clamp(i128::from(a) * i128::from(UNIT) / i128::from(b))
    }
}
pub(crate) fn clamp(n: i128) -> i64 {
    n.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}
