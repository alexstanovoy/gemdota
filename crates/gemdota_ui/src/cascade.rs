use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use heatel::panorama::{
    self, Combinator, CompoundSelector, Declaration, MAX_LAYOUT_DEPTH, MAX_RULES, PseudoClass,
    Selector, Stylesheet,
};

use crate::{
    Error, LayoutUnit, Length, Panel, Style, Transform, geometry::div_round, motion::Sequence,
};

/// Typed per-panel layout placement overrides applied cleanly in the CSS cascade without
/// runtime CSS string formatting or parsing (used for combine-tree links, world healthbar
/// anchors, and the RTS drag-selection marquee).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelPlacement {
    pub margin_left: Option<LayoutUnit>,
    pub margin_right: Option<LayoutUnit>,
    pub margin_top: Option<LayoutUnit>,
    pub width: Option<LayoutUnit>,
    pub width_fill: Option<crate::Ratio>,
    pub width_percent: Option<crate::Ratio>,
    pub height: Option<LayoutUnit>,
    /// Planar Z rotation in binary angles (65536 = 1 full turn).
    pub rotate_z: Option<i32>,
    /// Drawn this much larger about the middle, without a new layout.
    pub scale: Option<crate::Ratio>,
    pub opacity: Option<crate::Ratio>,
}

impl PanelPlacement {
    /// Convert hundredths of a degree (e.g. `4500` = `45.00°`) to binary angles (`65536 = 360°`).
    #[must_use]
    pub fn rotate_z_hundredths_deg(deg100: i32) -> i32 {
        div_round(i64::from(deg100) * 65536, 36000)
    }

    fn apply(&self, style: &mut Style) {
        if let Some(left) = self.margin_left {
            style.layout.margin[3] = Length::Px(left);
        }
        if let Some(right) = self.margin_right {
            style.layout.margin[1] = Length::Px(right);
        }
        if let Some(top) = self.margin_top {
            style.layout.margin[0] = Length::Px(top);
        }
        if let Some(width) = self.width {
            style.layout.size[0] = Length::Px(width);
        }
        if let Some(weight) = self.width_fill {
            style.layout.size[0] = Length::Fill(weight);
        }
        if let Some(percent) = self.width_percent {
            style.layout.size[0] = Length::Percent(percent);
        }
        if let Some(height) = self.height {
            style.layout.size[1] = Length::Px(height);
        }
        if let Some(rot) = self.rotate_z {
            style.transform = Transform {
                rotation: rot,
                ..Transform::default()
            };
        }
        if let Some(scale) = self.scale {
            style.pre_scale = scale;
        }
        if let Some(opacity) = self.opacity {
            style.opacity = opacity;
        }
    }
}

type Defines = BTreeMap<String, String>;

struct Property {
    name: Arc<str>,
    value: Arc<str>,
    important: bool,
}

#[derive(Default)]
pub(crate) struct Block {
    props: Vec<Property>,
    pub(crate) placement: PanelPlacement,
    pub(crate) scroll_axes: [bool; 2],
}

impl Block {
    fn compile(
        declarations: &[Declaration],
        defines: &Defines,
        unsupported: &mut BTreeSet<String>,
    ) -> Result<Self, Error> {
        let mut props = Vec::with_capacity(declarations.len());
        let mut scroll_axes = [false; 2];
        for d in declarations {
            let important = d.value.strip_suffix("!important");
            let value = expand(important.unwrap_or(&d.value).trim(), defines)?;
            if !Style::is_supported_property(&d.property) {
                unsupported.insert(d.property.clone());
            }
            if d.property == "overflow" {
                let axes = crate::style::overflow_scroll_axes(&value);
                scroll_axes[0] |= axes[0];
                scroll_axes[1] |= axes[1];
            }
            props.push(Property {
                name: d.property.as_str().into(),
                value: value.into(),
                important: important.is_some(),
            });
        }
        Ok(Self {
            props,
            placement: PanelPlacement::default(),
            scroll_axes,
        })
    }

