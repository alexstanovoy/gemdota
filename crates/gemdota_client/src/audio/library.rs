//! Which sounds are at hand. Clips and voices stream in behind the screen, so the stage asks for
//! them ahead of their first cue and decodes each one when it is due.
use crate::hydrate::{self, Voice};
use gemdota_assets::{Assets, BucketId, Epoch, Link, Pack, SoundBank, SourceSound};
use gemdota_audio::{ANNOUNCER, AudioError, Clip, ClipId, Media, Room};
use gemdota_engine::api::{SoundStage, Soundtrack};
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
    /// Grows whenever they change.
    cast: u64,
    /// Those this pack has no usable bank of.
    mute: BTreeSet<String>,
    /// The clips a cue may start with soon, and the bundles they are in.
    clips: BTreeSet<ClipId>,
    cues: BTreeSet<BucketId>,
    /// Every bundle worth having, for the clips and speakers seen so far.
    wanted: BTreeMap<BucketId, Turn>,
    /// The state of the forecast and of the cast when both were last resolved.
    expected: Option<(u64, u64)>,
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

    /// Call for the announcer, the player's own hero and every hero of `others`, and for nobody else.
    pub fn cast<'a>(&mut self, own: Option<&'a str>, others: impl Iterator<Item = &'a str>) {
        let mut cast: BTreeMap<&str, bool> = others.map(|name| (name, false)).collect();
        cast.extend([ANNOUNCER].into_iter().chain(own).map(|name| (name, true)));
        let known = self.speakers.iter();
        let known = known.map(|(name, often)| (name.as_str(), often));
        if known.eq(cast.iter().map(|(&name, often)| (name, often))) {
            return;
        }
        let cast = cast.into_iter();
        self.speakers = cast.map(|(name, often)| (name.to_owned(), often)).collect();
        self.cast += 1;
    }

    /// Resolve newly expected clips and speakers to the buckets that hold them. What was expected
    /// before stays, except in a draft, which a hero may leave again.
    pub fn resolve(&mut self, track: &Soundtrack, pack: &Pack) {
        let expected = (track.expected_revision(), self.cast);
        if self.expected.replace(expected) == Some(expected) {
            return;
        }
        if track.stage() == SoundStage::Draft {
            self.clips.clear();
            self.cues.clear();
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
        let before = media.unpacked_bytes();
        loop {
            match media.decode(clip, bytes) {
                Ok(()) => {
                    self.touch(clip);
                    return Ok(Admission::AtHand);
                }
                Err(AudioError::NoRoom(room)) => {
                    let helps = |held: &Clip| room == Room::Samples || held.streamed();
                    // One that is longer than its header tells was unpacked for nothing, and that is
                    // enough for a frame.
                    let is_spent = media.unpacked_bytes() != before;
                    if !self.drop_oldest(media, sooner, helps) || is_spent {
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
pub(crate) mod tests {
    use super::*;
    use gemdota_assets::{
        BucketRole, BucketSpec, Identity, PartitionLayout, Tier, Writer, pack::compress_frame_lz4,
    };
    use gemdota_audio::{Catalog, Cooker, Routing};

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

    /// A compiled resource with one block of data, and what follows it.
    fn resource(data: &[u8], audio: &[u8]) -> Vec<u8> {
        let length = data.len() as u32;
        let kind = u32::from_le_bytes(*b"DATA");
        let head = [28 + length, 12 | 4 << 16, 8, 1, kind, 8, length];
        let head = head.into_iter().flat_map(u32::to_le_bytes);
        head.chain(data.iter().chain(audio).copied()).collect()
    }

    /// A catalogue in which `sound_0` plays the first clip alone, `sound_1` the second, and so on.
    pub fn catalog(paths: &[&str]) -> Catalog {
        let event = |(number, path)| {
            format!("sound_{number} = {{ type = \"any\" vsnd_files = [\"{path}\"] }}")
        };
        let events: Vec<String> = paths.iter().enumerate().map(event).collect();
        let events = format!("<!-- kv3 -->{{ {} }}", events.join(" "));
        let mut cook = Cooker::default();
        let mut read = |path: &str| {
            Ok::<_, String>(match path {
                "a.vsndstck_c" => resource(b"<!-- kv3 -->{ any = {} }", &[]),
                _ => resource(events.as_bytes(), &[]),
            })
        };
        for path in ["a.vsndstck", "a.vsndevts"] {
            cook.load(&mut read, path).unwrap();
        }
        let names: Vec<String> = (0..paths.len())
            .map(|number| format!("sound_{number}"))
            .collect();
        Catalog::compile(
            &cook.graph,
            Routing::default(),
            names.iter().map(String::as_str),
        )
        .unwrap()
    }

    /// Names for three clips. Only a catalogue gives them out.
    pub fn clips() -> [ClipId; 3] {
        let mut cook = Cooker::default();
        let mut read = |path: &str| {
            Ok::<_, String>(match path {
                "a.vsndstck_c" => resource(b"<!-- kv3 -->{ any = {} }", &[]),
                _ => resource(
                    br#"<!-- kv3 -->{ any = {
                        type = "any" vsnd_files = ["a.vsnd", "b.vsnd", "c.vsnd"]
                    } }"#,
                    &[],
                ),
            })
        };
        for path in ["a.vsndstck", "a.vsndevts"] {
            cook.load(&mut read, path).unwrap();
        }
        let catalog = Catalog::compile(&cook.graph, Routing::default(), ["any"]).unwrap();
        catalog.clips().collect::<Vec<_>>().try_into().unwrap()
    }

    /// An original sound of so many samples in mono, whose header tells of `told`.
    pub fn sound(told: u32, samples: usize) -> Vec<u8> {
        let format = 48_000 | 1 << 24;
        let size = 2 * samples as u32;
        let header = [format, u32::MAX, told, 0, 0, 0, 0, size, 0, 0, 0, u32::MAX];
        let header: Vec<u8> = header.into_iter().flat_map(u32::to_le_bytes).collect();
        resource(&header, &vec![1; 2 * samples])
    }

    #[test]
    fn a_sound_longer_than_its_header_tells_is_unpacked_once_a_frame_until_it_fits() {
        let mut library = Library::default();
        let mut media = Media::with_budgets(14_000, 0);
        let mut admit = |media: &mut Media, clip, bytes: &[u8]| {
            let admission = library.admit(media, clip, bytes, &[]);
            admission.expect("a readable sound")
        };
        let [first, second, last] = clips();
        for clip in [first, second] {
            let admission = admit(&mut media, clip, &sound(1000, 1000));
            assert_eq!(admission, Admission::AtHand);
        }
        let long = sound(10, 2000);
        let mut frame = |held| {
            let before = media.unpacked_bytes();
            let admission = admit(&mut media, last, &long);
            assert_eq!(media.unpacked_bytes() - before, 8000);
            assert_eq!(media.clips().count(), held);
            admission
        };
        assert_eq!(frame(1), Admission::NoRoomYet);
        // The first of the two gave way, and that is enough.
        assert_eq!(frame(2), Admission::AtHand);
    }

    #[test]
    fn whoever_leaves_the_cast_is_wanted_no_more_and_whoever_leaves_the_seat_waits_like_others() {
        let pack = pack(&["announcer", "axe", "bane", "lina"]);
        let cast = |library: &mut Library, own, others: [&'static str; 2]| {
            library.cast(Some(own), others.into_iter());
            library.gather(&pack, u64::MAX)
        };
        let mut library = Library::default();
        for (own, others) in [
            ("axe", ["axe", "bane"]),
            ("bane", ["axe", "bane"]),
            ("lina", ["lina", "bane"]),
        ] {
            let before = library.cast;
            let wanted = cast(&mut library, own, others);
            let afresh = cast(&mut Library::default(), own, others);
            assert_eq!(wanted, afresh, "{own} of {others:?}");
            cast(&mut library, own, others);
            assert_eq!(library.cast, before + 1, "the same cast again is no change");
        }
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
