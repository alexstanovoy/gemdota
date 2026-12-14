use crate::{
    Affine, Align, Error, Flow, LayoutStyle, LayoutUnit as U, Length, Overflow, PanelId, Ratio,
    Rect, Ui, Viewport, Visibility, Work,
};

type Pair = [U; 2];
const ZERO: Pair = [U::ZERO; 2];

/// Resolved in viewport-relative layout units. `clip` is the intersection of
/// clipping ancestors and the safe viewport. A node may extend past it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometry {
    pub rect: Rect,
    pub transform: Affine,
    pub radius: U,
    pub radii: [U; 4],
    pub clip_parent: Option<PanelId>,
    pub clip: Rect,
    pub content_box: Rect,
    pub mask_panel: Option<PanelId>,
    pub opacity: Ratio,
    pub visible: bool,
    pub hittable: bool,
    pub scroll: Pair,
    pub content: Pair,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Edges {
    before: Pair,
    after: Pair,
}

impl Edges {
    fn resolve(values: [Length; 4], basis: Pair, border: [U; 4]) -> Self {
        let edge = |i: usize| values[i].resolve(basis[1 - i % 2]) + border[i];
        Self {
            before: [edge(3), edge(0)],
            after: [edge(1), edge(2)],
        }
    }
    fn total(self, a: usize) -> U {
        self.before[a] + self.after[a]
    }
    fn inside(self, size: Pair) -> Pair {
        std::array::from_fn(|a| (size[a] - self.total(a)).max(U::ZERO))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Constraints {
    room: Pair,
    squish: [bool; 2],
    share: Option<(usize, U)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    transform: Affine,
    clip_parent: Option<PanelId>,
    mask_panel: Option<PanelId>,
    origin: Pair,
    clip: Rect,
    opacity: Ratio,
    visible: bool,
    hit: bool,
}

#[derive(Default)]
pub(crate) struct Cache {
    measured: Option<Constraints>,
    arranged: Option<Placement>,
    margin: Edges,
    inset: Edges,
    size: Pair,
    scroll: Pair,
}

fn clips(o: Overflow) -> bool {
    matches!(o, Overflow::Scroll | Overflow::Clip)
}

impl Geometry {
    pub fn bounds(self) -> Rect {
        self.transform.bounds(self.rect)
    }

    fn contains(self, point: Pair, axes: [bool; 2]) -> bool {
        let Some(local) = self.transform.unmap(point) else {
            return false;
        };
        let rect = self.rect;
        if (0..2).any(|a| axes[a] && (local[a] < rect.origin[a] || local[a] >= rect.end(a))) {
            return false;
        }
        if self.radii == [U::ZERO; 4] || axes != [true; 2] {
            return true;
        }
        let cx = rect.origin[0] + rect.size[0].scaled(1, 2);
        let cy = rect.origin[1] + rect.size[1].scaled(1, 2);
        let corner = match (local[0] >= cx, local[1] >= cy) {
            (false, false) => 0,
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
        };
        let r = self.radii[corner];
        if r == U::ZERO {
            return true;
        }
        let distance = |a: usize| {
            let lo = rect.origin[a] + r;
            let hi = rect.end(a) - r;
            let d = (lo - local[a]).max(local[a] - hi).max(U::ZERO);
            i64::from(d.raw()).pow(2)
        };
        distance(0) + distance(1) <= i64::from(r.raw()).pow(2)
    }
}

impl Cache {
    fn extent(&self, axis: usize) -> U {
        (self.size[axis] + self.margin.total(axis)).max(U::ZERO)
    }
}

impl Flow {
    fn axis(self) -> usize {
        usize::from(matches!(self, Self::Down | Self::Up | Self::DownWrap))
    }
    fn wraps(self) -> bool {
        matches!(self, Self::RightWrap | Self::DownWrap)
    }
    fn reverse(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

impl Ui {
    /// Every panel is present, including currently hidden panels. Traverse
    /// forward for drawing, backward for hits.
    pub fn paint_order(&self) -> &[PanelId] {
        &self.order
    }
    pub fn changed(&self) -> &[PanelId] {
        &self.changed
    }
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    pub fn resize(&mut self, viewport: Viewport) {
        if self.viewport != viewport {
            self.viewport = viewport;
            self.invalidate(0, true);
        }
    }

    pub fn set_scroll(&mut self, id: PanelId, scroll: Pair) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.nodes[i].cache.scroll != scroll {
            self.nodes[i].cache.scroll = scroll;
            self.invalidate(i, false);
        }
        Ok(())
    }

    pub fn hit_test(&self, point: Pair) -> Option<PanelId> {
        self.order.iter().rev().copied().find(|id| {
            let g = self.rows[id.index()].geometry;
            if !g.hittable || !g.clip.contains(point) || !g.contains(point, [true; 2]) {
                return false;
            }
            let mut next = g.clip_parent;
            while let Some(parent) = next {
                let row = &self.rows[parent.index()];
                if !row
                    .geometry
                    .contains(point, row.style.layout.overflow.map(clips))
                {
                    return false;
                }
                next = row.geometry.clip_parent;
            }
            true
        })
    }

    /// A fit parent may change size, and any parent may reposition siblings.
    /// Child constraints and placement keys stop propagation into unchanged branches.
    pub(crate) fn invalidate(&mut self, mut i: usize, measure: bool) {
        loop {
            let cache = &mut self.nodes[i].cache;
            cache.arranged = None;
            if measure {
                cache.measured = None;
            }
            let Some(parent) = self.rows[i].parent else {
                break;
            };
            i = parent.index();
        }
    }

    /// A fixed label can update in place. For fit-children ancestors the
    /// previous constraint may itself have been set by this label, so also
    /// compare the natural size before deciding to reuse it.
    pub(crate) fn text_changed(&mut self, i: usize, work: &mut Work) {
        self.nodes[i].shape_key = None;
        let cache = &self.nodes[i].cache;
        let (Some(query), Some(placement)) = (cache.measured, cache.arranged) else {
            self.rows[i].label = None;
            self.invalidate(i, true);
            return;
        };
        let previous = cache.size;
        let natural = self.rows[i].label.as_ref().map(|label| label.size);
        self.nodes[i].cache.measured = None;
        self.measure(i, query, work);
        let row = &self.rows[i];
        let next = row.label.as_ref().map(|label| label.size);
        let unchanged = (0..2).all(|axis| {
            !matches!(row.style.layout.size[axis], Length::Fit)
                || natural.map(|v| v[axis]) == next.map(|v| v[axis])
        });
        if unchanged && previous == self.nodes[i].cache.size {
            self.nodes[i].cache.arranged = Some(placement);
        } else if let Some(parent) = self.rows[i].parent {
            self.invalidate(parent.index(), true);
        }
    }

    pub(crate) fn layout(&mut self, work: &mut Work) {
        if self.order_dirty {
            self.order.clear();
            let mut stack = vec![0usize];
            while let Some(i) = stack.pop() {
                self.order.push(self.rows[i].id);
                let start = stack.len();
                stack.extend_from_slice(&self.nodes[i].children);
                stack[start..]
                    .sort_unstable_by_key(|&j| std::cmp::Reverse((self.rows[j].style.z_index, j)));
            }
            self.order_dirty = false;
            self.order_revision = self.order_revision.wrapping_add(1);
        }
        if self.nodes[0].cache.arranged.is_some() {
            return;
        }
        if let Some((_, _, id, _)) = self.tooltip_anchor {
            self.invalidate(id.index(), false);
        }
        let bounds = self.viewport.bounds();
        self.measure(
            0,
            Constraints {
                room: bounds.size,
                squish: [true; 2],
                share: None,
            },
            work,
        );
        let origin = self.offset(0, bounds.size);
        self.arrange(
            0,
            Placement {
                origin,
                transform: Affine::default(),
                clip_parent: None,
                mask_panel: None,
                clip: bounds,
                opacity: Ratio::ONE,
                visible: true,
                hit: true,
            },
            work,
        );
    }

    fn measure(&mut self, i: usize, query: Constraints, work: &mut Work) {
        if self.nodes[i].cache.measured == Some(query) {
            return;
        }
        work.measured += 1;
        let l = self.rows[i].style.layout;
        let margin = Edges::resolve(l.margin, query.room, [U::ZERO; 4]);
        let inset = Edges::resolve(l.padding, query.room, l.border);
        let limit = margin.inside(query.room);
        let clamp = |a: usize, v: U| {
            let basis = query.room[a];
            let max = l.max[a].absolute(basis).unwrap_or(U::from_raw(i32::MAX));
            let mut value = v.min(max).max(l.min[a].resolve(basis)).max(U::ZERO);
            if query.squish[a] {
                value = value.min(limit[a]);
            }
            value
        };
        let mut size = [None; 2];
        for a in 0..2 {
            let value = match l.size[a] {
                Length::Fill(_) => Some(
                    query
                        .share
                        .filter(|&(axis, _)| a == axis)
                        .map_or(limit[a], |(_, v)| v),
                ),
                len => len.absolute(query.room[a]),
            };
            size[a] = value.map(|v| clamp(a, v));
        }
        for a in 0..2 {
            let relative = match l.size[a] {
                Length::Width(f) => size[0].map(|v| f.apply(v)),
                Length::Height(f) => size[1].map(|v| f.apply(v)),
                _ => None,
            };
            if let Some(v) = relative {
                size[a] = Some(clamp(a, v));
            }
        }
        let available = std::array::from_fn(|a| size[a].unwrap_or_else(|| clamp(a, limit[a])));
        let room = inset.inside(available);
        let resolved = if l.visibility == Visibility::Collapse {
            ZERO
        } else if self.rows[i].text.is_some() || self.rows[i].label.is_some() {
            let fit = self.measure_label(i, room, size[0].is_some(), work);
            std::array::from_fn(|a| size[a].unwrap_or_else(|| clamp(a, fit[a] + inset.total(a))))
        } else if let [Some(w), Some(h)] = size {
            [w, h]
        } else if let Some([w, h]) = self.rows[i]
            .image
            .as_ref()
            .and_then(|asset| asset.size(self.rows[i].style.scale))
        {
            let width = if size[1].is_some() {
                room[1].scaled(w.raw(), h.raw())
            } else {
                w.min(room[0]).min(room[1].scaled(w.raw(), h.raw()))
            };
            let height = if size[0].is_some() {
                room[0].scaled(h.raw(), w.raw())
            } else {
                width.scaled(h.raw(), w.raw())
            };
            [
                size[0].unwrap_or_else(|| clamp(0, width + inset.total(0))),
                size[1].unwrap_or_else(|| clamp(1, height + inset.total(1))),
            ]
        } else {
            self.measure_children(i, room, work);
            let fit = self.content_size(i, room, size.map(|x| x.is_none()));
            std::array::from_fn(|a| size[a].unwrap_or_else(|| clamp(a, fit[a] + inset.total(a))))
        };
        let cache = &mut self.nodes[i].cache;
        cache.measured = Some(query);
        cache.arranged = None;
        cache.size = resolved;
        cache.margin = margin;
        cache.inset = inset;
    }

    /// Measure non-filling children first. Allocate the remainder by cumulative
    /// weight so rounded shares add up to exactly the available width or height.
    fn measure_children(&mut self, i: usize, room: Pair, work: &mut Work) {
        let l = self.rows[i].style.layout;
        let axis = l.flow.axis();
        let count = self.nodes[i].children.len();
        let mut query = Constraints {
            room,
            squish: l.overflow.map(|o| o == Overflow::Squish),
            share: None,
        };
        let mut occupied = U::ZERO;
        let mut weight = 0i64;
        for n in 0..count {
            let child = self.nodes[i].children[n];
            let child_style = self.rows[child].style.layout;
            if child_style.visibility == Visibility::Collapse {
                continue;
            }
            if let Some(f) = fill(l.flow, child_style) {
                let margin = Edges::resolve(child_style.margin, room, [U::ZERO; 4]);
                occupied += margin.total(axis);
                weight += i64::from(f.raw());
                continue;
            }
            self.measure(child, query, work);
            if !child_style.ignore_flow {
                occupied += self.nodes[child].cache.extent(axis);
            }
        }
        if weight == 0 {
            return;
        }
        let free = (room[axis] - occupied).max(U::ZERO);
        let mut cumulative = 0i64;
        let mut previous = U::ZERO;
        for n in 0..count {
            let child = self.nodes[i].children[n];
            let Some(f) = fill(l.flow, self.rows[child].style.layout) else {
                continue;
            };
            cumulative += i64::from(f.raw());
            let numerator = i128::from(free.raw()) * i128::from(cumulative);
            let end =
                U::from_raw(((numerator + i128::from(weight / 2)) / i128::from(weight)) as i32);
            query.share = Some((axis, end - previous));
            self.measure(child, query, work);
            previous = end;
        }
    }

    fn content_size(&self, i: usize, room: Pair, fitting: [bool; 2]) -> Pair {
        let flow = self.rows[i].style.layout.flow;
        let a = flow.axis();
        let b = 1 - a;
        let mut line = Line::default();
        let mut free = ZERO;
        let mut fills = [false; 2];
        for &child in &self.nodes[i].children {
            let l = self.rows[child].style.layout;
            if l.visibility == Visibility::Collapse {
                continue;
            }
            let cache = &self.nodes[child].cache;
            // A percentage waits for intrinsic siblings. A full-size wrapper
            // with no intrinsic extent inherits its containing constraint.
            // Internal CircularProgressBar _BG/_FG pieces fill their host
            // instead of expanding an unsized CircularProgressBar.
            if flow == Flow::None && self.rows[i].kind != "CircularProgressBar" {
                for axis in 0..2 {
                    fills[axis] |= fitting[axis] && l.size[axis] == Length::Percent(Ratio::ONE);
                }
            }
            let extent = |axis: usize| {
                if fitting[axis] && matches!(l.size[axis], Length::Percent(_)) {
                    cache.margin.total(axis).max(U::ZERO)
                } else {
                    cache.extent(axis)
                }
            };
            if flow == Flow::None || l.ignore_flow {
                free[a] = free[a].max(extent(a));
                free[b] = free[b].max(extent(b));
            } else {
                line.push(extent(a), extent(b), flow.wraps().then_some(room[a]));
                if fitting[a] && fill(flow, l).is_some() {
                    free[a] = room[a];
                }
            }
        }
        free[a] = free[a].max(line.longest);
        free[b] = free[b].max(line.top + line.height);
        for axis in 0..2 {
            if fills[axis] && free[axis] == U::ZERO {
                free[axis] = room[axis];
            }
        }
        free
    }

    fn arrange(&mut self, i: usize, placement: Placement, work: &mut Work) {
        if self.nodes[i].cache.arranged == Some(placement) {
            return;
        }
        work.arranged += 1;
        self.nodes[i].cache.arranged = Some(placement);
        let row = &self.rows[i];
        let l = row.style.layout;
        let cache = &self.nodes[i].cache;
        let rect = Rect {
            origin: placement.origin,
            size: cache.size,
        };
        let transform = placement.transform.compose(&row.style, rect);
        let short = rect.size[0].min(rect.size[1]);
        let half = short.scaled(1, 2);
        let radii = row.style.radii.map(|r| {
            r.scaled(row.style.scale[0])
                .resolve(short)
                .clamp(U::ZERO, half)
        });
        let radius = radii[0];
        let inset = cache.inset;
        let room = inset.inside(rect.size);
        let opacity = placement.opacity.product(row.style.opacity);
        let visible =
            placement.visible && l.visibility == Visibility::Visible && opacity > Ratio::ZERO;
        let hit = placement.hit && visible && !row.state.disabled && self.nodes[i].accepts_pointer;
        let active_mask = if row.style.opacity_mask.is_some() {
            Some(row.id)
        } else {
            placement.mask_panel
        };
        self.measure_children(i, room, work);
        let content = self.content_size(i, room, [false; 2]);
        let mut clip = placement.clip;
        let mut clip_parent = placement.clip_parent;
        let mut scroll = ZERO;
        for a in 0..2 {
            if clips(l.overflow[a]) {
                clip_parent = Some(self.rows[i].id);
                let clipped = clip.intersect(transform.bounds(rect));
                clip.origin[a] = clipped.origin[a];
                clip.size[a] = clipped.size[a];
            }
            if l.overflow[a] == Overflow::Scroll {
                scroll[a] = self.nodes[i].cache.scroll[a]
                    .clamp(U::ZERO, (content[a] - room[a]).max(U::ZERO));
            }
        }
        let geometry = Geometry {
            rect,
            transform,
            radius,
            radii,
            clip_parent: placement.clip_parent,
            clip: placement.clip,
            content_box: Rect {
                origin: std::array::from_fn(|a| rect.origin[a] + inset.before[a]),
                size: room,
            },
            mask_panel: active_mask,
            opacity,
            visible,
            hittable: hit && self.nodes[i].hit,
            scroll,
            content,
        };
        self.publish_geometry(i, geometry);
        let origin = std::array::from_fn(|a| rect.origin[a] + inset.before[a] - scroll[a]);
        let next = Placement {
            transform,
            clip_parent,
            mask_panel: active_mask,
            origin,
            clip,
            opacity,
            visible,
            hit: hit && self.nodes[i].hit_children,
        };
        self.position_children(i, room, next, work);
    }

    fn publish_geometry(&mut self, i: usize, geometry: Geometry) {
        if self.rows[i].geometry != geometry {
            self.rows[i].geometry = geometry;
            self.changed.push(self.rows[i].id);
        }
    }

    fn offset(&self, i: usize, room: Pair) -> Pair {
        let l = self.rows[i].style.layout;
        let cache = &self.nodes[i].cache;
        std::array::from_fn(|a| {
            let remaining = room[a] - cache.size[a] - cache.margin.total(a);
            cache.margin.before[a] + aligned(l.align[a], remaining) + l.offset[a].resolve(room[a])
        })
    }

    fn position_children(&mut self, i: usize, room: Pair, base: Placement, work: &mut Work) {
        let flow = self.rows[i].style.layout.flow;
        let a = flow.axis();
        let b = 1 - a;
        let mut line = Line::default();
        let (packed, mut cursors) = self.flow_cursors(i, flow, room[a]);
        for n in 0..self.nodes[i].children.len() {
            let j = self.nodes[i].children[n];
            let l = self.rows[j].style.layout;
            if l.visibility == Visibility::Collapse {
                self.collapse(j);
                continue;
            }
            if self.rows[i].kind == "ProgressBar" {
                let value = self.rows[i].value;
                let split = value.unwrap_or_default().apply(room[0]);
                let right = self.rows[j].classes.iter().any(|s| s == "ProgressBarRight");
                if right || self.rows[j].classes.iter().any(|s| s == "ProgressBarLeft") {
                    let mut origin = base.origin;
                    if right {
                        origin[0] += split;
                    }
                    let width = if value.is_none() {
                        U::ZERO
                    } else if right {
                        room[0] - split
                    } else {
                        split
                    };
                    let cache = &mut self.nodes[j].cache;
                    if cache.size != [width, room[1]] {
                        cache.size = [width, room[1]];
                        cache.arranged = None;
                    }
                    self.arrange(j, Placement { origin, ..base }, work);
                    continue;
                }
            }
            if self.rows[i].kind == "CircularProgressBar"
                && self.rows[j]
                    .classes
                    .iter()
                    .any(|s| s == "CircularProgressBarFG")
            {
                let target = Some(self.rows[i].value.unwrap_or(Ratio::ZERO));
                if self.rows[j].value != target {
                    self.rows[j].value = target;
                    self.changed.push(self.rows[j].id);
                }
            }
            if matches!(self.rows[i].kind.as_str(), "Slider" | "SlottedSlider")
                && self.rows[i].classes.iter().any(|s| s == "HorizontalSlider")
            {
                let split = self.rows[i].value.unwrap_or_default().apply(room[0]);
                match self.rows[j].name.as_deref() {
                    Some("SliderTrackProgress") => {
                        let h = self.nodes[j].cache.size[1].max(U::ZERO);
                        let y = base.origin[1] + (room[1] - h).scaled(1, 2);
                        let cache = &mut self.nodes[j].cache;
                        if cache.size != [split, h] {
                            cache.size = [split, h];
                            cache.arranged = None;
                        }
                        self.arrange(
                            j,
                            Placement {
                                origin: [base.origin[0], y],
                                ..base
                            },
                            work,
                        );
                        continue;
                    }
                    Some("SliderThumb") => {
                        let thumb_w = self.nodes[j].cache.size[0];
                        let thumb_h = self.nodes[j].cache.size[1];
                        let max_x = (room[0] - thumb_w).max(U::ZERO);
                        let x =
                            base.origin[0] + (split - thumb_w.scaled(1, 2)).clamp(U::ZERO, max_x);
                        let y = base.origin[1] + (room[1] - thumb_h).scaled(1, 2);
                        self.arrange(
                            j,
                            Placement {
                                origin: [x, y],
                                ..base
                            },
                            work,
                        );
                        continue;
                    }
                    _ => {}
                }
            }
            let cache = &self.nodes[j].cache;
            let origin = if l.fixed_position {
                let bounds = self.viewport.bounds();
                let off = self.offset(j, bounds.size);
                std::array::from_fn(|axis| bounds.origin[axis] + off[axis])
            } else {
                let mut offset = self.offset(j, room);
                if flow != Flow::None && !l.ignore_flow {
                    let advance = cache.extent(a);
                    let delta = |axis: usize| {
                        cache.margin.before[axis] + l.offset[axis].resolve(room[axis])
                    };
                    if flow.wraps() {
                        let [x, y] = line.push(advance, cache.extent(b), Some(room[a]));
                        offset[a] = x + delta(a);
                        offset[b] = y + delta(b);
                    } else if flow.reverse() {
                        cursors[0] -= advance;
                        offset[a] = cursors[0] + delta(a);
                    } else {
                        let group = if n < packed { 0 } else { l.align[a] as usize };
                        offset[a] = cursors[group] + delta(a);
                        cursors[group] += advance;
                    }
                }
                std::array::from_fn(|axis| base.origin[axis] + offset[axis])
            };
            let mut child = Placement { origin, ..base };
            if let Some((window, target, arrow, side)) = self.tooltip_anchor {
                if j == window.index() {
                    let anchor = self.rows[target.index()].geometry;
                    child.visible &= anchor.visible;
                    child.origin =
                        tooltip_origin(self.viewport.bounds(), anchor.bounds(), cache.size, side);
                } else if j == arrow.index() {
                    let axis = usize::from(matches!(
                        side,
                        crate::hud::Edge::Left | crate::hud::Edge::Right
                    ));
                    let anchor = self.rows[target.index()].geometry.bounds();
                    let centered =
                        anchor.origin[axis] + (anchor.size[axis] - cache.size[axis]).scaled(1, 2);
                    let start = base.origin[axis] + cache.margin.before[axis];
                    let end = base.origin[axis] + room[axis]
                        - cache.size[axis]
                        - cache.margin.after[axis];
                    child.origin[axis] = centered.clamp(start, end.max(start));
                }
            }
            self.arrange(j, child, work);
        }
    }

    fn collapse(&mut self, i: usize) {
        if self.nodes[i].cache.arranged.is_none() && self.rows[i].geometry == Geometry::default() {
            return;
        }
        for j in i..self.nodes[i].end {
            self.nodes[j].cache.arranged = None;
            self.publish_geometry(j, Geometry::default());
        }
    }

    /// A start-aligned child keeps all preceding siblings in sequence.
    fn flow_cursors(&self, i: usize, flow: Flow, room: U) -> (usize, [U; 3]) {
        let a = flow.axis();
        if flow.reverse() {
            return (usize::MAX, [room; 3]);
        }
        let mut lengths = [U::ZERO; 3];
        if flow == Flow::None || flow.wraps() || room <= self.rows[i].geometry.content[a] {
            return (usize::MAX, lengths);
        }
        let mut packed = 0;
        for (n, &j) in self.nodes[i].children.iter().enumerate().rev() {
            let l = self.rows[j].style.layout;
            if l.visibility == Visibility::Collapse || l.ignore_flow {
                continue;
            }
            if l.align[a] == Align::Start {
                packed = n + 1;
                break;
            }
            lengths[l.align[a] as usize] += self.nodes[j].cache.extent(a);
        }
        (
            packed,
            [U::ZERO, (room - lengths[1]).scaled(1, 2), room - lengths[2]],
        )
    }
}

fn aligned(align: Align, free: U) -> U {
    match align {
        Align::Start => U::ZERO,
        Align::Center => free.scaled(1, 2),
        Align::End => free,
    }
}

fn fill(flow: Flow, child: LayoutStyle) -> Option<Ratio> {
    if flow == Flow::None
        || flow.wraps()
        || child.ignore_flow
        || child.visibility == Visibility::Collapse
    {
        return None;
    }
    if let Length::Fill(weight) = child.size[flow.axis()]
        && weight > Ratio::ZERO
    {
        Some(weight)
    } else {
        None
    }
}

#[derive(Default)]
struct Line {
    cursor: U,
    top: U,
    height: U,
    longest: U,
}

impl Line {
    fn push(&mut self, width: U, height: U, wrap: Option<U>) -> Pair {
        if self.cursor > U::ZERO && wrap.is_some_and(|room| self.cursor + width > room) {
            self.top += self.height;
            self.cursor = U::ZERO;
            self.height = U::ZERO;
        }
        let start = [self.cursor, self.top];
        self.cursor += width;
        self.height = self.height.max(height);
        self.longest = self.longest.max(self.cursor);
        start
    }
}

fn tooltip_origin(view: Rect, anchor: Rect, size: Pair, side: crate::hud::Edge) -> Pair {
    use crate::hud::Edge;
    let mut point: Pair =
        std::array::from_fn(|a| anchor.origin[a] + (anchor.size[a] - size[a]).scaled(1, 2));
    match side {
        Edge::Right => point[0] = anchor.end(0),
        Edge::Left => point[0] = anchor.origin[0] - size[0],
        Edge::Above => point[1] = anchor.origin[1] - size[1],
        Edge::Below => point[1] = anchor.end(1),
    }
    std::array::from_fn(|a| point[a].clamp(U::ZERO, (view.size[a] - size[a]).max(U::ZERO)))
}
