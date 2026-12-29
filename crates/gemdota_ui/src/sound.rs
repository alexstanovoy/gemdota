//! What a document asks its host to sound. Its stylesheets alone say so: stock is silent when a
//! pointer comes to a control, presses it, lets it go or leaves it, but for what a rule names.
use crate::{Error, PanelId, Style, Ui};
use std::sync::Arc;

/// Cues one document may queue before its host drains them.
const MAX_CUES: usize = 32;

/// A soundevent that a stylesheet names, as authored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue(pub Arc<str>);

/// What a panel kept for reuse has just been given to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reuse {
    /// Something new. Its rules sound like those of a panel just made.
    New,
    /// Something already shown and heard elsewhere.
    Moved,
}

impl Ui {
    /// The cues raised since the last call, in order. The `sound` of a panel is raised when its
    /// rules come to name another one, and its `sound-out` when they name none any more.
    pub fn drain_cues(&mut self) -> impl Iterator<Item = Cue> + '_ {
        self.cues.drain(..)
    }

    fn cue(&mut self, cue: Cue) {
        if self.cues.len() < MAX_CUES {
            self.cues.push(cue);
        }
    }

    pub(crate) fn reuse(&mut self, id: PanelId, reuse: Reuse) -> Result<(), Error> {
        let i = self.check(id)?;
        self.nodes[i].reuse = Some(reuse);
        self.mark_style(i);
        Ok(())
    }

    /// `mounted` tells a style from the first one its panel gets. A document opens silently.
    pub(crate) fn hear_style(&mut self, i: usize, new: &Style, mounted: bool) {
        let reuse = self.nodes[i].reuse.take();
        let fresh = reuse == Some(Reuse::New);
        if !mounted || reuse == Some(Reuse::Moved) {
            return;
        }
        let old = |property| self.rows[i].style.sound(property).filter(|_| !fresh);
        // Even a rule for silence keeps the parting sound back.
        let left = old("sound-out").filter(|_| new.property("sound-out").is_none());
        let entered = new.sound("sound").filter(|name| old("sound") != Some(name));
        for name in [left.cloned(), entered.cloned()].into_iter().flatten() {
            self.cue(Cue(name));
        }
    }
}
