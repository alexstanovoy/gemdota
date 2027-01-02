//! A denominator is the complete set of stock logical names for a class.
//! Comparisons reject both a smaller count and any new individual failure.
use crate::{Error, Install, Result};
use heatel::Resource;
use rayon::prelude::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const VERSION: &str = "GD2-COVERAGE\t2";

#[derive(Default)]
pub struct Coverage {
    classes: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

impl Coverage {
    /// Repeated references count only once. A failed variant keeps the logical
    /// asset missing even if a second kind of use happens to work.
    pub fn observe(&mut self, class: &str, name: &str, error: Option<String>) -> Result<()> {
        if [class, name]
            .iter()
            .any(|s| s.is_empty() || s.len() > 2048 || s.chars().any(char::is_control))
        {
            return Err(Error::Invalid("coverage key"));
        }
        let row = self
            .classes
            .entry(class.to_owned())
            .or_default()
            .entry(name.to_owned())
            .or_default();
        if let Some(failure) = error {
            let failure = failure
                .chars()
                .take(320)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>();
            if row.as_ref().is_none_or(|old| failure < *old) {
                *row = Some(failure);
            }
        }
        Ok(())
    }

    pub fn report(&self) -> String {
        let mut out = format!("{VERSION}\n");
        for (class, rows) in &self.classes {
            let mut digest = blake3::Hasher::new();
            for name in rows.keys() {
                digest.update(name.as_bytes()).update(&[0]);
            }
            let pass = rows.values().filter(|r| r.is_none()).count();
            writeln!(
                out,
                "class\t{class}\t{pass}\t{}\t{}",
                rows.len(),
                digest.finalize()
            )
            .expect("write string");
            for (name, error) in rows {
                if let Some(reason) = error {
                    writeln!(out, "missing\t{class}\t{name}\t{reason}").expect("write string");
                }
            }
        }
        out
    }

    /// A repaired parent can expose new dependencies. Require the exact names,
    /// require those new inputs to work, and recheck the original universe.
    pub fn check_growth(mut self, previous: &str, additions: &[(&str, &str)]) -> Result<()> {
        for &(class, name) in additions {
            let rows = self
                .classes
                .get_mut(class)
                .ok_or(Error::Invalid("unknown coverage class"))?;
            if rows.remove(name) != Some(None) {
                return Err(Error::Invalid("unverified coverage addition"));
            }
        }
        Self::check(previous, &self.report())
    }

    /// A changed stock universe needs a separately reviewed baseline. A new
    /// failure cannot be exchanged for a gain elsewhere in the same class.
    pub fn check(previous: &str, current: &str) -> Result<()> {
        let previous = parse(previous)?;
        let current = parse(current)?;
        for (class, old) in previous {
            let new = current
                .get(class)
                .ok_or(Error::Invalid("removed coverage class"))?;
            if old.digest != new.digest || old.total != new.total {
                return Err(Error::Invalid("stock coverage denominator changed"));
            }
            if !new.missing.is_subset(&old.missing) {
                return Err(Error::Invalid("newly missing stock asset"));
            }
        }
        Ok(())
    }

    /// Validate `coverage/points.tsv` (line-1 `# max_unset:` ceiling, `# max_zero:`, strictly
    /// sorted unique rows, canonical `count`/`life`/`size` kinds, `unset`/`zero` status, and
    /// non-empty reasons) and return `(max_unset, max_zero)`.
    pub fn validate_points_baseline(text: &str) -> Result<(usize, usize)> {
        let parsed = parse_points_table(text)?;
        Ok((parsed.max_unset, parsed.max_zero))
    }

