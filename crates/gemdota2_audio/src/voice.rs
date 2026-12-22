//! One speaker's response rules with the soundevents and clip names their lines start. A match
//! loads the banks of its own speakers alone, so nobody else's voice costs a download or memory.
use crate::{
    AudioError, Book,
    stack::{Event, Port},
};
use gemdota2_wire::{Reader, Shape, Wire, shape_struct_typed};
use std::{collections::BTreeSet, sync::Arc};

/// The speaker of the bank that no unit talks from.
pub const ANNOUNCER: &str = "announcer";

const MAGIC: &[u8; 8] = b"GD2VOX\0\0";
/// Binary wire version of a cooked [`VoiceBank`].
pub const VOICE_BANK_VERSION: u16 = 1;
/// Structural digest of every persisted field.
pub const VOICE_BANK_SHAPE: [u8; 32] = shape_struct_typed(
    "gemdota2_audio::VoiceBank",
    &[
        ("speaker", String::SHAPE),
        ("books", Vec::<Book>::SHAPE),
        ("events", Vec::<Event>::SHAPE),
        ("paths", Vec::<String>::SHAPE),
    ],
);
const MAX_DECODE_BUDGET: usize = 32 << 20;
const MAX_BOOKS: usize = 4;
const MAX_EVENTS: usize = 8192;

#[derive(Debug, PartialEq)]
pub struct VoiceBank {
    /// The unit class whose rules these are, or [`ANNOUNCER`].
    pub speaker: String,
    /// Asked in this order. The first that has a line for an occasion answers.
    pub books: Vec<Arc<Book>>,
    pub(crate) events: Vec<Arc<Event>>,
    pub(crate) paths: Vec<String>,
}

impl VoiceBank {
    /// Compile exactly the lines `books` still hold. Every event they name must resolve.
    #[cfg(feature = "cook")]
    pub fn compile(
        graph: &heatel::sound::SoundEventGraph,
        speaker: &str,
        books: Vec<Book>,
    ) -> Result<Self, AudioError> {
        let roots: BTreeSet<&str> = books.iter().flat_map(Book::events).collect();
        let catalog = crate::Catalog::compile(graph, crate::Routing::default(), roots)?;
        Ok(Self {
            speaker: speaker.to_owned(),
            books: books.into_iter().map(Arc::new).collect(),
            events: catalog.events,
            paths: catalog.paths,
        })
    }

    /// The compiled clip paths, in the bank's own clip order.
    pub fn clips(&self) -> impl ExactSizeIterator<Item = &str> {
        self.paths.iter().map(String::as_str)
    }

    /// Stacks the main catalogue must hold for these events to play.
    pub fn stacks(&self) -> BTreeSet<&str> {
        self.events.iter().map(|event| &*event.stack).collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>, AudioError> {
        self.validate()?;
        let mut out = MAGIC.to_vec();
        VOICE_BANK_VERSION.write(&mut out);
        out.extend_from_slice(&VOICE_BANK_SHAPE);
        self.speaker.write(&mut out);
        self.books.write(&mut out);
        self.events.write(&mut out);
        self.paths.write(&mut out);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, AudioError> {
        let wire = |e: gemdota2_wire::WireError| AudioError::Wire(e.to_string());
        let mut input = Reader::new(bytes, MAX_DECODE_BUDGET);
        if input.take(MAGIC.len()).map_err(wire)? != MAGIC {
            return Err(AudioError::InvalidBankMagic);
        }
        let version = u16::read(&mut input).map_err(wire)?;
        if version != VOICE_BANK_VERSION {
            return Err(AudioError::UnsupportedBankVersion {
                version,
                expected: VOICE_BANK_VERSION,
            });
        }
        if input.take(VOICE_BANK_SHAPE.len()).map_err(wire)? != VOICE_BANK_SHAPE {
            return Err(AudioError::Wire("voice bank ABI shape mismatch".into()));
        }
        let bank = Self {
            speaker: Wire::read(&mut input).map_err(wire)?,
            books: Wire::read(&mut input).map_err(wire)?,
            events: Wire::read(&mut input).map_err(wire)?,
            paths: Wire::read(&mut input).map_err(wire)?,
        };
        input.end().map_err(wire)?;
        bank.validate()?;
        Ok(bank)
    }

    fn validate(&self) -> Result<(), AudioError> {
        if self.books.len() > MAX_BOOKS
            || self.events.len() > MAX_EVENTS
            || self.paths.len() > MAX_EVENTS
        {
            return Err(AudioError::LimitExceeded("voice bank exceeds limit"));
        }
        for event in &self.events {
            if event.params.len() > 4096 || event.tracks.len() > 256 {
                return Err(AudioError::LimitExceeded("voice event exceeds limit"));
            }
            // A clip index is only remapped inside a track, so none may hide in a parameter.
            if event.params.values().any(samples) {
                return Err(AudioError::InvalidFormat("clip in a voice parameter"));
            }
            for &(clip, _) in event.tracks.values().flat_map(|track| &track.files) {
                if clip.index() >= self.paths.len() {
                    return Err(AudioError::InvalidFormat("voice clip out of range"));
                }
            }
        }
        let names: BTreeSet<String> = self
            .events
            .iter()
            .map(|event| event.name.to_ascii_lowercase())
            .collect();
        for name in self.books.iter().flat_map(|book| book.events()) {
            if !names.contains(&name.to_ascii_lowercase()) {
                return Err(AudioError::Validation(format!(
                    "voice line starts the absent event {name}"
                )));
            }
        }
        Ok(())
    }
}

fn samples(port: &Port) -> bool {
    match port {
        Port::Sample(..) => true,
        Port::List(items) => items.iter().any(samples),
        _ => false,
    }
}
