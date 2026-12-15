//! Soundtrack projection, perspective/epoch re-anchoring, and bounded multi-block audio mixing.
use crate::{ClientError, hydrate};
use dotaoss_proto::{SlotId, Team};
use gemdota2_assets::{Assets, Pack};
use gemdota2_audio::{
    Audience as AudioAudience, AudioGains, ClipId, DeviceSupervisor, Emitter, End as AudioEnd,
    Epoch as AudioEpoch, Listener as AudioListener, Media, Mixer, Perspective as AudioPerspective,
    Point, Routing, SAMPLE_RATE, Sample as AudioSample, Seed, View as AudioView,
};
use gemdota2_engine::api::{
    Instant, Perspective, Soundtrack, Speed, TerrainGrid, TickContext, WorldFrame,
};
use std::{collections::BTreeSet, sync::Arc};

/// Bounded audio blocks mixed per frame (16 * 512 = 8192 frames ~ 170 ms at 48 kHz).
const MAX_AUDIO_BLOCKS_PER_FRAME: usize = 16;
const AUDIO_BLOCK_FRAMES: u64 = 512;

pub struct AudioStage {
    pub(crate) supervisor: DeviceSupervisor,
    pub(crate) media: Media,
    pub(crate) soundtrack: Option<Soundtrack>,
    pub(crate) horizon: AudioSample,
    pub(crate) committed: AudioSample,
    pub(crate) epoch_gen: u64,
    pub(crate) world_epoch: Option<u64>,
    pub(crate) seat: Option<SlotId>,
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
    failed_clips: BTreeSet<ClipId>,
    last_audio_at: Option<Instant>,
}

