//! Layout-owned text patterns. Slot values are inserted once and are never
//! parsed as markup or as additional placeholders.
use std::{borrow::Cow, collections::BTreeMap, fmt::Write, marker::PhantomData, sync::Arc};

use heatel::keyvalues::{decode_text, ordered_localization_table};

use crate::{Case, Error, PanelId, TextStyle, Ui, Work};

const MAX_TEXT_BYTES: usize = 64 * 1024;
pub use gemdota2_wire::locale::COOKED_LOCALE_MAGIC;
use gemdota2_wire::{
    WireError,
    locale::{
        COOKED_LOCALE_HEADER, COOKED_LOCALE_PREFIX, MAX_LOCALE_ENTRIES, encode_cooked_locale,
        read_varint_u32,
    },
};

/// Compact, sorted, flat binary localization table (`GD2LOC\0\x01`) with O(log N) lookup
/// and zero per-entry heap allocations. Lengths are LEB128-varint delta-encoded on disk
/// for tight Zstd compression and expanded once into contiguous `u32` offset tables on open.
pub struct CookedLocale {
    keys_slab: Box<str>,
    vals_slab: Box<str>,
    key_offsets: Box<[u32]>,
    val_offsets: Box<[u32]>,
    count: usize,
}

fn map_wire_err(err: WireError) -> Error {
    match err {
        WireError::Invalid(what) => Error::InvalidBinding(what),
        WireError::Limit(what) => Error::Limit(what),
    }
}

impl CookedLocale {
    /// Parse and validate a `GD2LOC\0\x01` binary localization blob.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < COOKED_LOCALE_HEADER || !bytes.starts_with(COOKED_LOCALE_PREFIX) {
            return Err(Error::InvalidBinding("invalid cooked locale header"));
        }
        if bytes[7] != COOKED_LOCALE_MAGIC[7] {
            return Err(Error::InvalidBinding("unsupported cooked locale version"));
        }
        let u32_at =
            |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().expect("4 bytes"));
        let count = u32_at(8) as usize;
        let keys_len = u32_at(12) as usize;
        let vals_len = u32_at(16) as usize;
        if count > MAX_LOCALE_ENTRIES {
            return Err(Error::Limit("cooked locale entries"));
        }
        // Validate payload bounds BEFORE allocating `key_offsets`/`val_offsets` so a tiny
        // header bomb cannot trigger multi-megabyte transient allocation. Each entry requires at
        // least 2 varint length bytes (1 byte key len + 1 byte val len) plus its slab bytes.
        let payload_len = bytes.len() - COOKED_LOCALE_HEADER;
        let min_bytes = count
            .checked_mul(2)
            .and_then(|v| v.checked_add(keys_len))
            .and_then(|v| v.checked_add(vals_len))
            .ok_or(Error::InvalidBinding("cooked locale offset overflow"))?;
        if min_bytes > payload_len {
            return Err(Error::InvalidBinding("cooked locale truncated payload"));
        }
        let mut pos = COOKED_LOCALE_HEADER;
        let mut key_offsets = Vec::with_capacity(count + 1);
        let mut acc_k = 0u32;
        key_offsets.push(0);
        for _ in 0..count {
            let len = read_varint_u32(bytes, &mut pos).map_err(map_wire_err)?;
            acc_k = acc_k
                .checked_add(len)
                .filter(|&v| v as usize <= keys_len)
                .ok_or(Error::InvalidBinding("cooked locale key offset bounds"))?;
            key_offsets.push(acc_k);
        }
        if acc_k as usize != keys_len {
            return Err(Error::InvalidBinding("cooked locale key slab mismatch"));
        }
        let mut val_offsets = Vec::with_capacity(count + 1);
        let mut acc_v = 0u32;
        val_offsets.push(0);
        for _ in 0..count {
            let len = read_varint_u32(bytes, &mut pos).map_err(map_wire_err)?;
            acc_v = acc_v
                .checked_add(len)
                .filter(|&v| v as usize <= vals_len)
                .ok_or(Error::InvalidBinding("cooked locale val offset bounds"))?;
            val_offsets.push(acc_v);
        }
        if acc_v as usize != vals_len {
            return Err(Error::InvalidBinding("cooked locale val slab mismatch"));
        }
        let vals_pos = pos
            .checked_add(keys_len)
            .ok_or(Error::InvalidBinding("cooked locale offset overflow"))?;
        let total = vals_pos
            .checked_add(vals_len)
            .ok_or(Error::InvalidBinding("cooked locale offset overflow"))?;
        if total != bytes.len() {
            return Err(Error::InvalidBinding("cooked locale length mismatch"));
        }
        let keys_str = std::str::from_utf8(&bytes[pos..vals_pos])
            .map_err(|_| Error::InvalidBinding("cooked locale keys UTF-8"))?;
        let vals_str = std::str::from_utf8(&bytes[vals_pos..total])
            .map_err(|_| Error::InvalidBinding("cooked locale values UTF-8"))?;
        let mut prev_key: Option<&str> = None;
        for i in 0..count {
            let k0 = key_offsets[i] as usize;
            let k1 = key_offsets[i + 1] as usize;
            let v1 = val_offsets[i + 1] as usize;
            if !keys_str.is_char_boundary(k1) || !vals_str.is_char_boundary(v1) {
                return Err(Error::InvalidBinding("cooked locale char boundary"));
            }
            let key = &keys_str[k0..k1];
            if let Some(prev) = prev_key
                && prev >= key
            {
                return Err(Error::InvalidBinding("cooked locale keys unsorted"));
            }
            prev_key = Some(key);
        }
        Ok(Self {
            keys_slab: keys_str.into(),
            vals_slab: vals_str.into(),
            key_offsets: key_offsets.into_boxed_slice(),
            val_offsets: val_offsets.into_boxed_slice(),
            count,
        })
    }

    /// Encode a sorted `BTreeMap` of lowercased keys -> strings into `GD2LOC\0\x01`.
    pub fn encode(entries: &BTreeMap<String, String>) -> Result<Vec<u8>, Error> {
        encode_cooked_locale(entries).map_err(map_wire_err)
    }

    #[inline]
    fn key_at(&self, idx: usize) -> &str {
        let start = self.key_offsets[idx] as usize;
        let end = self.key_offsets[idx + 1] as usize;
        &self.keys_slab[start..end]
    }

    #[inline]
    fn val_at(&self, idx: usize) -> &str {
        let start = self.val_offsets[idx] as usize;
        let end = self.val_offsets[idx + 1] as usize;
        &self.vals_slab[start..end]
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.count
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        let mut lo = 0usize;
        let mut hi = self.count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.key_at(mid).cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(self.val_at(mid)),
            }
        }
        None
    }
}

