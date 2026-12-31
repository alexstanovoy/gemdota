use crate::{
    Affine, Align, Error, Flow, LayoutStyle, LayoutUnit as U, Length, Overflow, PanelId, Ratio,
    Rect, Ui, Viewport, Visibility, Work, filters::Filters,
};
use gemdota_gpu_types::overlay::BlendMode;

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
    pub filters: Filters,
    pub blend: BlendMode,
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
    /// Per-axis squish budget when parent `overflow[a] == Overflow::Squish`.
    /// For sequential non-wrapping flow containers, the flow axis holds remaining
    /// space `(room[axis] - occupied).max(0)` while `room` keeps the parent `%` basis.
    squish: [Option<U>; 2],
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
    filters: Filters,
    blend: BlendMode,
    /// Whether a panel around is blurred with all that is in it.
    is_blurred: bool,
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
    /// True when axis `a` depended on `query.squish[a]` (either `size[a]` was `Fit`
    /// or `clamp` actually reduced the resolved size to the squish cap).
    squish_used: [bool; 2],
    /// Whether this panel's own size on axis `a` is bounded (fixed/percent/fill/max
    /// or constrained by parent squish), so `overflow: squish` applies to its children.
    bounded: [bool; 2],
    /// Intrinsic measured text width (including padding/border, clamped to min/max) for Label panels.
    text_width: Option<U>,
}

pub(crate) fn clip_axes(overflow: [Overflow; 2], rounded: bool) -> [bool; 2] {
    overflow.map(|o| {
        matches!(o, Overflow::Scroll | Overflow::Clip) || (rounded && o != Overflow::NoClip)
    })
}

impl Geometry {
    pub fn bounds(self) -> Rect {
        self.transform.bounds(self.rect)
    }

    /// All that `Ui::hit_test` asks of a panel: whether the panel itself takes the point, whether it
    /// lets its contents take it, and what else has to let them.
    fn catch(self, point: Pair, overflow: [Overflow; 2]) -> (bool, bool, Option<PanelId>) {
        (
            self.takes(point),
            self.lets(point, overflow),
            self.clip_parent,
        )
    }

    fn takes(self, point: Pair) -> bool {
        self.hittable && self.clip.contains(point) && self.contains(point, [true; 2])
    }

