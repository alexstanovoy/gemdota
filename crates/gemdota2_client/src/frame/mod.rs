//! Pure-CPU `DrawFrame` assembly split into subject resolution, active UI/fog surface binding,
//! offscreen portrait/scene-panel staging, and world/particle/view frame construction.
mod portraits;
mod subjects;
mod surface;
mod world;

pub use world::collect_world_prop_effects;

use crate::{Client, ClientError, PreparedFrame};
use gemdota2_engine::api::Instant;

impl Client {
    /// Evaluate all CPU presentation stages for `at`, returning canonical `DrawFrame` and
    /// incremental FoW/UI deltas, and with feature `snapshot` the deterministic `FrameDigest`.
    pub fn build_draw_frame(&mut self, at: Instant) -> Result<Option<PreparedFrame>, ClientError> {
        let Some(subjects) = self.resolve_frame_subjects(at)? else {
            return Ok(None);
        };
        let Some(mut surface) = self.build_frame_surface(at, &subjects)? else {
            return Ok(None);
        };
        self.stage_frame_portraits(at, &subjects, &mut surface);
        self.assemble_world_frame(at, subjects, surface)
    }
}