#[derive(Default)]
pub struct Locale {
    language: String,
    cooked: Vec<Arc<CookedLocale>>,
    entries: BTreeMap<String, String>,
    fallback: Option<Arc<Self>>,
}

impl Locale {
    /// BCP 47 language for shaping. Load fallback tables first.
    pub fn new(language: &str) -> Self {
        Self {
            language: language.to_owned(),
            cooked: Vec::new(),
            entries: ordered_localization_table(include_str!("menu/english.txt")),
            fallback: None,
        }
    }
    pub fn with_fallback(language: &str, fallback: Arc<Self>) -> Self {
        Self {
            language: language.into(),
            cooked: Vec::new(),
            entries: BTreeMap::new(),
            fallback: Some(fallback),
        }
    }
    /// Precedence: in-memory overrides (`entries`: built-in `DotaOSS_*` strings and runtime
    /// `Locale::extend` layers) take priority over cooked binary tables (`cooked`, newest first),
    /// then walk `fallback` locales in order.
    fn lookup(&self, key: &str) -> Option<&str> {
        let mut source = Some(self);
        while let Some(locale) = source {
            if let Some(text) = locale.entries.get(key) {
                return Some(text);
            }
            for table in locale.cooked.iter().rev() {
                if let Some(text) = table.get(key) {
                    return Some(text);
                }
            }
            source = locale.fallback.as_deref();
        }
        None
    }
    pub fn token(&self, name: &str) -> Result<LocKey, Error> {
        let name = name.strip_prefix('#').unwrap_or(name).to_ascii_lowercase();
        if self.lookup(&name).is_some() {
            Ok(LocKey(name.into()))
        } else if self.lookup(&format!("{name}:n")).is_some() {
            Ok(LocKey(format!("{name}:n").into()))
        } else {
            Err(Error::UnknownToken(name))
        }
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    /// Mount a pre-cooked binary `GD2LOC\0\x01` localization table with zero per-entry heap allocs.
    pub fn extend_cooked(&mut self, table: &[u8]) -> Result<(), Error> {
        let parsed = CookedLocale::parse(table)?;
        self.cooked.push(Arc::new(parsed));
        Ok(())
    }

    pub fn extend(&mut self, table: &[u8]) -> Result<(), Error> {
        if table.starts_with(COOKED_LOCALE_PREFIX) {
            return self.extend_cooked(table);
        }
        for (key, mut value) in ordered_localization_table(&decode_text(table)?) {
            // Grammatical gender metadata precedes localized entity names.
            if let Some((gender, _)) = value.strip_prefix("#|").and_then(|s| s.split_once("|#"))
                && gender.bytes().all(|c| c.is_ascii_alphabetic())
            {
                value.drain(..4 + gender.len());
            }
            self.entries.insert(key, value);
        }
        Ok(())
    }

    pub fn get(&self, key: &LocKey) -> Option<&str> {
        self.lookup(key.0.as_ref())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocKey(Arc<str>);

impl LocKey {
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_ref()
    }
}

pub(crate) fn strip_noun_suffix(key: &str) -> &str {
    key.strip_suffix(":n").unwrap_or(key)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayerText(Arc<str>);

impl PlayerText {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn new(text: &str) -> Result<Self, Error> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(Error::Limit("user text"));
        }
        Ok(Self(text.into()))
    }
}

/// A minute on the calendar and the clock of whoever reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalMoment {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiText {
    Token(LocKey),
    Player(PlayerText),
    Number(i32),
    Unsigned(u32),
    Levels(Arc<[u16]>),
    /// Per-level values in tenths of a unit (e.g. `5` -> `"0.5"`, `150` -> `"15"`).
    TenthsLevels(Arc<[u32]>),
    Percentage(i32),
    Fixed {
        millis: i32,
        precision: u8,
    },
    Count {
        current: u16,
        total: u16,
    },
    Signed(i32),
    /// Fixed-point regeneration, one decimal digit including the sign.
    RegenTenths(i32),
    /// Remaining seconds with one decimal digit and trailing `s` (e.g. `23` -> `"2.3s"`).
    SecondsTenths(u16),
    /// Already sampled signed clock seconds, independent of tick rate.
    Clock(i32),
    /// A day as the game writes one, such as `24/12/2025`.
    Date {
        year: u16,
        month: u8,
        day: u8,
    },
    /// A time of the day as the game writes one, such as `21:05`.
    TimeOfDay {
        hour: u8,
        minute: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Integer,
    Date,
    TimeOfDay,
    Duration,
}

impl Kind {
    /// What a slot such as `s:name` or `T:d:name` asks for.
    fn of(slot: &str) -> Option<Self> {
        let mut parts = slot.split(':');
        let first = parts.next()?;
        Some(match (first, parts.next()?) {
            ("s" | "S" | "g", _) => Self::Text,
            ("d" | "i" | "u", _) => Self::Integer,
            // One instant is written as its day here and as its time there.
            ("t" | "T", "s") => Self::Date,
            ("t" | "T", "t") => Self::TimeOfDay,
            ("t" | "T", "d") => Self::Duration,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Field {
    kind: Kind,
    name: Arc<str>,
}

#[derive(Clone, Debug)]
pub struct DialogVar<T> {
    scope: PanelId,
    field: Field,
    value: PhantomData<T>,
}

/// Only ranges with inline styling are stored. Bytes index Panel::text after
/// locale-aware case conversion, matching the shaped glyph cluster indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRun {
    pub bytes: std::ops::Range<usize>,
    pub style: TextStyle,
    pub underline: bool,
    pub link: Option<Arc<str>>,
    pub image: Option<Arc<str>>,
}

/// Cooked ability/item KV special variable (`%name%` -> per-level display strings).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecialValue {
    /// Lowercased variable name matching `%name%` placeholders case-insensitively.
    pub name: Arc<str>,
    /// Per-level formatted numeric strings (1 entry when constant across levels).
    pub levels: Vec<Arc<str>>,
}

impl SpecialValue {
    /// Whether it is what a use costs, which the tooltips tell by icons and not among the values.
    #[must_use]
    pub fn is_cost(&self) -> bool {
        matches!(&*self.name, "abilitymanacost" | "abilitycooldown")
    }
}

enum Part {
    Open(String),
    Close,
    CloseBlock,
    Image(String),
    Literal(String),
    /// Whether the thousands of a number are set apart, as in `1,800`.
    Variable {
        field: Field,
        is_grouped: bool,
    },
    Special(Arc<str>),
}

#[derive(Default)]
pub(crate) struct Binding {
    pub rich: bool,
    pub(crate) native: Option<UiText>,
    pub(crate) token: Option<LocKey>,
    parts: Vec<Part>,
    values: Vec<(Field, UiText)>,
    specials: Vec<SpecialValue>,
    special_level: Option<u16>,
}

impl Binding {
    fn uses(&self, field: &Field) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Variable { field: used, .. } if used == field))
    }

