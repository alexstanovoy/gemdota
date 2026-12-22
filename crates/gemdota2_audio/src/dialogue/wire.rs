//! The binary form of a cooked [`Book`]: only what choosing and playing a line reads.
use super::{Book, Criterion, Followup, Line, Rule};
use crate::RuleId;
use gemdota2_wire::{
    Reader, Result, Shape, Wire, WireError, read_index, shape_struct_typed, wire, write_index,
};
use heatel::face::{FlexEvent, FlexTrack, RampKey, Scene};
use std::collections::BTreeMap;

wire!(Criterion {
    key,
    expression,
    weight
});
wire!(Rule {
    name,
    requirements,
    lines
});
wire!(Followup {
    target,
    concept,
    contexts,
    delay
});

impl Shape for RuleId {
    const SHAPE: [u8; 32] = shape_struct_typed("RuleId", &[("0", u32::SHAPE)]);
}
impl Wire for RuleId {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        u32::read(input).map(Self)
    }
}

type Samples = Vec<(f32, f32)>;

impl Shape for Line {
    const SHAPE: [u8; 32] = shape_struct_typed(
        "Line",
        &[
            ("sounds", Vec::<(String, u64)>::SHAPE),
            ("expression.present", bool::SHAPE),
            ("expression.looping", Option::<(f32, f32)>::SHAPE),
            ("event.span", <(f32, f32)>::SHAPE),
            ("event.ramp", Vec::<[f32; 4]>::SHAPE),
            ("track.name", String::SHAPE),
            ("track.range", <(f32, f32)>::SHAPE),
            ("track.samples", Samples::SHAPE),
            ("scene_duration", u64::SHAPE),
            ("reference", Option::<String>::SHAPE),
            ("once", bool::SHAPE),
            ("delay", u64::SHAPE),
            ("cooldown", u64::SHAPE),
            ("followup", Option::<Followup>::SHAPE),
        ],
    );
}
impl Wire for Line {
    fn write(&self, out: &mut Vec<u8>) {
        self.sounds.write(out);
        self.expression.is_some().write(out);
        if let Some(scene) = &self.expression {
            write_scene(scene, out);
        }
        self.scene_duration.write(out);
        self.reference.write(out);
        self.once.write(out);
        self.delay.write(out);
        self.cooldown.write(out);
        self.followup.write(out);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            sounds: Wire::read(input)?,
            expression: bool::read(input)?.then(|| read_scene(input)).transpose()?,
            scene_duration: Wire::read(input)?,
            reference: Wire::read(input)?,
            once: Wire::read(input)?,
            delay: Wire::read(input)?,
            cooldown: Wire::read(input)?,
            followup: Wire::read(input)?,
        })
    }
}

fn write_scene(scene: &Scene, out: &mut Vec<u8>) {
    scene.looping.write(out);
    write_index(scene.events.len(), out);
    for event in &scene.events {
        (event.start, event.end).write(out);
        let ramp: Vec<[f32; 4]> = event
            .ramp
            .iter()
            .map(|key| [key.x, key.y, key.slope_in, key.slope_out])
            .collect();
        ramp.write(out);
        write_index(event.tracks.len(), out);
        for track in &event.tracks {
            track.name.write(out);
            (track.min, track.max).write(out);
            track.samples.write(out);
        }
    }
}

/// Every number a scene steers a face by.
fn numbers(scene: &Scene) -> impl Iterator<Item = f32> + '_ {
    let looping = scene.looping.into_iter().flat_map(|(from, to)| [from, to]);
    let events = scene.events.iter().flat_map(|event| {
        let keys = event.ramp.iter();
        let keys = keys.flat_map(|key| [key.x, key.y, key.slope_in, key.slope_out]);
        let tracks = event.tracks.iter().flat_map(|track| {
            let samples = track.samples.iter().flat_map(|&(at, value)| [at, value]);
            [track.min, track.max].into_iter().chain(samples)
        });
        [event.start, event.end]
            .into_iter()
            .chain(keys)
            .chain(tracks)
    });
    looping.chain(events)
}

