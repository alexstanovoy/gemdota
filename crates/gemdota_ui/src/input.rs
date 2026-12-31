//! One primary pointer. The engine owns action meanings and supplies the
//! binding revision observed in the presented view.
use crate::{Error, LayoutUnit, PanelId, Ui, UiTime, Work, turntable::Hold};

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

#[derive(Clone, Copy, Debug)]
struct ScrollDrag {
    pointer: Pointer,
    container: PanelId,
    scrollbar: PanelId,
    axis: usize,
    grab_offset: LayoutUnit,
}

/// What a scrolled panel shows moves with the pointer that holds it.
#[derive(Clone, Copy, Debug)]
struct ContentDrag {
    pointer: Pointer,
    container: PanelId,
    from: [LayoutUnit; 2],
    scroll: [LayoutUnit; 2],
}

/// How far one step of the wheel scrolls.
const WHEEL_STEP: LayoutUnit = LayoutUnit::px(72);

#[derive(Default)]
pub(crate) struct Input {
    pointer: Option<(Pointer, [LayoutUnit; 2])>,
    hover: Option<PanelId>,
    hover_since: Option<UiTime>,
    focus: Option<PanelId>,
    capture: Option<(Pointer, Target)>,
    scroll_drag: Option<ScrollDrag>,
    content_drag: Option<ContentDrag>,
    scene_hold: Option<Hold>,
    last_dropdown_pick: Option<PanelId>,
    /// What is under the pointer may be another panel since `hover` was found.
    pub(crate) is_hit_stale: bool,
}

