//! Rank classes by the number of complete hero trees each would add. Include
//! every reachable declaration. A separate missing asset cannot be fixed by an op.
use gemdota2_particles::bridge::Coverage;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct Impact {
    blocked: Vec<(String, BTreeSet<String>)>,
    complete: BTreeSet<String>,
}
impl Impact {
    pub fn add(&mut self, path: &str, report: &Coverage) {
        if report.program_complete() {
            self.complete.insert(path.to_owned());
            return;
        }
        if !report.missing_children.is_empty() {
            return;
        }
        let mut gaps: BTreeSet<_> = report
            .unsupported
            .keys()
            .chain(report.renderer_gaps.keys())
            .cloned()
            .collect();
        if !report.unresolved.is_empty() {
            gaps.insert("unresolved_asset".into());
        }
        self.blocked.push((path.to_owned(), gaps));
    }

    pub fn finish(self, prior: Option<&str>) {
        let before = prior
            .map(|file| std::fs::read_to_string(file).expect("read previous complete tree paths"));
        let mut lost = 0;
        if let Some(before) = before {
            for path in before.lines() {
                if !self.complete.contains(path) {
                    eprintln!("regression {path}");
                    lost += 1;
                }
            }
        }
        for path in &self.complete {
            println!("complete {path}");
        }
        let mut counts: BTreeMap<String, (usize, usize, String)> = BTreeMap::new();
        for (path, gaps) in &self.blocked {
            for gap in gaps {
                let info = counts.entry(gap.clone()).or_default();
                info.1 += 1;
                if gaps.len() == 1 {
                    info.0 += 1;
                    if info.2.is_empty() || path < &info.2 {
                        info.2.clone_from(path);
                    }
                }
            }
        }
        let mut classes: Vec<_> = counts.into_iter().collect();
        classes.sort_by_key(|(_, v)| std::cmp::Reverse((v.0, v.1)));
        for (class, (only, total, example)) in classes {
            println!("impact {only} {total} {class} {example}");
        }
        assert_eq!(lost, 0, "previously complete trees were lost");
        assert!(
            self.complete.len() >= 16_980,
            "build 6997 complete-tree coverage fell"
        );
    }
}
