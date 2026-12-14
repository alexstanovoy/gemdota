//! One primary pointer. The engine owns action meanings and supplies the
//! binding revision observed in the presented view.
use crate::{Error, LayoutUnit, PanelId, Ui, UiTime, Work};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ActionId {
    key: u32,
    revision: u64,
}

impl ActionId {
    pub const fn new(key: u32, revision: u64) -> Self {
        Self { key, revision }
    }
    pub const fn key(self) -> u32 {
        self.key
    }
    pub const fn revision(self) -> u64 {
        self.revision
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub panel: PanelId,
    pub action: Option<ActionId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Mouse,
    Touch(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEvent {
    Move([LayoutUnit; 2]),
    Down([LayoutUnit; 2]),
    Up([LayoutUnit; 2]),
    Lost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PointerResult {
    pub activate: Option<Target>,
    pub work: Work,
}

#[derive(Default)]
pub(crate) struct Input {
    pointer: Option<(Pointer, [LayoutUnit; 2])>,
    hover: Option<PanelId>,
    hover_since: Option<UiTime>,
    focus: Option<PanelId>,
    capture: Option<(Pointer, Target)>,
}

impl Ui {
    pub fn hovered(&self) -> Option<PanelId> {
        self.input.hover
    }
    pub fn hover_since(&self) -> Option<UiTime> {
        self.input.hover_since
    }
    pub fn focused(&self) -> Option<PanelId> {
        self.input.focus
    }
    pub fn captured(&self) -> Option<PanelId> {
        self.input.capture.map(|(_, t)| t.panel)
    }

    /// Gate a transient surface without changing :disabled styling or the
    /// descendants' authored hittest / hittestchildren flags.
    pub(crate) fn pointer_active(&mut self, id: PanelId, active: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.nodes[i].accepts_pointer != active {
            self.nodes[i].accepts_pointer = active;
            self.invalidate(i, false);
        }
        Ok(())
    }

    pub fn set_enabled(&mut self, id: PanelId, enabled: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].state.disabled == enabled {
            self.rows[i].state.disabled = !enabled;
            self.mark_style(i);
            self.invalidate(i, false);
        }
        Ok(())
    }

    pub fn set_selected(&mut self, id: PanelId, selected: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].state.selected != selected {
            self.rows[i].state.selected = selected;
            self.mark_style(i);
        }
        Ok(())
    }

    pub fn set_focus(&mut self, panel: Option<PanelId>) -> Result<(), Error> {
        if let Some(id) = panel {
            self.check(id)?;
        }
        self.focus(panel);
        Ok(())
    }

    pub fn bind_action(&mut self, panel: PanelId, action: Option<ActionId>) -> Result<(), Error> {
        let i = self.check(panel)?;
        if self.rows[i].action != action {
            self.rows[i].action = action;
            self.pending.push(panel);
        }
        Ok(())
    }

    /// Recheck a displayed target before dispatch. The host also checks the
    /// current authoritative revision and admission rules at command issue.
    pub fn is_current(&self, target: Target) -> bool {
        self.panel(target.panel)
            .is_ok_and(|p| p.geometry.hittable && p.action == target.action)
    }

    /// Bubble through decorative children until a native binding or XML
    /// activation handler owns the hit. The host dispatches declarative handlers in Rust.
    pub fn target(&self, hit: PanelId) -> Option<Target> {
        let leaf = self.panel(hit).ok()?;
        if !leaf.geometry.hittable {
            return None;
        }
        let mut next = Some(hit);
        let mut xml_fallback = None;
        while let Some(id) = next {
            let p = &self.rows[id.index()];
            if p.geometry.hittable {
                if p.action.is_some() {
                    return Some(Target {
                        panel: id,
                        action: p.action,
                    });
                }
                if xml_fallback.is_none() && p.attr("onactivate").is_some() {
                    xml_fallback = Some(Target {
                        panel: id,
                        action: None,
                    });
                }
            }
            next = p.parent;
        }
        Some(xml_fallback.unwrap_or(Target {
            panel: hit,
            action: None,
        }))
    }

    pub fn pointer(
        &mut self,
        at: UiTime,
        pointer: Pointer,
        event: PointerEvent,
    ) -> Result<PointerResult, Error> {
        if at < self.time {
            return Err(Error::TimeRegression);
        }
        Ok(self.update(at, Some((pointer, event))))
    }

    fn focus(&mut self, panel: Option<PanelId>) {
        if self.input.focus == panel {
            return;
        }
        for (mut next, on) in [(self.input.focus, false), (panel, true)] {
            while let Some(id) = next {
                let i = id.index();
                let state = &mut self.rows[i].state;
                if next == if on { panel } else { self.input.focus } {
                    state.focused = on;
                } else {
                    state.descendant_focus = on;
                }
                self.mark_style(i);
                next = self.rows[i].parent;
            }
        }
        self.input.focus = panel;
    }

    fn hover(&mut self, hit: Option<PanelId>) {
        if self.input.hover != hit {
            self.input.hover_since = Some(self.time);
        }
        let mut old = self.input.hover;
        let mut new = hit;
        // Document order is preorder. Ascending the larger slot first stops
        // exactly at the common ancestor, preserving its hover state.
        while old != new {
            let entering = new > old;
            let next = if entering { &mut new } else { &mut old };
            let i = next
                .expect("the greater of distinct slots is present")
                .index();
            self.rows[i].state.hovered = entering;
            self.mark_style(i);
            *next = self.rows[i].parent;
        }
        self.input.hover = hit;
    }

    fn set_active_chain(&mut self, panel: PanelId, active: bool) {
        let mark_self = self.css.has_active();
        let mark_ancestors = self.css.has_ancestor_active();
        let mut next = Some(panel);
        while let Some(id) = next {
            let i = id.index();
            if self.rows[i].state.active != active {
                self.rows[i].state.active = active;
                if id == panel {
                    if mark_self {
                        self.mark_style(i);
                    }
                } else if mark_ancestors {
                    self.mark_style(i);
                }
            }
            next = self.rows[i].parent;
        }
    }

    fn release_capture(&mut self) -> Option<Target> {
        let (_, target) = self.input.capture.take()?;
        self.set_active_chain(target.panel, false);
        Some(target)
    }

    pub(crate) fn route(&mut self, event: Option<(Pointer, PointerEvent)>) -> Option<Target> {
        if self.input.focus.is_some_and(|id| {
            let p = &self.rows[id.index()];
            !p.geometry.visible || p.state.disabled || p.state.parent_disabled
        }) {
            self.focus(None);
        }
        if self
            .input
            .capture
            .is_some_and(|(_, target)| !self.is_current(target))
        {
            self.release_capture();
        }
        let event =
            event.filter(|(id, _)| self.input.capture.is_none_or(|(owner, _)| *id == owner));
        let mut activated = None;
        if let Some((pointer, event)) = event {
            match event {
                PointerEvent::Lost => {
                    if self
                        .input
                        .pointer
                        .is_some_and(|(owner, _)| owner == pointer)
                    {
                        self.release_capture();
                        self.input.pointer = None;
                    }
                }
                PointerEvent::Move(point) | PointerEvent::Down(point) | PointerEvent::Up(point) => {
                    self.input.pointer = Some((pointer, point));
                    let target = self.hit_test(point).and_then(|p| self.target(p));
                    if matches!(event, PointerEvent::Down(_)) && self.input.capture.is_none() {
                        self.focus(target.map(|t| t.panel));
                        if let Some(t) = target {
                            self.input.capture = Some((pointer, t));
                            self.set_active_chain(t.panel, true);
                        }
                    }
                    if matches!(event, PointerEvent::Up(_)) {
                        if self.release_capture() == target {
                            activated = target;
                        }
                        if matches!(pointer, Pointer::Touch(_)) {
                            self.input.pointer = None;
                        }
                    }
                }
            }
        }
        let hit = self.input.pointer.and_then(|(_, p)| self.hit_test(p));
        self.hover(hit);
        activated
    }
}