    fn uses_special(&self) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p, Part::Special(_) | Part::Variable { .. }))
    }

    fn pattern(&mut self, source: &str, html: bool) {
        self.parts.clear();
        self.rich = false;
        let mut rest = source;
        if html {
            while let Some((before, tail)) = rest.split_once('<') {
                let Some((tag, after)) = tail.split_once('>') else {
                    break;
                };
                self.rich = true;
                let tag = tag.trim().trim_end_matches('/').trim();
                let [before, after] = around_tag(tag, before, after);
                self.fragments(before, true);
                match tag
                    .split_ascii_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "br" => self.parts.push(Part::Literal("\n".into())),
                    "img" => self.parts.push(Part::Image(tag.into())),
                    "/h1" | "/h2" | "/h3" | "/p" => self.parts.push(Part::CloseBlock),
                    name if name.starts_with('/') => self.parts.push(Part::Close),
                    _ => self.parts.push(Part::Open(tag.into())),
                }
                rest = after;
            }
        }
        self.fragments(rest, html);
    }

    fn fragments(&mut self, source: &str, html: bool) {
        let mut rest = source;
        while let Some((before, start)) = rest.split_once('{') {
            let Some((slot, after)) = start.split_once('}') else {
                break;
            };
            self.literal(before, html);
            if let Some(kind) = Kind::of(slot)
                && let Some((_, name)) = slot.rsplit_once(':')
            {
                // The game writes `{d:r:cost}` where a number is to stay in one piece.
                let is_raw = slot.split(':').nth(1) == Some("r");
                self.parts.push(Part::Variable {
                    field: Field {
                        kind,
                        name: name.into(),
                    },
                    is_grouped: slot.starts_with("d:") && !is_raw,
                });
            } else {
                self.parts.push(Part::Literal(format!("{{{slot}}}")));
            }
            rest = after;
        }
        self.literal(rest, html);
    }

    fn literal(&mut self, source: &str, html: bool) {
        if source.is_empty() {
            return;
        }
        let text = if html {
            decode_entities(source)
        } else {
            source.to_owned()
        };
        if html {
            push_percent_parts(&mut self.parts, &text);
        } else {
            self.parts.push(Part::Literal(text));
        }
    }
}

impl Ui {
    pub fn set_locale(&mut self, locale: Arc<Locale>) {
        if Arc::ptr_eq(&self.locale, &locale) {
            return;
        }
        self.locale = locale;
        for i in 0..self.rows.len() {
            if (crate::document::is_text_leaf_kind(&self.rows[i].kind)
                && self.rows[i].attr("text").is_some_and(|s| !s.is_empty()))
                || self.nodes[i].binding.token.is_some()
            {
                self.prepare_label(i);
                self.invalidate_label(i);
            }
        }
        self.resync_dropdown_captions();
    }

    pub fn locale(&self) -> &Locale {
        &self.locale
    }

    pub fn token(&self, name: &str) -> Result<LocKey, Error> {
        self.locale.token(name)
    }
    /// Native text controls with no XML text pattern (e.g. search input).
    pub(crate) fn native_text(&mut self, id: PanelId, value: Option<UiText>) -> Result<(), Error> {
        let raw_i = self.check(id)?;
        if let Some(label_slot) = self.nodes[raw_i].synth_label {
            let label_id = self.rows[label_slot].id;
            return self.set_synth_native_text(label_id, value);
        }
        let i = raw_i;
        if self.rows[i].attr("text").is_some_and(|s| !s.is_empty())
            || self.nodes[i].binding.token.is_some()
        {
            return Err(Error::MissingVariable(
                self.rows[i].name.clone().unwrap_or_default(),
            ));
        }
        let binding = &mut self.nodes[i].binding;
        if binding.native != value {
            binding.native = value;
            self.dirty_text.push(i);
        }
        Ok(())
    }

    /// Replace text directly on a synthesized native control label (e.g. DropDown or DOTAHotkey).
    pub(crate) fn set_synth_native_text(
        &mut self,
        id: PanelId,
        value: Option<UiText>,
    ) -> Result<(), Error> {
        let i = self.check(id)?;
        self.set_synth_native_text_slot(i, value);
        Ok(())
    }

    pub(crate) fn set_synth_native_text_slot(&mut self, i: usize, value: Option<UiText>) {
        self.rows[i]
            .attributes
            .retain(|a| !a.name.eq_ignore_ascii_case("text"));
        let binding = &mut self.nodes[i].binding;
        let changed =
            !binding.parts.is_empty() || binding.token.is_some() || binding.native != value;
        if changed {
            binding.parts.clear();
            binding.rich = false;
            binding.token = None;
            binding.native = value;
            self.dirty_text.push(i);
        }
    }

    /// Bind a localization token to a native label. None restores the authored pattern.
    pub fn set_token(&mut self, id: PanelId, key: Option<LocKey>) -> Result<(), Error> {
        let raw_i = self.check(id)?;
        let i = self.nodes[raw_i].synth_label.unwrap_or(raw_i);
        if let Some(token) = &key
            && self.locale.get(token).is_none()
        {
            return Err(Error::UnknownToken(token.0.to_string()));
        }
        if self.nodes[i].binding.token != key {
            self.nodes[i].binding.token = key;
            self.prepare_label(i);
        }
        Ok(())
    }

    /// Bind rich Panorama HTML markup (supporting `<h1>`, `<span>`, `<br>`, `%special%`, etc.)
    /// directly onto a label panel without requiring a standalone localization token.
    pub(crate) fn set_rich_html(&mut self, id: PanelId, html: Option<&str>) -> Result<(), Error> {
        let raw_i = self.check(id)?;
        let i = self.nodes[raw_i].synth_label.unwrap_or(raw_i);
        let binding = &mut self.nodes[i].binding;
        binding.token = None;
        binding.native = None;
        let src = html
            .filter(|s| s.len() <= MAX_TEXT_BYTES)
            .unwrap_or_default();
        binding.pattern(src, true);
        self.dirty_text.push(i);
        Ok(())
    }

