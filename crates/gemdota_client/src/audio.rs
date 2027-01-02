//! Soundtrack projection, perspective/epoch re-anchoring, and bounded multi-block audio mixing.
mod feedback;
pub(crate) use feedback::own_hero;
mod library;

use crate::{ClientError, cast::ReachedMarker, hydrate};
use dotaoss_proto::{PlayerView, SlotId, Team};
use gemdota_assets::{Assets, Pack};
use gemdota_audio::{
    Audience as AudioAudience, AudioGains, ClipId, DeviceSupervisor, End as AudioEnd,
    Epoch as AudioEpoch, Listener as AudioListener, Media, Mixer, Perspective as AudioPerspective,
    Routing, SAMPLE_RATE, Sample as AudioSample, Seed,
};
use gemdota_engine::api::{
    GameTime, Instant, Perspective, Soundtrack, Speed, TerrainGrid, TickContext, TickRate,
    WorldFrame,
};
use library::{Admission, Library};
pub(crate) use library::{Turn, media, sound_links};
use std::sync::Arc;

/// The ring between the mixer and a device, in 48 kHz stereo frames (~171 ms). It is always kept
/// full, so no frame that comes later than the last one by less than that is heard.
const AUDIO_RING_CAPACITY: usize = 8192;
const AUDIO_BLOCK_FRAMES: u64 = 512;
/// How much of the ring is final after a frame (3072 frames = 64 ms). A new cue starts behind it,
/// so about this long a press waits for its sound. The rest is what plays if the next frame is late.
const AUDIO_OUTPUT_LEAD_FRAMES: u64 = 6 * AUDIO_BLOCK_FRAMES;
/// How far ahead of the device a cue starts at least (1024 frames = 21 ms), for a device gets its
/// sound only once the frame that raises it is prepared.
const AUDIO_CUE_LEAD_FRAMES: u64 = 2 * AUDIO_BLOCK_FRAMES;
/// Devices read a period of up to some 40 ms at once. The wall clock bridges the time between.
const AUDIO_PERIOD_FRAMES: u64 = 4 * AUDIO_BLOCK_FRAMES;
/// Bounded audio blocks mixed per frame while no device sets the pace (8 * 512 = 4096 frames ~
/// 85 ms). Whoever listens then catches up over the next frames.
const MAX_AUDIO_BLOCKS_PER_FRAME: u64 = 8;
/// Bounded per-frame lazy `.vsnd_c` decode budget to prevent frame hitching during teamfight spikes.
const MAX_LAZY_CLIPS_PER_PUMP: usize = 8;
/// Bytes of samples that a frame unpacks before it leaves every other clip to the next one. In a
/// browser that takes some 1.2 ms of the 4.2 that a frame has at 240 Hz. The pages of what plays
/// already count as well, but nothing that plays has to wait for them.
const MAX_UNPACKED_PER_PUMP: u64 = 1 << 20;
/// Sound this far from the frame on screen is moved back to it. A cue of an animation that comes
/// later than the mixer has reached loses as much of its attack.
const MAX_DRIFT_MICROS: i64 = 10_000;

/// One stock sound as the mixer started it, for a test to read back.
#[cfg(any(test, feature = "snapshot"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sounded {
    /// The output sample of its first frame.
    pub at: AudioSample,
    pub key: gemdota_audio::Key,
    pub start: gemdota_audio::Start,
    pub event: String,
    pub clip: String,
}

/// One stock sound the mixer did not play as authored, for a test to read back.
#[cfg(any(test, feature = "snapshot"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unheard {
    pub event: String,
    pub why: gemdota_audio::Decision,
}

/// Which match a soundtrack follows, and from where.
#[derive(Clone, Copy)]
pub(crate) struct Cut {
    pub world_epoch: u64,
    pub perspective: Perspective,
    pub seat: Option<SlotId>,
    pub match_id: u64,
    pub rate: TickRate,
    pub game_tick: i64,
}