    fn apply(&self, style: &mut Style, important: bool) {
        for prop in &self.props {
            if prop.important == important {
                style.apply(&prop.name, &prop.value);
            }
        }
        if !important {
            self.placement.apply(style);
        }
    }

    pub(crate) fn image_paths(&self, out: &mut BTreeSet<String>) {
        for prop in &self.props {
            if matches!(prop.name.as_ref(), "background-image" | "opacity-mask")
                && let Some(path) = crate::draw::url(&prop.value).filter(|p| !p.is_empty())
            {
                out.insert(crate::image::normalize_image_key(path));
            }
        }
    }
}

/// A bounded set of sheets inherited from enclosing VXML documents (up to 512 sheets).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scope([u64; 8]);

impl Scope {
    pub fn include(&mut self, other: Self) {
        for (set, more) in self.0.iter_mut().zip(other.0) {
            *set |= more;
        }
    }
    fn has(self, key: usize) -> bool {
        self.0[key / 64] & (1 << (key % 64)) != 0
    }
}

struct Rule {
    sheet: usize,
    selector: Selector,
    specificity: (u32, u32, u32),
    block: usize,
}

#[derive(Default)]
pub(crate) struct Cascade {
    pub scopes: Vec<Scope>,
    sequences: BTreeMap<String, Vec<(usize, Arc<Sequence>)>>,
    pub images: BTreeMap<String, [u16; 2]>,
    pub unsupported_properties: BTreeSet<String>,
    defines: Defines,
    blocks: Vec<Block>,
    rules: Vec<Rule>,
    ids: BTreeMap<String, Vec<usize>>,
    classes: BTreeMap<String, Vec<usize>>,
    tags: BTreeMap<String, Vec<usize>>,
    any: Vec<usize>,
    scratch: Vec<usize>,
    has_active: bool,
    ancestor_active_ids: BTreeSet<String>,
    ancestor_active_classes: BTreeSet<String>,
    ancestor_active_tags: BTreeSet<String>,
    ancestor_active_any: bool,
    scroll_rules: Vec<usize>,
}

impl Cascade {
    pub fn load(
        document: &crate::Document,
        mut read: impl FnMut(&str) -> Result<Arc<Stylesheet>, Error>,
    ) -> Result<Self, Error> {
        let mut css = Self::default();
        let mut loaded = BTreeMap::new();
        for layout in std::iter::once(&document.layout).chain(&document.widgets) {
            let mut scope = Scope::default();
            for include in &layout.styles {
                scope.include(css.import(&include.path, &mut read, &mut loaded, 0)?);
            }
            css.scopes.push(scope);
        }
        // Stable order preserves document order across selectors with equal specificity.
        css.rules.sort_by_key(|rule| rule.specificity);
        for (index, rule) in css.rules.iter().enumerate() {
            if css.blocks[rule.block].scroll_axes != [false, false] {
                css.scroll_rules.push(index);
            }
            for seg in &rule.selector.segments {
                index_classes(&mut css.classes, &seg.compound);
            }
            if let Some((last, ancestors)) = rule.selector.segments.split_last() {
                if compound_uses_active(&last.compound) {
                    css.has_active = true;
                }
                for seg in ancestors {
                    if compound_uses_active(&seg.compound) {
                        css.has_active = true;
                        let c = &seg.compound;
                        if let Some(id) = &c.id {
                            css.ancestor_active_ids.insert(id.to_ascii_lowercase());
                        } else if let Some(class) = c.classes.first() {
                            css.ancestor_active_classes.insert(class.clone());
                        } else if let Some(tag) = &c.tag {
                            css.ancestor_active_tags.insert(tag.to_ascii_lowercase());
                        } else {
                            css.ancestor_active_any = true;
                        }
                    }
                }
            }
            let Some(last) = rule.selector.segments.last() else {
                continue;
            };
            let c = &last.compound;
            let bucket = if let Some(id) = &c.id {
                css.ids.entry(id.to_ascii_lowercase()).or_default()
            } else if let Some(class) = c.classes.first() {
                css.classes.entry(class.clone()).or_default()
            } else if let Some(tag) = &c.tag {
                css.tags.entry(tag.to_ascii_lowercase()).or_default()
            } else {
                &mut css.any
            };
            bucket.push(index);
        }
        Ok(css)
    }

