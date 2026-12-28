//! A denominator is the complete set of stock logical names for a class.
//! Comparisons reject both a smaller count and any new individual failure.
use crate::{Error, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const VERSION: &str = "GD2-COVERAGE\t1\t7029";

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
}

struct Counts<'a> {
    digest: &'a str,
    total: usize,
    passed: usize,
    missing: BTreeSet<&'a str>,
}

fn parse(text: &str) -> Result<BTreeMap<&str, Counts<'_>>> {
    let rows = gemdota2_assets::tsv::rows_after_header("coverage.tsv", text, VERSION)
        .map_err(|_| Error::Invalid("coverage schema or game build"))?;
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
    /// Bound to runtime cues (`effects_7029.tsv`) or a client runtime constant.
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
    pub rows: BTreeMap<String, ParticleCoverageRow>,
}

impl ParticleCoverage {
    /// Parse `coverage/particles.tsv`, verifying sorted unique paths, valid statuses,
    /// non-empty non-placeholder reasons, and exact match against its declared ratchet ceilings.
    pub fn parse(text: &str) -> Result<Self> {
        let mut tracked_systems = None;
        let mut max_unbound_needed = None;
        let mut max_unbound_open = None;
        let mut max_deprecated = None;
        let mut max_seasonal = None;
        let mut max_missing_ops = None;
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

        let mut rows = BTreeMap::new();
        let mut previous_path: Option<String> = None;
        for entry in gemdota2_assets::tsv::rows(text) {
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
            rows,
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
    /// no bound system may regress to unbound, no new unbound system may appear, ceilings may
    /// only decrease, and no system may gain new missing operators.
    pub fn check(previous: &str, current: &str) -> Result<()> {
        let prev = Self::parse(previous)?;
        let curr = Self::parse(current)?;
        if curr.max_unbound_needed > prev.max_unbound_needed
            || curr.max_unbound_open > prev.max_unbound_open
            || curr.max_deprecated > prev.max_deprecated
            || curr.max_seasonal > prev.max_seasonal
            || curr.max_missing_ops > prev.max_missing_ops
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
            if !prev.rows.contains_key(system)
                && matches!(
                    new.status,
                    ParticleStatus::UnboundNeeded | ParticleStatus::UnboundOpen
                )
            {
                return Err(Error::Invalid("new unbound particle added without binding"));
            }
        }
        Ok(())
    }
}