    fn lets(self, point: Pair, overflow: [Overflow; 2]) -> bool {
        let is_rounded = self.radii != [U::ZERO; 4];
        self.contains(point, clip_axes(overflow, is_rounded))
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
            // Border insets and text follow the device pixel size, which can change while the
            // design-space constraints that key the measurement cache stay the same.
            for i in 0..self.rows.len() {
                let row = &self.rows[i];
                if row.style.layout.border != [U::ZERO; 4] || row.text.is_some() {
                    self.invalidate(i, true);
                }
            }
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
            let geometry = self.rows[id.index()].geometry;
            if !geometry.takes(point) {
                return false;
            }
            let mut next = geometry.clip_parent;
            while let Some(parent) = next {
                let row = &self.rows[parent.index()];
                if !row.geometry.lets(point, row.style.layout.overflow) {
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
            let mut keyed: Vec<(i32, usize, usize)> = Vec::new();
            while let Some(i) = stack.pop() {
                self.order.push(self.rows[i].id);
                keyed.clear();
                keyed.extend(
                    self.nodes[i]
                        .children
                        .iter()
                        .enumerate()
                        .map(|(pos, &j)| (self.rows[j].style.z_index, pos, j)),
                );
                keyed.sort_unstable_by_key(|&(z, pos, _)| std::cmp::Reverse((z, pos)));
                stack.extend(keyed.iter().map(|&(_, _, j)| j));
            }
            self.order_dirty = false;
            self.input.is_hit_stale = true;
            self.order_revision = self.order_revision.wrapping_add(1);
        }
        if self.nodes[0].cache.arranged.is_some() {
            return;
        }
        if let Some((_, _, id, _)) = self.tooltip_anchor {
            self.invalidate(id.index(), false);
        }
        let open_menus: Vec<usize> = self
            .dropdowns
            .iter()
            .filter(|d| d.open)
            .map(|d| d.menu.index())
            .collect();
        for menu_idx in open_menus {
            self.invalidate(menu_idx, false);
        }
        let bounds = self.viewport.bounds();
        self.measure(
            0,
            Constraints {
                room: bounds.size,
                squish: [Some(bounds.size[0]), Some(bounds.size[1])],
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
                filters: Filters::NONE,
                blend: BlendMode::Normal,
                is_blurred: false,
                visible: true,
                hit: true,
            },
            work,
        );
    }

    fn measure(&mut self, i: usize, query: Constraints, work: &mut Work) {
        if let Some(prev) = self.nodes[i].cache.measured
            && prev.room == query.room
            && prev.share == query.share
            && (0..2).all(|a| {
                prev.squish[a] == query.squish[a]
                    || (!self.nodes[i].cache.squish_used[a]
                        && query.squish[a]
                            .is_none_or(|budget| self.nodes[i].cache.extent(a) <= budget))
            })
        {
            return;
        }
        work.measured += 1;
        let l = self.rows[i].style.layout;
        let margin = Edges::resolve(l.margin, query.room, [U::ZERO; 4]);
        let border = l.border.map(|width| self.viewport.stroke_extent(width));
        let inset = Edges::resolve(l.padding, query.room, border);
        let limit = margin.inside(query.room);
        let mut squish_used = [false; 2];
        let mut clamp = |a: usize, v: U| {
            let basis = query.room[a];
            let min = l.min[a].resolve(basis).max(U::ZERO);
            let max = l.max[a].absolute(basis).unwrap_or(U::from_raw(i32::MAX));
            // What squeezes its children does so below their least size as well: the statistics beside
            // the portrait ask for more than there is, and end where the portrait does.
            let mut value = v.min(max).max(min);
            if let Some(budget) = query.squish[a] {
                let cap = (budget - margin.total(a)).max(U::ZERO);
                if cap < value {
                    value = cap;
                    squish_used[a] = true;
                }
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
                Length::Width(f) => size[0].map(|v| (0, f, f.apply(v))),
                Length::Height(f) => size[1].map(|v| (1, f, f.apply(v))),
                _ => None,
            };
            if let Some((source_axis, factor, v)) = relative {
                let max = l.max[a]
                    .absolute(query.room[a])
                    .unwrap_or(U::from_raw(i32::MAX));
                let squished = query.squish[a]
                    .is_some_and(|budget| (budget - margin.total(a)).max(U::ZERO) < v.min(max));
                let clamped = clamp(a, v);
                size[a] = Some(clamped);
                if clamped < v
                    && squished
                    && matches!(l.size[source_axis], Length::Fill(_))
                    && factor.raw() > 0
                    && size[source_axis].is_some()
                {
                    let adjusted = clamped.scaled(Ratio::ONE.raw(), factor.raw());
                    size[source_axis] = Some(clamp(source_axis, adjusted));
                }
            }
        }
        let bounded: [bool; 2] = std::array::from_fn(|a| {
            size[a].is_some()
                || l.max[a].absolute(query.room[a]).is_some()
                || query.squish[a].is_some()
        });
        self.nodes[i].cache.bounded = bounded;
        let available = std::array::from_fn(|a| size[a].unwrap_or_else(|| clamp(a, limit[a])));
        let room = inset.inside(available);
        let mut text_width = None;
        let resolved = if l.visibility == Visibility::Collapse {
            ZERO
        } else if self.rows[i].text.is_some()
            || self.rows[i].label.is_some()
            || crate::document::is_text_entry_kind(&self.rows[i].kind)
        {
            let least = l.min[0].resolve(query.room[0]) - inset.total(0);
            let least = least.max(U::ZERO);
            let text_fit = self.measure_label(i, room, size[0].is_some(), least, work);
            text_width = Some(clamp(0, text_fit[0] + inset.total(0)));
            if self.nodes[i].children.is_empty() {
                std::array::from_fn(|a| {
                    size[a].unwrap_or_else(|| clamp(a, text_fit[a] + inset.total(a)))
                })
            } else {
                self.measure_children(i, room, work);
                let child_fit = self.content_size(i, room, size.map(|x| x.is_none()));
                std::array::from_fn(|a| {
                    let fit = text_fit[a].max(child_fit[a]);
                    size[a].unwrap_or_else(|| clamp(a, fit + inset.total(a)))
                })
            }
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
        for a in 0..2 {
            if size[a].is_none() && query.squish[a].is_some() {
                squish_used[a] = true;
            }
        }
        let cache = &mut self.nodes[i].cache;
        cache.measured = Some(query);
        cache.arranged = None;
        cache.size = resolved;
        cache.margin = margin;
        cache.inset = inset;
        cache.squish_used = squish_used;
        cache.bounded = bounded;
        cache.text_width = text_width;
    }

    /// Measure non-filling children first. Allocate the remainder by cumulative
    /// weight so rounded shares add up to exactly the available width or height.
    fn measure_children(&mut self, i: usize, room: Pair, work: &mut Work) {
        let l = self.rows[i].style.layout;
        let bounded = self.nodes[i].cache.bounded;
        let axis = l.flow.axis();
        let sequential_squish = l.flow != Flow::None
            && !l.flow.wraps()
            && l.overflow[axis] == Overflow::Squish
            && bounded[axis];
        let count = self.nodes[i].children.len();
        let base_squish: [Option<U>; 2] = std::array::from_fn(|a| {
            (l.overflow[a] == Overflow::Squish && bounded[a]).then_some(room[a])
        });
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
            let mut squish = base_squish;
            if sequential_squish && !child_style.ignore_flow && !child_style.fixed_position {
                squish[axis] = Some((room[axis] - occupied).max(U::ZERO));
            }
            // What lies outside the flow and is larger than its parent, as a glow is, stays so.
            if child_style.ignore_flow {
                for (budget, size) in squish.iter_mut().zip(child_style.size) {
                    *budget = budget
                        .filter(|_| !matches!(size, Length::Percent(share) if share > Ratio::ONE));
                }
            }
            let mut child_room = room;
            if i == 0
                && child_style.size[0] == Length::Fit
                && let Some(button) = self
                    .dropdowns
                    .iter()
                    .find(|d| d.menu == self.rows[child].id)
                    .map(|d| d.button)
            {
                let anchor_w = self.nodes[button.index()].cache.size[0];
                if anchor_w > U::ZERO {
                    child_room[0] = anchor_w;
                }
            }
            let query = Constraints {
                room: child_room,
                squish,
                share: None,
            };
            self.measure(child, query, work);
            if !child_style.ignore_flow && !child_style.fixed_position {
                occupied += self.nodes[child].cache.extent(axis);
            }
        }
        if weight == 0 {
            return;
        }
        let free = (room[axis] - occupied).max(U::ZERO);
        let mut cumulative = 0i64;
        let mut previous = U::ZERO;
        let mut query = Constraints {
            room,
            squish: base_squish,
            share: None,
        };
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
        let mut fill_limit = ZERO;
        let mut has_intrinsic = [false; 2];
        let bounded = self.nodes[i].cache.bounded;
        for &child in &self.nodes[i].children {
            let l = self.rows[child].style.layout;
            if l.visibility == Visibility::Collapse || l.fixed_position {
                continue;
            }
            let cache = &self.nodes[child].cache;
            // A percentage waits for intrinsic siblings. A full-size wrapper
            // with no intrinsic extent inherits its containing constraint (both axes
            // for Flow::None, and horizontal width for a bounded Flow::Down column
            // whose children are all width: 100%).
            // A width: 100% Label inside a Flow::None fit-children host (e.g. DOTAHotkey)
            // centers text inside its host instead of stretching the host to all the room.
            // Internal CircularProgressBar _BG/_FG pieces fill their host
            // instead of expanding an unsized CircularProgressBar.
            let label_fit_w = self.rows[child].kind == "Label"
                && flow == Flow::None
                && fitting[0]
                && matches!(l.size[0], Length::Percent(_));
            if self.rows[i].kind != "CircularProgressBar" {
                for axis in 0..2 {
                    if axis == 0 && label_fit_w {
                        continue;
                    }
                    if (flow == Flow::None || (flow == Flow::Down && axis == 0 && bounded[0]))
                        && fitting[axis]
                        && l.size[axis] == Length::Percent(Ratio::ONE)
                    {
                        fills[axis] = true;
                        fill_limit[axis] = fill_limit[axis].max(cache.extent(axis).min(room[axis]));
                    }
                }
            }
            for axis in 0..2 {
                if !matches!(l.size[axis], Length::Percent(_)) && cache.extent(axis) > U::ZERO {
                    has_intrinsic[axis] = true;
                }
            }
            let extent = |axis: usize| {
                if axis == 0 && label_fit_w {
                    let intrinsic = cache.text_width.unwrap_or(U::ZERO) + cache.margin.total(0);
                    intrinsic.max(U::ZERO).min(cache.extent(0))
                } else if fitting[axis] && matches!(l.size[axis], Length::Percent(_)) {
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
            let expand = if flow == Flow::Down && axis == 0 && bounded[0] {
                !has_intrinsic[axis]
            } else {
                free[axis] == U::ZERO
            };
            if fills[axis] && expand {
                free[axis] = fill_limit[axis];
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
        // The game mirrors a panel on whole pixels. With the minimap on the right the HUD is mirrored,
        // and its middle once more: where that fell between two pixels, it is one to the left.
        let mirrored = row.style.transform.scale.map(|scale| scale < Ratio::ZERO);
        let rect = Rect {
            origin: std::array::from_fn(|a| match placement.origin[a] {
                at if mirrored[a] => self.viewport.nearest_pixels(at),
                at => at,
            }),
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
        let filters = Filters::of(&row.style).within(placement.filters);
        // A panel is mixed with what is under it together with all that it holds.
        let blend = match row.style.blend {
            BlendMode::Normal => placement.blend,
            own => own,
        };
        // What is blurred as one picture is filtered as one too, once it is blurred.
        let is_picture = row.style.blur.is_active() && !placement.is_blurred;
        let visible =
            placement.visible && l.visibility == Visibility::Visible && opacity > Ratio::ZERO;
        let hit = placement.hit && visible && !row.state.disabled && self.nodes[i].accepts_pointer;
        let active_mask = if row.style.opacity_mask.is_some() {
            Some(row.id)
        } else {
            placement.mask_panel
        };
        // The size is settled now, also where it came from what is within, and what takes a share of it
        // stays inside: with its margins, at most as large as all of it, and in a row or a column no
        // larger than what the others leave, which can be nothing.
        self.nodes[i].cache.bounded = [true; 2];
        self.measure_children(i, room, work);
        self.stretch_children(i, room);
        let content = self.content_size(i, room, [false; 2]);
        let mut clip = placement.clip;
        let mut clip_parent = placement.clip_parent;
        let mut scroll = ZERO;
        let axes = clip_axes(l.overflow, radii != [U::ZERO; 4]);
        for a in 0..2 {
            if axes[a] {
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
            filters,
            blend,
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
            filters: if is_picture { Filters::NONE } else { filters },
            blend: if is_picture { BlendMode::Normal } else { blend },
            is_blurred: placement.is_blurred || is_picture,
            visible,
            hit: hit && self.nodes[i].hit_children,
        };
        self.position_children(i, room, next, work);
    }

    /// Across a row or a column whose size is settled, a child that fits what is in it, with a ground
    /// that takes all of it, is as large as the row or the column. So the options of a choice are all
    /// as high as the highest.
    fn stretch_children(&mut self, i: usize, room: Pair) {
        let l = self.rows[i].style.layout;
        let across = 1 - l.flow.axis();
        if l.flow == Flow::None || l.flow.wraps() || l.size[across] != Length::Fit {
            return;
        }
        for n in 0..self.nodes[i].children.len() {
            let child = self.nodes[i].children[n];
            let style = self.rows[child].style.layout;
            let is_ground = |&inner: &usize| {
                let inner = self.rows[inner].style.layout;
                inner.size == [Length::Percent(Ratio::ONE); 2]
                    && inner.visibility == Visibility::Visible
            };
            let fits_a_ground = style.size[across] == Length::Fit
                && style.flow == Flow::None
                && !style.ignore_flow
                && self.nodes[child].children.iter().any(is_ground);
            let cache = &mut self.nodes[child].cache;
            let size = room[across] - cache.margin.total(across);
            if fits_a_ground && cache.size[across] < size {
                cache.size[across] = size;
                cache.arranged = None;
            }
        }
    }

    fn publish_geometry(&mut self, i: usize, geometry: Geometry) {
        let old = std::mem::replace(&mut self.rows[i].geometry, geometry);
        if old == geometry {
            return;
        }
        self.changed.push(self.rows[i].id);
        if let Some(point) = self.pointer_pos()
            && !self.input.is_hit_stale
        {
            let overflow = self.rows[i].style.layout.overflow;
            self.input.is_hit_stale = old.catch(point, overflow) != geometry.catch(point, overflow);
        }
    }

    fn offset(&self, i: usize, room: Pair) -> Pair {
        let l = self.rows[i].style.layout;
        let cache = &self.nodes[i].cache;
        std::array::from_fn(|a| {
            let remaining = room[a] - cache.size[a] - cache.margin.total(a);
            let mut start = aligned(l.align[a], remaining);
            if l.align[a] == Align::Center && self.rows[i].text.is_some() {
                // The game drops half a pixel above letters, and adds it on their left.
                let grid = self.text_grid();
                start = if a == 0 {
                    grid.nearest(start)
                } else {
                    grid.whole(start)
                };
            }
            cache.margin.before[a] + start + l.offset[a].resolve(room[a])
        })
    }

    fn position_children(&mut self, i: usize, room: Pair, base: Placement, work: &mut Work) {
        let parent_layout = self.rows[i].style.layout;
        let parent_geom = self.rows[i].geometry;
        let parent_scroll = parent_geom.scroll;
        let parent_content = parent_geom.content;
        let content_origin: Pair = [
            base.origin[0] + parent_scroll[0],
            base.origin[1] + parent_scroll[1],
        ];
        let flow = parent_layout.flow;
        let a = flow.axis();
        let b = 1 - a;
        let mut line = Line::default();
        let (packed, mut cursors) = self.flow_cursors(i, flow, room[a]);
        let scrollbar_axis = match self.rows[i].kind.as_str() {
            "HorizontalScrollBar" => Some(0usize),
            "VerticalScrollBar" => Some(1usize),
            _ => None,
        };
        for n in 0..self.nodes[i].children.len() {
            let j = self.nodes[i].children[n];
            let l = self.rows[j].style.layout;
            if l.visibility == Visibility::Collapse {
                self.collapse(j);
                continue;
            }
            if let Some(sb_axis) = scrollbar_axis
                && self.rows[j].classes.iter().any(|c| c == "ScrollThumb")
                && let Some(host_slot) = self.rows[i].parent.map(PanelId::index)
            {
                let host_geom = self.rows[host_slot].geometry;
                let host_room = host_geom.content_box.size[sb_axis];
                let host_content = host_geom.content[sb_axis];
                let host_scroll = host_geom.scroll[sb_axis];
                let track_len = room[sb_axis];
                if host_content > host_room && host_room > U::ZERO && track_len > U::ZERO {
                    let cross = 1 - sb_axis;
                    let min_thumb = l.min[sb_axis].resolve(track_len).min(track_len);
                    let raw_len = ((i128::from(track_len.raw()) * i128::from(host_room.raw()))
                        / i128::from(host_content.raw())) as i32;
                    let thumb_len = U::from_raw(raw_len).clamp(min_thumb, track_len);
                    let max_scroll = (host_content - host_room).max(U::from_raw(1));
                    let travel = (track_len - thumb_len).max(U::ZERO);
                    let raw_pos = ((i128::from(travel.raw()) * i128::from(host_scroll.raw())
                        + i128::from(max_scroll.raw()) / 2)
                        / i128::from(max_scroll.raw())) as i32;
                    let thumb_pos = U::from_raw(raw_pos).clamp(U::ZERO, travel);
                    let cross_size = if self.nodes[j].cache.size[cross] > U::ZERO {
                        self.nodes[j].cache.size[cross]
                    } else {
                        room[cross]
                    };
                    let mut next_size = self.nodes[j].cache.size;
                    next_size[sb_axis] = thumb_len;
                    next_size[cross] = cross_size;
                    let cache = &mut self.nodes[j].cache;
                    if cache.size != next_size {
                        cache.size = next_size;
                        cache.arranged = None;
                    }
                    let cross_off = self.offset(j, room)[cross];
                    let mut thumb_origin = base.origin;
                    thumb_origin[sb_axis] = base.origin[sb_axis] + thumb_pos;
                    thumb_origin[cross] = base.origin[cross] + cross_off;
                    self.arrange(
                        j,
                        Placement {
                            origin: thumb_origin,
                            ..base
                        },
                        work,
                    );
                    continue;
                }
            }
            if let Some(child_sb_axis) = match self.rows[j].kind.as_str() {
                "HorizontalScrollBar" => Some(0usize),
                "VerticalScrollBar" => Some(1usize),
                _ => None,
            } {
                let scrolls = parent_layout.overflow[child_sb_axis] == Overflow::Scroll;
                if scrolls && parent_content[child_sb_axis] > room[child_sb_axis] {
                    let off = self.offset(j, room);
                    let origin = std::array::from_fn(|axis| content_origin[axis] + off[axis]);
                    self.nodes[j].cache.arranged = None;
                    self.arrange(j, Placement { origin, ..base }, work);
                    continue;
                }
                if self.nodes[j].synth_scrollbar || scrolls {
                    self.collapse(j);
                    continue;
                }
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
                        // Filmed: the knob goes from edge to edge, and never past them.
                        let way = (room[0] - thumb_w).max(U::ZERO);
                        let x = base.origin[0] + self.rows[i].value.unwrap_or_default().apply(way);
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
            let mut child_size = self.nodes[j].cache.size;
            let child_margin = self.nodes[j].cache.margin;
            let origin = if l.fixed_position {
                let off = self.offset(j, room);
                std::array::from_fn(|axis| content_origin[axis] + off[axis])
            } else {
                let mut offset = self.offset(j, room);
                if flow != Flow::None && !l.ignore_flow {
                    let advance = self.nodes[j].cache.extent(a);
                    let delta = |axis: usize| {
                        child_margin.before[axis] + l.offset[axis].resolve(room[axis])
                    };
                    if flow.wraps() {
                        let [x, y] =
                            line.push(advance, self.nodes[j].cache.extent(b), Some(room[a]));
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
            if i == 0
                && let Some(dd_button) = self
                    .dropdowns
                    .iter()
                    .find(|d| d.menu == self.rows[j].id)
                    .map(|d| d.button)
            {
                let anchor = self.rows[dd_button.index()].geometry;
                child.visible &= anchor.visible;
                let anchor_bounds = anchor.bounds();
                if self.rows[j].style.layout.size[0] == Length::Fit
                    && child_size[0] < anchor_bounds.size[0]
                {
                    child_size[0] = anchor_bounds.size[0];
                    self.nodes[j].cache.size[0] = anchor_bounds.size[0];
                    self.nodes[j].cache.arranged = None;
                }
                child.origin =
                    dropdown_menu_origin(self.viewport.bounds(), anchor_bounds, child_size);
            }
            if let Some((window, target, arrow, side)) = self.tooltip_anchor {
                if j == window.index() {
                    let anchor = self.rows[target.index()].geometry;
                    child.visible &= anchor.visible;
                    let padding = self.rows[j].style.layout.padding;
                    let padding = Edges::resolve(padding, room, [U::ZERO; 4]);
                    let view = self.viewport.bounds();
                    let position = self.rows[target.index()].style.tooltip_body_position;
                    // A share aligns the tooltip with its anchor, and only a length moves it.
                    let shift = position.map_or([U::ZERO; 2], |position| {
                        position.map(|part| part.resolve(U::ZERO))
                    });
                    child.origin =
                        tooltip_origin(view, anchor.bounds(), shift, child_size, padding, side);
                } else if j == arrow.index() {
                    let axis = usize::from(matches!(
                        side,
                        crate::hud::Edge::Left | crate::hud::Edge::Right
                    ));
                    let anchor = self.rows[target.index()].geometry.bounds();
                    let centered =
                        anchor.origin[axis] + (anchor.size[axis] - child_size[axis]).scaled(1, 2);
                    let start = base.origin[axis] + child_margin.before[axis];
                    let end = base.origin[axis] + room[axis]
                        - child_size[axis]
                        - child_margin.after[axis];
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
        if flow == Flow::None || flow.wraps() {
            return (usize::MAX, lengths);
        }
        let mut in_flow_total = U::ZERO;
        for &j in &self.nodes[i].children {
            let l = self.rows[j].style.layout;
            if l.visibility == Visibility::Collapse || l.ignore_flow || l.fixed_position {
                continue;
            }
            in_flow_total += self.nodes[j].cache.extent(a);
        }
        if room <= in_flow_total {
            return (usize::MAX, lengths);
        }
        let mut packed = 0;
        for (n, &j) in self.nodes[i].children.iter().enumerate().rev() {
            let l = self.rows[j].style.layout;
            if l.visibility == Visibility::Collapse || l.ignore_flow || l.fixed_position {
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
        || child.fixed_position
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

/// Where a tooltip stands: beside its anchor, and `shift` to the right of that or below it. With that
/// the styles have a tooltip stand over a part of its anchor.
fn tooltip_origin(
    view: Rect,
    anchor: Rect,
    shift: Pair,
    size: Pair,
    padding: Edges,
    side: crate::hud::Edge,
) -> Pair {
    use crate::hud::Edge;
    // What it shows is in the middle, whatever room its frame leaves around that.
    let mut point: Pair = std::array::from_fn(|a| {
        let frame = padding.after[a] - padding.before[a];
        anchor.origin[a] + (anchor.size[a] - size[a] + frame).scaled(1, 2)
    });
    match side {
        Edge::Right => point[0] = anchor.end(0) + shift[0],
        Edge::Left => point[0] = anchor.origin[0] - size[0] + shift[0],
        Edge::Above => point[1] = anchor.origin[1] - size[1] + shift[1],
        Edge::Below => point[1] = anchor.end(1) + shift[1],
        Edge::Over => {}
    }
    std::array::from_fn(|a| point[a].clamp(U::ZERO, (view.size[a] - size[a]).max(U::ZERO)))
}

fn dropdown_menu_origin(view: Rect, anchor: Rect, size: Pair) -> Pair {
    let x = anchor.origin[0].clamp(view.origin[0], (view.end(0) - size[0]).max(view.origin[0]));
    let below = anchor.end(1);
    let y = if below + size[1] <= view.end(1) || anchor.origin[1] < size[1] {
        below
    } else {
        anchor.origin[1] - size[1]
    };
    let y = y.clamp(view.origin[1], (view.end(1) - size[1]).max(view.origin[1]));
    [x, y]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DocumentId;
    use heatel::panorama::{Layout, Panel as XmlPanel, StyleInclude, parse_css};

    fn mount_css(css: &str, root: XmlPanel) -> Ui {
        let vp = Viewport::new(1920, 1080).unwrap();
        let sheet = parse_css(css).unwrap();
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "layout_test.css".into(),
            }],
            root: Some(root),
            ..Layout::default()
        };
        let mut ui = Ui::from_styles(DocumentId::new(1).unwrap(), vp, layout, |_| {
            Ok(sheet.clone())
        })
        .unwrap();
        ui.flush();
        ui
    }

    fn box_panel(id: &str, children: Vec<XmlPanel>) -> XmlPanel {
        XmlPanel {
            kind: "Panel".into(),
            id: Some(id.into()),
            children,
            ..XmlPanel::default()
        }
    }

    #[test]
    fn flow_right_squish_clamps_trailing_100pct_child_to_remaining_space() {
        let css = r#"
            #Root { width: 1320px; height: 800px; flow-children: right; }
            #Nav { width: 330px; height: 100%; }
            #Body { width: 100%; height: 100%; }
        "#;
        let ui = mount_css(
            css,
            box_panel(
                "Root",
                vec![box_panel("Nav", vec![]), box_panel("Body", vec![])],
            ),
        );
        let nav = ui.panel(ui.resolve(ui.root(), "Nav").unwrap()).unwrap();
        let body = ui.panel(ui.resolve(ui.root(), "Body").unwrap()).unwrap();
        assert_eq!(nav.geometry.rect, Rect::px(0, 0, 330, 800));
        assert_eq!(body.geometry.rect, Rect::px(330, 0, 990, 800));
    }

    /// The glow around the hammer of the neutral items, of which the game (build 7029) shows 172 pixels
    /// of height over a parent of 82.
    #[test]
    fn what_ignores_the_flow_and_is_larger_than_its_parent_is_not_squished() {
        let css = r#"
            #Root { width: 1000px; height: 1000px; }
            #Holder { width: 100px; height: 80px; }
            #Glow { ignore-parent-flow: true; width: 150%; height: 210%;
                horizontal-align: center; vertical-align: center; }
            #Child { width: 150%; height: 210%; }
        "#;
        let holder = box_panel(
            "Holder",
            vec![box_panel("Glow", vec![]), box_panel("Child", vec![])],
        );
        let ui = mount_css(css, box_panel("Root", vec![holder]));
        let place = |name| {
            let id = ui.resolve(ui.root(), name).unwrap();
            ui.panel(id).unwrap().geometry.rect
        };
        assert_eq!(place("Glow"), Rect::px(-25, -44, 150, 168));
        assert_eq!(place("Child"), Rect::px(0, 0, 100, 80));
    }

    /// The styles of a hero in the bar at the top: the shade over the picture ends with it, at 40 pixels.
    #[test]
    fn a_share_of_a_parent_that_fits_its_children_keeps_its_margin_within() {
        let css = r#"
            #Root { width: 66px; height: 165px; overflow: noclip; }
            #Picture { width: 66px; height: 36px; margin-top: 4px; }
            #Shade { width: 100%; height: 100%; margin-top: 4px; }
        "#;
        let place = box_panel(
            "Place",
            vec![box_panel("Picture", vec![]), box_panel("Shade", vec![])],
        );
        let ui = mount_css(css, box_panel("Root", vec![place]));
        let rect = |name| {
            let id = ui.resolve(ui.root(), name).unwrap();
            ui.panel(id).unwrap().geometry.rect
        };
        assert_eq!(rect("Place"), Rect::px(0, 0, 66, 40));
        assert_eq!(rect("Shade"), Rect::px(0, 4, 66, 36));
    }

    #[test]
    fn a_share_of_a_parent_that_fits_its_children_takes_no_more_than_they_leave() {
        let rest = |flow: &str, share: &str| {
            let css = format!(
                "#Root {{ width: 300px; height: 300px; overflow: noclip; }}
                 #Place {{ flow-children: {flow}; }}
                 #Picture {{ width: 100px; height: 60px; }}
                 #Rest {{ {share} }}"
            );
            let place = box_panel(
                "Place",
                vec![box_panel("Picture", vec![]), box_panel("Rest", vec![])],
            );
            let ui = mount_css(&css, box_panel("Root", vec![place]));
            let rect = |name| {
                let id = ui.resolve(ui.root(), name).unwrap();
                ui.panel(id).unwrap().geometry.rect
            };
            assert_eq!(rect("Place"), Rect::px(0, 0, 100, 60), "{flow} {share}");
            rect("Rest")
        };
        let row = Rect::px(100, 0, 0, 20);
        assert_eq!(rest("right", "width: 50%; height: 20px;"), row);
        assert_eq!(rest("right", "width: 100%; height: 20px;"), row);
        let column = Rect::px(0, 60, 20, 0);
        assert_eq!(rest("down", "width: 20px; height: 50%;"), column);
        let whole = Rect::px(0, 0, 100, 60);
        assert_eq!(rest("none", "width: 120%; height: 120%;"), whole);
    }

    /// The styles of the badge of Aghanim and of that of an innate. In the game (build 7029) the first has
    /// its tooltip above it, and that of the second is 25 pixels lower.
    #[test]
    fn a_length_in_the_body_position_has_a_tooltip_stand_over_its_anchor() {
        for (position, top) in [("50% 50%", 40), ("50% 25px", 65)] {
            let css = format!(
                "#Root {{ width: 1920px; height: 1080px; }}
                #Badge {{ x: 800px; y: 200px; width: 40px; height: 40px;
                    tooltip-body-position: {position}; }}
                #Window {{ width: 100px; height: 160px; }}
                #Arrow {{ width: 20px; height: 20px; }}"
            );
            let window = box_panel("Window", vec![box_panel("Arrow", vec![])]);
            let mut ui = mount_css(
                &css,
                box_panel("Root", vec![box_panel("Badge", vec![]), window]),
            );
            let [badge, window, arrow] =
                ["Badge", "Window", "Arrow"].map(|name| ui.resolve(ui.root(), name).unwrap());
            ui.tooltip_anchor = Some((window, badge, arrow, crate::hud::Edge::Above));
            ui.invalidate(window.index(), false);
            ui.flush();
            let seen = ui.panel(window).unwrap().geometry.rect;
            assert_eq!(seen, Rect::px(770, top, 100, 160), "{position}");
        }
    }

    #[test]
    fn flow_down_scroll_does_not_squish_vertical_children() {
        let css = r#"
            #Root { width: 990px; height: 400px; flow-children: down; overflow: squish scroll; }
            #A { width: 1200px; height: 300px; }
            #B { width: 100%; height: 300px; }
        "#;
        let ui = mount_css(
            css,
            box_panel("Root", vec![box_panel("A", vec![]), box_panel("B", vec![])]),
        );
        let root = ui.panel(ui.root()).unwrap();
        let a = ui.panel(ui.resolve(ui.root(), "A").unwrap()).unwrap();
        let b = ui.panel(ui.resolve(ui.root(), "B").unwrap()).unwrap();
        assert_eq!(a.geometry.rect, Rect::px(0, 0, 990, 300));
        assert_eq!(b.geometry.rect, Rect::px(0, 300, 990, 300));
        assert_eq!(root.geometry.content[1], U::px(600));
    }

    #[test]
    fn flow_right_two_50pct_children_keep_equal_halves() {
        let css = r#"
            #Root { width: 400px; height: 100px; flow-children: right; }
            #Left { width: 50%; height: 100%; }
            #Right { width: 50%; height: 100%; }
        "#;
        let ui = mount_css(
            css,
            box_panel(
                "Root",
                vec![box_panel("Left", vec![]), box_panel("Right", vec![])],
            ),
        );
        let left = ui.panel(ui.resolve(ui.root(), "Left").unwrap()).unwrap();
        let right = ui.panel(ui.resolve(ui.root(), "Right").unwrap()).unwrap();
        assert_eq!(left.geometry.rect, Rect::px(0, 0, 200, 100));
        assert_eq!(right.geometry.rect, Rect::px(200, 0, 200, 100));
    }

    #[test]
    fn aspect_locked_fill_child_shrinks_source_axis_under_squish_budget() {
        let css = r#"
            #HeroAbilities { width: 320px; height: 60px; flow-children: right; }
            #A, #B, #C { width: fill-parent-flow(1.0); height: width-percentage(100%); margin-right: 5px; }
        "#;
        let ui = mount_css(
            css,
            box_panel(
                "HeroAbilities",
                vec![
                    box_panel("A", vec![]),
                    box_panel("B", vec![]),
                    box_panel("C", vec![]),
                ],
            ),
        );
        for id in ["A", "B", "C"] {
            let p = ui.panel(ui.resolve(ui.root(), id).unwrap()).unwrap();
            assert_eq!(p.geometry.rect.size, [U::px(60), U::px(60)]);
        }
    }

    #[test]
    fn aspect_locked_explicit_width_with_max_height_keeps_source_width() {
        let css = r#"
            #Root { width: 200px; height: 100px; }
            #BountyButton {
                width: 100%;
                max-width: 60px;
                height: width-percentage(140%);
                max-height: 20px;
            }
        "#;
        let ui = mount_css(
            css,
            box_panel("Root", vec![box_panel("BountyButton", vec![])]),
        );
        let bounty = ui
            .panel(ui.resolve(ui.root(), "BountyButton").unwrap())
            .unwrap();
        assert_eq!(bounty.geometry.rect.size, [U::px(60), U::px(20)]);
    }
}
