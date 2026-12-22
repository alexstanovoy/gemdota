//! Which sounds are at hand. Clips and voices stream in behind the screen, so the stage asks for
//! them ahead of their first cue and decodes each one when it is due.
use crate::hydrate::{self, Voice};
use gemdota2_assets::{Assets, BucketId, Epoch, Link, Pack, SoundBank, SourceSound};
use gemdota2_audio::{AudioError, Clip, ClipId, Media};
use gemdota2_engine::api::Soundtrack;
use std::collections::{BTreeSet, VecDeque};

/// Decoded samples, and the long tracks that stay compressed and decode as they play.
const PCM_BYTES: usize = 64 << 20;
const ENCODED_BYTES: usize = 40 << 20;
/// The announcer's bank is filed under this name.
const ANNOUNCER: &str = "announcer";

pub(crate) fn media() -> Media {
    Media::with_budgets(PCM_BYTES, ENCODED_BYTES)
}

#[derive(Default)]
pub(crate) struct Library {
    /// Speakers the match calls for, and those this pack has no usable bank of.
    speakers: BTreeSet<String>,
    mute: BTreeSet<String>,
    /// Buckets worth having, resolved from the clips and speakers seen so far.
    buckets: BTreeSet<BucketId>,
    clips: BTreeSet<ClipId>,
    expected: Option<(u64, usize)>,
    revision: u64,
    /// Decoded clips, least recently needed first.
    recent: VecDeque<ClipId>,
    failed: BTreeSet<ClipId>,
}

impl Library {
    /// A number that changes whenever [`Self::buckets`] does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn buckets(&self) -> &BTreeSet<BucketId> {
        &self.buckets
    }

    pub fn failed(&self, clip: ClipId) -> bool {
        self.failed.contains(&clip)
    }

    pub fn fail(&mut self, clip: ClipId) {
        self.failed.insert(clip);
    }

    /// The match is over, and its units and speakers are wanted no more.
    pub fn forget(&mut self) {
        self.speakers.clear();
        self.buckets.clear();
        self.clips.clear();
        self.expected = None;
        self.revision += 1;
    }

    /// Call for the announcer and for every hero of `heroes`.
    pub fn cast<'a>(&mut self, heroes: impl Iterator<Item = &'a str>) {
        for name in std::iter::once(ANNOUNCER).chain(heroes) {
            if !self.speakers.contains(name) {
                self.speakers.insert(name.to_owned());
            }
        }
    }

    /// Resolve newly expected clips and speakers to the buckets that hold them.
    pub fn resolve(&mut self, track: &Soundtrack, pack: &Pack) {
        let expected = (track.expected_revision(), self.speakers.len());
        if self.expected.replace(expected) == Some(expected) {
            return;
        }
        let before = self.buckets.len();
        let catalog = track.catalog();
        for clip in track.expected_clips() {
            if self.clips.insert(clip) {
                let link = hydrate::sound_link(catalog.path(clip)).ok();
                let key = link.and_then(|link| pack.key(link));
                let held = key.and_then(|key| pack.request(key, Epoch::new(1)));
                self.buckets.extend(held.map(|request| request.bucket()));
            }
        }
        for speaker in &self.speakers {
            self.buckets.extend(voice_buckets(pack, speaker));
        }
        self.revision += u64::from(self.buckets.len() != before);
    }

    /// Join the next voice whose bank has arrived. One at a time, since each rebuilds the
    /// catalogue. A bank that does not read leaves its speaker silent.
    pub fn join_voice(
        &mut self,
        track: &mut Soundtrack,
        pack: &Pack,
        assets: &Assets,
    ) -> Result<(), &'static str> {
        for speaker in &self.speakers {
            if track.has_voice(speaker) || self.mute.contains(speaker) {
                continue;
            }
            let bank = match hydrate::voice_bank(pack, assets, speaker) {
                Voice::Pending => continue,
                Voice::Ready(bank) => bank,
                Voice::Absent => {
                    self.mute.insert(speaker.clone());
                    continue;
                }
                Voice::Broken => {
                    self.mute.insert(speaker.clone());
                    return Err("voice bank does not read");
                }
            };
            if track.add_voice(&bank).is_err() {
                self.mute.insert(speaker.clone());
                return Err("voice does not join the catalogue");
            }
            return Ok(());
        }
        Ok(())
    }

    /// Mark a resident clip as needed again.
    pub fn touch(&mut self, clip: ClipId) {
        if let Some(at) = self.recent.iter().position(|&c| c == clip) {
            self.recent.remove(at);
        }
        self.recent.push_back(clip);
    }

    /// Register a clip, dropping the ones not needed for longest until it fits.
    pub fn admit(
        &mut self,
        media: &mut Media,
        clip: ClipId,
        bytes: &[u8],
    ) -> Result<(), AudioError> {
        loop {
            let error = match media.decode(clip, bytes) {
                Ok(()) => {
                    self.touch(clip);
                    return Ok(());
                }
                Err(error) => error,
            };
            let freed = match error {
                AudioError::LimitExceeded(_) => self.drop_oldest(media, Clip::streamed),
                AudioError::BudgetExceeded(_) => self.drop_oldest(media, |_| true),
                _ => false,
            };
            if !freed {
                return Err(error);
            }
        }
    }

    /// Drop the oldest clip of a kind that no voice is still playing.
    fn drop_oldest(&mut self, media: &mut Media, kind: impl Fn(&Clip) -> bool) -> bool {
        let oldest = self
            .recent
            .iter()
            .position(|&clip| media.get(clip).is_some_and(|c| kind(c)) && media.evict(clip));
        oldest.and_then(|at| self.recent.remove(at)).is_some()
    }
}

/// The buckets of a voice bank and of every clip it names.
fn voice_buckets(pack: &Pack, speaker: &str) -> Vec<BucketId> {
    let link = Link::<SoundBank>::voice(speaker).ok();
    let closure = link
        .and_then(|link| pack.key(link))
        .and_then(|key| pack.closure(key, Epoch::new(1)).ok());
    let requests = closure.into_iter().flatten();
    requests.map(|request| request.bucket()).collect()
}

/// The clips a cue may start with, for the shard plan.
pub(crate) fn sound_links<'a>(
    paths: &'a [&'a str],
) -> impl Iterator<Item = Link<SourceSound>> + 'a {
    paths
        .iter()
        .filter_map(|path| hydrate::sound_link(path).ok())
}