    /// Verify exact set and kind agreement between live unset size/count/life control-point reads
    /// and `coverage/points.tsv`. Fails both when a baseline row is removed and when an extra or
    /// stale row is present. Rows opted in with `zero` are never refused.
    pub fn verify_points_baseline(
        baseline_text: &str,
        observed: &BTreeMap<(String, String, String, u8), String>,
    ) -> std::result::Result<(), String> {
        let baseline = parse_points_table(baseline_text).map_err(|e| format!("{e}"))?;
        let added: Vec<_> = observed
            .iter()
            .filter(|(key, _)| !baseline.rows.contains_key(*key))
            .collect();
        if !added.is_empty() {
            let preview: Vec<String> = added
                .iter()
                .take(20)
                .map(|((t, s, sys, cp), kind)| format!("{t}\t{s}\t{sys}\t{cp}\t{kind}"))
                .collect();
            return Err(format!(
                "unset control-point regression: {} row(s) missing from coverage/points.tsv (bind the point, set N=0,0,0 in effects.tsv, or opt in with 'zero' in points.tsv):\n  {}",
                added.len(),
                preview.join("\n  ")
            ));
        }
        let stale: Vec<_> = baseline
            .rows
            .keys()
            .filter(|key| !observed.contains_key(*key))
            .collect();
        if !stale.is_empty() {
            let preview: Vec<String> = stale
                .iter()
                .take(20)
                .map(|(t, s, sys, cp)| format!("{t}\t{s}\t{sys}\t{cp}"))
                .collect();
            return Err(format!(
                "unset control-point ratchet: {} baseline row(s) are now set or no longer read — shrink coverage/points.tsv:\n  {}",
                stale.len(),
                preview.join("\n  ")
            ));
        }
        let drifted: Vec<String> = observed
            .iter()
            .filter_map(|(key, actual_kind)| {
                let row = baseline.rows.get(key)?;
                (row.kind != *actual_kind).then(|| {
                    format!(
                        "{}\t{}\t{}\t{}: baseline={}, live={actual_kind}",
                        key.0, key.1, key.2, key.3, row.kind
                    )
                })
            })
            .collect();
        if !drifted.is_empty() {
            return Err(format!(
                "unset control-point kind drift ({} row(s)):\n  {}",
                drifted.len(),
                drifted
                    .iter()
                    .take(20)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n  ")
            ));
        }
        Ok(())
    }

