//! Which sounds are at hand. Clips and voices stream in behind the screen, so the stage asks for
//! them ahead of their first cue and decodes each one when it is due.
use crate::hydrate::{self, Voice};
use gemdota2_assets::{Assets, BucketId, Epoch, Link, Pack, SoundBank, SourceSound};
use gemdota2_audio::{ANNOUNCER, AudioError, Clip, ClipId, Media};
use gemdota2_engine::api::Soundtrack;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Decoded samples, and the long tracks that stay compressed and decode as they play.
const PCM_BYTES: usize = 64 << 20;
const ENCODED_BYTES: usize = 40 << 20;
/// What a match keeps at hand of the voices of other heroes, as unpacked bundles. Most take about
/// 4 MiB and the largest 61. Of one that does not fit, a bundle comes with the first line in it.
const VOICE_BYTES: u64 = 128 << 20;

pub(crate) fn media() -> Media {
    Media::with_budgets(PCM_BYTES, ENCODED_BYTES)
}

#[derive(Default)]
pub(crate) struct Library {
    /// Speakers the match calls for, and whether the player here hears one all the time.
    speakers: BTreeMap<String, bool>,
    /// Those this pack has no usable bank of.
    mute: BTreeSet<String>,
    /// Bundles worth having soon, resolved from the clips and speakers seen so far.
    soon: BTreeSet<BucketId>,
    /// What else the speakers may say. It can wait for all other work.
    later: BTreeSet<BucketId>,
    clips: BTreeSet<ClipId>,
    /// The state of the forecast and of the cast when both were last resolved.
    expected: Option<(u64, usize, usize)>,
    revision: u64,
    /// Decoded clips, least recently needed first.
    recent: VecDeque<ClipId>,
    failed: BTreeSet<ClipId>,
}

