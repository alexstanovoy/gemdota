//! A denominator is the complete set of stock logical names for a class.
//! Comparisons reject both a smaller count and any new individual failure.
use crate::{Error, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

const VERSION: &str = "GD2-COVERAGE\t1\t6997";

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
    let mut lines = text.lines();
    if lines.next() != Some(VERSION) {
        return Err(Error::Invalid("coverage schema or game build"));
    }
    let number = |s: &str| {
        s.parse::<usize>()
            .map_err(|_| Error::Invalid("coverage count"))
    };
    let mut table = BTreeMap::new();
    for line in lines {
        let row = line.split('\t').collect::<Vec<_>>();
        match *row.as_slice() {
            ["class", class, passed, total, digest] if digest.len() == 64 => {
                let counts = Counts {
                    digest,
                    total: number(total)?,
                    passed: number(passed)?,
                    missing: BTreeSet::new(),
                };
                if table.insert(class, counts).is_some() {
                    return Err(Error::Duplicate);
                }
            }
            ["missing", class, asset, _] => {
                let entry = table
                    .get_mut(class)
                    .ok_or(Error::Invalid("unknown coverage class"))?;
                if !entry.missing.insert(asset) {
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
