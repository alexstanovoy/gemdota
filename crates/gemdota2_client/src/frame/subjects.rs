//! Camera focus, viewer perspective, inspected unit/dead-player/form, and offscreen availability
//! resolution for a single frame.
use crate::{Client, ClientError, cast, forms, hud, resolve_appearance, subject};
use dotaoss_proto::{EntityId, Team, Vec2};
use gemdota2_draw::Sample;
use gemdota2_engine::api::{Camera, FrameHeader, Instant, Phase, WorldPoint};

pub(super) struct FrameSubjects {
    pub(super) phase: Phase,
    pub(super) cut: FrameHeader,
    pub(super) game_micros: i64,
    pub(super) hero_pos: Option<Vec2>,
    pub(super) focus: WorldPoint,
    pub(super) camera: Camera,
    pub(super) viewer_team: Option<Team>,
    pub(super) active_marquee: Option<[[u32; 2]; 2]>,
    pub(super) sample: Sample,
    pub(super) inspected_unit_id: Option<EntityId>,
    pub(super) inspected_match_unit_dead: bool,
    pub(super) inspected_form: Option<forms::Form>,
    pub(super) inspected_match_unit_name: Option<String>,
    pub(super) inspected_pick_hero_name: Option<String>,
    pub(super) offscreen_avail: hud::OffscreenAvailability,
}

impl Client {
    pub(super) fn resolve_frame_subjects(
        &mut self,
        at: Instant,
    ) -> Result<Option<FrameSubjects>, ClientError> {
        let snap = self.session.snapshot(at);
        let phase = snap.phase;
        if snap.frame.is_none()
            && snap.authority.seek.is_some()
            && !self.holding_live_match_surface()
        {
            return Ok(None);
        }

        let (cut, game_micros, hero_pos) = match &snap.frame {
            Some(frame) => {
                self.effects.retire_before(frame.game_time());
                let watched = snap.viewpoint.focus.or(snap.authority.seat);
                let hero = subject(frame, watched, self.held_portrait);
                (frame.header(), frame.game_time().micros(), hero)
            }
            None => (
                FrameHeader {
                    epoch: 0,
                    sequence: 0,
                    tick: 0,
                    fraction: 0,
                },
                (at.nanos() / 1_000).min(i64::MAX as u64) as i64,
                None,
            ),
        };

        self.camera.update_height(at, &self.terrain, hero_pos);
        let focus = self.camera.focus_point(at, &self.terrain, hero_pos);
        let camera = self
            .camera
            .camera(at, self.viewport, &self.terrain, hero_pos)?;
        let viewer_team = match snap.viewpoint.perspective {
            gemdota2_engine::api::Perspective::Team(t) => Some(t),
            gemdota2_engine::api::Perspective::Spectator => snap.frame.as_ref().and_then(|frame| {
                snap.authority
                    .seat
                    .and_then(|s| frame.players().iter().find(|p| p.slot == s))
                    .map(|p| p.team)
            }),
        };
        let active_marquee = self
            .marquee
            .filter(|d| d.active)
            .map(|d| [d.start, d.current]);

        let sample = Sample::from_q16(cut.fraction);
        let inspected_seat = snap.frame.as_ref().and_then(|frame| {
            snap.viewpoint
                .focus
                .or(snap.authority.seat)
                .or_else(|| frame.players().first().map(|p| p.slot))
        });
        let inspected_match_unit = snap.frame.as_ref().and_then(|frame| {
            let unit = snap
                .selected_unit
                .and_then(|id| frame.units().find(|u| u.observation().id == id))
                .or_else(|| inspected_seat.and_then(|seat| frame.hero(seat)))?;
            Some(unit.observation())
        });
        let inspected_dead_player = snap.frame.as_ref().and_then(|frame| {
            if inspected_match_unit.is_some() {
                return None;
            }
            let seat = inspected_seat?;
            frame
                .players()
                .iter()
                .find(|p| p.slot == seat && !p.respawn_left.is_zero())
        });
        let inspected_match_unit_dead =
            inspected_match_unit.map_or_else(|| inspected_dead_player.is_some(), |obs| obs.hp <= 0);
        // What it has been turned into, as soon as that is here.
        let inspected_form = snap
            .frame
            .as_ref()
            .zip(inspected_match_unit)
            .and_then(|(frame, unit)| self.cast.form_of(unit, frame));
        let inspected_match_unit_name: Option<String> = inspected_match_unit
            .and_then(|obs| {
                let players = snap.frame.as_ref().map_or(&[][..], |f| f.players());
                cast::displayed_template_of(obs, players)
                    .and_then(|t| t.key())
                    .or_else(|| obs.hero.and_then(dotaoss_core::hero_def).map(|d| d.key))
                    .map(str::to_owned)
            })
            .or_else(|| {
                inspected_dead_player
                    .and_then(|p| dotaoss_core::hero_def(p.hero))
                    .map(|d| d.key.to_owned())
            });
        let inspected_pick_hero_name: Option<String> = if phase == Phase::Selecting {
            self.menu
                .selection_mut()
                .and_then(|s| s.inspected())
                .and_then(dotaoss_core::hero_def)
                .map(|d| d.key.to_owned())
        } else {
            None
        };
        let has_portrait_target = {
            let app = self.session.app();
            match (
                app.pack(),
                app.assets(),
                inspected_match_unit_name.as_deref(),
            ) {
                (Some(pack), Some(assets), Some(name)) => {
                    resolve_appearance(pack, assets, app.boot_descriptor(), name).is_some()
                }
                _ => false,
            }
        };
        let offscreen_avail = hud::OffscreenAvailability {
            blur: true,
            scene_panel: has_portrait_target || phase != Phase::Playing,
            particle_scene: true,
        };
        let inspected_unit_id = inspected_match_unit.map(|unit| unit.id);

        Ok(Some(FrameSubjects {
            phase,
            cut,
            game_micros,
            hero_pos,
            focus,
            camera,
            viewer_team,
            active_marquee,
            sample,
            inspected_unit_id,
            inspected_match_unit_dead,
            inspected_form,
            inspected_match_unit_name,
            inspected_pick_hero_name,
            offscreen_avail,
        }))
    }
}
