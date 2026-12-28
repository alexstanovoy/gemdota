//! A placement owns its loops and random deadlines. Map and weather selection
//! remain with the engine that knows which placements are active.
use super::*;
#[cfg(feature = "cook")]
use crate::Cooker;
use crate::{Point, draw::select};
use gemdota2_wire::{Reader, Shape, Wire, shape_combine, wire};
use heatel::sound::soundscapes;
#[cfg(feature = "cook")]
use heatel::{
    Budget,
    kv3::Value,
    sound::soundscapes::{Soundscape, SoundscapeEntry, Soundscapes},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layer<T> {
    event: T,
    origin: Option<Point>,
    period: Option<[u64; 2]>,
}
pub struct Scape(Vec<Layer<String>>);
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ambience(Arc<[Layer<EventId>]>);

/// What a map sounds like on its own: one program by day, one by night, and those its placed
/// emitters add while the listener is inside their radius.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapAmbience {
    pub day: Ambience,
    pub night: Ambience,
    pub zones: Vec<Zone>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    pub origin: Point,
    /// Thousandths of a map unit, as [`Point`].
    pub radius: u64,
    pub program: Ambience,
}
wire!(Layer<EventId> {
    event,
    origin,
    period
});
wire!(MapAmbience { day, night, zones });
wire!(Zone {
    origin,
    radius,
    program
});
impl Shape for Ambience {
    const SHAPE: [u8; 32] = shape_combine("Ambience", &[Layer::<EventId>::SHAPE]);
}
impl Wire for Ambience {
    fn write(&self, out: &mut Vec<u8>) {
        self.0.write(out);
    }
    fn read(input: &mut Reader<'_>) -> gemdota2_wire::Result<Self> {
        Wire::read(input).map(Self)
    }
}
impl Ambience {
    pub fn events(&self) -> impl Iterator<Item = EventId> + '_ {
        self.0.iter().map(|layer| layer.event)
    }
}
impl MapAmbience {
    pub fn events(&self) -> impl Iterator<Item = EventId> + '_ {
        [&self.day, &self.night]
            .into_iter()
            .chain(self.zones.iter().map(|zone| &zone.program))
            .flat_map(Ambience::events)
    }
    #[cfg(test)]
    pub(crate) fn sample(event: EventId) -> Self {
        let layer = |origin, period| Layer {
            event,
            origin,
            period,
        };
        let day = Ambience(Arc::from([layer(None, None)]));
        let night = Ambience(Arc::from([layer(
            Some(Point([1000, -2000, 3])),
            Some([48_000, 96_000]),
        )]));
        Self {
            zones: vec![Zone {
                origin: Point([5000, 0, 0]),
                radius: 750_000,
                program: day.clone(),
            }],
            day,
            night,
        }
    }
}
impl Zone {
    /// Whether the listener stands inside, measured on the ground as the map's trigger is.
    #[must_use]
    pub fn holds(&self, listener: Point) -> bool {
        let square = |axis: usize| {
            let d = i64::from(self.origin.0[axis]) - i64::from(listener.0[axis]);
            u128::from(d.unsigned_abs()).pow(2)
        };
        square(0) + square(1) <= u128::from(self.radius).pow(2)
    }
}