    pub(crate) fn prepare_label(&mut self, i: usize) {
        let row = &self.rows[i];
        let binding = &mut self.nodes[i].binding;
        let pattern = if let Some(token) = &binding.token {
            self.locale.get(token)
        } else if let Some(text) = row.attr("text") {
            if let Some(key) = text.strip_prefix('#') {
                self.locale
                    .token(key)
                    .ok()
                    .and_then(|t| self.locale.get(&t))
            } else {
                Some(text)
            }
        } else {
            None
        };
        let html = binding.token.is_some() || matches!(row.attr("html"), Some("true" | "1"));
        binding.pattern(
            pattern
                .filter(|s| s.len() <= MAX_TEXT_BYTES)
                .unwrap_or_default(),
            html,
        );
        self.dirty_text.push(i);
    }

    pub fn text_var(&self, scope: PanelId, name: &str) -> Result<DialogVar<UiText>, Error> {
        self.variable(scope, name, Kind::Text)
    }

    pub fn integer_var(&self, scope: PanelId, name: &str) -> Result<DialogVar<i32>, Error> {
        self.variable(scope, name, Kind::Integer)
    }

    fn variable<T>(&self, scope: PanelId, name: &str, kind: Kind) -> Result<DialogVar<T>, Error> {
        let i = self.check(scope)?;
        let field = Field {
            kind,
            name: name.into(),
        };
        if !self.nodes[i..self.nodes[i].end]
            .iter()
            .any(|n| n.binding.uses(&field))
        {
            return Err(Error::MissingVariable(name.into()));
        }
        Ok(DialogVar {
            scope,
            field,
            value: PhantomData,
        })
    }

    /// Bind the time at which something was, for a label with its day and another with its hour.
    pub(crate) fn set_moment(
        &mut self,
        scope: PanelId,
        name: &str,
        moment: LocalMoment,
    ) -> Result<(), Error> {
        let LocalMoment {
            year,
            month,
            day,
            hour,
            minute,
        } = moment;
        let date = UiText::Date { year, month, day };
        for (kind, value) in [
            (Kind::Date, date),
            (Kind::TimeOfDay, UiText::TimeOfDay { hour, minute }),
        ] {
            let var = self.variable::<UiText>(scope, name, kind)?;
            self.write_var(var.scope, &var.field, Some(value), true)?;
        }
        Ok(())
    }

    /// Bind how long something took, in seconds.
    pub(crate) fn set_duration(
        &mut self,
        scope: PanelId,
        name: &str,
        seconds: i32,
    ) -> Result<(), Error> {
        let var = self.variable::<UiText>(scope, name, Kind::Duration)?;
        self.write_var(var.scope, &var.field, Some(UiText::Clock(seconds)), true)
    }

    pub fn set_text(&mut self, var: &DialogVar<UiText>, value: UiText) -> Result<(), Error> {
        self.write_var(var.scope, &var.field, Some(value), true)
    }

    pub fn set_integer(&mut self, var: &DialogVar<i32>, value: i32) -> Result<(), Error> {
        self.write_var(var.scope, &var.field, Some(UiText::Number(value)), true)
    }

    fn mark_field_dirty(&mut self, i: usize, field: &Field) {
        for j in i..self.nodes[i].end {
            if self.nodes[j].binding.uses(field) {
                self.dirty_text.push(j);
            }
        }
    }

    fn write_var(
        &mut self,
        scope: PanelId,
        field: &Field,
        value: Option<UiText>,
        mark_dirty: bool,
    ) -> Result<(), Error> {
        let i = self.check(scope)?;
        if let Some(UiText::Token(token)) = &value
            && self.locale.get(token).is_none()
        {
            return Err(Error::UnknownToken(token.0.to_string()));
        }
        let values = &mut self.nodes[i].binding.values;
        let changed = match (value, values.iter().position(|(f, _)| f == field)) {
            (Some(val), Some(idx)) if values[idx].1 != val => {
                values[idx].1 = val;
                true
            }
            (Some(val), None) => {
                values.push((field.clone(), val));
                true
            }
            (None, Some(idx)) => {
                values.swap_remove(idx);
                true
            }
            _ => false,
        };
        if changed && mark_dirty {
            self.mark_field_dirty(i, field);
        }
        Ok(())
    }

    /// Bind or clear an ancestor-scoped text dialog variable consumed by dynamic tooltips
    /// via `copy_ancestor_vars` (does not require a local descendant reference on `scope`).
    pub(crate) fn set_tooltip_var(
        &mut self,
        scope: PanelId,
        name: &str,
        value: Option<UiText>,
    ) -> Result<(), Error> {
        let field = Field {
            kind: Kind::Text,
            name: name.into(),
        };
        self.write_var(scope, &field, value, false)
    }

    /// Clear withheld data instead of substituting zero for a hidden fact.
    pub(crate) fn optional(
        &mut self,
        scope: PanelId,
        name: &str,
        value: Option<UiText>,
    ) -> Result<(), Error> {
        let i = self.check(scope)?;
        if let Some(value) = value {
            if matches!(value, UiText::Number(_) | UiText::Unsigned(_)) {
                let var = self.integer_var(scope, name)?;
                return self.write_var(var.scope, &var.field, Some(value), true);
            }
            return self.string(scope, name, value);
        }
        let values = &mut self.nodes[i].binding.values;
        if let Some(index) = values.iter().position(|(f, _)| f.name.as_ref() == name) {
            let (field, _) = values.swap_remove(index);
            self.mark_field_dirty(i, &field);
        }
        Ok(())
    }

    /// Bind cooked `%var%` ability/item special values and current level on a panel scope.
    pub fn set_specials(
        &mut self,
        scope: PanelId,
        level: Option<u16>,
        mut specials: Vec<SpecialValue>,
    ) -> Result<(), Error> {
        let i = self.check(scope)?;
        specials.retain(|entry| !entry.levels.is_empty());
        for entry in &mut specials {
            if entry.name.bytes().any(|b| b.is_ascii_uppercase()) {
                entry.name = entry.name.to_ascii_lowercase().into();
            }
        }
        let binding = &mut self.nodes[i].binding;
        if binding.special_level == level && binding.specials == specials {
            return Ok(());
        }
        binding.special_level = level;
        binding.specials = specials;
        for j in i..self.nodes[i].end {
            if self.nodes[j].binding.uses_special() {
                self.dirty_text.push(j);
            }
        }
        Ok(())
    }

