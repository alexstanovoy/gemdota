//! Which sounds are at hand. Clips and voices stream in behind the screen, so the stage asks for
//! them ahead of their first cue and decodes each one when it is due.
use crate::hydrate::{self, Voice};
use gemdota_assets::{Assets, BucketId, Epoch, Link, Pack, SoundBank, SourceSound};
use gemdota_audio::{ANNOUNCER, AudioError, Clip, ClipId, Media, Room};
use gemdota_engine::api::Soundtrack;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Decoded samples, and the long tracks that stay compressed and decode as they play.
const PCM_BYTES: usize = 64 << 20;
const ENCODED_BYTES: usize = 40 << 20;
/// What a match keeps at hand of the voices of other heroes, as unpacked bundles. Most take about
/// 5 MiB and the largest 61. Of one that does not fit, a bundle comes with the first line in it.
const VOICE_BYTES: u64 = 128 << 20;

pub(crate) fn media() -> Media {
    Media::with_budgets(PCM_BYTES, ENCODED_BYTES)
}

/// When a bundle is fetched among all that no screen waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Turn {
    /// The rules of a speaker. It cannot choose a line before they are here.
    Rules,
    /// Sounds are small, and their first cue is near.
    Soon,
    /// All that is not a sound.
    Rest,
    /// What other heroes may say.
    Later,
}

/// What came of a clip that was to be put at hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    AtHand,
    /// All the room is taken by what plays or is needed sooner. Some of that ends, and then it fits.
    NoRoomYet,
}

#[derive(Default)]
pub(crate) struct Library {
    /// Speakers the match calls for, and whether the player here hears one all the time.
    speakers: BTreeMap<String, bool>,
    /// Those this pack has no usable bank of.
    mute: BTreeSet<String>,
    /// The clips a cue may start with soon, and the bundles they are in.
    clips: BTreeSet<ClipId>,
    cues: BTreeSet<BucketId>,
    /// Every bundle worth having, for the clips and speakers seen so far.
    wanted: BTreeMap<BucketId, Turn>,
    /// The state of the forecast and of the cast when both were last resolved.
    expected: Option<(u64, usize, usize)>,
    revision: u64,
    /// Decoded clips, least recently needed first.
    recent: VecDeque<ClipId>,
    failed: BTreeSet<ClipId>,
}