impl Ui {
    pub fn hovered(&self) -> Option<PanelId> {
        self.input.hover
    }
    /// Whether the pointer holds the contents of a panel, which move with it.
    #[must_use]
    pub fn is_dragged(&self) -> bool {
        self.input.content_drag.is_some()
    }
    /// Whether the pointer is over a field to type in.
    #[must_use]
    pub fn hovers_text_entry(&self) -> bool {
        let mut under = self.input.hover;
        while let Some(panel) = under.and_then(|id| self.panel(id).ok()) {
            if crate::document::is_text_entry_kind(&panel.kind) {
                return true;
            }
            under = panel.parent;
        }
        false
    }
    pub fn pointer_pos(&self) -> Option<[LayoutUnit; 2]> {
        self.input.pointer.map(|(_, pos)| pos)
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

    /// Pass pointer hits through this container itself while keeping descendants interactive.
    pub(crate) fn set_hittest(&mut self, id: PanelId, hit: bool) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.nodes[i].hit != hit {
            self.nodes[i].hit = hit;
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
            let handler = if selected { "onselect" } else { "ondeselect" };
            if let Some(calls) = self.rows[i].attr(handler).map(str::to_owned) {
                self.fire_scene_entities(&calls)?;
            }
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
        self.panel(target.panel).is_ok_and(|p| {
            p.action == target.action
                && (p.geometry.hittable
                    || (self.input.last_dropdown_pick == Some(target.panel) && !p.state.disabled))
        })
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
                if self
                    .dropdowns
                    .iter()
                    .any(|d| d.button == id || (d.open && d.options.contains(&id)))
                {
                    return Some(Target {
                        panel: id,
                        action: p.action,
                    });
                }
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

    /// Whether a press on a target means the target, and nothing around it.
    fn is_control(&self, target: Target) -> bool {
        let panel = &self.rows[target.panel.index()];
        target.action.is_some()
            || panel.attr("onactivate").is_some()
            || crate::document::is_text_entry_kind(&panel.kind)
            || self
                .dropdowns
                .iter()
                .any(|dropdown| dropdown.button == panel.id || dropdown.options.contains(&panel.id))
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
        let prev = self.input.focus;
        for (mut next, on) in [(prev, false), (panel, true)] {
            while let Some(id) = next {
                let i = id.index();
                let state = &mut self.rows[i].state;
                if next == if on { panel } else { prev } {
                    state.focused = on;
                } else {
                    state.descendant_focus = on;
                }
                self.mark_style(i);
                next = self.rows[i].parent;
            }
        }
        self.input.focus = panel;
        if let Some(id) = prev {
            self.sync_placeholder(id.index());
        }
        if let Some(id) = panel {
            self.sync_placeholder(id.index());
        }
    }

    /// Finds what is under the pointer again, if that can be another panel by now.
    fn follow_hover(&mut self, work: &mut Work) {
        let find = |ui: &Self| ui.pointer_pos().and_then(|point| ui.hit_test(point));
        if std::mem::take(&mut self.input.is_hit_stale) {
            work.hit_tested += 1;
            let hit = find(self);
            self.hover(hit);
        }
        debug_assert_eq!(self.input.hover, find(self), "a stale panel is hovered");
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
        let mut next = Some(panel);
        while let Some(id) = next {
            let i = id.index();
            if self.rows[i].state.active != active {
                self.rows[i].state.active = active;
                if id == panel {
                    if mark_self {
                        self.mark_style(i);
                    }
                } else if self.css.matches_ancestor_active(&self.rows[i]) {
                    self.mark_style(i);
                }
            }
            next = self.rows[i].parent;
        }
    }

    fn release_capture(&mut self) -> Option<Target> {
        self.input.scroll_drag = None;
        self.input.content_drag = None;
        self.input.scene_hold = None;
        let (_, target) = self.input.capture.take()?;
        self.set_active_chain(target.panel, false);
        Some(target)
    }

    /// How far a panel can be scrolled. Zero along an axis on which it does not.
    fn scroll_room(&self, container: PanelId) -> [LayoutUnit; 2] {
        let row = &self.rows[container.index()];
        std::array::from_fn(|axis| {
            if row.style.layout.overflow[axis] != crate::Overflow::Scroll {
                return LayoutUnit::ZERO;
            }
            let hidden = row.geometry.content[axis] - row.geometry.content_box.size[axis];
            hidden.max(LayoutUnit::ZERO)
        })
    }

    /// The innermost panel around `hit` that `is_wanted`.
    fn scrolled_around(
        &self,
        hit: PanelId,
        is_wanted: impl Fn(&Self, PanelId) -> bool,
    ) -> Option<PanelId> {
        let parents = std::iter::successors(Some(hit), |id| self.rows[id.index()].parent);
        parents
            .take(self.rows.len())
            .find(|&id| is_wanted(self, id))
    }

    /// Scrolls what is under the pointer by steps of the wheel, down when they are negative, or has
    /// the scene there spin. Whether there is anything there that does.
    pub fn wheel(&mut self, steps: i32) -> bool {
        const DOWN: usize = 1;
        let Some(hit) = self.pointer_pos().and_then(|point| self.hit_test(point)) else {
            return false;
        };
        let scrolls = |ui: &Self, id: PanelId| ui.scroll_room(id)[DOWN] > LayoutUnit::ZERO;
        let by = WHEEL_STEP.scaled(-steps.clamp(-100, 100), 1);
        let scrolled = |ui: &Self, id: PanelId| {
            let scroll = ui.rows[id.index()].geometry.scroll[DOWN];
            (scroll + by).clamp(LayoutUnit::ZERO, ui.scroll_room(id)[DOWN])
        };
        // One that is at its end leaves the wheel to those around it.
        let moves = |ui: &Self, id: PanelId| {
            scrolls(ui, id) && scrolled(ui, id) != ui.rows[id.index()].geometry.scroll[DOWN]
        };
        let Some(container) = self.scrolled_around(hit, moves) else {
            return self.scrolled_around(hit, scrolls).is_some() || self.spin_scene(hit, steps);
        };
        let mut scroll = self.rows[container.index()].geometry.scroll;
        scroll[DOWN] = scrolled(self, container);
        let is_known = self.set_scroll(container, scroll).is_ok();
        debug_assert!(is_known, "the panel was hit");
        true
    }

    /// The panel around `hit` whose contents are dragged: one that scrolls without showing how far.
    fn dragged_contents(&self, hit: PanelId) -> Option<PanelId> {
        let container =
            self.scrolled_around(hit, |ui, id| ui.scroll_room(id) != [LayoutUnit::ZERO; 2])?;
        let shows_bar = self.nodes[container.index()].children.iter().any(|&child| {
            let row = &self.rows[child];
            matches!(
                row.kind.as_str(),
                "HorizontalScrollBar" | "VerticalScrollBar"
            ) && row.geometry.visible
                && row.style.opacity > crate::Ratio::ZERO
        });
        (!shows_bar).then_some(container)
    }

    fn drag_contents(&mut self, drag: ContentDrag, point: [LayoutUnit; 2]) {
        let room = self.scroll_room(drag.container);
        let scroll = std::array::from_fn(|axis| {
            let moved = drag.scroll[axis] + drag.from[axis] - point[axis];
            moved.clamp(LayoutUnit::ZERO, room[axis])
        });
        let is_known = self.set_scroll(drag.container, scroll).is_ok();
        debug_assert!(is_known, "the panel is held");
    }

    fn scrollbar_thumb(&self, scrollbar: PanelId) -> Option<PanelId> {
        self.nodes[scrollbar.index()]
            .children
            .iter()
            .copied()
            .find(|&c| self.rows[c].classes.iter().any(|cl| cl == "ScrollThumb"))
            .map(|c| self.rows[c].id)
    }

    fn scrollbar_for_hit(
        &self,
        hit: PanelId,
    ) -> Option<(PanelId, PanelId, usize, Option<PanelId>)> {
        let row = &self.rows[hit.index()];
        let (scrollbar, thumb) = match row.kind.as_str() {
            "HorizontalScrollBar" | "VerticalScrollBar" => (hit, None),
            _ if row.classes.iter().any(|c| c == "ScrollThumb") => {
                let parent = row.parent?;
                (parent, Some(hit))
            }
            _ => return None,
        };
        let sb_row = &self.rows[scrollbar.index()];
        let axis = match sb_row.kind.as_str() {
            "HorizontalScrollBar" => 0,
            "VerticalScrollBar" => 1,
            _ => return None,
        };
        let container = sb_row.parent?;
        let container_row = &self.rows[container.index()];
        if container_row.style.layout.overflow[axis] != crate::Overflow::Scroll
            || container_row.geometry.content[axis] <= container_row.geometry.content_box.size[axis]
        {
            return None;
        }
        let thumb_id = thumb.or_else(|| self.scrollbar_thumb(scrollbar));
        Some((container, scrollbar, axis, thumb_id))
    }

    fn apply_scrollbar_drag(&mut self, drag: ScrollDrag, point: [LayoutUnit; 2]) {
        let axis = drag.axis;
        let sb_geom = self.rows[drag.scrollbar.index()].geometry;
        let container_geom = self.rows[drag.container.index()].geometry;
        let track_origin = sb_geom.content_box.origin[axis];
        let track_len = sb_geom.content_box.size[axis];
        let max_scroll = (container_geom.content[axis] - container_geom.content_box.size[axis])
            .max(LayoutUnit::ZERO);
        if max_scroll <= LayoutUnit::ZERO || track_len <= LayoutUnit::ZERO {
            return;
        }
        let thumb_len = self
            .scrollbar_thumb(drag.scrollbar)
            .map_or(LayoutUnit::ZERO, |id| {
                self.rows[id.index()].geometry.rect.size[axis]
            });
        let travel = (track_len - thumb_len).max(LayoutUnit::ZERO);
        if travel <= LayoutUnit::ZERO {
            return;
        }
        let desired =
            (point[axis] - track_origin - drag.grab_offset).clamp(LayoutUnit::ZERO, travel);
        let raw_scroll = ((i128::from(desired.raw()) * i128::from(max_scroll.raw())
            + i128::from(travel.raw()) / 2)
            / i128::from(travel.raw())) as i32;
        let mut next = self.rows[drag.container.index()].geometry.scroll;
        next[axis] = LayoutUnit::from_raw(raw_scroll).clamp(LayoutUnit::ZERO, max_scroll);
        let _ = self.set_scroll(drag.container, next).ok();
    }

    pub(crate) fn route(
        &mut self,
        event: Option<(Pointer, PointerEvent)>,
        work: &mut Work,
    ) -> Option<Target> {
        self.input.last_dropdown_pick = None;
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
        self.input.is_hit_stale |= event.is_some();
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
                    if matches!(event, PointerEvent::Move(_))
                        && let Some(drag) = self.input.scroll_drag
                        && drag.pointer == pointer
                    {
                        self.apply_scrollbar_drag(drag, point);
                    }
                    if matches!(event, PointerEvent::Move(_))
                        && let Some(drag) = self.input.content_drag
                        && drag.pointer == pointer
                    {
                        self.drag_contents(drag, point);
                    }
                    // Only the pointer that has the capture gets here while a scene is held.
                    if matches!(event, PointerEvent::Move(_))
                        && let Some(mut hold) = self.input.scene_hold.take()
                    {
                        self.turn_held_scene(&mut hold, point[0]);
                        self.input.scene_hold = Some(hold);
                    }
                    let raw_hit = self.hit_test(point);
                    let target = raw_hit.and_then(|p| self.target(p));
                    if matches!(event, PointerEvent::Down(_)) && self.input.capture.is_none() {
                        if let Some(hit) = raw_hit
                            && let Some((container, scrollbar, axis, thumb_id)) =
                                self.scrollbar_for_hit(hit)
                        {
                            let thumb_rect = thumb_id
                                .map(|id| self.rows[id.index()].geometry.rect)
                                .unwrap_or_default();
                            let hit_thumb = thumb_id == Some(hit);
                            let grab_offset = if hit_thumb {
                                point[axis] - thumb_rect.origin[axis]
                            } else {
                                thumb_rect.size[axis].scaled(1, 2)
                            };
                            let drag = ScrollDrag {
                                pointer,
                                container,
                                scrollbar,
                                axis,
                                grab_offset,
                            };
                            self.input.scroll_drag = Some(drag);
                            if !hit_thumb {
                                self.apply_scrollbar_drag(drag, point);
                            }
                            let t = Target {
                                panel: hit,
                                action: None,
                            };
                            self.input.capture = Some((pointer, t));
                            self.set_active_chain(hit, true);
                        } else {
                            if self.dropdowns.iter().any(|d| d.open) {
                                let inside_open = raw_hit.is_some_and(|h| {
                                    let hi = h.index();
                                    self.dropdowns.iter().any(|d| {
                                        d.open
                                            && ((hi >= d.menu.index()
                                                && hi < self.nodes[d.menu.index()].end)
                                                || (hi >= d.button.index()
                                                    && hi < self.nodes[d.button.index()].end))
                                    })
                                });
                                if !inside_open {
                                    self.close_all_dropdowns();
                                }
                            }
                            self.focus(target.map(|t| t.panel));
                            let is_plain = target.is_none_or(|t| t.action.is_none());
                            self.input.content_drag = raw_hit
                                .filter(|_| is_plain)
                                .and_then(|hit| self.dragged_contents(hit))
                                .map(|container| ContentDrag {
                                    pointer,
                                    container,
                                    from: point,
                                    scroll: self.rows[container.index()].geometry.scroll,
                                });
                            let is_free = self.input.content_drag.is_none()
                                && target.is_none_or(|target| !self.is_control(target));
                            self.input.scene_hold = raw_hit
                                .filter(|_| is_free)
                                .and_then(|hit| self.hold_scene(hit, point[0]));
                            if let Some(t) = target {
                                self.input.capture = Some((pointer, t));
                                self.set_active_chain(t.panel, true);
                            }
                        }
                    }
                    if matches!(event, PointerEvent::Up(_)) {
                        let was_scroll_drag = self.input.scroll_drag.is_some();
                        self.input.content_drag = None;
                        let released = self.release_capture();
                        if !was_scroll_drag && released == target {
                            if let Some(t) = target {
                                if let Some(dd_idx) =
                                    self.dropdowns.iter().position(|d| d.button == t.panel)
                                {
                                    let next_open = !self.dropdowns[dd_idx].open;
                                    self.set_dropdown_open(dd_idx, next_open);
                                } else if let Some((dd_idx, opt_idx)) =
                                    self.dropdowns.iter().enumerate().find_map(|(di, d)| {
                                        d.open
                                            .then(|| {
                                                d.options
                                                    .iter()
                                                    .position(|&o| o == t.panel)
                                                    .map(|oi| (di, oi))
                                            })
                                            .flatten()
                                    })
                                {
                                    self.select_dropdown_index(dd_idx, opt_idx);
                                    self.input.last_dropdown_pick = Some(t.panel);
                                }
                            }
                            activated = target;
                        }
                        if matches!(pointer, Pointer::Touch(_)) {
                            self.input.pointer = None;
                        }
                    }
                }
            }
        }
        self.follow_hover(work);
        activated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentId, Viewport};
    use heatel::panorama::{Layout, Panel as XmlPanel, StyleInclude, parse_css};

    #[test]
    fn active_chain_only_restyles_ancestors_matching_ancestor_active_rules() {
        let css = r#"
            #Root { width: 1280px; height: 720px; }
            #Wrap { width: 400px; height: 400px; }
            #Btn { width: 100px; height: 40px; background-color: #202020ff; }
            #Btn:active { background-color: #00ff00ff; }
            #Scroll { x: 200px; width: 40px; height: 200px; }
            VerticalScrollBar:active .ScrollThumb { background-color: #ff0000ff; }
            .ScrollThumb { width: 40px; height: 60px; background-color: #404040ff; }
        "#;
        let sheet = parse_css(css).unwrap();
        let vp = Viewport::new(1280, 720).unwrap();
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "a.css".into(),
            }],
            root: Some(XmlPanel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![
                    XmlPanel {
                        kind: "Panel".into(),
                        id: Some("Wrap".into()),
                        children: vec![XmlPanel {
                            kind: "Button".into(),
                            id: Some("Btn".into()),
                            ..XmlPanel::default()
                        }],
                        ..XmlPanel::default()
                    },
                    XmlPanel {
                        kind: "VerticalScrollBar".into(),
                        id: Some("Scroll".into()),
                        children: vec![XmlPanel {
                            kind: "Panel".into(),
                            id: Some("Thumb".into()),
                            classes: vec!["ScrollThumb".into()],
                            ..XmlPanel::default()
                        }],
                        ..XmlPanel::default()
                    },
                ],
                ..XmlPanel::default()
            }),
            ..Layout::default()
        };
        let mut ui = Ui::from_styles(DocumentId::new(7).unwrap(), vp, layout, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui.flush();
        let root = ui.root();
        let wrap = ui.resolve(root, "Wrap").unwrap();
        let btn = ui.resolve(root, "Btn").unwrap();
        let scroll = ui.resolve(root, "Scroll").unwrap();
        let thumb = ui.resolve(root, "Thumb").unwrap();

        assert!(!ui.css.matches_ancestor_active(ui.panel(root).unwrap()));
        assert!(!ui.css.matches_ancestor_active(ui.panel(wrap).unwrap()));
        assert!(!ui.css.matches_ancestor_active(ui.panel(btn).unwrap()));
        assert!(ui.css.matches_ancestor_active(ui.panel(scroll).unwrap()));

        // Direct set_active_chain check before flush: only #Btn is marked dirty, never #Root/#Wrap.
        ui.set_active_chain(btn, true);
        assert!(ui.nodes[btn.index()].own_dirty);
        assert!(!ui.nodes[wrap.index()].own_dirty);
        assert!(!ui.nodes[root.index()].own_dirty);
        ui.set_active_chain(btn, false);
        ui.flush();

        // Direct set_active_chain on #Thumb marks #Scroll (matches VerticalScrollBar:active), not #Root.
        ui.set_active_chain(thumb, true);
        assert!(ui.nodes[scroll.index()].own_dirty);
        assert!(!ui.nodes[root.index()].own_dirty);
        ui.set_active_chain(thumb, false);
        ui.flush();

        // Full pointer Down/Up end-to-end restyling verification.
        let btn_pt = [LayoutUnit::px(10), LayoutUnit::px(10)];
        ui.pointer(UiTime::ZERO, Pointer::Mouse, PointerEvent::Down(btn_pt))
            .unwrap();
        assert_eq!(
            ui.panel(btn).unwrap().style.background,
            Some([0, 255, 0, 255])
        );
        ui.pointer(UiTime::ZERO, Pointer::Mouse, PointerEvent::Up(btn_pt))
            .unwrap();

        let thumb_pt = [LayoutUnit::px(210), LayoutUnit::px(20)];
        ui.pointer(UiTime::ZERO, Pointer::Mouse, PointerEvent::Down(thumb_pt))
            .unwrap();
        assert_eq!(
            ui.panel(thumb).unwrap().style.background,
            Some([255, 0, 0, 255])
        );
    }

    /// A list of 300 pixels in a box of 100, itself in a page of 1000 pixels in 400.
    fn scrolled_page(bar: &str) -> (Ui, PanelId, PanelId) {
        let css = format!(
            "#Root {{ width: 1280px; height: 720px; }}
             #Page {{ width: 600px; height: 400px; flow-children: down; overflow: squish scroll; }}
             #Box {{ width: 300px; height: 100px; flow-children: down; overflow: squish scroll; }}
             #List {{ width: 200px; height: 300px; }}
             #Rest {{ width: 200px; height: 900px; }}
             VerticalScrollBar {{ width: 10px; height: 100%; horizontal-align: right;
                 layout-position: fixed; {bar} }}"
        );
        let panel = |id: &str, children| XmlPanel {
            kind: "Panel".into(),
            id: Some(id.into()),
            children,
            ..XmlPanel::default()
        };
        let contents = panel("Box", vec![panel("List", vec![])]);
        let page = panel("Page", vec![contents, panel("Rest", vec![])]);
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "scroll.css".into(),
            }],
            root: Some(panel("Root", vec![page])),
            ..Layout::default()
        };
        let sheet = parse_css(&css).unwrap();
        let document = DocumentId::new(8).unwrap();
        let viewport = Viewport::new(1920, 1080).unwrap();
        let mut ui = Ui::from_styles(document, viewport, layout, |_| Ok(sheet.clone())).unwrap();
        ui.flush();
        let [page, contents] = ["Page", "Box"].map(|id| ui.resolve(ui.root(), id).unwrap());
        (ui, page, contents)
    }

    fn send(ui: &mut Ui, event: fn([LayoutUnit; 2]) -> PointerEvent, [x, y]: [i32; 2]) {
        let point = [LayoutUnit::px(x), LayoutUnit::px(y)];
        ui.pointer(UiTime::ZERO, Pointer::Mouse, event(point))
            .unwrap();
    }

    fn scrolled(ui: &Ui, panel: PanelId) -> i32 {
        ui.panel(panel).unwrap().geometry.scroll[1].raw() / 64
    }

    #[test]
    fn the_wheel_scrolls_what_is_under_the_pointer_and_then_what_is_around_it() {
        let (mut ui, page, contents) = scrolled_page("");
        send(&mut ui, PointerEvent::Move, [50, 50]);
        let mut seen = Vec::new();
        for _ in 0..4 {
            assert!(ui.wheel(-1));
            ui.flush();
            seen.push([scrolled(&ui, contents), scrolled(&ui, page)]);
        }
        assert_eq!(seen, [[72, 0], [144, 0], [200, 0], [200, 72]]);
        // The list has gone up, and what is under the pointer now is the page.
        for _ in 0..2 {
            assert!(ui.wheel(50));
            ui.flush();
        }
        assert_eq!(
            [scrolled(&ui, contents), scrolled(&ui, page)],
            [0, 0],
            "and back"
        );
    }

    #[test]
    fn the_wheel_is_left_to_others_where_nothing_scrolls() {
        let (mut ui, page, contents) = scrolled_page("");
        assert!(!ui.wheel(-1), "the pointer is nowhere");
        send(&mut ui, PointerEvent::Move, [900, 600]);
        assert!(!ui.wheel(-1), "the pointer is beside the page");
        ui.flush();
        assert_eq!([scrolled(&ui, contents), scrolled(&ui, page)], [0, 0]);
    }

    #[test]
    fn contents_without_a_scroll_bar_move_with_the_pointer_that_holds_them() {
        let (mut ui, _, contents) = scrolled_page("opacity: 0;");
        send(&mut ui, PointerEvent::Down, [50, 90]);
        send(&mut ui, PointerEvent::Move, [50, 40]);
        ui.flush();
        assert_eq!(scrolled(&ui, contents), 50);
        send(&mut ui, PointerEvent::Move, [50, -500]);
        ui.flush();
        assert_eq!(scrolled(&ui, contents), 200, "no further than to the end");
        send(&mut ui, PointerEvent::Up, [50, 60]);
        send(&mut ui, PointerEvent::Move, [50, 90]);
        ui.flush();
        assert_eq!(scrolled(&ui, contents), 200, "nothing holds them any more");
    }

    #[test]
    fn contents_with_a_scroll_bar_do_not_move_with_the_pointer() {
        let (mut ui, page, contents) = scrolled_page("opacity: 1;");
        send(&mut ui, PointerEvent::Down, [50, 90]);
        send(&mut ui, PointerEvent::Move, [50, 40]);
        ui.flush();
        assert_eq!([scrolled(&ui, contents), scrolled(&ui, page)], [0, 0]);
    }
}