impl Library {
    /// A number that changes whenever [`Self::soon`] or [`Self::later`] does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn soon(&self) -> &BTreeSet<BucketId> {
        &self.soon
    }

    pub fn later(&self) -> &BTreeSet<BucketId> {
        &self.later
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
        self.soon.clear();
        self.later.clear();
        self.clips.clear();
        self.expected = None;
        self.revision += 1;
    }

    /// Call for the announcer, the player's own hero and every hero of `others`.
    pub fn cast<'a>(&mut self, own: Option<&'a str>, others: impl Iterator<Item = &'a str>) {
        let often = std::iter::once(ANNOUNCER).chain(own);
        let often = often.map(|name| (name, true));
        for (name, often) in often.chain(others.map(|name| (name, false))) {
            if let Some(known) = self.speakers.get_mut(name) {
                *known |= often;
            } else {
                self.speakers.insert(name.to_owned(), often);
            }
        }
    }

    /// Resolve newly expected clips and speakers to the buckets that hold them.
    pub fn resolve(&mut self, track: &Soundtrack, pack: &Pack) {
        let often = self.speakers.values().filter(|&&often| often).count();
        let expected = (track.expected_revision(), self.speakers.len(), often);
        if self.expected.replace(expected) == Some(expected) {
            return;
        }
        let before = (self.soon.len(), self.later.len());
        let catalog = track.catalog();
        for clip in track.expected_clips() {
            if self.clips.insert(clip) {
                let link = hydrate::sound_link(catalog.path(clip)).ok();
                let key = link.and_then(|link| pack.key(link));
                let held = key.and_then(|key| pack.request(key, Epoch::new(1)));
                self.soon.extend(held.map(|request| request.bucket()));
            }
        }
        self.gather_voices(pack, VOICE_BYTES);
        self.revision += u64::from((self.soon.len(), self.later.len()) != before);
    }

    /// The rules of every speaker come soon, and so does all the announcer and the player's own
    /// hero may say. The lines of the others come later, as many whole voices as there is `room`
    /// for.
    fn gather_voices(&mut self, pack: &Pack, mut room: u64) {
        self.later.clear();
        for (speaker, &often) in &self.speakers {
            let Some((rules, lines)) = voice_buckets(pack, speaker) else {
                continue;
            };
            self.soon.insert(rules);
            if often {
                self.soon.extend(lines);
                continue;
            }
            let sizes = lines.iter().filter_map(|&id| pack.bucket(id));
            let size = sizes.map(|bucket| u64::from(bucket.raw_len)).sum();
            if let Some(left) = room.checked_sub(size) {
                room = left;
                self.later.extend(lines);
            }
        }
        self.later.retain(|bucket| !self.soon.contains(bucket));
    }

    /// Join the next voice whose bank has arrived. One at a time, since each rebuilds the
    /// catalogue. A bank that does not read leaves its speaker silent.
    pub fn join_voice(
        &mut self,
        track: &mut Soundtrack,
        pack: &Pack,
        assets: &Assets,
    ) -> Result<(), &'static str> {
        for speaker in self.speakers.keys() {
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

/// The bundle with the bank of a speaker, and those with the clips it names.
fn voice_buckets(pack: &Pack, speaker: &str) -> Option<(BucketId, Vec<BucketId>)> {
    let key = pack.key(Link::<SoundBank>::voice(speaker).ok()?)?;
    let rules = pack.request(key, Epoch::new(1))?.bucket();
    let whole = pack.closure(key, Epoch::new(1)).ok()?;
    let lines = whole.iter().map(|request| request.bucket());
    Some((rules, lines.filter(|&bucket| bucket != rules).collect()))
}

/// The clips a cue may start with, for the shard plan.
pub(crate) fn sound_links<'a>(
    paths: &'a [&'a str],
) -> impl Iterator<Item = Link<SourceSound>> + 'a {
    paths
        .iter()
        .filter_map(|path| hydrate::sound_link(path).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_assets::{
        BucketRole, BucketSpec, Identity, PartitionLayout, Tier, Writer, pack::compress_frame_lz4,
    };

    const CLIP: usize = 1000;

    /// A pack in which each speaker has a bundle of rules and two with a clip each.
    fn pack(speakers: &[&str]) -> Pack {
        let identity = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
        let mut writer = Writer::new(identity, 1 << 20).unwrap();
        let mut buckets = Vec::new();
        for speaker in speakers {
            let clips = [0, 1].map(|take| {
                let path = format!("sounds/{speaker}_{take}.vsnd");
                let clip = Link::<SourceSound>::sound(&path).unwrap();
                let bytes = vec![take; CLIP].into();
                writer.insert(clip, &SourceSound { bytes }).unwrap();
                clip
            });
            let bank = Link::<SoundBank>::voice(speaker).unwrap();
            let rules = SoundBank {
                bytes: speaker.as_bytes().into(),
                clips: clips.to_vec(),
            };
            writer.insert(bank, &rules).unwrap();
            let first = buckets.len() as u16;
            for (id, deps) in [
                (clips[0].id(), Vec::new()),
                (clips[1].id(), Vec::new()),
                (bank.id(), vec![BucketId(first), BucketId(first + 1)]),
            ] {
                buckets.push(BucketSpec {
                    role: BucketRole::Audio,
                    name: format!("{speaker}_{}", buckets.len()),
                    deps,
                    primary: vec![id],
                    extra: Vec::new(),
                });
            }
        }
        let layout = PartitionLayout {
            buckets,
            ..PartitionLayout::default()
        };
        let store = writer.finish_partitioned(layout, compress_frame_lz4);
        Pack::open_manifest(&store.unwrap().manifest, None, None).unwrap()
    }

    #[test]
    fn the_lines_of_as_many_other_heroes_as_fit_come_ahead_and_the_rules_of_all() {
        let pack = pack(&["announcer", "axe", "bane", "lina"]);
        let bundles = |speaker: u16, wanted: [bool; 3]| {
            let bundles = (0..3).filter(move |&bundle| wanted[usize::from(bundle)]);
            bundles.map(move |bundle| BucketId(speaker * 3 + bundle))
        };
        let (rules, lines) = ([false, false, true], [true, true, false]);
        let gathered = |voices: u64| {
            let mut library = Library::default();
            library.cast(Some("axe"), ["axe", "bane", "lina"].into_iter());
            let bundle = u64::from(pack.buckets()[0].raw_len);
            library.gather_voices(&pack, voices * 2 * bundle);
            library
        };
        let soon = BTreeSet::from_iter(
            bundles(0, [true; 3])
                .chain(bundles(1, [true; 3]))
                .chain(bundles(2, rules))
                .chain(bundles(3, rules)),
        );
        for (room, later) in [
            (0, BTreeSet::new()),
            (1, bundles(2, lines).collect()),
            (2, bundles(2, lines).chain(bundles(3, lines)).collect()),
        ] {
            let library = gathered(room);
            assert_eq!(library.soon(), &soon, "room for {room} voices");
            assert_eq!(library.later(), &later, "room for {room} voices");
        }
    }
}