    fn import(
        &mut self,
        raw: &str,
        read: &mut impl FnMut(&str) -> Result<Arc<Stylesheet>, Error>,
        loaded: &mut BTreeMap<String, Scope>,
        depth: usize,
    ) -> Result<Scope, Error> {
        let path = style_path(raw)?;
        if let Some(scope) = loaded.get(&path) {
            return Ok(*scope);
        }
        if depth >= 32 || loaded.len() >= 512 {
            return Err(Error::Limit("stylesheet imports"));
        }
        let key = loaded.len();
        let mut scope = Scope::default();
        scope.0[key / 64] = 1 << (key % 64);
        loaded.insert(path.clone(), scope);
        let sheet = read(&path)?;
        for nested in &sheet.imports {
            scope.include(self.import(nested, read, loaded, depth + 1)?);
        }
        for image in &sheet.images {
            if image.width != 0 && image.height != 0 {
                let key = crate::image::normalize_image_key(&image.path);
                self.images
                    .entry(key)
                    .or_insert([image.width, image.height]);
            }
        }
        for def in &sheet.defines {
            self.defines.insert(def.name.clone(), def.value.clone());
        }
        for animation in &sheet.keyframes {
            let mut sequence = Sequence::default();
            for stop in &animation.stops {
                let block = Block::compile(
                    &stop.declarations,
                    &self.defines,
                    &mut self.unsupported_properties,
                )?;
                let mut style = Style::default();
                block.apply(&mut style, false);
                block.apply(&mut style, true);
                sequence.push(&stop.offset, &style);
            }
            sequence.sort();
            self.sequences
                .entry(animation.name.trim_matches(['\'', '"']).to_owned())
                .or_default()
                .push((key, Arc::new(sequence)));
        }
        for rule in &sheet.rules {
            if self.rules.len() + rule.selectors.len() > MAX_RULES {
                return Err(Error::Limit("CSS selectors"));
            }
            let block = self.blocks.len();
            self.blocks.push(Block::compile(
                &rule.declarations,
                &self.defines,
                &mut self.unsupported_properties,
            )?);
            for selector in &rule.selectors {
                let specificity = selector.specificity();
                self.rules.push(Rule {
                    sheet: key,
                    selector: selector.clone(),
                    specificity,
                    block,
                });
            }
        }
        loaded.insert(path, scope);
        Ok(scope)
    }

    pub fn inline(&mut self, style: Option<&str>) -> Result<Block, Error> {
        let Some(style) = style else {
            return Ok(Block::default());
        };
        let sheet = panorama::parse_css(&format!("Panel {{ {style} }}"))?;
        let Some(rule) = sheet.rules.first() else {
            return Ok(Block::default());
        };
        Block::compile(
            &rule.declarations,
            &self.defines,
            &mut self.unsupported_properties,
        )
    }

    pub fn sequence(&self, name: &str, scope: Scope) -> Option<&Arc<Sequence>> {
        self.sequences
            .get(name.trim_matches(['\'', '"']))?
            .iter()
            .rev()
            .find(|(sheet, _)| scope.has(*sheet))
            .map(|(_, seq)| seq)
    }

    pub fn has_class(&self, name: &str) -> bool {
        self.classes.contains_key(name)
    }

    pub(crate) fn block_image_paths(&self, out: &mut BTreeSet<String>) {
        for block in &self.blocks {
            block.image_paths(out);
        }
    }