pub(crate) struct AudioInstall {
    pub(crate) now: Instant,
    pub(crate) routing: Arc<Routing>,
    pub(crate) media: Media,
    pub(crate) soundtrack: Soundtrack,
    pub(crate) epoch: AudioEpoch,
    pub(crate) world_epoch: Option<u64>,
    pub(crate) seat: Option<SlotId>,
}

pub struct AudioStage {
    pub(crate) supervisor: DeviceSupervisor,
    pub(crate) media: Media,
    pub(crate) soundtrack: Option<Soundtrack>,
    pub(crate) horizon: AudioSample,
    slack: Slack,
    pub(crate) committed: AudioSample,
    pub(crate) epoch_gen: u64,
    pub(crate) world_epoch: Option<u64>,
    pub(crate) seat: Option<SlotId>,
    /// Who hears what the world does, as of the latest tick.
    audience: AudioAudience,
    pub(crate) last_speed: Option<Option<Speed>>,
    pub(crate) listener: AudioListener,
    pub(crate) gains: AudioGains,
    pub(crate) frames_produced: u64,
    pub(crate) commands_drained: u64,
    pub(crate) reproject_errors: u64,
    pub(crate) project_errors: u64,
    pub(crate) commit_errors: u64,
    pub(crate) speed_errors: u64,
    pub(crate) clip_decode_errors: u64,
    pub(crate) library: Library,
    /// The newest chat line and the last refusal that have been sounded.
    heard: feedback::Heard,
    /// Whether a line that others write is heard as it comes.
    sounds_chat: bool,
    last_audio_at: Option<Instant>,
    /// Every sound the mixer started since a test began to listen.
    #[cfg(any(test, feature = "snapshot"))]
    pub(crate) sounded: Option<Vec<Sounded>>,
    #[cfg(any(test, feature = "snapshot"))]
    pub(crate) unheard: Vec<Unheard>,
}

impl AudioStage {
    #[must_use]
    pub fn silent(at: Instant) -> Self {
        let mixer = Mixer::new(
            Arc::new(Routing::default()),
            AudioEpoch::default(),
            AudioSample(0),
        );
        let supervisor =
            DeviceSupervisor::new(mixer, AUDIO_RING_CAPACITY).expect("valid audio ring capacity");
        Self {
            supervisor,
            media: media(),
            soundtrack: None,
            horizon: AudioSample(0),
            slack: Slack::default(),
            committed: AudioSample(0),
            epoch_gen: 0,
            world_epoch: None,
            seat: None,
            audience: AudioAudience::Spectators,
            last_speed: None,
            listener: AudioListener::default(),
            gains: AudioGains::UNITY,
            frames_produced: 0,
            commands_drained: 0,
            reproject_errors: 0,
            project_errors: 0,
            commit_errors: 0,
            speed_errors: 0,
            clip_decode_errors: 0,
            library: Library::default(),
            heard: feedback::Heard::default(),
            sounds_chat: false,
            last_audio_at: Some(at),
            #[cfg(any(test, feature = "snapshot"))]
            sounded: None,
            #[cfg(any(test, feature = "snapshot"))]
            unheard: Vec::new(),
        }
    }

    pub(crate) fn next_epoch(&mut self, world_epoch: u64) -> AudioEpoch {
        self.epoch_gen = self.epoch_gen.saturating_add(1);
        AudioEpoch {
            feed: world_epoch,
            playout: self.epoch_gen,
        }
    }

    pub fn set_gains(&mut self, gains: AudioGains) {
        let clamped = gains.clamped();
        self.gains = clamped;
        self.supervisor.set_gains(clamped);
    }

    #[must_use]
    pub fn gains(&self) -> AudioGains {
        self.gains
    }

