//! A film and the one who watches it.
use crate::{Decoder, Error, Frame, MAX_STEPS, webm};
use core::ops::Range;
use std::sync::Arc;

/// A film that goes round and round.
#[derive(Debug)]
pub struct Film {
    bytes: Arc<[u8]>,
    /// When each frame is first shown, in microseconds, and where it is.
    frames: Vec<(u64, Range<usize>)>,
    duration: u64,
}

impl Film {
    pub fn read(bytes: Arc<[u8]>) -> Result<Self, Error> {
        let webm::Index { frames, duration } = webm::index(&bytes)?;
        Ok(Self {
            bytes,
            frames,
            duration,
        })
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// The frame on show so many microseconds after the start.
    fn frame_at(&self, micros: u64) -> usize {
        let into = micros % self.duration;
        let shown = self.frames.partition_point(|(time, _)| *time <= into);
        shown.saturating_sub(1)
    }
}

/// Decodes a film as it is watched. Going back or round starts it over.
pub struct Player {
    film: Arc<Film>,
    decoder: Decoder,
    /// How many frames are decoded.
    decoded: usize,
}

impl Player {
    #[must_use]
    pub fn new(film: Arc<Film>) -> Self {
        Self {
            film,
            decoder: Decoder::default(),
            decoded: 0,
        }
    }

    /// The picture so many microseconds after the start, if it is another than the last one. There is
    /// none before the first frame that is meant to be seen. A film that is far behind goes on by no
    /// more than `MAX_STEPS` frames, and is on time again some calls later.
    pub fn show(&mut self, micros: u64) -> Result<Option<&Frame>, Error> {
        let wanted = self.film.frame_at(micros) + 1;
        if wanted < self.decoded {
            self.decoder = Decoder::default();
            self.decoded = 0;
        }
        let mut is_new = false;
        let coming = self.decoded..wanted.min(self.decoded + MAX_STEPS);
        for (_, span) in &self.film.frames[coming] {
            is_new |= self.decoder.decode(&self.film.bytes[span.clone()])?;
            self.decoded += 1;
        }
        Ok(self.decoder.shown().filter(|_| is_new))
    }

    /// How many frames of this round are decoded, the one on show among them.
    #[must_use]
    pub fn decoded_count(&self) -> usize {
        self.decoded
    }
}