    pub fn has_active(&self) -> bool {
        self.has_active
    }

    /// True per axis `[x, y]` if `inline` or any matching rule in `rows[i]`'s scope
    /// declares `overflow: ... scroll` on that axis.
    pub(crate) fn may_scroll(&self, rows: &[Panel], i: usize, inline: &Block) -> [bool; 2] {
        let mut axes = inline.scroll_axes;
        if axes == [true, true] || self.scroll_rules.is_empty() {
            return axes;
        }
        let row = &rows[i];
        let subject = Subject {
            tag: &row.tag,
            name: row.name.as_ref(),
            classes: &row.classes,
            state: row.state,
        };
        let mut ancestors = [0; MAX_LAYOUT_DEPTH];
        let mut depth = 0;
        let mut next = row.parent;
        while depth < MAX_LAYOUT_DEPTH
            && let Some(parent) = next
        {
            ancestors[depth] = parent.index();
            depth += 1;
            next = rows[parent.index()].parent;
        }
        let ancestors = &ancestors[..depth];
        for &k in &self.scroll_rules {
            let rule = &self.rules[k];
            if row.scope.has(rule.sheet) && matches(&rule.selector, rows, subject, ancestors) {
                let b = self.blocks[rule.block].scroll_axes;
                axes[0] |= b[0];
                axes[1] |= b[1];
                if axes == [true, true] {
                    break;
                }
            }
        }
        axes
    }

    /// True iff any ancestor-`:active` selector compound in loaded stylesheets could match `panel`.
    pub fn matches_ancestor_active(&self, panel: &Panel) -> bool {
        if self.ancestor_active_any {
            return true;
        }
        if panel.name.as_ref().is_some_and(|name| {
            self.ancestor_active_ids
                .contains(&name.to_ascii_lowercase())
        }) {
            return true;
        }
        if panel
            .classes
            .iter()
            .any(|class| self.ancestor_active_classes.contains(class))
        {
            return true;
        }
        self.ancestor_active_tags.contains(&panel.tag)
    }

    fn matching(
        &mut self,
        rows: &[Panel],
        node: Subject<'_>,
        parent: Option<crate::PanelId>,
        scope: Scope,
    ) {
        let mut ancestors = [0; MAX_LAYOUT_DEPTH];
        let mut depth = 0;
        let mut next = parent;
        while depth < MAX_LAYOUT_DEPTH
            && let Some(parent) = next
        {
            ancestors[depth] = parent.index();
            depth += 1;
            next = rows[parent.index()].parent;
        }
        let ancestors = &ancestors[..depth];
        let scratch = &mut self.scratch;
        scratch.clear();
        scratch.extend_from_slice(&self.any);
        if let Some(bucket) = node
            .name
            .and_then(|n| self.ids.get(&n.to_ascii_lowercase()))
        {
            scratch.extend_from_slice(bucket);
        }
        for class in node.classes {
            if let Some(bucket) = self.classes.get(class) {
                scratch.extend_from_slice(bucket);
            }
        }
        if let Some(bucket) = self.tags.get(node.tag) {
            scratch.extend_from_slice(bucket);
        }
        scratch.retain(|&k| {
            scope.has(self.rules[k].sheet)
                && matches(&self.rules[k].selector, rows, node, ancestors)
        });
        scratch.sort_unstable();
    }

    /// The style of a piece of a label within `tag`, as in `<b>` or `<span class="Hot">`.
    pub fn inline_text(
        &mut self,
        rows: &[Panel],
        i: usize,
        tag: &str,
        classes: &[String],
        inherited: &crate::TextStyle,
    ) -> crate::TextStyle {
        let label = &rows[i];
        self.matching(
            rows,
            Subject {
                tag,
                name: None,
                classes,
                state: label.state,
            },
            Some(label.id),
            label.scope,
        );
        let mut style = Style::default();
        style.text.clone_from(inherited);
        self.apply(&mut style, &Block::default());
        style.text
    }

