//! PHYS definitions and the time-dependent requests in ANIM. Effects are sampled
//! from the current segment, including after a reveal with a nonzero initial age.
use super::*;
use crate::{Marker, Span, Weight, graph::micros};
use heatel::{anim::EventData, kv3::Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClothAction {
    GroundOffset(f32),
    Stiffen {
        strength: f32,
        overlay: f32,
    },
    Wind {
        strength: Vec3,
        transfer: f32,
        local: bool,
    },
}

/// Wind scales as authored. The asset gives limits but no vortex positions
/// or time evolution. Preserve the layers independently of directional force.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vortex {
    pub max_speed: f32,
    pub max_cell: f32,
}

#[derive(Debug)]
pub struct Turbulence {
    pub choppiness: f32,
    pub vortices: Box<[Vortex]>,
}

pub struct ClothEffect {
    pub turbulence: Option<Turbulence>,
    pub name: String,
    pub vertex_map: Option<u32>,
    pub action: ClothAction,
}

#[derive(Clone, Copy)]
enum Envelope {
    Hold,
    Ramp([Span; 3]),
    Stiffen {
        length: Span,
        in_time: Span,
        out_time: Span,
    },
}

#[derive(Clone, Copy)]
enum Binding<'a> {
    Direct(ClothAction, Option<u32>),
    Named(&'a str),
}

#[derive(Clone, Copy)]
pub struct ClothCue<'a> {
    binding: Binding<'a>,
    envelope: Envelope,
    pub hierarchy: bool,
}

impl Marker {
    /// A missing binding stays visible in the original marker payload for the host.
    pub fn cloth_cue(&self) -> Option<ClothCue<'_>> {
        let EventData::Other(Some(data)) = &self.event.data else {
            return None;
        };
        let scalar = |k| {
            data.get(k)?
                .as_f64()
                .map(|v| v as f32)
                .filter(|v| v.is_finite())
        };
        let set = data
            .get("VertexSet")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(heatel::sound::token);
        let (binding, envelope) = match self.event.name.as_str() {
            "AE_CL_CLOTH_GROUND_OFFSET" => (
                Binding::Direct(ClothAction::GroundOffset(scalar("Height")?), set),
                Envelope::Hold,
            ),
            "AE_CL_CLOTH_STIFFEN" => {
                let speed = |key| {
                    let v = scalar(key)?;
                    if v <= 0.0 {
                        Some(Span(0))
                    } else {
                        micros(1.0 / f64::from(v)).ok()
                    }
                };
                (
                    Binding::Direct(
                        ClothAction::Stiffen {
                            strength: scalar("Value")?,
                            overlay: 0.0,
                        },
                        set,
                    ),
                    Envelope::Stiffen {
                        length: micros(f64::from(scalar("Length")?)).ok()?,
                        in_time: speed("SpeedIn")?,
                        out_time: speed("SpeedOut")?,
                    },
                )
            }
            "AE_CL_CLOTH_EFFECT" => {
                let name = data.get("FeEffectName")?.as_str()?;
                let envelope = match data.get("Operation")?.as_i64()? {
                    0 => {
                        let [p, t, e] = data.get("peaktailend")?.as_array()? else {
                            return None;
                        };
                        let span = |v: &Value| micros(v.as_f64()?).ok();
                        Envelope::Ramp([span(p)?, span(t)?, span(e)?])
                    }
                    1 => Envelope::Hold,
                    _ => return None,
                };
                (Binding::Named(name), envelope)
            }
            _ => return None,
        };
        Some(ClothCue {
            binding,
            envelope,
            hierarchy: data.get("executeOnHierarchy").and_then(Value::as_bool) == Some(true),
        })
    }
}

impl<'a> ClothCue<'a> {
    pub fn name(&self) -> Option<&'a str> {
        if let Binding::Named(name) = self.binding {
            Some(name)
        } else {
            None
        }
    }

    pub fn weight(self, elapsed: Span) -> Weight {
        let t = u64::from(elapsed.0);
        match self.envelope {
            Envelope::Hold => Weight::ONE,
            Envelope::Ramp([peak, tail, end]) => {
                if elapsed >= end {
                    return Weight::ZERO;
                }
                if elapsed <= tail {
                    return Weight::ratio(t, u64::from(peak.0));
                }
                Weight::ratio(u64::from(end.0) - t, u64::from(end.0 - tail.0))
            }
            Envelope::Stiffen {
                length,
                in_time,
                out_time,
            } => {
                if elapsed < length {
                    return Weight::ratio(t, u64::from(in_time.0));
                }
                Weight::ratio(t - u64::from(length.0), u64::from(out_time.0)).complement()
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Control {
    pub wind: Vec3,
    pub stiffness: f32,
    pub overlay: f32,
    pub ground: f32,
}

impl Cloth {
    pub fn effects(&self) -> &[ClothEffect] {
        &self.effects
    }

    pub(super) fn apply(
        &self,
        controls: &mut [Control],
        cue: ClothCue<'_>,
        amount: Weight,
        entity: glam::Mat4,
    ) -> bool {
        let (action, map, set) = match cue.binding {
            Binding::Direct(action, set) => (action, None, set),
            Binding::Named(name) => {
                let Some(effect) = self
                    .effects
                    .iter()
                    .find(|e| e.name.eq_ignore_ascii_case(name))
                else {
                    return false;
                };
                let map = if let Some(hash) = effect.vertex_map {
                    let Some(i) = self.vertex_map(hash) else {
                        return false;
                    };
                    Some(&self.maps[i])
                } else {
                    None
                };
                (effect.action, map, None)
            }
        };
        let weight = amount.bits() as f32 / 65536.;
        for (i, control) in controls.iter_mut().enumerate().skip(self.pinned) {
            if set.is_some() && self.nodes[i].set != set {
                continue;
            }
            let w = map.map_or(weight, |m| weight * f32::from(m.weight(i)) / 255.);
            match action {
                ClothAction::GroundOffset(height) => control.ground = height * w,
                ClothAction::Stiffen { strength, overlay } => {
                    control.stiffness += strength * w;
                    control.overlay += overlay * w;
                }
                ClothAction::Wind {
                    strength,
                    transfer,
                    local,
                } => {
                    let force = if local {
                        entity.transform_vector3(strength)
                    } else {
                        strength
                    };
                    control.wind += force * (w * transfer)
                }
            }
        }
        true
    }
}