    /// Fail-closed shrink-only ratchet between a previous and current `coverage/points.tsv`:
    /// `max_unset` may only decrease, no new `unset` row may appear, and a `zero` opt-in may not
    /// regress back to `unset`. Reclassifying an `unset` row as `zero` is always allowed.
    pub fn check_points_ratchet(previous: &str, current: &str) -> Result<()> {
        let prev = parse_points_table(previous)?;
        let curr = parse_points_table(current)?;
        if curr.max_unset > prev.max_unset {
            return Err(Error::Invalid(
                "points baseline max_unset ceiling increased",
            ));
        }
        for (key, curr_row) in &curr.rows {
            match prev.rows.get(key) {
                None if curr_row.status == "unset" => {
                    return Err(Error::Invalid(
                        "new unset control point row added to baseline",
                    ));
                }
                Some(prev_row) if prev_row.status == "zero" && curr_row.status == "unset" => {
                    return Err(Error::Invalid("zero opt-in regressed to unset"));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

type PointKey = (String, String, String, u8);

struct PointRow {
    kind: String,
    status: String,
}

struct PointsTable {
    max_unset: usize,
    max_zero: usize,
    rows: BTreeMap<PointKey, PointRow>,
}

fn parse_points_table(text: &str) -> Result<PointsTable> {
    let first = text
        .lines()
        .next()
        .ok_or(Error::Invalid("empty points baseline"))?
        .trim();
    let max_unset = first
        .strip_prefix("# max_unset:")
        .ok_or(Error::Invalid("line 1 must declare # max_unset:"))?
        .trim()
        .parse::<usize>()
        .map_err(|_| Error::Invalid("max_unset header"))?;
    let mut max_zero = None;
    for line in text.lines() {
        if line.trim().is_empty() {
            return Err(Error::Invalid("blank line in points baseline"));
        }
        if let Some(rest) = line.trim().strip_prefix("# max_zero:") {
            max_zero = Some(
                rest.trim()
                    .parse::<usize>()
                    .map_err(|_| Error::Invalid("max_zero header"))?,
            );
        }
    }
    let max_zero = max_zero.ok_or(Error::Invalid("missing # max_zero: header"))?;

    let mut rows = BTreeMap::new();
    let mut prev: Option<PointKey> = None;
    let mut unset_count = 0usize;
    let mut zero_count = 0usize;
    for entry in gemdota_assets::tsv::rows(text) {
        let [trigger, subject, system, cp_str, kind, status, reason] = entry.cols.as_slice() else {
            return Err(Error::Invalid("points baseline column count"));
        };
        if *trigger == "missing" || trigger.is_empty() || subject.is_empty() {
            return Err(Error::Invalid("points baseline trigger or subject"));
        }
        if !system.starts_with("particles/")
            || !system.ends_with(".vpcf")
            || system.chars().any(|c| c.is_ascii_uppercase())
        {
            return Err(Error::Invalid("points baseline system path"));
        }
        let cp = cp_str
            .parse::<u8>()
            .map_err(|_| Error::Invalid("points baseline control point"))?;
        if cp >= 64 {
            return Err(Error::Invalid("points baseline control point out of range"));
        }
        let mut kind_parts = BTreeSet::new();
        for part in kind.split(',') {
            if !matches!(part, "count" | "life" | "size") {
                return Err(Error::Invalid("points baseline kind"));
            }
            kind_parts.insert(part);
        }
        let canonical_kind = kind_parts.into_iter().collect::<Vec<_>>().join(",");
        if canonical_kind != *kind {
            return Err(Error::Invalid("points baseline kind must be sorted unique"));
        }
        match *status {
            "unset" => unset_count += 1,
            "zero" => zero_count += 1,
            _ => return Err(Error::Invalid("points baseline status")),
        }
        let reason = reason.trim();
        if reason.len() < 8 || reason == "needs_triage" {
            return Err(Error::Invalid("points baseline missing or short reason"));
        }
        let key = (
            (*trigger).to_owned(),
            (*subject).to_owned(),
            (*system).to_owned(),
            cp,
        );
        if let Some(p) = &prev
            && *p >= key
        {
            return Err(Error::Invalid(
                "points baseline rows must be strictly sorted and unique",
            ));
        }
        prev = Some(key.clone());
        if rows
            .insert(
                key,
                PointRow {
                    kind: canonical_kind,
                    status: (*status).to_owned(),
                },
            )
            .is_some()
        {
            return Err(Error::Duplicate);
        }
    }
    if unset_count != max_unset {
        return Err(Error::Invalid(
            "unset count differs from # max_unset: ceiling",
        ));
    }
    if zero_count != max_zero {
        return Err(Error::Invalid(
            "zero count differs from # max_zero: ceiling",
        ));
    }
    Ok(PointsTable {
        max_unset,
        max_zero,
        rows,
    })
}

struct Counts<'a> {
    digest: &'a str,
    total: usize,
    passed: usize,
    missing: BTreeSet<&'a str>,
}

fn parse(text: &str) -> Result<BTreeMap<&str, Counts<'_>>> {
    let rows = gemdota_assets::tsv::rows_after_header("coverage.tsv", text, VERSION)
        .map_err(|_| Error::Invalid("coverage schema"))?;
    let number = |s: &str| {
        s.parse::<usize>()
            .map_err(|_| Error::Invalid("coverage count"))
    };
    let mut table = BTreeMap::new();
    for entry in rows {
        match entry.cols.as_slice() {
            ["class", class, passed, total, digest] if digest.len() == 64 => {
                let counts = Counts {
                    digest,
                    total: number(total)?,
                    passed: number(passed)?,
                    missing: BTreeSet::new(),
                };
                if table.insert(*class, counts).is_some() {
                    return Err(Error::Duplicate);
                }
            }
            ["missing", class, asset, _] => {
                let entry = table
                    .get_mut(*class)
                    .ok_or(Error::Invalid("unknown coverage class"))?;
                if !entry.missing.insert(*asset) {
                    return Err(Error::Duplicate);
                }
            }
            _ => return Err(Error::Invalid("coverage record")),
        }
    }
    if table.is_empty()
        || table
            .values()
            .any(|row| row.total.checked_sub(row.passed) != Some(row.missing.len()))
    {
        return Err(Error::Invalid("inconsistent coverage counts"));
    }
    Ok(table)
}

/// Classification of a tracked stock particle system in `coverage/particles.tsv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleStatus {
    /// Bound to runtime cues (`effects.tsv`) or a client runtime constant.
    Bound,
    /// Active in Dota 7.42a gameplay or UI and waiting to be bound.
    UnboundNeeded,
    /// Referenced in Dota 7.42a binaries/scripts; owner/usage needs triage.
    UnboundOpen,
    /// Belongs to a retired or removed ability, item, or mechanic.
    Deprecated,
    /// Belongs to a seasonal, event, or non-standard game mode.
    Seasonal,
}

impl ParticleStatus {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "bound" => Ok(Self::Bound),
            "unbound_needed" => Ok(Self::UnboundNeeded),
            "unbound_open" => Ok(Self::UnboundOpen),
            "deprecated" => Ok(Self::Deprecated),
            "seasonal" => Ok(Self::Seasonal),
            _ => Err(Error::Invalid("particle coverage status")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bound => "bound",
            Self::UnboundNeeded => "unbound_needed",
            Self::UnboundOpen => "unbound_open",
            Self::Deprecated => "deprecated",
            Self::Seasonal => "seasonal",
        }
    }
}

/// Whether the particle player currently supports every operator/feature in a system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParticleSupport {
    /// Every operator and renderer in the system is implemented.
    Playable,
    /// Missing one or more player operators/features (sorted names).
    MissingOps(BTreeSet<String>),
}

impl ParticleSupport {
    fn parse(s: &str) -> Result<Self> {
        if s == "playable" {
            return Ok(Self::Playable);
        }
        let Some(rest) = s.strip_prefix("missing_ops:") else {
            return Err(Error::Invalid("particle coverage support"));
        };
        let ops: BTreeSet<String> = rest
            .split(',')
            .map(str::trim)
            .filter(|op| !op.is_empty())
            .map(str::to_owned)
            .collect();
        if ops.is_empty() {
            return Err(Error::Invalid("empty missing_ops list"));
        }
        Ok(Self::MissingOps(ops))
    }