    /// Copy all dialog variable bindings visible from `from` (walking its ancestor chain)
    /// onto `to`, replacing any previous values on `to`. Used by generic text tooltips
    /// (`UIShowTextTooltip`) so tokens like `#DOTA_HUD_CourierDeliver` expand variables
    /// defined on the hovered widget.
    pub(crate) fn copy_ancestor_vars(&mut self, from: PanelId, to: PanelId) -> Result<(), Error> {
        let mut cursor = Some(self.check(from)?);
        let dst = self.check(to)?;
        let mut collected: Vec<(Field, UiText)> = Vec::new();
        while let Some(slot) = cursor {
            for (field, val) in &self.nodes[slot].binding.values {
                if !collected.iter().any(|(f, _)| f == field) {
                    collected.push((field.clone(), val.clone()));
                }
            }
            cursor = self.rows[slot].parent.map(PanelId::index);
        }
        if self.nodes[dst].binding.values == collected {
            return Ok(());
        }
        self.nodes[dst].binding.values = collected;
        for j in dst..self.nodes[dst].end {
            if !self.nodes[j].binding.parts.is_empty() {
                self.dirty_text.push(j);
            }
        }
        Ok(())
    }

    fn value(&self, mut i: usize, field: &Field) -> Option<&UiText> {
        loop {
            if let Some((_, value)) = self.nodes[i]
                .binding
                .values
                .iter()
                .find(|(f, _)| f == field)
            {
                return Some(value);
            }
            i = self.rows[i].parent?.index();
        }
    }

    fn format_label(&mut self, i: usize) -> Option<(String, Vec<TextRun>)> {
        let mut text = String::new();
        let mut runs = Vec::new();
        let mut stack = Vec::<TextRun>::new();
        let binding = &self.nodes[i].binding;
        let parent = &self.rows[i].style.text;
        let label_html = binding.rich
            || binding.token.is_some()
            || matches!(self.rows[i].attr("html"), Some("true" | "1"));
        if binding.parts.is_empty() {
            binding.native.as_ref()?.write_to(&self.locale, &mut text)?;
            apply_case(&mut text, 0, parent.case, self.locale.language());
        }
        let part_count = binding.parts.len();
        // Whether the value before has the `%` that the next part begins with.
        let mut has_sign = false;
        for (part_idx, part) in binding.parts.iter().enumerate() {
            let start = text.len();
            match part {
                Part::Literal(literal) => {
                    text.push_str(&literal[usize::from(std::mem::take(&mut has_sign))..]);
                }
                Part::Special(name) => {
                    if let Some((levels, active_level)) =
                        lookup_special(&self.rows, &self.nodes, i, name)
                    {
                        let mut html = HtmlWriter {
                            css: &mut self.css,
                            rows: &self.rows,
                            nodes: &self.nodes,
                            locale: &self.locale,
                            index: i,
                            parent,
                            stack: &mut stack,
                            text: &mut text,
                            runs: &mut runs,
                        };
                        let is_share = is_percent_sign(binding.parts.get(part_idx + 1));
                        has_sign = html.emit_special(&levels, active_level, is_share)?;
                        continue;
                    } else {
                        text.push('%');
                        text.push_str(name);
                        text.push('%');
                    }
                }
                Part::Variable { field, is_grouped } => {
                    let Some(val) = self.value(i, field) else {
                        if let Some((levels, active_level)) =
                            lookup_special(&self.rows, &self.nodes, i, &field.name)
                        {
                            let mut html = HtmlWriter {
                                css: &mut self.css,
                                rows: &self.rows,
                                nodes: &self.nodes,
                                locale: &self.locale,
                                index: i,
                                parent,
                                stack: &mut stack,
                                text: &mut text,
                                runs: &mut runs,
                            };
                            html.emit_special(&levels, active_level, false)?;
                            continue;
                        }
                        return None;
                    };
                    if label_html
                        && let UiText::Token(loc_key) = val
                        && let Some(raw) = self.locale.get(loc_key)
                        && (raw.contains('<') || raw.contains('%'))
                    {
                        let mut html = HtmlWriter {
                            css: &mut self.css,
                            rows: &self.rows,
                            nodes: &self.nodes,
                            locale: &self.locale,
                            index: i,
                            parent,
                            stack: &mut stack,
                            text: &mut text,
                            runs: &mut runs,
                        };
                        html.push_token(raw)?;
                        continue;
                    }
                    let start = text.len();
                    val.write_to(&self.locale, &mut text)?;
                    if *is_grouped {
                        group_thousands(&mut text, start);
                    }
                }
                Part::Open(tag) => {
                    let mut html = HtmlWriter {
                        css: &mut self.css,
                        rows: &self.rows,
                        nodes: &self.nodes,
                        locale: &self.locale,
                        index: i,
                        parent,
                        stack: &mut stack,
                        text: &mut text,
                        runs: &mut runs,
                    };
                    html.open_tag(tag, false)?;
                    continue;
                }
                Part::Image(tag) => {
                    let mut html = HtmlWriter {
                        css: &mut self.css,
                        rows: &self.rows,
                        nodes: &self.nodes,
                        locale: &self.locale,
                        index: i,
                        parent,
                        stack: &mut stack,
                        text: &mut text,
                        runs: &mut runs,
                    };
                    html.open_tag(tag, true)?;
                    continue;
                }
                Part::Close => {
                    stack.pop();
                    continue;
                }
                Part::CloseBlock => {
                    stack.pop();
                    if part_idx + 1 < part_count && !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    continue;
                }
            }
            let case = stack.last().map_or(parent.case, |r| r.style.case);
            apply_case(&mut text, start, case, self.locale.language());
            if text.len() > MAX_TEXT_BYTES {
                return None;
            }
            if let Some(run) = stack.last()
                && text.len() > start
            {
                runs.push(TextRun {
                    bytes: start..text.len(),
                    ..run.clone()
                });
            }
        }
        Some((text, runs))
    }

    pub(crate) fn update_labels(&mut self, work: &mut Work) {
        self.dirty_text.sort_unstable();
        self.dirty_text.dedup();
        for n in 0..self.dirty_text.len() {
            let i = self.dirty_text[n];
            let (text, runs) = self
                .format_label(i)
                .map_or_else(|| (None, Vec::new()), |(s, r)| (Some(s), r));
            work.formatted += 1;
            if self.rows[i].text != text || self.rows[i].runs != runs {
                self.rows[i].text = text;
                self.rows[i].runs = runs;
                self.text_changed(i, work);
                self.changed.push(self.rows[i].id);
            }
            self.sync_placeholder(i);
        }
        self.dirty_text.clear();
    }
}