impl Library {
    /// A number that changes whenever [`Self::wanted`] does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn wanted(&self) -> &BTreeMap<BucketId, Turn> {
        &self.wanted
    }

    pub fn failed(&self, clip: ClipId) -> bool {
        self.failed.contains(&clip)
    }

    pub fn fail(&mut self, clip: ClipId) {
        self.failed.insert(clip);
    }

    /// The match is over, and its units and speakers are wanted no more. The clips from number
    /// `known` on were lines of theirs, and those numbers will mean others.
    pub fn forget(&mut self, media: &mut Media, known: usize) {
        media.truncate(known);
        self.recent.retain(|clip| clip.index() < known);
        self.failed.retain(|clip| clip.index() < known);
        self.speakers.clear();
        self.clips.clear();
        self.cues.clear();
        self.wanted.clear();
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
        let catalog = track.catalog();
        for clip in track.expected_clips() {
            if self.clips.insert(clip) {
                let link = hydrate::sound_link(catalog.path(clip)).ok();
                let key = link.and_then(|link| pack.key(link));
                let held = key.and_then(|key| pack.request(key, Epoch::new(1)));
                self.cues.extend(held.map(|request| request.bucket()));
            }
        }
        let wanted = self.gather(pack, VOICE_BYTES);
        self.revision += u64::from(wanted != self.wanted);
        self.wanted = wanted;
    }

    /// The bundles of the cues, and those of the speakers. All that the announcer and the player's
    /// own hero may say comes soon. The lines of the others come later, as many whole voices as
    /// there is `room` for.
    fn gather(&self, pack: &Pack, mut room: u64) -> BTreeMap<BucketId, Turn> {
        let mut wanted = BTreeMap::from_iter(self.cues.iter().map(|&id| (id, Turn::Soon)));
        let mut want = |bundle, turn: Turn| {
            let known = wanted.entry(bundle).or_insert(turn);
            *known = turn.min(*known);
        };
        for (speaker, &often) in &self.speakers {
            let Some((rules, lines)) = voice_buckets(pack, speaker) else {
                continue;
            };
            want(rules, Turn::Rules);
            let mut turn = Turn::Soon;
            if !often {
                let sizes = lines.iter().filter_map(|&id| pack.bucket(id));
                let size = sizes.map(|bucket| u64::from(bucket.raw_len)).sum();
                let Some(left) = room.checked_sub(size) else {
                    continue;
                };
                room = left;
                turn = Turn::Later;
            }
            lines.into_iter().for_each(|line| want(line, turn));
        }
        wanted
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

    /// Register a clip, dropping the ones not needed for longest until it fits. Nothing that plays
    /// or that is needed `sooner` gives way.
    pub fn admit(
        &mut self,
        media: &mut Media,
        clip: ClipId,
        bytes: &[u8],
        sooner: &[ClipId],
    ) -> Result<Admission, AudioError> {
        loop {
            match media.decode(clip, bytes) {
                Ok(()) => {
                    self.touch(clip);
                    return Ok(Admission::AtHand);
                }
                Err(AudioError::NoRoom(room)) => {
                    let helps = |held: &Clip| room == Room::Samples || held.streamed();
                    if !self.drop_oldest(media, sooner, helps) {
                        return Ok(Admission::NoRoomYet);
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Drop the oldest clip of a kind that no voice is still playing and that is not `kept`.
    fn drop_oldest(
        &mut self,
        media: &mut Media,
        kept: &[ClipId],
        kind: impl Fn(&Clip) -> bool,
    ) -> bool {
        let oldest = self.recent.iter().position(|clip| {
            let is_kind = media.get(*clip).is_some_and(|held| kind(held));
            is_kind && !kept.contains(clip) && media.evict(*clip)
        });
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
    use gemdota_assets::{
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
    fn rules_come_first_and_the_lines_of_as_many_other_heroes_as_fit_come_last() {
        let pack = pack(&["announcer", "axe", "bane", "lina"]);
        // Each speaker has two bundles of lines before the one of its rules.
        let voice = |speaker: u16, lines: Option<Turn>| {
            let lines = lines.into_iter().flat_map(|turn| [(0, turn), (1, turn)]);
            let bundles = lines.chain([(2, Turn::Rules)]);
            bundles.map(move |(bundle, turn)| (BucketId(speaker * 3 + bundle), turn))
        };
        let bundle = u64::from(pack.buckets()[0].raw_len);
        for (room, bane, lina) in [
            (0, None, None),
            (1, Some(Turn::Later), None),
            (2, Some(Turn::Later), Some(Turn::Later)),
        ] {
            let mut library = Library::default();
            library.cast(Some("axe"), ["axe", "bane", "lina"].into_iter());
            let often = Some(Turn::Soon);
            let voices = [(0, often), (1, often), (2, bane), (3, lina)];
            let voices = voices
                .into_iter()
                .flat_map(|(speaker, lines)| voice(speaker, lines));
            assert_eq!(
                library.gather(&pack, room * 2 * bundle),
                BTreeMap::from_iter(voices),
                "room for {room} voices"
            );
        }
    }

    #[test]
    fn a_bundle_wanted_twice_comes_at_the_earlier_turn() {
        let pack = pack(&["announcer", "axe", "bane"]);
        let mut library = Library::default();
        library.cast(Some("axe"), ["axe", "bane"].into_iter());
        let of_bane = BucketId(6);
        assert_eq!(library.gather(&pack, u64::MAX)[&of_bane], Turn::Later);
        library.cues.insert(of_bane);
        assert_eq!(library.gather(&pack, u64::MAX)[&of_bane], Turn::Soon);
    }
}