    /// Every clip a queued cue may start with that is not decoded and has not failed to.
    fn missing_clips(&self, track: &Soundtrack) -> Vec<ClipId> {
        let mut clips = track.needed_clips(true);
        clips.retain(|&id| self.media.get(id).is_none() && !self.library.failed(id));
        clips
    }

    /// Cheap 64-bit fingerprint of currently needed unresident clip IDs (zero string allocation
    /// or cryptographic hashing on idle frames).
    #[must_use]
    pub(crate) fn needed_clips_fingerprint(&self) -> u64 {
        let Some(track) = &self.soundtrack else {
            return 0;
        };
        let missing = self.missing_clips(track).into_iter();
        let mut ids: Vec<u64> = missing.map(|id| id.index() as u64).collect();
        if ids.is_empty() {
            return 0;
        }
        ids.sort_unstable();
        ids.dedup();
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for id in ids {
            h ^= id;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// Sound clip paths currently requested by queued or waiting cues whose decoded PCM is not
    /// yet resident in `self.media`.
    #[must_use]
    pub(crate) fn needed_clip_paths(&self) -> Vec<&str> {
        let Some(track) = &self.soundtrack else {
            return Vec::new();
        };
        let missing = self.missing_clips(track).into_iter();
        missing.map(|id| track.catalog().path(id)).collect()
    }

    /// The clips at hand by what their numbers mean now, for a test to read back.
    #[cfg(any(test, feature = "snapshot"))]
    pub(crate) fn decoded(&self) -> impl Iterator<Item = Option<&str>> {
        let track = self.soundtrack.iter();
        track.flat_map(|track| {
            let catalog = track.catalog();
            let known = catalog.clips().len();
            let clips = self.media.clips();
            clips.map(move |clip| (clip.index() < known).then(|| catalog.path(clip)))
        })
    }

    /// The session is over. Everything it was playing stops, its voices go, and the soundtrack
    /// waits for the next one with its other clips at hand.
    pub(crate) fn clear(&mut self) {
        let epoch = self.next_epoch(0);
        self.world_epoch = None;
        self.heard = feedback::Heard::default();
        let (perspective, seed, _) = audio_identity(Perspective::Spectator, None, 0);
        self.restart(epoch, |track, at| track.leave(epoch, perspective, seed, at));
        let track = self.soundtrack.as_ref();
        let known = track.map_or(0, |track| track.catalog().clips().len());
        self.library.forget(&mut self.media, known);
    }

    /// Drop the soundtrack with the pack it was cooked in.
    pub(crate) fn unmount(&mut self) {
        self.soundtrack = None;
        self.media = media();
        self.library = Library::default();
        self.clear();
    }

    pub(crate) fn install(&mut self, spec: AudioInstall) {
        self.media = spec.media;
        self.library = Library::default();
        self.soundtrack = Some(spec.soundtrack);
        self.world_epoch = spec.world_epoch;
        self.seat = spec.seat;
        self.reanchor(spec.routing, spec.epoch);
        self.last_audio_at = Some(spec.now);
    }

    /// Mix from here on for `epoch` alone.
    fn reanchor(&mut self, routing: Arc<Routing>, epoch: AudioEpoch) {
        let at = self.horizon;
        let mut mixer = Mixer::new(routing, epoch, at);
        mixer.set_gains(self.gains);
        self.supervisor.reanchor(mixer);
        self.committed = at;
        self.last_speed = None;
        self.last_audio_at = None;
    }

    /// Start the soundtrack over in a fresh epoch, with nothing sounding and nothing granted.
    fn restart(
        &mut self,
        epoch: AudioEpoch,
        start: impl FnOnce(&mut Soundtrack, AudioSample) -> Result<(), gemdota_audio::Error>,
    ) {
        let mut routing = Arc::new(Routing::default());
        if let Some(track) = &mut self.soundtrack {
            routing = track.routing().clone();
            if start(track, self.horizon).is_err() {
                self.reproject_errors = self.reproject_errors.saturating_add(1);
            }
        }
        self.reanchor(routing, epoch);
    }

    /// Begin the frame at `at`. If it is late, what has been known so far is mixed first, so that
    /// whatever the frame brings starts ahead of the device. What was forecast before that is not to
    /// be heard while the frame is at work.
    pub(crate) fn begin_frame(&mut self, at: Instant) -> Result<(), ClientError> {
        self.advance_horizon(at);
        let spare = AUDIO_OUTPUT_LEAD_FRAMES - AUDIO_CUE_LEAD_FRAMES;
        let least = AudioSample(self.horizon.0.saturating_sub(spare));
        if self.soundtrack.is_some() && self.supervisor.metrics().active && least > self.committed {
            self.mix(least)?;
            self.forecast()?;
        }
        Ok(())
    }

    /// Go on to the time of the frame at `at`. Does nothing if that has been done.
    pub(crate) fn advance_horizon(&mut self, at: Instant) {
        if self.soundtrack.is_none() {
            self.last_audio_at = Some(at);
            return;
        }
        if let Some(prev) = self.last_audio_at {
            if let Ok(elapsed) = at.since(prev) {
                let delta_frames =
                    (u128::from(elapsed.nanos()) * u128::from(SAMPLE_RATE) / 1_000_000_000) as u64;
                if delta_frames > 0 {
                    self.horizon = AudioSample(self.horizon.0.saturating_add(delta_frames));
                    self.last_audio_at = Some(at);
                }
            }
        } else {
            self.last_audio_at = Some(at);
        }
        self.follow_device();
    }

    /// The clock of a device is never quite the wall clock, and it alone says when the next sample
    /// is due. Between its periods the wall clock moves the horizon on, always a lead ahead of the
    /// device and never more than a period further.
    fn follow_device(&mut self) {
        self.supervisor.listen();
        let device = self.supervisor.metrics();
        if !device.active {
            return;
        }
        let lead = device.played.0.saturating_add(AUDIO_OUTPUT_LEAD_FRAMES);
        let ahead = self.horizon.0.saturating_sub(lead).min(AUDIO_PERIOD_FRAMES);
        let ahead = ahead - self.slack.take(ahead, self.horizon).min(ahead);
        self.horizon = AudioSample((lead + ahead).max(self.committed.0));
    }

    /// Start over when the match, its timeline or the viewer changed.
    pub(crate) fn reproject_if_needed(&mut self, cut: Cut) {
        self.seat = cut.seat;
        let (perspective, seed, _) = audio_identity(cut.perspective, cut.seat, cut.match_id);
        let Some(track) = &mut self.soundtrack else {
            return;
        };
        if self.world_epoch == Some(cut.world_epoch) && track.perspective() == perspective {
            return;
        }
        track.set_tick_rate(cut.rate);
        let epoch = self.next_epoch(cut.world_epoch);
        self.world_epoch = Some(cut.world_epoch);
        self.restart(epoch, |track, at| {
            track.reset(epoch, perspective, seed, at, cut.game_tick, AudioEnd::Reset)
        });
    }

    pub(crate) fn project_frame(
        &mut self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
    ) -> Result<(), ClientError> {
        let Some(track) = &mut self.soundtrack else {
            return Ok(());
        };
        track.project_frame(frame, terrain, self.listener)?;
        let here = self.listener.position;
        self.sound(|track| track.set_place(frame.map_id(), here));
        Ok(())
    }

    pub(crate) fn observe_tick(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        if self.soundtrack.is_none() {
            return;
        }
        self.reproject_if_needed(Cut {
            world_epoch: ctx.epoch(),
            perspective: ctx.perspective(),
            seat: self.seat,
            match_id: ctx.match_id(),
            rate: ctx.rate(),
            game_tick: ctx.game_tick().unwrap_or(0),
        });
        let (Some(view), Some(track)) = (ctx.view(), &mut self.soundtrack) else {
            return;
        };
        if track.project_tick(ctx, self.listener, terrain).is_err() {
            self.project_errors = self.project_errors.saturating_add(1);
            return;
        }
        (_, _, self.audience) = audio_identity(ctx.perspective(), self.seat, ctx.match_id());
        let audience = self.audience;
        let height = |pos| Some(terrain.height_at(pos));
        self.sound(|track| track.commits(ctx, audience, 0, height));
        let name = |player: &PlayerView| dotaoss_core::hero_def(player.hero).map(|hero| hero.key);
        let own = self.seat.and_then(|seat| view.player(seat));
        let others = view.players.iter().filter_map(name);
        self.library.cast(own.and_then(name), others);
    }

    /// A staged actor's sequence passed a marker, which may be the sound of a step or a shot.
    pub(crate) fn reach(&mut self, reached: &ReachedMarker<'_>) {
        let ReachedMarker {
            entity,
            at,
            ordinal,
            marker,
        } = *reached;
        let audience = self.audience;
        self.sound(|track| track.marker(entity, 0, at, ordinal, audience, marker));
    }

    /// Hear the game time that is on screen, once everything up to it has been mixed.
    pub(crate) fn align(&mut self, shown: GameTime) {
        if self.committed == self.horizon
            && let Some(track) = &mut self.soundtrack
            && track.drift_micros(shown).abs() > MAX_DRIFT_MICROS
        {
            track.align(shown);
        }
    }

    /// The sample to mix up to this frame. Without a device that is the wall clock, or as much of
    /// the way there as one frame may mix.
    fn output_target(&mut self) -> AudioSample {
        self.follow_device();
        let device = self.supervisor.metrics();
        let most = MAX_AUDIO_BLOCKS_PER_FRAME * AUDIO_BLOCK_FRAMES;
        let end = match device.active {
            true => self.horizon.0,
            false => self.horizon.0.min(device.written.0.saturating_add(most)),
        };
        AudioSample(end.max(self.committed.0))
    }

    /// Fill what the device has played since the last frame. That takes next to no time, so a host
    /// does it before a frame that may take long.
    pub(crate) fn forecast(&mut self) -> Result<(), ClientError> {
        Ok(self.supervisor.forecast(&mut self.media)?)
    }

    /// Settle what sounds up to `target`, and mix it.
    fn mix(&mut self, target: AudioSample) -> Result<(), ClientError> {
        let mut budget = LazyDecodeBudget::of(&self.media);
        self.mix_with_decode(target, None, None, &mut budget)
    }

    /// Settle what sounds up to `target`, decoding newly chosen waiting clips within `budget`
    /// before advancing past their due sample so first-use multi-take cues start on time.
    fn mix_with_decode(
        &mut self,
        target: AudioSample,
        pack: Option<&Pack>,
        assets: Option<&Assets>,
        budget: &mut LazyDecodeBudget,
    ) -> Result<(), ClientError> {
        let can_decode = pack.is_some() && assets.is_some();
        while self.committed < target {
            // A device may be far ahead of a window that was hidden for long.
            let step = self.committed.0.saturating_add(AUDIO_RING_CAPACITY as u64);
            let until = AudioSample(target.0.min(step));
            let mut allow_pause = can_decode;
            loop {
                let reached = {
                    let Some(track) = &mut self.soundtrack else {
                        return Ok(());
                    };
                    let reached = if allow_pause {
                        track.commit_until_waiting(until, &self.media)?
                    } else {
                        track.commit_until(until, &self.media)?;
                        true
                    };
                    #[cfg(any(test, feature = "snapshot"))]
                    if self.sounded.is_some() {
                        self.unheard.extend(turned_down(track));
                    }
                    track.forget_receipts();
                    self.committed = track.sample();
                    reached
                };
                if reached {
                    break;
                }
                if !self.decode_needed(false, pack, assets, budget) {
                    allow_pause = false;
                }
            }
            self.produce()?;
        }
        self.produce()
    }

    /// Mix all that is settled.
    fn produce(&mut self) -> Result<(), ClientError> {
        let Some(track) = &mut self.soundtrack else {
            return Ok(());
        };
        loop {
            let (media, commands) = (&mut self.media, track.commands());
            let produced = self
                .supervisor
                .produce_streaming(media, commands, self.committed)?;
            if produced.frames == 0 {
                return Ok(());
            }
            #[cfg(any(test, feature = "snapshot"))]
            if let Some(sounded) = &mut self.sounded {
                sounded.extend(started(track, produced.consumed));
            }
            track.drain_consumed(produced.consumed);
            let (consumed, frames) = (produced.consumed as u64, produced.frames as u64);
            self.commands_drained = self.commands_drained.saturating_add(consumed);
            self.frames_produced = self.frames_produced.saturating_add(frames);
        }
    }

    pub(crate) fn pump(
        &mut self,
        pack: Option<&Pack>,
        assets: Option<&Assets>,
        shown: Option<GameTime>,
    ) -> Result<(), ClientError> {
        let Some(track) = &mut self.soundtrack else {
            return Ok(());
        };
        if let (Some(pack), Some(assets)) = (pack, assets) {
            if self.library.join_voice(track, pack, assets).is_err() {
                self.clip_decode_errors = self.clip_decode_errors.saturating_add(1);
            }
            self.library.resolve(track, pack);
        }
        let target = self.output_target();
        // If slow frame work let the output device advance past `self.committed`, align the clock
        // and lift unstarted cues ahead of `device.played` before committing so no newly started
        // sound loses its beginning to what the device has already played.
        let device = self.supervisor.metrics();
        if device.active
            && device.played > self.committed
            && target > self.committed
            && let Some(track) = &mut self.soundtrack
        {
            let before_end = AudioSample(target.0.saturating_sub(1).max(self.committed.0));
            if let Some(shown) = shown
                && target == self.horizon
                && track.drift_micros_at(before_end, shown) > MAX_DRIFT_MICROS
            {
                track.align_at(before_end, shown);
            }
            let floor = AudioSample(
                device
                    .played
                    .0
                    .saturating_add(AUDIO_CUE_LEAD_FRAMES)
                    .min(before_end.0),
            );
            track.defer_unstarted(floor);
        }
        let mut budget = LazyDecodeBudget::of(&self.media);
        let more = target > self.committed;
        if more {
            self.decode_needed(false, pack, assets, &mut budget);
        }
        self.mix_with_decode(target, pack, assets, &mut budget)?;
        if more {
            // Cues that fell due have chosen by now, and theirs come first. What is left of the
            // budget goes to the takes of cues still to come, so that few of them start late.
            self.decode_needed(true, pack, assets, &mut budget);
        }
        self.forecast()
    }

    /// Decode what [`Soundtrack::needed_clips`] asks for, in its order, while the budget lasts.
    /// Returns `true` if at least one clip was decoded, or failed for the first time, so waiting
    /// cues can progress.
    fn decode_needed(
        &mut self,
        guess: bool,
        pack: Option<&Pack>,
        assets: Option<&Assets>,
        budget: &mut LazyDecodeBudget,
    ) -> bool {
        let (Some(pack), Some(assets)) = (pack, assets) else {
            return false;
        };
        let stored = |path: &str| hydrate::audio_clip_bytes(pack, assets, path);
        self.decode_stored(guess, stored, budget)
    }

    /// Like [`Self::decode_needed`], with the bytes that `stored` has for the path of a clip.
    fn decode_stored<'a>(
        &mut self,
        guess: bool,
        stored: impl Fn(&str) -> Result<Option<&'a [u8]>, hydrate::AudioClipError>,
        budget: &mut LazyDecodeBudget,
    ) -> bool {
        let Some(track) = &mut self.soundtrack else {
            return false;
        };
        let mut progressed = false;
        let needed = track.needed_clips(guess);
        for (index, &clip) in needed.iter().enumerate() {
            if self.media.get(clip).is_some() {
                self.library.touch(clip);
                continue;
            }
            let has_failed = self.library.failed(clip);
            if !has_failed {
                let measured = match stored(track.catalog().path(clip)) {
                    Ok(None) => continue,
                    Ok(Some(bytes)) => self.media.footprint(bytes).ok().zip(Some(bytes)),
                    Err(_) => None,
                };
                if let Some((size, bytes)) = measured {
                    if !budget.allows(&self.media, size.unpacked) {
                        break;
                    }
                    let sooner = &needed[..index];
                    let admitted = self.library.admit(&mut self.media, clip, bytes, sooner);
                    if let Ok(admission) = admitted {
                        if admission == Admission::NoRoomYet {
                            // It is asked for again in the next frame.
                            track.expire_waiting(clip, &size.outline);
                        } else {
                            budget.clips += 1;
                            progressed = true;
                        }
                        continue;
                    }
                }
                self.library.fail(clip);
                self.clip_decode_errors = self.clip_decode_errors.saturating_add(1);
            }
            progressed |= !has_failed;
            if track.decode_failed(clip).is_err() {
                self.commit_errors = self.commit_errors.saturating_add(1);
            }
        }
        progressed
    }
}

#[cfg(any(test, feature = "snapshot"))]
fn started(track: &Soundtrack, consumed: usize) -> impl Iterator<Item = Sounded> {
    let catalog = track.catalog();
    track.commands()[..consumed].iter().filter_map(|command| {
        let gemdota_audio::Action::Start(start) = command.action else {
            return None;
        };
        Some(Sounded {
            at: command.header.at,
            key: command.header.key,
            start,
            event: catalog.name(start.event).to_owned(),
            clip: catalog.path(start.clip).to_owned(),
        })
    })
}

#[cfg(any(test, feature = "snapshot"))]
fn turned_down(track: &Soundtrack) -> impl Iterator<Item = Unheard> {
    use gemdota_audio::Decision as D;
    let catalog = track.catalog();
    track.receipts().iter().filter_map(|receipt| {
        let normal = matches!(
            receipt.decision,
            D::Start { .. } | D::Ended { .. } | D::Waiting(_) | D::Silent
        );
        (!normal).then(|| Unheard {
            event: catalog.name(receipt.event).to_owned(),
            why: receipt.decision.clone(),
        })
    })
}

/// How far the horizon was from the lead at the least, over the last second. A wall clock that
/// runs fast, or a device that stopped for a while, would leave all sound that much later.
#[derive(Default)]
struct Slack {
    since: AudioSample,
    least: Option<u64>,
}
impl Slack {
    /// What to take back now, given how far ahead the horizon is.
    fn take(&mut self, ahead: u64, horizon: AudioSample) -> u64 {
        let least = self.least.map_or(ahead, |least| least.min(ahead));
        self.least = Some(least);
        if horizon.0.saturating_sub(self.since.0) < u64::from(SAMPLE_RATE) {
            return 0;
        }
        *self = Self {
            since: horizon,
            least: None,
        };
        least
    }
}

/// What one frame may unpack.
struct LazyDecodeBudget {
    clips: usize,
    /// How much had been unpacked before this frame.
    before: u64,
}

impl LazyDecodeBudget {
    fn of(media: &Media) -> Self {
        Self {
            clips: 0,
            before: media.unpacked_bytes(),
        }
    }

