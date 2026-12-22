//! What a document asks its host to sound. Stock rules name their own soundevents. A control
//! whose rules name none is still heard, by what the pointer did to it.
use crate::{Error, PanelId, Pointer, PointerEvent, Style, Target, Ui};
use std::sync::Arc;

/// Cues one document may queue before its host drains them.
const MAX_CUES: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cue {
    /// A soundevent the stylesheet names, as authored.
    Style(Arc<str>),
    Hover,
    Press,
    Release,
}

/// What a panel kept for reuse has just been given to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reuse {
    /// Something new. Its rules sound like those of a panel just made.
    New,
    /// Something already shown and heard elsewhere.
    Moved,
}

/// What the pointer has already been heard to do.
#[derive(Default)]
pub(crate) struct Touched {
    over: Option<PanelId>,
    /// The stylesheet sounded the press, so the release belongs to it as well.
    styled: bool,
}

impl Ui {
    /// The cues raised since the last call, in order. A rule's `sound` is raised when the rule
    /// starts to apply to a panel, and its `sound-out` when it stops.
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
        let old = |name| self.rows[i].style.sound(name).filter(|_| !fresh);
        let changed = |name| old(name) != new.sound(name);
        let left = old("sound-out").filter(|_| changed("sound-out"));
        let entered = new.sound("sound").filter(|_| changed("sound"));
        for name in [left.cloned(), entered.cloned()].into_iter().flatten() {
            self.cue(Cue::Style(name));
        }
    }

    /// The control under `hit`, if pressing there does anything.
    fn control(&self, hit: PanelId) -> Option<PanelId> {
        let target = self.target(hit)?;
        let panel = &self.rows[target.panel.index()];
        let option = |d: &crate::document::DropDownState| {
            d.button == target.panel || d.options.contains(&target.panel)
        };
        let acts = target.action.is_some()
            || panel.attr("onactivate").is_some()
            || self.dropdowns.iter().any(option);
        acts.then_some(target.panel)
    }

    /// Called once the pointer's effect on every style is known. `from` is the first cue of
    /// this event.
    pub(crate) fn hear_pointer(
        &mut self,
        (pointer, event): (Pointer, PointerEvent),
        activated: Option<Target>,
        from: usize,
    ) {
        let styled = self.cues.len() > from;
        let over = self.hovered().and_then(|hit| self.control(hit));
        let entered = over != std::mem::replace(&mut self.touched.over, over) && over.is_some();
        let cue = match event {
            PointerEvent::Move(_) if entered && matches!(pointer, Pointer::Mouse) => Cue::Hover,
            PointerEvent::Down(_) if over.is_some() => {
                self.touched.styled = styled;
                Cue::Press
            }
            PointerEvent::Up(_) if !self.touched.styled => {
                let control = activated.and_then(|target| self.control(target.panel));
                if control.is_none() {
                    return;
                }
                Cue::Release
            }
            _ => return,
        };
        if !styled {
            self.cue(cue);
        }
    }
}
