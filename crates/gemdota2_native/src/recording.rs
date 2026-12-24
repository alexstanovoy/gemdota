//! The recording that a player opens from a file, from their choice until it plays.
use crate::loader::spawn_recording_load;
use gemdota2_present::api::{Instant, Match, Perspective, Presenter};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Duration,
};

/// It reads one at a time: of many files that are dropped at once, all but the first are ignored.
#[derive(Default)]
pub struct RecordingLoad {
    reading: Option<Receiver<Result<Match, String>>>,
}

impl RecordingLoad {
    /// Starts to read a recording, unless one is being read already or a match is on.
    pub fn begin(
        &mut self,
        presenter: &mut Presenter,
        at: Instant,
        path: PathBuf,
        perspective: Perspective,
    ) {
        if self.reading.is_none() && presenter.admits_recording() {
            self.reading = Some(spawn_recording_load(path, at, perspective));
        }
    }

    /// Puts the recording on once it is read, for which it waits no longer than `patience`. It is
    /// asked again whether it may: a match can have begun since the file was chosen, and goes on.
    /// True tells that the recording is on, and that the host has to mount its pack for it.
    pub fn finish(&mut self, presenter: &mut Presenter, at: Instant, patience: Duration) -> bool {
        let Some(reading) = &self.reading else {
            return false;
        };
        let outcome = match reading.recv_timeout(patience) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => return false,
            Err(RecvTimeoutError::Disconnected) => Err("nobody reads the file".to_owned()),
        };
        self.reading = None;
        if !presenter.admits_recording() {
            return false;
        }
        match outcome {
            Ok(session) => {
                presenter.install_recording_session(at, session);
                true
            }
            Err(reason) => {
                tracing::warn!(reason, "background recording open failed");
                presenter.report_host_error(format!("Cannot open recording: {reason}"));
                false
            }
        }
    }
}