    pub fn is_playable(&self) -> bool {
        matches!(self, Self::Playable)
    }

    pub fn format_tsv(&self) -> String {
        match self {
            Self::Playable => "playable".to_owned(),
            Self::MissingOps(ops) => {
                let mut out = String::from("missing_ops:");
                for (i, op) in ops.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(op);
                }
                out
            }
        }
    }
}

/// One classified row from `coverage/particles.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticleCoverageRow {
    pub status: ParticleStatus,
    pub support: ParticleSupport,
    pub owner_or_reason: String,
}

/// Parsed and validated `coverage/particles.tsv` report with monotonic ratchet ceilings.
#[derive(Clone, Debug)]
pub struct ParticleCoverage {
    pub tracked_systems: usize,
    pub max_unbound_needed: usize,
    pub max_unbound_open: usize,
    pub max_deprecated: usize,
    pub max_seasonal: usize,
    pub max_missing_ops: usize,
    pub max_bound_missing_ops: usize,
    pub max_unread_settings: usize,
    pub max_untested_settings: usize,
    pub rows: BTreeMap<String, ParticleCoverageRow>,
    pub unread_settings: BTreeMap<(String, String), String>,
}

impl ParticleCoverage {
    /// Normalize a raw particle path (`particles/.../*.vpcf[_c]`) into lowercase slash form.
    #[must_use]
    pub fn normalize_path(raw: &str) -> Option<String> {
        let trimmed = raw.trim().replace('\\', "/").to_ascii_lowercase();
        let path = trimmed.strip_suffix("_c").unwrap_or(&trimmed);
        if path.starts_with("particles/") && path.ends_with(".vpcf") {
            Some(path.to_owned())
        } else {
            None
        }
    }

    /// Return all enabled child particle system paths (`m_Children`) referenced by a KV3 root.
    #[must_use]
    pub fn enabled_children(root: &heatel::kv3::Value) -> Vec<String> {
        let mut out = Vec::new();
        for child in root
            .get("m_Children")
            .map(heatel::kv3::Value::slice)
            .unwrap_or_default()
        {
            if child
                .get("m_bDisableChild")
                .and_then(heatel::kv3::Value::as_bool)
                == Some(true)
            {
                continue;
            }
            if let Some(raw) = child.str_field("m_ChildRef")
                && let Some(norm) = Self::normalize_path(raw)
            {
                out.push(norm);
            }
        }
        out
    }