fn read_scene(input: &mut Reader<'_>) -> Result<Scene> {
    let looping = Wire::read(input)?;
    let count = read_index(input)?;
    input.reserve::<FlexEvent>(count)?;
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        let (start, end) = Wire::read(input)?;
        let ramp = Vec::<[f32; 4]>::read(input)?
            .into_iter()
            .map(|[x, y, slope_in, slope_out]| RampKey {
                x,
                y,
                slope_in,
                slope_out,
            })
            .collect();
        let count = read_index(input)?;
        input.reserve::<FlexTrack>(count)?;
        let mut tracks = Vec::with_capacity(count);
        for _ in 0..count {
            let name = Wire::read(input)?;
            let (min, max) = Wire::read(input)?;
            let samples = Samples::read(input)?;
            tracks.push(FlexTrack {
                name,
                min,
                max,
                samples,
            });
        }
        events.push(FlexEvent {
            start,
            end,
            ramp,
            tracks,
        });
    }
    let scene = Scene { looping, events };
    if !numbers(&scene).all(f32::is_finite) {
        return Err(WireError::Invalid("number in a scene"));
    }
    Ok(scene)
}

impl Shape for Book {
    const SHAPE: [u8; 32] = shape_struct_typed(
        "Book",
        &[
            ("classname", Option::<String>::SHAPE),
            ("criteria", BTreeMap::<String, Criterion>::SHAPE),
            ("rules", Vec::<Rule>::SHAPE),
            ("refs", BTreeMap::<String, RuleId>::SHAPE),
        ],
    );
}
impl Wire for Book {
    fn write(&self, out: &mut Vec<u8>) {
        self.classname.write(out);
        self.criteria.write(out);
        self.rules.write(out);
        self.refs.write(out);
    }
    /// Every index a query follows is checked here, so choosing a line cannot leave the book.
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        let book = Self {
            classname: Wire::read(input)?,
            criteria: Wire::read(input)?,
            rules: Wire::read(input)?,
            refs: Wire::read(input)?,
            ..Self::default()
        };
        if book.refs.values().any(|id| id.index() >= book.rules.len()) {
            return Err(WireError::Invalid("response group"));
        }
        for line in book.rules.iter().flat_map(|rule| &rule.lines) {
            if line
                .reference
                .as_ref()
                .is_some_and(|name| !book.refs.contains_key(name))
            {
                return Err(WireError::Invalid("response reference"));
            }
        }
        for rule in &book.rules {
            if rule.lines.len() > usize::from(u16::MAX) {
                return Err(WireError::Limit("responses"));
            }
        }
        Ok(book)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scene that has one of everything.
    fn scene() -> Scene {
        let key = |x| RampKey {
            x,
            y: 1.,
            slope_in: 0.,
            slope_out: 0.,
        };
        Scene {
            looping: Some((0., 2.)),
            events: vec![FlexEvent {
                start: 0.,
                end: 2.,
                ramp: vec![key(0.), key(2.)],
                tracks: vec![FlexTrack {
                    name: "smile".into(),
                    min: 0.,
                    max: 1.,
                    samples: vec![(0., 0.), (2., 1.)],
                }],
            }],
        }
    }

    fn read(scene: &Scene) -> Result<Scene> {
        let mut bytes = Vec::new();
        write_scene(scene, &mut bytes);
        read_scene(&mut Reader::new(&bytes, 1 << 20))
    }

    #[test]
    fn a_scene_is_refused_wherever_it_holds_no_number() {
        assert_eq!(read(&scene()), Ok(scene()));
        let places: [fn(&mut Scene) -> &mut f32; 12] = [
            |s| &mut s.looping.as_mut().unwrap().0,
            |s| &mut s.looping.as_mut().unwrap().1,
            |s| &mut s.events[0].start,
            |s| &mut s.events[0].end,
            |s| &mut s.events[0].ramp[1].x,
            |s| &mut s.events[0].ramp[1].y,
            |s| &mut s.events[0].ramp[1].slope_in,
            |s| &mut s.events[0].ramp[1].slope_out,
            |s| &mut s.events[0].tracks[0].min,
            |s| &mut s.events[0].tracks[0].max,
            |s| &mut s.events[0].tracks[0].samples[1].0,
            |s| &mut s.events[0].tracks[0].samples[1].1,
        ];
        for (index, place) in places.into_iter().enumerate() {
            for number in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                let mut scene = scene();
                *place(&mut scene) = number;
                let refused = Err(WireError::Invalid("number in a scene"));
                assert_eq!(read(&scene), refused, "{number} in place {index}");
            }
        }
    }
}