impl Locale {
    /// Read each English table in the pack manifest and overlay any installed
    /// translation. Resolve table order independently of archive enumeration.
    pub fn load_tables(
        &mut self,
        language: &str,
        paths: impl IntoIterator<Item = String>,
        mut read: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Result<(), Error> {
        if language.is_empty()
            || !language
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(Error::InvalidPath(language.into()));
        }
        let mut tables = Vec::new();
        for path in paths {
            if path.starts_with("resource/localization/")
                && (path.ends_with("_english.txt") || path.ends_with("_english.gd2loc"))
            {
                if path.contains("..") || path.contains(['\\', ':']) {
                    return Err(Error::InvalidPath(path));
                }
                tables.push(path);
            }
        }
        tables.sort_unstable();
        tables.dedup();
        for path in &tables {
            self.extend(&read(path).ok_or_else(|| Error::MissingTable(path.clone()))?)?;
        }
        if language != "english" {
            for path in tables {
                let translation = if let Some(stem) = path.strip_suffix("_english.gd2loc") {
                    format!("{stem}_{language}.gd2loc")
                } else {
                    format!("{}_{language}.txt", path.trim_end_matches("_english.txt"))
                };
                if let Some(table) = read(&translation) {
                    self.extend(&table)?;
                }
            }
        }
        Ok(())
    }
}

impl UiText {
    fn write_to(&self, locale: &Locale, out: &mut String) -> Option<()> {
        match self {
            Self::Token(key) => out.push_str(locale.get(key)?),
            Self::Player(user) => out.push_str(user.as_str()),
            Self::Signed(0) => (),
            Self::Signed(n) => write!(out, "{n:+}").ok()?,
            Self::Levels(values) => {
                for (i, n) in values.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" / ");
                    }
                    write!(out, "{n}").ok()?;
                    if out.len() > MAX_TEXT_BYTES {
                        return None;
                    }
                }
            }
            Self::TenthsLevels(values) => {
                for (i, &t) in values.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" / ");
                    }
                    let whole = t / 10;
                    let frac = t % 10;
                    if frac == 0 {
                        write!(out, "{whole}").ok()?;
                    } else {
                        write!(out, "{whole}.{frac}").ok()?;
                    }
                    if out.len() > MAX_TEXT_BYTES {
                        return None;
                    }
                }
            }
            Self::Number(n) => write!(out, "{n}").ok()?,
            Self::Unsigned(n) => write!(out, "{n}").ok()?,
            Self::Percentage(n) => write!(out, "{n}%").ok()?,
            Self::Count { current, total } => write!(out, "{current}/{total}").ok()?,
            Self::Fixed { millis, precision } => {
                let digits = usize::from((*precision).min(3));
                let scale = 10_i64.pow(digits as u32);
                let value = crate::geometry::div_round(i64::from(*millis) * scale, 1000);
                let n = i64::from(value).abs();
                if value < 0 {
                    out.push('-');
                }
                write!(out, "{}", n / scale).ok()?;
                if digits > 0 {
                    write!(out, ".{:0digits$}", n % scale).ok()?;
                }
            }
            Self::RegenTenths(n) => {
                let v = n.unsigned_abs();
                write!(
                    out,
                    "{}{}.{}",
                    if *n < 0 { '-' } else { '+' },
                    v / 10,
                    v % 10
                )
                .ok()?;
            }
            Self::SecondsTenths(tenths) => {
                write!(out, "{}.{}s", tenths / 10, tenths % 10).ok()?;
            }
            Self::Clock(n) => {
                let v = n.unsigned_abs();
                write!(
                    out,
                    "{}{}:{:02}",
                    if *n < 0 { "-" } else { "" },
                    v / 60,
                    v % 60
                )
                .ok()?;
            }
            Self::Date { year, month, day } => {
                write!(out, "{day:02}/{month:02}/{year}").ok()?;
            }
            Self::TimeOfDay { hour, minute } => write!(out, "{hour:02}:{minute:02}").ok()?,
        }
        (out.len() <= MAX_TEXT_BYTES).then_some(())
    }
}

/// Sets every three digits of the number that starts at `start` apart.
fn group_thousands(text: &mut String, start: usize) {
    let digits = text[start..].trim_start_matches('-');
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return;
    }
    let first = text.len() - digits.len();
    let mut at = text.len();
    while at > first + 3 {
        at -= 3;
        text.insert(at, ',');
    }
}

fn apply_case(s: &mut String, start: usize, case: Case, language: &str) {
    let part = &s[start..];
    let turkic = matches!(language.split('-').next(), Some("tr" | "az" | "turkish"));
    let replacement = match case {
        Case::None => return,
        Case::Upper if turkic => part.replace('i', "İ").to_uppercase(),
        Case::Lower if turkic => part.replace('I', "ı").replace('İ', "i").to_lowercase(),
        Case::Upper => part.to_uppercase(),
        Case::Lower => part.to_lowercase(),
    };
    s.truncate(start);
    s.push_str(&replacement);
}

struct HtmlWriter<'a> {
    css: &'a mut crate::cascade::Cascade,
    rows: &'a [crate::Panel],
    nodes: &'a [crate::Node],
    locale: &'a Locale,
    index: usize,
    parent: &'a TextStyle,
    stack: &'a mut Vec<TextRun>,
    text: &'a mut String,
    runs: &'a mut Vec<TextRun>,
}