impl Scape {
    pub fn events(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|l| l.event.as_str())
    }
    pub fn bind(&self, catalog: &Catalog) -> Result<Ambience, Error> {
        let rows = self
            .0
            .iter()
            .map(|l| {
                Ok(Layer {
                    event: catalog.event(&l.event).ok_or(Error::UnknownAsset)?,
                    origin: l.origin,
                    period: l.period,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Ambience(rows.into()))
    }
}

#[cfg(feature = "cook")]
impl Cooker {
    pub fn soundscapes<E: std::fmt::Display>(
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
        manifest: &str,
    ) -> Result<Soundscapes, crate::AudioError> {
        use crate::AudioError;
        let bytes = read(manifest).map_err(|e| AudioError::Scoped {
            path: manifest.to_owned(),
            detail: e.to_string(),
        })?;
        let files = soundscapes::manifest_files(
            heatel::keyvalues::text(&bytes).map_err(|e| AudioError::Resource(e.to_string()))?,
        )
        .map_err(|e| AudioError::Scoped {
            path: manifest.to_owned(),
            detail: e.to_string(),
        })?;
        if files.is_empty() {
            return Err(AudioError::InvalidFormat(
                "no soundscape scripts in manifest",
            ));
        }
        let mut scripts = Vec::new();
        for file in files {
            let raw = read(&file).map_err(|e| AudioError::Scoped {
                path: file.clone(),
                detail: e.to_string(),
            })?;
            let text = String::from_utf8(raw).map_err(|e| AudioError::Scoped {
                path: file,
                detail: e.to_string(),
            })?;
            scripts.push(text);
        }
        Ok(soundscapes::read_soundscapes(
            &scripts.iter().map(String::as_str).collect::<Vec<_>>(),
        ))
    }

    /// Lower the legacy wave form to the install's 2D / 3D Source 1 stacks.
    /// Unlike an NPC soundevent it has no repeated-instance limiter.
    pub fn ambience(&mut self, scape: &Soundscape) -> Result<Scape, crate::AudioError> {
        let mut rows = Vec::new();
        let mut defs = Vec::new();
        for (n, entry) in scape.entries.iter().enumerate() {
            let (gain, pitch, origin, level, period) = match entry {
                SoundscapeEntry::Loop {
                    volume,
                    pitch,
                    origin,
                    sound_level,
                    ..
                } => (
                    (*volume, *volume),
                    (*pitch, *pitch),
                    *origin,
                    *sound_level,
                    None,
                ),
                SoundscapeEntry::Random {
                    volume,
                    pitch,
                    origin,
                    sound_level,
                    time,
                    ..
                } => (
                    *volume,
                    *pitch,
                    *origin,
                    *sound_level,
                    Some(
                        [time.0, time.1]
                            .map(|s| (s * f64::from(SAMPLE_RATE)).round().max(1.) as u64),
                    ),
                ),
                SoundscapeEntry::Event { event, origin, .. } => {
                    rows.push(Layer {
                        event: event.clone(),
                        origin: origin.map(point),
                        period: None,
                    });
                    continue;
                }
            };
            let name = format!("soundscape:{}:{n}", scape.name);
            let spatial = origin.is_some() && level > 0;
            let fade = if period.is_none() { scape.fade } else { 0. };
            let stack = if spatial {
                "dota_src1_3d"
            } else {
                "dota_src1_2d"
            };
            let variation = if gain.1 > 0. {
                gain.0 / gain.1 - 1.
            } else {
                0.
            };
            let wave = Value::object([
                ("type", Value::from(stack)),
                ("volume", Value::from(gain.1)),
                ("volume_rand_min", Value::from(variation)),
                ("pitch", Value::from(pitch.0 / 100.)),
                ("pitch_rand_max", Value::from((pitch.1 - pitch.0) / 100.)),
                (
                    "vsnd_files",
                    Value::from(
                        entry
                            .waves()
                            .iter()
                            .cloned()
                            .map(Value::from)
                            .collect::<Vec<_>>(),
                    ),
                ),
                ("soundlevel", Value::from(level)),
                ("loop", Value::from(period.is_none())),
                ("volume_fade_in", Value::from(fade)),
                ("volume_fade_out", Value::from(fade)),
                ("limiter_on", Value::from(false)),
                ("block_multiple_instances", Value::from(false)),
            ]);
            defs.push((name.clone(), wave));
            rows.push(Layer {
                event: name,
                origin: origin.map(point),
                period,
            });
        }
        self.graph
            .add_events(Value::object(defs), &mut Budget::new(4 << 20))
            .map_err(|e| crate::AudioError::Resource(e.to_string()))?;
        Ok(Scape(rows))
    }
}
#[cfg(feature = "cook")]
fn point(pos: [f64; 3]) -> Point {
    Point(pos.map(|v| (v * 1000.).round() as i32))
}

#[derive(Clone)]
pub(super) struct Placement {
    pub key: Key,
    timers: Vec<Timer>,
}
#[derive(Clone)]
struct Timer {
    job: Job,
    range: [u64; 2],
}
impl Placement {
    /// When each of its random sounds is due.
    pub fn due(&mut self) -> impl Iterator<Item = &mut Time> {
        let timers = self.timers.iter_mut();
        timers.map(|timer| &mut timer.job.request.at)
    }
}
impl Timer {
    fn schedule(&mut self, seed: Seed) {
        let [lo, hi] = self.range;
        let draw = seed.draw(self.job.request.key, self.job.path, self.job.cycle);
        let delta = lo.saturating_add(select(draw, hi.saturating_sub(lo)));
        self.job.request.at = self.job.request.at.offset(delta.max(1));
        self.job.cycle += 1;
    }
}
impl AudioEngine {
    /// Use a distinct occurrence key for each placement. Leave with cancel(key).
    pub fn enter(&mut self, request: Request, program: &Ambience) -> Result<(), Error> {
        let Some(Source::Listener) = self.authorize(request)? else {
            return Ok(());
        };
        if self.placements.iter().any(|v| v.key == request.key) {
            return Ok(());
        }
        if self.placements.len() >= soundscapes::MAX_PLACED
            || self.pending.len() + program.0.len() > MAX_PENDING
        {
            return Err(Error::PendingFull);
        }
        let mut timers = Vec::new();
        for (index, layer) in program.0.iter().enumerate() {
            let source = layer.origin.map_or(Source::Listener, Source::WorldPoint);
            let job = Job {
                request,
                due: None,
                group: Arc::default(),
                source,
                event: layer.event,
                parent: None,
                path: index as u64 + 1,
                depth: 0,
                cycle: 0,
                args: Fields::new(),
                speech: None,
                concept: None,
                scene_offset: 0,
                independent: true,
                lasting: false,
            };
            if let Some(range) = layer.period {
                let mut timer = Timer { job, range };
                timer.schedule(self.seed);
                timers.push(timer);
            } else {
                self.enqueue(job)?;
            }
        }
        self.placements.push(Placement {
            key: request.key,
            timers,
        });
        Ok(())
    }

    pub(super) fn schedule_ambient(&mut self, until: Sample) -> Result<Sample, Error> {
        let mut next = until;
        for placement in &mut self.placements {
            for timer in &mut placement.timers {
                let Some(due) = self.clock.sample(timer.job.request.at) else {
                    continue;
                };
                if due <= self.now {
                    if self.pending.len() >= MAX_PENDING {
                        return Err(Error::PendingFull);
                    }
                    self.pending.push(Pending {
                        job: timer.job.clone(),
                        prepared: None,
                        waiting: None,
                    });
                    timer.schedule(self.seed);
                }
                if let Some(at) = self.clock.sample(timer.job.request.at) {
                    next = next.min(at.max(Sample(self.now.0.saturating_add(1))));
                }
            }
        }
        Ok(next)
    }
}