    pub fn compute(
        &mut self,
        rows: &[Panel],
        i: usize,
        inline: &Block,
        previous: &mut Vec<usize>,
        force: bool,
    ) -> Option<Style> {
        let node = &rows[i];
        self.matching(rows, node.into(), node.parent, node.scope);
        let scratch = &self.scratch;
        if !force && previous == scratch {
            return None;
        }
        previous.clone_from(scratch);
        let mut style = Style::default();
        match node.kind.as_str() {
            "Label" | "ToggleButton" | "DOTASettingsCheckbox" | "RadioButton" => {
                style.layout.flow = crate::Flow::Right;
            }
            "DropDown" | "DOTASettingsEnumDropDown" => {
                style.layout.overflow = [crate::Overflow::Clip; 2];
            }
            "DropDownMenu" => {
                style.layout.flow = crate::Flow::Down;
                style.z_index = 1000;
            }
            "DOTAHotkey" if node.classes.iter().any(|c| c == "Hidden") => {
                style.layout.visibility = crate::Visibility::Collapse;
            }
            _ => {}
        }
        let mut scale = style.scale;
        if let Some(id) = node.parent {
            let parent = id.index();
            style.text.clone_from(&rows[parent].style.text);
            scale = rows[parent].style.scale;
            if node.kind == "Label"
                && matches!(
                    rows[parent].kind.as_str(),
                    "DropDown" | "DOTASettingsEnumDropDown"
                )
            {
                style.text.wrap = false;
            }
        }
        self.apply(&mut style, inline);
        style.scale_lengths(scale);
        Some(style)
    }

    fn apply(&self, style: &mut Style, inline: &Block) {
        for important in [false, true] {
            for &k in &self.scratch {
                self.blocks[self.rules[k].block].apply(style, important);
            }
            inline.apply(style, important);
        }
    }
}

#[derive(Clone, Copy)]
struct Subject<'a> {
    tag: &'a str,
    name: Option<&'a String>,
    classes: &'a [String],
    state: crate::State,
}

impl<'a> From<&'a Panel> for Subject<'a> {
    fn from(p: &'a Panel) -> Self {
        Self {
            tag: &p.tag,
            name: p.name.as_ref(),
            classes: &p.classes,
            state: p.state,
        }
    }
}

pub(crate) fn style_path(raw: &str) -> Result<String, Error> {
    let path = raw
        .strip_prefix("s2r://")
        .or_else(|| raw.strip_prefix("file://"))
        .unwrap_or(raw);
    if path.starts_with('/')
        || path.contains(['\\', ':'])
        || path.split('/').any(|s| matches!(s, ".." | "." | ""))
    {
        return Err(Error::InvalidPath(raw.into()));
    }
    let path =
        path.replacen("{styles}/", "panorama/styles/", 1)
            .replacen("{resources}/", "panorama/", 1);
    Ok(if let Some(p) = path.strip_suffix(".css") {
        format!("{p}.vcss_c")
    } else if path.ends_with(".vcss") {
        format!("{path}_c")
    } else {
        path
    })
}

fn compound_uses_active(compound: &CompoundSelector) -> bool {
    compound.pseudos.iter().any(|pseudo| match pseudo {
        PseudoClass::Active => true,
        PseudoClass::Not(inner) => compound_uses_active(inner),
        _ => false,
    })
}

fn index_classes(index: &mut BTreeMap<String, Vec<usize>>, compound: &CompoundSelector) {
    for name in &compound.classes {
        index.entry(name.clone()).or_default();
    }
    for pseudo in &compound.pseudos {
        if let PseudoClass::Not(inner) = pseudo {
            index_classes(index, inner);
        }
    }
}