impl HtmlWriter<'_> {
    fn emit_styled(&mut self, fragment: &str, style: &TextStyle) -> Option<()> {
        if fragment.is_empty() {
            return Some(());
        }
        let start = self.text.len();
        self.text.push_str(fragment);
        apply_case(self.text, start, style.case, self.locale.language());
        if self.text.len() > MAX_TEXT_BYTES {
            return None;
        }
        if self.text.len() > start {
            let base = self.stack.last();
            self.runs.push(TextRun {
                bytes: start..self.text.len(),
                style: style.clone(),
                underline: base.is_some_and(|r| r.underline),
                link: base.and_then(|r| r.link.clone()),
                image: None,
            });
        }
        Some(())
    }

    /// Writes a value, and whether it has taken the `%` that comes after it: a value that is the same
    /// at every level is as bright as its sign.
    fn emit_special(
        &mut self,
        levels: &[Arc<str>],
        active_level: Option<u16>,
        is_share: bool,
    ) -> Option<bool> {
        let first = levels.first()?;
        let base_style = self.stack.last().map_or(self.parent, |r| &r.style);
        let values_classes = [String::from("GameplayValues")];
        let active_classes = [
            String::from("GameplayValues"),
            String::from("GameplayVariable"),
        ];
        let values_style =
            self.css
                .inline_text(self.rows, self.index, "span", &values_classes, base_style);
        let active_style =
            self.css
                .inline_text(self.rows, self.index, "span", &active_classes, base_style);
        if levels.len() == 1 || levels.iter().all(|v| v == first) {
            self.emit_styled(first, &active_style)?;
            if is_share {
                self.emit_styled("%", &active_style)?;
            }
            return Some(is_share);
        }
        let active_index = active_level
            .filter(|&lv| lv > 0)
            .map(|lv| usize::from(lv - 1).min(levels.len() - 1));
        for (idx, value) in levels.iter().enumerate() {
            if idx > 0 {
                self.emit_styled(" / ", &values_style)?;
            }
            let style = if active_index == Some(idx) {
                &active_style
            } else {
                &values_style
            };
            self.emit_styled(value, style)?;
        }
        Some(false)
    }

    fn open_tag(&mut self, tag: &str, is_image: bool) -> Option<()> {
        if self.stack.len() >= 64 {
            return None;
        }
        let start = self.text.len();
        let mut run = self.stack.last().cloned().unwrap_or_else(|| TextRun {
            bytes: 0..0,
            style: self.parent.clone(),
            link: None,
            underline: false,
            image: None,
        });
        let attr = |name| attribute(tag, name);
        let name = tag.split_ascii_whitespace().next().unwrap_or("");
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "b" | "strong" | "h1" | "h2" | "h3" => run.style.weight = 700,
            "i" | "em" => run.style.italic = true,
            "u" => run.underline = true,
            _ => (),
        }
        let classes = attr("class").unwrap_or_default();
        let classes: Vec<_> = classes
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect();
        run.style = self
            .css
            .inline_text(self.rows, self.index, &name, &classes, &run.style);
        match name.as_str() {
            "a" => run.link = attr("href").map(Arc::from),
            "font" => {
                if let Some(color) = attr("color").and_then(crate::style::color) {
                    run.style.color = color;
                }
                if let Some(name) = attr("face") {
                    run.style.family = name.into();
                }
            }
            "img" => run.image = attr("src").map(Arc::from),
            _ => (),
        }
        if is_image {
            self.text.push('\u{fffc}');
            run.bytes = start..self.text.len();
            self.runs.push(run);
        } else {
            self.stack.push(run);
        }
        Some(())
    }

    fn emit_plain(&mut self, fragment: &str) -> Option<()> {
        if fragment.is_empty() {
            return Some(());
        }
        let start = self.text.len();
        self.text.push_str(fragment);
        let case = self.stack.last().map_or(self.parent.case, |r| r.style.case);
        apply_case(self.text, start, case, self.locale.language());
        if self.text.len() > MAX_TEXT_BYTES {
            return None;
        }
        if let Some(run) = self.stack.last()
            && self.text.len() > start
        {
            self.runs.push(TextRun {
                bytes: start..self.text.len(),
                ..run.clone()
            });
        }
        Some(())
    }

    fn emit_literal(&mut self, source: &str) -> Option<()> {
        if source.is_empty() {
            return Some(());
        }
        let decoded = decode_entities(source);
        if !decoded.contains('%') {
            return self.emit_plain(&decoded);
        }
        let mut parts = Vec::new();
        push_percent_parts(&mut parts, &decoded);
        let mut has_sign = false;
        for (index, part) in parts.iter().enumerate() {
            let is_signed = std::mem::take(&mut has_sign);
            match part {
                Part::Literal(lit) => self.emit_plain(&lit[usize::from(is_signed)..])?,
                Part::Special(name) => {
                    if let Some((levels, active_level)) =
                        lookup_special(self.rows, self.nodes, self.index, name)
                    {
                        let is_share = is_percent_sign(parts.get(index + 1));
                        has_sign = self.emit_special(&levels, active_level, is_share)?;
                    } else {
                        self.emit_plain(&format!("%{name}%"))?;
                    }
                }
                _ => {}
            }
        }
        Some(())
    }

    fn push_token(&mut self, mut rest: &str) -> Option<()> {
        let base_depth = self.stack.len();
        while let Some((before, tail)) = rest.split_once('<') {
            let Some((raw_tag, after)) = tail.split_once('>') else {
                break;
            };
            let tag = raw_tag.trim().trim_end_matches('/').trim();
            let [before, after] = around_tag(tag, before, after);
            self.emit_literal(before)?;
            match tag
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str()
            {
                "br" => self.emit_literal("\n")?,
                "img" => self.open_tag(tag, true)?,
                "/h1" | "/h2" | "/h3" | "/p" => {
                    if self.stack.len() > base_depth {
                        self.stack.pop();
                    }
                    if !self.text.is_empty() && !self.text.ends_with('\n') {
                        self.emit_literal("\n")?;
                    }
                }
                name if name.starts_with('/') => {
                    if self.stack.len() > base_depth {
                        self.stack.pop();
                    }
                }
                _ => self.open_tag(tag, false)?,
            }
            rest = after;
        }
        self.emit_literal(rest)?;
        self.stack.truncate(base_depth);
        Some(())
    }
}

/// The text on both sides of a tag. The files of texts have line breaks of their own beside a `<br>`,
/// which are no more of the text than the tabs after them.
fn around_tag<'a>(tag: &str, before: &'a str, after: &'a str) -> [&'a str; 2] {
    if !tag.eq_ignore_ascii_case("br") {
        return [before, after];
    }
    let is_space = |c: char| c.is_ascii_whitespace();
    let text = before.trim_end_matches(is_space);
    let before = if before[text.len()..].contains("\r\n") {
        text
    } else {
        before
    };
    let text = after.trim_start_matches(is_space);
    let after = if after[..after.len() - text.len()].contains("\r\n") {
        text
    } else {
        after
    };
    [before, after]
}

fn decode_entities(source: &str) -> String {
    source
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", "\u{a0}")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn is_percent_sign(part: Option<&Part>) -> bool {
    matches!(part, Some(Part::Literal(text)) if text.starts_with('%'))
}