    /// Expand `roots` plus every transitive enabled child particle system reachable via
    /// `m_Children` in `install`.
    pub fn expand_tree(install: &Install, roots: &BTreeSet<String>) -> Result<BTreeSet<String>> {
        let mut visited: BTreeSet<String> = roots.clone();
        let mut frontier: Vec<String> = roots.iter().cloned().collect();
        while !frontier.is_empty() {
            let discovered: Result<Vec<Vec<String>>> = frontier
                .par_iter()
                .map(|path| -> Result<Vec<String>> {
                    if !install.contains_resource(path) {
                        return Ok(Vec::new());
                    }
                    let bytes = install.read(&format!("{path}_c"))?;
                    let resource = Resource::parse(&bytes)?;
                    match resource.kv3(b"DATA") {
                        Some(doc) => Ok(Self::enabled_children(&doc?.root)),
                        None => Ok(Vec::new()),
                    }
                })
                .collect();
            let mut next = Vec::new();
            for group in discovered? {
                for child in group {
                    if visited.insert(child.clone()) {
                        next.push(child);
                    }
                }
            }
            frontier = next;
        }
        Ok(visited)
    }
    /// Parse `coverage/particles.tsv`, verifying sorted unique paths, valid statuses,
    /// non-empty non-placeholder reasons, and exact match against its declared ratchet ceilings.
    pub fn parse(text: &str) -> Result<Self> {
        let mut tracked_systems = None;
        let mut max_unbound_needed = None;
        let mut max_unbound_open = None;
        let mut max_deprecated = None;
        let mut max_seasonal = None;
        let mut max_missing_ops = None;
        let mut max_bound_missing_ops = None;
        let mut max_unread_settings = None;
        let mut max_untested_settings = None;
        let mut unread_settings = BTreeMap::new();
        let mut previous_unread: Option<(String, String)> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            let parse_u = |v: &str, name: &'static str| {
                v.trim().parse::<usize>().map_err(|_| Error::Invalid(name))
            };
            if let Some(v) = trimmed.strip_prefix("# tracked_systems:") {
                tracked_systems = Some(parse_u(v, "tracked_systems header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_unbound_needed:") {
                max_unbound_needed = Some(parse_u(v, "max_unbound_needed header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_unbound_open:") {
                max_unbound_open = Some(parse_u(v, "max_unbound_open header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_deprecated:") {
                max_deprecated = Some(parse_u(v, "max_deprecated header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_seasonal:") {
                max_seasonal = Some(parse_u(v, "max_seasonal header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_missing_ops:") {
                max_missing_ops = Some(parse_u(v, "max_missing_ops header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_bound_missing_ops:") {
                max_bound_missing_ops = Some(parse_u(v, "max_bound_missing_ops header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_unread_settings:") {
                max_unread_settings = Some(parse_u(v, "max_unread_settings header")?);
            } else if let Some(v) = trimmed.strip_prefix("# max_untested_settings:") {
                max_untested_settings = Some(parse_u(v, "max_untested_settings header")?);
            } else if let Some(rest) = line.strip_prefix("# unread_setting\t") {
                let cols: Vec<&str> = rest.split('\t').collect();
                let [class, member, reason] = cols.as_slice() else {
                    return Err(Error::Invalid("unread_setting column count"));
                };
                let (class, member, reason) = (class.trim(), member.trim(), reason.trim());
                if !class.starts_with("C_") || member.is_empty() {
                    return Err(Error::Invalid("unread_setting class or member"));
                }
                if reason.len() < 8 || reason == "needs_triage" {
                    return Err(Error::Invalid("empty or short unread_setting reason"));
                }
                let key = (class.to_owned(), member.to_owned());
                if let Some(prev) = &previous_unread
                    && *prev >= key
                {
                    return Err(Error::Invalid(
                        "unread_setting rows must be strictly sorted and unique",
                    ));
                }
                previous_unread = Some(key.clone());
                if unread_settings.insert(key, reason.to_owned()).is_some() {
                    return Err(Error::Duplicate);
                }
            }
        }
        let tracked_systems =
            tracked_systems.ok_or(Error::Invalid("missing tracked_systems header"))?;
        let max_unbound_needed =
            max_unbound_needed.ok_or(Error::Invalid("missing max_unbound_needed header"))?;
        let max_unbound_open =
            max_unbound_open.ok_or(Error::Invalid("missing max_unbound_open header"))?;
        let max_deprecated =
            max_deprecated.ok_or(Error::Invalid("missing max_deprecated header"))?;
        let max_seasonal = max_seasonal.ok_or(Error::Invalid("missing max_seasonal header"))?;
        let max_missing_ops =
            max_missing_ops.ok_or(Error::Invalid("missing max_missing_ops header"))?;
        let max_bound_missing_ops =
            max_bound_missing_ops.ok_or(Error::Invalid("missing max_bound_missing_ops header"))?;
        let max_unread_settings =
            max_unread_settings.ok_or(Error::Invalid("missing max_unread_settings header"))?;
        let max_untested_settings =
            max_untested_settings.ok_or(Error::Invalid("missing max_untested_settings header"))?;

        let mut rows = BTreeMap::new();
        let mut previous_path: Option<String> = None;
        for entry in gemdota_assets::tsv::rows(text) {
            let [system, status, support, owner_or_reason] = entry.cols.as_slice() else {
                return Err(Error::Invalid("particle coverage column count"));
            };
            if !system.starts_with("particles/")
                || !system.ends_with(".vpcf")
                || system.chars().any(|c| c.is_ascii_uppercase())
            {
                return Err(Error::Invalid("particle coverage system path"));
            }
            if let Some(prev) = &previous_path
                && prev.as_str() >= *system
            {
                return Err(Error::Invalid(
                    "particle coverage rows must be strictly sorted",
                ));
            }
            previous_path = Some((*system).to_owned());

            let owner_or_reason = owner_or_reason.trim();
            if owner_or_reason.is_empty() || owner_or_reason == "needs_triage" {
                return Err(Error::Invalid(
                    "empty or placeholder particle coverage owner_or_reason",
                ));
            }
            let row = ParticleCoverageRow {
                status: ParticleStatus::parse(status)?,
                support: ParticleSupport::parse(support)?,
                owner_or_reason: owner_or_reason.to_owned(),
            };
            if rows.insert((*system).to_owned(), row).is_some() {
                return Err(Error::Duplicate);
            }
        }
        if rows.is_empty() {
            return Err(Error::Invalid("empty particle coverage table"));
        }

        let report = Self {
            tracked_systems,
            max_unbound_needed,
            max_unbound_open,
            max_deprecated,
            max_seasonal,
            max_missing_ops,
            max_bound_missing_ops,
            max_unread_settings,
            max_untested_settings,
            rows,
            unread_settings,
        };
        report.verify_ceilings()?;
        Ok(report)
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        writeln!(out, "# tracked_systems: {}", self.rows.len()).expect("write");
        writeln!(
            out,
            "# max_unbound_needed: {}",
            self.count_status(ParticleStatus::UnboundNeeded)
        )
        .expect("write");
        writeln!(
            out,
            "# max_unbound_open: {}",
            self.count_status(ParticleStatus::UnboundOpen)
        )
        .expect("write");
        writeln!(
            out,
            "# max_deprecated: {}",
            self.count_status(ParticleStatus::Deprecated)
        )
        .expect("write");
        writeln!(
            out,
            "# max_seasonal: {}",
            self.count_status(ParticleStatus::Seasonal)
        )
        .expect("write");
        writeln!(out, "# max_missing_ops: {}", self.count_missing_ops()).expect("write");
        writeln!(
            out,
            "# max_bound_missing_ops: {}",
            self.count_bound_missing_ops()
        )
        .expect("write");
        writeln!(out, "# max_unread_settings: {}", self.unread_settings.len()).expect("write");
        writeln!(
            out,
            "# max_untested_settings: {}",
            self.max_untested_settings
        )
        .expect("write");
        for (system, row) in &self.rows {
            writeln!(
                out,
                "{system}\t{}\t{}\t{}",
                row.status.as_str(),
                row.support.format_tsv(),
                row.owner_or_reason
            )
            .expect("write");
        }
        for ((class, member), reason) in &self.unread_settings {
            writeln!(out, "# unread_setting\t{class}\t{member}\t{reason}").expect("write");
        }
        out
    }

    pub fn count_status(&self, status: ParticleStatus) -> usize {
        self.rows.values().filter(|r| r.status == status).count()
    }

    pub fn count_missing_ops(&self) -> usize {
        self.rows
            .values()
            .filter(|r| !r.support.is_playable())
            .count()
    }

    pub fn count_bound_missing_ops(&self) -> usize {
        self.rows
            .values()
            .filter(|r| r.status == ParticleStatus::Bound && !r.support.is_playable())
            .count()
    }

    fn verify_ceilings(&self) -> Result<()> {
        if self.rows.len() != self.tracked_systems {
            return Err(Error::Invalid(
                "tracked particle count differs from tracked_systems header",
            ));
        }
        if self.count_status(ParticleStatus::UnboundNeeded) != self.max_unbound_needed {
            return Err(Error::Invalid(
                "unbound_needed count differs from max_unbound_needed ceiling",
            ));
        }
        if self.count_status(ParticleStatus::UnboundOpen) != self.max_unbound_open {
            return Err(Error::Invalid(
                "unbound_open count differs from max_unbound_open ceiling",
            ));
        }
        if self.count_status(ParticleStatus::Deprecated) != self.max_deprecated {
            return Err(Error::Invalid(
                "deprecated count differs from max_deprecated ceiling",
            ));
        }
        if self.count_status(ParticleStatus::Seasonal) != self.max_seasonal {
            return Err(Error::Invalid(
                "seasonal count differs from max_seasonal ceiling",
            ));
        }
        if self.count_missing_ops() != self.max_missing_ops {
            return Err(Error::Invalid(
                "missing_ops count differs from max_missing_ops ceiling",
            ));
        }
        if self.count_bound_missing_ops() != self.max_bound_missing_ops {
            return Err(Error::Invalid(
                "bound missing_ops count differs from max_bound_missing_ops ceiling",
            ));
        }
        if self.unread_settings.len() != self.max_unread_settings {
            return Err(Error::Invalid(
                "unread_settings count differs from max_unread_settings ceiling",
            ));
        }
        Ok(())
    }

    /// Verify that the set of `bound` systems lacking an operator matches `observed` exactly
    /// (both regressions and newly playable systems fail closed).
    pub fn verify_bound_missing_ops(
        &self,
        observed: &BTreeSet<String>,
    ) -> std::result::Result<(), String> {
        let listed: BTreeSet<&String> = self
            .rows
            .iter()
            .filter(|(_, row)| row.status == ParticleStatus::Bound && !row.support.is_playable())
            .map(|(system, _)| system)
            .collect();
        let unbaselined: Vec<&String> = observed
            .iter()
            .filter(|system| !listed.contains(system))
            .collect();
        if !unbaselined.is_empty() {
            let preview: Vec<&str> = unbaselined.iter().take(20).map(|s| s.as_str()).collect();
            return Err(format!(
                "bound particle missing-operator regression: {} bound system(s) lack an operator:\n  {}",
                unbaselined.len(),
                preview.join("\n  ")
            ));
        }
        let stale: Vec<&String> = listed
            .into_iter()
            .filter(|system| !observed.contains(*system))
            .collect();
        if !stale.is_empty() {
            let preview: Vec<&str> = stale.iter().take(20).map(|s| s.as_str()).collect();
            return Err(format!(
                "bound particle missing-operator ratchet: {} bound system(s) are now playable — shrink coverage/particles.tsv:\n  {}",
                stale.len(),
                preview.join("\n  ")
            ));
        }
        Ok(())
    }

    /// Verify that every system in `required` (map entities, code references) stands in the ledger.
    pub fn verify_required_systems(
        &self,
        required: &BTreeSet<String>,
        source_label: &str,
    ) -> std::result::Result<(), String> {
        let missing: Vec<&String> = required
            .iter()
            .filter(|system| !self.rows.contains_key(*system))
            .collect();
        if !missing.is_empty() {
            let preview: Vec<&str> = missing.iter().take(20).map(|s| s.as_str()).collect();
            return Err(format!(
                "{source_label}: {} system(s) missing from coverage/particles.tsv:\n  {}",
                missing.len(),
                preview.join("\n  ")
            ));
        }
        Ok(())
    }

    /// Verify exact set equality between observed unread stage settings and the shrink-only
    /// baseline in `coverage/particles.tsv`.
    pub fn verify_unread_settings(
        &self,
        observed: &BTreeSet<(String, String)>,
    ) -> std::result::Result<(), String> {
        let added: Vec<&(String, String)> = observed
            .iter()
            .filter(|key| !self.unread_settings.contains_key(*key))
            .collect();
        if !added.is_empty() {
            let preview: Vec<String> = added
                .iter()
                .take(20)
                .map(|(class, member)| format!("{class}\t{member}"))
                .collect();
            return Err(format!(
                "unread stage settings regression: {} unread setting(s) missing from baseline:\n  {}",
                added.len(),
                preview.join("\n  ")
            ));
        }
        let stale: Vec<&(String, String)> = self
            .unread_settings
            .keys()
            .filter(|key| !observed.contains(*key))
            .collect();
        if !stale.is_empty() {
            let preview: Vec<String> = stale
                .iter()
                .take(20)
                .map(|(class, member)| format!("{class}\t{member}"))
                .collect();
            return Err(format!(
                "unread stage settings ratchet: {} baseline entry/entries are now read or absent — shrink coverage/particles.tsv:\n  {}",
                stale.len(),
                preview.join("\n  ")
            ));
        }
        Ok(())
    }

    /// Verify exact count agreement for stage settings omitted from ablation because no sample
    /// of their stage compiles as supported. Fails both when new untested settings creep in and
    /// when newly supported stages drop the count below `# max_untested_settings:`.
    pub fn verify_untested_settings(
        &self,
        observed_count: usize,
    ) -> std::result::Result<(), String> {
        if observed_count > self.max_untested_settings {
            return Err(format!(
                "untested stage settings regression: observed {observed_count} > # max_untested_settings: {}",
                self.max_untested_settings
            ));
        }
        if observed_count < self.max_untested_settings {
            return Err(format!(
                "untested stage settings ratchet: observed {observed_count} < # max_untested_settings: {} — tighten coverage/particles.tsv",
                self.max_untested_settings
            ));
        }
        Ok(())
    }

    /// Verify that the set of `bound` rows matches the runtime-bound particle systems exactly.
    pub fn verify_bindings(&self, bound_systems: &BTreeSet<String>) -> Result<()> {
        for system in bound_systems {
            match self.rows.get(system) {
                Some(row) if row.status == ParticleStatus::Bound => {}
                Some(_) => {
                    return Err(Error::Invalid(
                        "runtime-bound particle is not marked bound in coverage/particles.tsv",
                    ));
                }
                None => {
                    return Err(Error::Invalid(
                        "runtime-bound particle is missing from coverage/particles.tsv",
                    ));
                }
            }
        }
        for (system, row) in &self.rows {
            if row.status == ParticleStatus::Bound && !bound_systems.contains(system) {
                return Err(Error::Invalid(
                    "bound row in coverage/particles.tsv is not bound in runtime tables",
                ));
            }
        }
        Ok(())
    }

    /// Fail-closed monotonic ratchet between a previous and current `coverage/particles.tsv`:
    /// no bound system may regress to unbound, no newly bound system may lack an operator, no new
    /// unbound system may appear, ceilings may only decrease, no system may gain new missing
    /// operators, and no new unread stage setting may enter the baseline.
    pub fn check(previous: &str, current: &str) -> Result<()> {
        let prev = Self::parse(previous)?;
        let curr = Self::parse(current)?;
        if curr.max_unbound_needed > prev.max_unbound_needed
            || curr.max_unbound_open > prev.max_unbound_open
            || curr.max_deprecated > prev.max_deprecated
            || curr.max_seasonal > prev.max_seasonal
            || curr.max_missing_ops > prev.max_missing_ops
            || curr.max_bound_missing_ops > prev.max_bound_missing_ops
            || curr.max_unread_settings > prev.max_unread_settings
            || curr.max_untested_settings > prev.max_untested_settings
        {
            return Err(Error::Invalid(
                "particle coverage ratchet ceiling increased",
            ));
        }
        for (system, old) in &prev.rows {
            let new = curr
                .rows
                .get(system)
                .ok_or(Error::Invalid("removed tracked particle from coverage"))?;
            if old.status == ParticleStatus::Bound && new.status != ParticleStatus::Bound {
                return Err(Error::Invalid("bound particle regressed to unbound"));
            }
            if old.status != ParticleStatus::Bound
                && new.status == ParticleStatus::Bound
                && !new.support.is_playable()
            {
                return Err(Error::Invalid("bound particle lacks a particle operator"));
            }
            if old.status == ParticleStatus::UnboundNeeded
                && matches!(
                    new.status,
                    ParticleStatus::Deprecated | ParticleStatus::Seasonal
                )
            {
                return Err(Error::Invalid(
                    "unbound_needed particle reclassified as deprecated or seasonal",
                ));
            }
            if matches!(
                old.status,
                ParticleStatus::Deprecated | ParticleStatus::Seasonal
            ) && matches!(
                new.status,
                ParticleStatus::UnboundNeeded | ParticleStatus::UnboundOpen
            ) {
                return Err(Error::Invalid(
                    "classified particle regressed to unbound_needed/unbound_open",
                ));
            }
            match (&old.support, &new.support) {
                (ParticleSupport::Playable, ParticleSupport::MissingOps(_)) => {
                    return Err(Error::Invalid("playable particle gained missing operators"));
                }
                (ParticleSupport::MissingOps(old_ops), ParticleSupport::MissingOps(new_ops))
                    if !new_ops.is_subset(old_ops) =>
                {
                    return Err(Error::Invalid("particle gained new missing operator"));
                }
                _ => {}
            }
        }
        for (system, new) in &curr.rows {
            if !prev.rows.contains_key(system) {
                if matches!(
                    new.status,
                    ParticleStatus::UnboundNeeded | ParticleStatus::UnboundOpen
                ) {
                    return Err(Error::Invalid("new unbound particle added without binding"));
                }
                if new.status == ParticleStatus::Bound && !new.support.is_playable() {
                    return Err(Error::Invalid(
                        "new bound particle lacks a particle operator",
                    ));
                }
            }
        }
        for key in curr.unread_settings.keys() {
            if !prev.unread_settings.contains_key(key) {
                return Err(Error::Invalid(
                    "new unread particle stage setting added to baseline",
                ));
            }
        }
        Ok(())
    }
}