/// Bit 0 is the immediate parent. Keep all matches so an earlier child
/// combinator can still select a more distant ancestor of the same class.
fn matches(selector: &Selector, rows: &[Panel], node: Subject<'_>, ancestors: &[usize]) -> bool {
    let Some((mut right, left)) = selector.segments.split_last() else {
        return false;
    };
    if !compound_matches(&right.compound, node) {
        return false;
    }
    let mut allowed = 1u128;
    for seg in left.iter().rev() {
        if right.combinator != Some(Combinator::Child) {
            allowed |= allowed.wrapping_neg();
        }
        let mut matched = 0;
        while allowed != 0 {
            let n = allowed.trailing_zeros() as usize;
            if n >= ancestors.len() {
                break;
            }
            allowed &= allowed - 1;
            if compound_matches(&seg.compound, (&rows[ancestors[n]]).into()) {
                matched |= 1u128 << n;
            }
        }
        if matched == 0 {
            return false;
        }
        allowed = matched << 1;
        right = seg;
    }
    true
}

fn compound_matches(c: &CompoundSelector, p: Subject<'_>) -> bool {
    let s = p.state;
    c.id.as_ref()
        .is_none_or(|id| p.name.is_some_and(|n| n.eq_ignore_ascii_case(id)))
        && c.tag
            .as_ref()
            .is_none_or(|tag| p.tag.eq_ignore_ascii_case(tag))
        && c.classes.iter().all(|class| p.classes.contains(class))
        && c.pseudos.iter().all(|pseudo| match pseudo {
            PseudoClass::Hover => s.hovered,
            PseudoClass::Active => s.active,
            PseudoClass::Selected => s.selected,
            PseudoClass::Disabled => s.disabled,
            PseudoClass::Enabled => !s.disabled,
            PseudoClass::Focus => s.focused,
            PseudoClass::DescendantFocus => s.descendant_focus,
            PseudoClass::ParentDisabled => s.parent_disabled,
            PseudoClass::Not(inner) => !compound_matches(inner, p),
            // A subject does not know its place among its siblings yet.
            PseudoClass::NthChild { .. } => false,
            PseudoClass::Other(key) => key == "activationdisabled" && s.disabled,
        })
}

// @define names can occur inside function arguments, but never in quoted
// resources, colour literals or as a substring of another identifier.
fn expand(raw: &str, defines: &Defines) -> Result<String, Error> {
    const MAX: usize = 64 * 1024;
    if raw.len() > MAX {
        return Err(Error::Limit("CSS value"));
    }
    let mut value = raw.to_owned();
    for _ in 0..16 {
        let mut out = String::with_capacity(value.len());
        let mut tail = value.as_str();
        let mut changed = false;
        let mut quote = None;
        let mut escaped = false;
        while let Some(first) = tail.chars().next() {
            if quote.is_none() && (first.is_ascii_alphanumeric() || matches!(first, '_' | '-')) {
                let n = tail
                    .bytes()
                    .take_while(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    .count();
                let (word, rest) = tail.split_at(n);
                if !out.ends_with('#')
                    && !rest.starts_with('(')
                    && let Some(replacement) = defines.get(word)
                {
                    if replacement.len() > MAX - out.len() {
                        return Err(Error::Limit("expanded CSS value"));
                    }
                    out.push_str(replacement);
                    changed = true;
                } else {
                    out.push_str(word);
                }
                tail = rest;
            } else {
                if escaped {
                    escaped = false;
                } else if quote == Some(first) {
                    quote = None;
                } else if first == '\\' {
                    escaped = true;
                } else if quote.is_none() && matches!(first, '\'' | '"') {
                    quote = Some(first);
                }
                out.push(first);
                tail = &tail[first.len_utf8()..];
            }
            if out.len() > MAX {
                return Err(Error::Limit("expanded CSS value"));
            }
        }
        if !changed || out == value {
            return Ok(out);
        }
        value = out;
    }
    Err(Error::Limit("cyclic CSS defines"))
}