fn push_percent_parts(parts: &mut Vec<Part>, text: &str) {
    let bytes = text.as_bytes();
    let mut lit = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'%' {
                lit.push('%');
                i += 2;
                continue;
            }
            // A minus before the letter asks for the sign of the number.
            let mut j = i + 1 + usize::from(bytes.get(i + 1) == Some(&b'-'));
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > i + 1 && bytes[j - 1] != b'-' && j < bytes.len() && bytes[j] == b'%' {
                if !lit.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut lit)));
                }
                parts.push(Part::Special(text[i + 1..j].into()));
                i = j + 1;
                continue;
            }
        }
        let ch = text[i..].chars().next().expect("valid utf-8 boundary");
        lit.push(ch);
        i += ch.len_utf8();
    }
    if !lit.is_empty() {
        parts.push(Part::Literal(lit));
    }
}

/// The numbers of a special by level, and the level that is shown.
type Levels<'a> = (Cow<'a, [Arc<str>]>, Option<u16>);

fn lookup_special<'a>(
    rows: &[crate::Panel],
    nodes: &'a [crate::Node],
    mut i: usize,
    name: &str,
) -> Option<Levels<'a>> {
    let letter = 1 + usize::from(name.starts_with('-'));
    let property = name
        .split_at_checked(letter)
        .and_then(|(print, rest)| Some((Print::of(print)?, rest)))
        .filter(|(_, rest)| {
            rest.len() > "MODIFIER_PROPERTY_".len()
                && rest[.."MODIFIER_PROPERTY_".len()].eq_ignore_ascii_case("MODIFIER_PROPERTY_")
        });
    loop {
        let binding = &nodes[i].binding;
        let specials = || {
            let specials = binding.specials.iter();
            specials.filter(|entry| !entry.levels.is_empty())
        };
        if let Some(entry) = specials().find(|entry| entry.name.eq_ignore_ascii_case(name)) {
            return Some((Cow::Borrowed(&entry.levels), binding.special_level));
        }
        if let Some((print, property)) = property
            && let Some(entry) = specials().find(|entry| entry.name.eq_ignore_ascii_case(property))
        {
            let printed = entry.levels.iter().map(|number| print.of_number(number));
            return Some((Cow::Owned(printed.collect()), binding.special_level));
        }
        i = rows[i].parent?.index();
    }
}

/// How a text prints the number of a property, by the letter before its name. It has words for whether
/// the number grows or falls, and so the game prints the size alone unless a minus asks for the sign.
#[derive(Clone, Copy)]
enum Print {
    Whole,
    OneDecimal,
    Signed,
}

impl Print {
    fn of(letter: &str) -> Option<Self> {
        match letter {
            "d" | "D" => Some(Self::Whole),
            "f" | "F" => Some(Self::OneDecimal),
            "-d" | "-D" => Some(Self::Signed),
            _ => None,
        }
    }

    fn of_number(self, number: &Arc<str>) -> Arc<str> {
        let Ok(value) = number.parse::<f64>() else {
            return number.clone();
        };
        let printed = match self {
            Self::Whole => value.abs().trunc().to_string(),
            Self::OneDecimal => format!("{:.1}", value.abs()),
            Self::Signed => value.trunc().to_string(),
        };
        // A change of less than one below nothing has no sign.
        let is_nought = printed == "-0";
        if is_nought {
            "0".into()
        } else {
            printed.into()
        }
    }
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag.split_once(char::is_whitespace)?.1;
    while let Some((key, tail)) = rest.trim_start().split_once('=') {
        let value = tail.trim_start();
        let (value, tail) = match value.chars().next()? {
            q @ ('\'' | '"') => value[1..].split_once(q)?,
            _ => value.split_once(char::is_whitespace).unwrap_or((value, "")),
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value);
        }
        rest = tail;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Part, push_percent_parts};

    fn parse(text: &str) -> Vec<String> {
        let mut parts = Vec::new();
        push_percent_parts(&mut parts, text);
        parts
            .into_iter()
            .map(|p| match p {
                Part::Literal(s) => format!("L:{s}"),
                Part::Special(s) => format!("S:{s}"),
                _ => "O".into(),
            })
            .collect()
    }

    #[test]
    fn push_percent_parts_handles_escapes_trailing_and_casing() {
        assert_eq!(
            parse("Deals %damage% dmg"),
            vec!["L:Deals ", "S:damage", "L: dmg"]
        );
        assert_eq!(
            parse("Slows by %slow%%%"),
            vec!["L:Slows by ", "S:slow", "L:%"]
        );
        assert_eq!(parse("100%% chance"), vec!["L:100% chance"]);
        assert_eq!(
            parse("%dCUSTOM_UPPER_KEY% + %a%%b%"),
            vec!["S:dCUSTOM_UPPER_KEY", "L: + ", "S:a", "S:b"]
        );
        assert_eq!(
            parse("dangling %not_closed"),
            vec!["L:dangling %not_closed"]
        );
        assert_eq!(parse("bare % and %!bad%"), vec!["L:bare % and %!bad%"]);
        assert_eq!(parse("α%val%Ω"), vec!["L:α", "S:val", "L:Ω"]);
    }

    #[test]
    fn cooked_locale_roundtrip_lookup_and_corruption_guards() {
        use super::{CookedLocale, Locale};
        use std::collections::BTreeMap;

        let mut map = BTreeMap::new();
        map.insert("dota_play".to_owned(), "PLAY DOTA".to_owned());
        map.insert("sample_label_a".to_owned(), "Label A".to_owned());
        map.insert("sample_noun_b:n".to_owned(), "Noun B".to_owned());
        let blob = CookedLocale::encode(&map).expect("encode cooked locale");

        let parsed = CookedLocale::parse(&blob).expect("parse cooked locale");
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed.get("dota_play"), Some("PLAY DOTA"));
        assert_eq!(parsed.get("sample_label_a"), Some("Label A"));
        assert_eq!(parsed.get("missing"), None);

        let mut locale = Locale::new("en");
        locale
            .extend(&blob)
            .expect("mount cooked locale via extend");
        let tok = locale.token("#DOTA_Play").expect("case-insensitive lookup");
        assert_eq!(locale.get(&tok), Some("PLAY DOTA"));
        let noun = locale
            .token("sample_noun_b")
            .expect(":n noun suffix lookup");
        assert_eq!(locale.get(&noun), Some("Noun B"));

        // Reject unsupported version and truncated payload.
        let mut bad_ver = blob.clone();
        bad_ver[7] = 2;
        assert!(CookedLocale::parse(&bad_ver).is_err());
        assert!(CookedLocale::parse(&blob[..blob.len() - 1]).is_err());
    }
}
