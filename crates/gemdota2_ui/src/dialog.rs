//! Layout-owned text patterns. Slot values are inserted once and are never
//! parsed as markup or as additional placeholders.
use std::{collections::BTreeMap, fmt::Write, marker::PhantomData, sync::Arc};

use heatel::keyvalues::{decode_text, ordered_localization_table};

use crate::{Case, Error, PanelId, TextStyle, Ui, Work};

const MAX_TEXT_BYTES: usize = 64 * 1024;

#[derive(Default)]
pub struct Locale {
    language: String,
    entries: BTreeMap<String, String>,
    fallback: Option<Arc<Self>>,
}

impl Locale {
    /// BCP 47 language for shaping. Load fallback tables first.
    pub fn new(language: &str) -> Self {
        Self {
            language: language.to_owned(),
            entries: ordered_localization_table(include_str!("menu/english.txt")),
            fallback: None,
        }
    }
    pub fn with_fallback(language: &str, fallback: Arc<Self>) -> Self {
        Self {
            language: language.into(),
            entries: BTreeMap::new(),
            fallback: Some(fallback),
        }
    }
    fn lookup(&self, key: &str) -> Option<&str> {
        let mut source = Some(self);
        while let Some(locale) = source {
            if let Some(text) = locale.entries.get(key) {
                return Some(text);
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
    pub fn extend(&mut self, table: &[u8]) -> Result<(), Error> {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiText {
    Token(LocKey),
    Player(PlayerText),
    Number(i32),
    Unsigned(u32),
    Levels(Arc<[u16]>),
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
    /// Already sampled signed clock seconds, independent of tick rate.
    Clock(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Text,
    Integer,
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

enum Part {
    Open(String),
    Close,
    CloseBlock,
    Image(String),
    Literal(String),
    Variable(Field),
}

#[derive(Default)]
pub(crate) struct Binding {
    pub rich: bool,
    native: Option<UiText>,
    token: Option<LocKey>,
    parts: Vec<Part>,
    values: Vec<(Field, UiText)>,
}

impl Binding {
    fn uses(&self, field: &Field) -> bool {
        self.parts
            .iter()
            .any(|p| matches!(p,Part::Variable(v) if v==field))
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
                self.fragments(before, true);
                self.rich = true;
                let tag = tag.trim().trim_end_matches('/').trim();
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
            let kind = match slot.split_once(':').map(|(kind, _)| kind) {
                Some("s" | "g") => Some(Kind::Text),
                Some("d" | "i" | "u") => Some(Kind::Integer),
                _ => None,
            };
            if let Some(kind) = kind
                && let Some((_, name)) = slot.rsplit_once(':')
            {
                self.parts.push(Part::Variable(Field {
                    kind,
                    name: name.into(),
                }));
            } else {
                self.parts.push(Part::Literal(format!("{{{slot}}}")));
            }
            rest = after;
        }
        self.literal(rest, html);
    }

    fn literal(&mut self, source: &str, html: bool) {
        if !source.is_empty() {
            let text = if html {
                source
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&nbsp;", "\u{a0}")
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'")
                    .replace("&amp;", "&")
            } else {
                source.to_owned()
            };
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
            if self.rows[i].attr("text").is_some_and(|s| !s.is_empty())
                || self.nodes[i].binding.token.is_some()
            {
                self.prepare_label(i);
                self.invalidate_label(i);
            }
        }
    }

    pub fn token(&self, name: &str) -> Result<LocKey, Error> {
        self.locale.token(name)
    }
    /// Native text controls with no XML text pattern (e.g. search input).
    pub(crate) fn native_text(&mut self, id: PanelId, value: Option<UiText>) -> Result<(), Error> {
        let i = self.check(id)?;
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
    /// Bind a localization token to a native label. None restores the authored pattern.
    pub fn set_token(&mut self, id: PanelId, key: Option<LocKey>) -> Result<(), Error> {
        let i = self.check(id)?;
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

    pub fn set_text(&mut self, var: &DialogVar<UiText>, value: UiText) -> Result<(), Error> {
        if let UiText::Token(token) = &value
            && self.locale.get(token).is_none()
        {
            return Err(Error::UnknownToken(token.0.to_string()));
        }
        self.set_var(var, value)
    }

    pub fn set_integer(&mut self, var: &DialogVar<i32>, value: i32) -> Result<(), Error> {
        self.set_var(var, UiText::Number(value))
    }

    fn set_var<T>(&mut self, var: &DialogVar<T>, value: UiText) -> Result<(), Error> {
        let i = self.check(var.scope)?;
        let values = &mut self.nodes[i].binding.values;
        if let Some((_, old)) = values.iter_mut().find(|(f, _)| f == &var.field) {
            if *old == value {
                return Ok(());
            }
            *old = value;
        } else {
            values.push((var.field.clone(), value));
        }
        for j in i..self.nodes[i].end {
            if self.nodes[j].binding.uses(&var.field) {
                self.dirty_text.push(j);
            }
        }
        Ok(())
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
                return self.set_var(&var, value);
            }
            return self.string(scope, name, value);
        }
        let values = &mut self.nodes[i].binding.values;
        if let Some(index) = values.iter().position(|(f, _)| f.name.as_ref() == name) {
            let (field, _) = values.swap_remove(index);
            for j in i..self.nodes[i].end {
                if self.nodes[j].binding.uses(&field) {
                    self.dirty_text.push(j);
                }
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
        for part in &binding.parts {
            let start = text.len();
            match part {
                Part::Literal(literal) => text.push_str(literal),
                Part::Variable(field) => {
                    let val = self.value(i, field)?;
                    if label_html
                        && let UiText::Token(loc_key) = val
                        && let Some(raw) = self.locale.get(loc_key)
                        && raw.contains('<')
                    {
                        let mut html = HtmlWriter {
                            css: &mut self.css,
                            rows: &self.rows,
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
                    val.write_to(&self.locale, &mut text)?;
                }
                Part::Open(tag) => {
                    let mut html = HtmlWriter {
                        css: &mut self.css,
                        rows: &self.rows,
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
                    if !text.is_empty() && !text.ends_with('\n') {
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
            if path.starts_with("resource/localization/") && path.ends_with("_english.txt") {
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
                let translation =
                    format!("{}_{language}.txt", path.trim_end_matches("_english.txt"));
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
        }
        (out.len() <= MAX_TEXT_BYTES).then_some(())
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
    locale: &'a Locale,
    index: usize,
    parent: &'a TextStyle,
    stack: &'a mut Vec<TextRun>,
    text: &'a mut String,
    runs: &'a mut Vec<TextRun>,
}

impl HtmlWriter<'_> {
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
        if let Some(classes) = attr("class") {
            let classes = classes
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            run.style = self
                .css
                .inline_text(self.rows, self.index, &classes, &run.style);
        }
        match tag
            .split_ascii_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "b" | "strong" | "h1" | "h2" | "h3" => run.style.weight = 700,
            "i" | "em" => run.style.italic = true,
            "a" => run.link = attr("href").map(Arc::from),
            "u" => run.underline = true,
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

    fn emit_literal(&mut self, source: &str) -> Option<()> {
        if source.is_empty() {
            return Some(());
        }
        let start = self.text.len();
        let decoded = source
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&nbsp;", "\u{a0}")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&");
        self.text.push_str(&decoded);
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

    fn push_token(&mut self, mut rest: &str) -> Option<()> {
        let base_depth = self.stack.len();
        while let Some((before, tail)) = rest.split_once('<') {
            let Some((raw_tag, after)) = tail.split_once('>') else {
                break;
            };
            self.emit_literal(before)?;
            let tag = raw_tag.trim().trim_end_matches('/').trim();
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