    /// Whether the frame has time for so many more bytes. A clip that no frame has time for waits for
    /// one in which nothing else was unpacked.
    fn allows(&self, media: &Media, bytes: usize) -> bool {
        let spent = media.unpacked_bytes() - self.before;
        let fits = spent + bytes as u64 <= MAX_UNPACKED_PER_PUMP;
        self.clips < MAX_LAZY_CLIPS_PER_PUMP && (fits || spent == 0)
    }
}

#[must_use]
pub(crate) fn audio_identity(
    perspective: Perspective,
    seat: Option<SlotId>,
    match_id: u64,
) -> (AudioPerspective, Seed, AudioAudience) {
    match (perspective, seat) {
        (Perspective::Team(team), Some(slot)) => {
            let team_id = u16::from(team == Team::Dire);
            (
                AudioPerspective::Player {
                    seat: u16::from(slot.index()),
                    team: team_id,
                },
                Seed {
                    match_id,
                    perspective: u64::from(slot.index()),
                },
                AudioAudience::Player(u16::from(slot.index())),
            )
        }
        (Perspective::Team(team), None) => {
            let team_id = u16::from(team == Team::Dire);
            (
                AudioPerspective::Player {
                    seat: u16::MAX,
                    team: team_id,
                },
                Seed {
                    match_id,
                    perspective: 100 + u64::from(team_id),
                },
                AudioAudience::Team(team_id),
            )
        }
        (Perspective::Spectator, _) => (
            AudioPerspective::Spectator,
            Seed {
                match_id,
                perspective: 200,
            },
            AudioAudience::Spectators,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        library::tests::{clips, sound},
        *,
    };
    use gemdota_audio::{Audience, Key, Source};
    use gemdota_engine::api::Marker;

    /// The clip of one cue is still on its way, and the pack has none for the other.
    #[test]
    fn a_clip_that_has_failed_is_no_progress_for_a_cue_that_waits_for_another() {
        let catalog = Arc::new(library::tests::catalog(&[
            "sounds/on_its_way.vsnd",
            "sounds/absent.vsnd",
        ]));
        let now = gemdota_engine::api::Manual::instant(0);
        let mut stage = AudioStage::silent(now);
        let seed = Seed {
            match_id: 1,
            perspective: 1,
        };
        let mut track = Soundtrack::new(
            Arc::clone(&catalog),
            AudioEpoch::default(),
            AudioPerspective::Player { seat: 0, team: 0 },
            seed,
            TickRate::new(30).unwrap(),
            0,
        );
        for (number, tick) in [(0, 30), (1, 60)] {
            let marker = Marker {
                event: catalog.event(&format!("sound_{number}")).expect("an event"),
                key: Key {
                    occurrence: number,
                    ..Key::default()
                },
                audience: Audience::Public,
                source: Some(Source::Listener),
            };
            track.schedule(tick, 0, marker).expect("a cue");
        }
        stage.soundtrack = Some(track);
        let mut budget = LazyDecodeBudget::of(&stage.media);
        let stored = |path: &str| match path {
            "sounds/on_its_way.vsnd_c" => Ok(None),
            _ => Err(hydrate::AudioClipError::MissingLink {
                path: path.to_owned(),
            }),
        };
        let mut pass = |stage: &mut AudioStage| stage.decode_stored(false, stored, &mut budget);
        pass(&mut stage);
        assert!(
            !pass(&mut stage),
            "nothing has changed since the last pass, and a frame that goes on for it never ends"
        );
        assert_eq!(stage.clip_decode_errors, 1);
    }

    #[test]
    fn a_sound_too_large_for_any_frame_gets_one_in_which_nothing_else_was_unpacked() {
        let mut media = Media::new(64 << 20);
        let huge = MAX_UNPACKED_PER_PUMP as usize + 1;
        let frame = LazyDecodeBudget::of(&media);
        assert!(frame.allows(&media, huge));
        let [clip, ..] = clips();
        media.decode(clip, &sound(100, 100)).expect("a sound");
        assert!(!frame.allows(&media, huge));
        assert!(frame.allows(&media, huge - 1000));
        assert!(LazyDecodeBudget::of(&media).allows(&media, huge));
    }
}
