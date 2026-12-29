use std::sync::Arc;

use super::{Ratio, Style, Timing, UiTime, Value, div_round};
use crate::style::{AnimationDirection, AnimationFill};

fn style_declares(style: &Style, name: &str) -> bool {
    if style.property(name).is_some() {
        return true;
    }
    match name {
        "x" | "y" => style.property("position").is_some(),
        "border-color" => [
            "border",
            "border-top",
            "border-right",
            "border-bottom",
            "border-left",
            "border-top-color",
            "border-right-color",
            "border-bottom-color",
            "border-left-color",
        ]
        .iter()
        .any(|alias| style.property(alias).is_some()),
        _ => false,
    }
}

#[derive(Default)]
pub(crate) struct Sequence {
    tracks: Vec<Channel>,
}

struct Channel {
    name: &'static str,
    stops: Vec<(Ratio, Value)>,
}

impl Sequence {
    pub fn push(&mut self, offset: &str, style: &Style) {
        for part in offset.split(',').map(str::trim) {
            let time = match part {
                "from" => Ratio::ZERO,
                "to" => Ratio::ONE,
                _ => match Ratio::parse(part) {
                    Some(r) if (Ratio::ZERO..=Ratio::ONE).contains(&r) => r,
                    _ => continue,
                },
            };
            for (name, value) in Value::read(style) {
                if !style_declares(style, name) {
                    continue;
                }
                if let Some(channel) = self.tracks.iter_mut().find(|c| c.name == name) {
                    channel.stops.push((time, value));
                } else {
                    self.tracks.push(Channel {
                        name,
                        stops: vec![(time, value)],
                    });
                }
            }
        }
    }

    pub fn sort(&mut self) {
        for track in &mut self.tracks {
            track.stops.sort_by_key(|s| s.0);
        }
    }
}

pub(crate) struct Animation {
    sequence: Arc<Sequence>,
    base: Vec<Value>,
    trigger: UiTime,
    timing: Timing,
    last_iteration: Option<u32>,
    alternate: bool,
    reverse: bool,
    backwards: bool,
    forwards: bool,
    paused: bool,
    pub running: bool,
}

impl Animation {
    pub fn new(
        sequence: &Arc<Sequence>,
        now: UiTime,
        style: &Style,
        previous: Option<&Self>,
    ) -> Option<Box<Self>> {
        let spec = &style.animation;
        if spec.duration <= 0 || sequence.tracks.is_empty() {
            return None;
        }
        let last_iteration = match spec.iterations {
            None => None,
            Some(0) => return None,
            Some(n) => Some(n - 1),
        };
        let trigger = previous
            .filter(|p| Arc::ptr_eq(&p.sequence, sequence))
            .map_or(now, |p| p.trigger);
        let fields = Value::read(style);
        let base = sequence
            .tracks
            .iter()
            .map(|track| {
                fields
                    .iter()
                    .find(|p| p.0 == track.name)
                    .expect("compiled field")
                    .1
            })
            .collect();
        Some(Box::new(Self {
            sequence: sequence.clone(),
            base,
            trigger,
            timing: Timing {
                duration: spec.duration,
                delay: spec.delay,
                easing: spec.easing,
            },
            last_iteration,
            alternate: matches!(
                spec.direction,
                AnimationDirection::Alternate | AnimationDirection::AlternateReverse
            ),
            reverse: matches!(
                spec.direction,
                AnimationDirection::Reverse | AnimationDirection::AlternateReverse
            ),
            backwards: matches!(spec.fill, AnimationFill::Backwards | AnimationFill::Both),
            forwards: matches!(spec.fill, AnimationFill::Forwards | AnimationFill::Both),
            paused: spec.paused,
            running: !spec.paused,
        }))
    }

    fn phase(&mut self, now: UiTime) -> Option<Ratio> {
        let effective_now = if self.paused { self.trigger } else { now };
        let elapsed = i128::from(effective_now.0)
            - i128::from(self.trigger.0)
            - i128::from(self.timing.delay);
        if elapsed < 0 && !self.backwards {
            return None;
        }
        let duration = i128::from(self.timing.duration);
        let mut cycle = elapsed.max(0) / duration;
        let mut offset = elapsed.max(0) % duration;
        if let Some(last) = self.last_iteration
            && cycle > i128::from(last)
        {
            self.running = false;
            if !self.forwards {
                return None;
            }
            cycle = i128::from(last);
            offset = duration;
        }
        if self.reverse ^ (self.alternate && cycle % 2 == 1) {
            offset = duration - offset;
        }
        Some(Ratio(div_round(
            (offset as i64) << 16,
            i64::from(self.timing.duration),
        )))
    }

    pub fn sample(&mut self, now: UiTime, style: &mut Style) {
        let phase = self.phase(now);
        for (channel, &base) in self.sequence.tracks.iter().zip(&self.base) {
            let Some(time) = phase else {
                base.write(base, Ratio::ONE, style);
                continue;
            };
            let split = channel.stops.partition_point(|(t, _)| *t <= time);
            let (t0, from) = channel.stops[..split]
                .last()
                .copied()
                .unwrap_or((Ratio::ZERO, base));
            let (t1, to) = channel
                .stops
                .get(split)
                .copied()
                .unwrap_or((Ratio::ONE, base));
            if time == t0 {
                from.write(from, Ratio::ONE, style);
                continue;
            }
            let t = Ratio(div_round(
                i64::from(time.0 - t0.0) << 16,
                i64::from(t1.0 - t0.0),
            ));
            from.write(to, self.timing.easing.at(t), style);
        }
    }
}