impl AudioStage {
    #[must_use]
    pub fn silent(at: Instant) -> Self {
        let mixer = Mixer::new(
            Arc::new(Routing::default()),
            AudioEpoch::default(),
            AudioSample(0),
        );
        let supervisor = DeviceSupervisor::new(mixer, 4096).expect("valid audio ring capacity");
        Self {
            supervisor,
            media: Media::new(16 << 20),
            soundtrack: None,
            horizon: AudioSample(0),
            committed: AudioSample(0),
            epoch_gen: 0,
            world_epoch: None,
            seat: None,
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
            failed_clips: BTreeSet::new(),
            last_audio_at: Some(at),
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

    pub(crate) fn clear(&mut self) {
        let at = self.horizon;
        let epoch = self.next_epoch(0);
        let mut mixer = Mixer::new(Arc::new(Routing::default()), epoch, at);
        mixer.set_gains(self.gains);
        self.supervisor.reanchor(mixer);
        self.media = Media::new(16 << 20);
        self.failed_clips.clear();
        self.soundtrack = None;
        self.committed = at;
        self.world_epoch = None;
        self.last_speed = None;
    }

    pub(crate) fn install(
        &mut self,
        routing: Arc<Routing>,
        media: Media,
        soundtrack: Soundtrack,
        epoch: AudioEpoch,
        world_epoch: Option<u64>,
        seat: Option<SlotId>,
    ) {
        let at = self.horizon;
        let mut mixer = Mixer::new(routing, epoch, at);
        mixer.set_gains(self.gains);
        self.supervisor.reanchor(mixer);
        self.media = media;
        self.failed_clips.clear();
        self.soundtrack = Some(soundtrack);
        self.committed = at;
        self.world_epoch = world_epoch;
        self.seat = seat;
        self.last_speed = None;
    }

    pub(crate) fn advance_horizon(&mut self, at: Instant) {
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
    }

    pub(crate) fn reproject_if_needed(
        &mut self,
        world_epoch: u64,
        perspective: Perspective,
        seat: Option<SlotId>,
        match_id: u64,
        game_tick: i64,
    ) -> Result<(), ClientError> {
        let (audio_perspective, seed, _) = audio_identity(perspective, seat, match_id);
        let needs_reset = self.soundtrack.as_ref().is_some_and(|track| {
            self.world_epoch != Some(world_epoch) || track.perspective() != audio_perspective
        });
        if !needs_reset {
            self.seat = seat;
            return Ok(());
        }
        let next_epoch = self.next_epoch(world_epoch);
        let at = self.horizon;
        let routing = {
            let track = self
                .soundtrack
                .as_mut()
                .expect("checked soundtrack present");
            track
                .reset(
                    next_epoch,
                    audio_perspective,
                    seed,
                    at,
                    game_tick,
                    AudioEnd::Reset,
                )
                .map_err(|e| ClientError::Audio(format!("reset: {e:?}")))?;
            track.routing().clone()
        };
        let mut mixer = Mixer::new(routing, next_epoch, at);
        mixer.set_gains(self.gains);
        self.supervisor.reanchor(mixer);
        self.committed = at;
        self.world_epoch = Some(world_epoch);
        self.seat = seat;
        self.last_speed = None;
        Ok(())
    }

    pub(crate) fn project_frame(
        &mut self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
    ) -> Result<(), ClientError> {
        let Some(track) = &mut self.soundtrack else {
            return Ok(());
        };
        let mut grant = AudioView {
            listener: self.listener,
            ..AudioView::default()
        };
        for unit in frame.units() {
            let obs = unit.observation();
            let z = terrain.height_at(obs.pos);
            let pos = [obs.pos.x, obs.pos.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32);
            grant.emitters.insert(
                Soundtrack::emitter(obs.id, 0),
                Emitter {
                    point: Point(pos),
                    ..Emitter::default()
                },
            );
        }
        track
            .project(grant)
            .map_err(|e| ClientError::Audio(format!("project: {e:?}")))
    }

    pub(crate) fn observe_tick(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        if self.soundtrack.is_none() {
            return;
        }
        let game_tick = ctx.game_tick().unwrap_or(0);
        if self
            .reproject_if_needed(
                ctx.epoch(),
                ctx.perspective(),
                self.seat,
                ctx.match_id(),
                game_tick,
            )
            .is_err()
        {
            self.reproject_errors = self.reproject_errors.saturating_add(1);
            return;
        }
        let (Some(view), Some(track)) = (ctx.view(), &mut self.soundtrack) else {
            return;
        };
        let mut grant = AudioView {
            listener: self.listener,
            ..AudioView::default()
        };
        for unit in &view.units {
            let z = terrain.height_at(unit.pos);
            let pos = [unit.pos.x, unit.pos.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32);
            grant.emitters.insert(
                Soundtrack::emitter(unit.id, 0),
                Emitter {
                    point: Point(pos),
                    ..Emitter::default()
                },
            );
        }
        if track.project(grant).is_err() {
            self.project_errors = self.project_errors.saturating_add(1);
            return;
        }
        let (_, _, audience) = audio_identity(ctx.perspective(), self.seat, ctx.match_id());
        if track
            .commits(ctx, audience, 0, |pos| Some(terrain.height_at(pos)))
            .is_err()
        {
            self.commit_errors = self.commit_errors.saturating_add(1);
        }
    }

    pub(crate) fn pump(
        &mut self,
        pack: Option<&Pack>,
        assets: Option<&Assets>,
    ) -> Result<(), ClientError> {
        let Some(track) = &mut self.soundtrack else {
            return Ok(());
        };
        let written = self.supervisor.metrics().written.0;
        let cap = written.saturating_add(MAX_AUDIO_BLOCKS_PER_FRAME as u64 * AUDIO_BLOCK_FRAMES);
        let target = AudioSample(self.horizon.0.min(cap).max(self.committed.0));
        if target > self.committed {
            if let (Some(pack), Some(assets)) = (pack, assets) {
                let needed = track.needed_clips(&self.media);
                decode_lazy_clips(
                    &mut self.media,
                    track.catalog(),
                    &needed,
                    pack,
                    assets,
                    &mut self.failed_clips,
                    &mut self.clip_decode_errors,
                );
            }
            track
                .commit_until(target, &self.media)
                .map_err(|e| ClientError::Audio(format!("commit: {e:?}")))?;
            self.committed = target;
            let waiting = track.drain_waiting_clips();
            if !waiting.is_empty()
                && let (Some(pack), Some(assets)) = (pack, assets)
            {
                decode_lazy_clips(
                    &mut self.media,
                    track.catalog(),
                    &waiting,
                    pack,
                    assets,
                    &mut self.failed_clips,
                    &mut self.clip_decode_errors,
                );
            }
        }
        for _ in 0..MAX_AUDIO_BLOCKS_PER_FRAME {
            let produced = self
                .supervisor
                .produce(&self.media, track.commands(), target)
                .map_err(|e| ClientError::Audio(format!("produce: {e:?}")))?;
            if produced.consumed > 0 {
                track.drain_consumed(produced.consumed);
                self.commands_drained = self
                    .commands_drained
                    .saturating_add(produced.consumed as u64);
            }
            self.frames_produced = self.frames_produced.saturating_add(produced.frames as u64);
            if produced.frames == 0 {
                break;
            }
        }
        Ok(())
    }
}

fn decode_lazy_clips(
    media: &mut Media,
    catalog: &gemdota2_audio::Catalog,
    clips: &[ClipId],
    pack: &Pack,
    assets: &Assets,
    failed: &mut BTreeSet<ClipId>,
    errors: &mut u64,
) {
    for &clip_id in clips {
        if media.get(clip_id).is_some() || failed.contains(&clip_id) {
            continue;
        }
        let path = catalog.path(clip_id);
        match hydrate::decode_audio_clip(pack, assets, path) {
            Ok(Some(clip)) => {
                if media.insert(clip_id, clip).is_err() {
                    *errors = errors.saturating_add(1);
                }
            }
            Ok(None) => {}
            Err(_) => {
                failed.insert(clip_id);
                *errors = errors.saturating_add(1);
            }
        }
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
                    seat: u16::from(slot.0),
                    team: team_id,
                },
                Seed {
                    match_id,
                    perspective: u64::from(slot.0),
                },
                AudioAudience::Player(u16::from(slot.0)),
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
