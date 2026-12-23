//! No arguments scans all installed hero definitions as roots. With file stems of heroes' systems
//! or whole paths, report the exact unsupported occurrences in each chosen effect tree. With `--table FILE` scan
//! the systems of `gemdota2_cooker/data/effects_7029.tsv` and tell which are not complete, and
//! with `--why` after that what each of them lacks.
#[path = "census/frame_cost.rs"]
mod frame_cost;
#[path = "census/impact.rs"]
mod impact;
#[path = "../tests/support/mod.rs"]
mod support;
use gemdota2_particles::bridge::{self, SystemDefinition};
use std::collections::{BTreeMap, BTreeSet};
use support::install;

fn inspect(def: &SystemDefinition, seen: &mut BTreeSet<String>) {
    if !seen.insert(def.path.to_string()) {
        return;
    }
    let s = install().read(&def.path).unwrap();
    let name = def.path.rsplit('/').next().unwrap();
    println!(
        "{name} initial={} capacity={} room={} emit={:?}",
        s.initial_particles,
        s.max_particles,
        def.room,
        s.emitters.iter().map(|f| &f.class).collect::<Vec<_>>()
    );
    macro_rules! gaps { ($($list:ident),*) => { $(for (index,f) in s.$list.iter().enumerate(){
        if !def.$list.iter().any(|stage|stage.ordinal==index) {
            print!("  {} {} {:?}",stringify!($list),index,f.class);
            if !f.timing.is_always(){print!(" {:?}",f.timing);}
            println!();
        }
    })* } }
    gaps!(
        pre_emission,
        emitters,
        initializers,
        operators,
        forces,
        constraints,
        renderers
    );
    for child in &def.children {
        inspect(&child.definition, seen);
    }
}

#[derive(Default)]
struct Census {
    roots: usize,
    failed: usize,
    deps: usize,
    stages: usize,
    renderers: usize,
    program: usize,
    expanded: usize,
    slots: usize,
    room: usize,
    functions: usize,
    draws: usize,
    missing_children: usize,
    unsupported: usize,
    renderer_gaps: usize,
    classes: BTreeMap<String, usize>,
}

impl Census {
    fn include(&mut self, tree: Option<&bridge::Coverage>) {
        self.roots += 1;
        let Some(c) = tree else {
            self.failed += 1;
            return;
        };
        self.deps += usize::from(c.dependencies_resolved());
        self.stages += usize::from(c.missing_children.is_empty() && c.unsupported.is_empty());
        self.renderers += usize::from(c.missing_children.is_empty() && c.renderer_gaps.is_empty());
        self.program += usize::from(c.program_complete());
        self.expanded += c.systems;
        self.slots += c.capacity;
        self.room += c.room;
        self.functions += c.stages;
        self.draws += c.renderers;
        self.missing_children += c.missing_occurrences;
        self.unsupported += c.unsupported.values().sum::<usize>();
        self.renderer_gaps += c.renderer_gaps.values().sum::<usize>();
        for (class, n) in c.unsupported.iter().chain(&c.renderer_gaps) {
            *self.classes.entry(class.clone()).or_default() += n;
        }
    }

    fn report(self, name: &str) {
        println!(
            "{name} roots={} failed={} deps={} stages={} renderers={} program={}",
            self.roots, self.failed, self.deps, self.stages, self.renderers, self.program
        );
        println!(
            "{name} expanded={} slots={} room={} missing_children={} stages={} stage_gaps={} renderers={} renderer_gaps={}",
            self.expanded,
            self.slots,
            self.room,
            self.missing_children,
            self.functions,
            self.unsupported,
            self.draws,
            self.renderer_gaps
        );
        let mut classes: Vec<_> = self.classes.into_iter().collect();
        classes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        for (class, count) in classes {
            println!("{name} {count} {class}");
        }
    }
}

fn census(all: bool, impact: bool, prior: Option<&str>) {
    let mut rank = impact::Impact::default();
    let archive = install();
    let mut package = Census::default();
    let mut heroes = Census::default();
    for entry in archive.package.entries() {
        let path = entry.path();
        if !path.ends_with(".vpcf_c") {
            continue;
        }
        let hero = path.starts_with("particles/units/heroes/");
        if !hero && !all {
            continue;
        }
        let root = path.trim_end_matches("_c");
        let result = bridge::compile(root, archive);
        if let Err(error) = &result {
            eprintln!("{error}");
        }
        let coverage = result.as_ref().ok().map(|tree| &tree.coverage);
        if hero {
            heroes.include(coverage);
            if impact && let Some(c) = coverage {
                rank.add(root, c);
            }
        }
        if all {
            package.include(coverage);
        }
    }
    assert_eq!(heroes.roots, 21_570, "expected the build 6997 hero corpus");
    assert!(
        heroes.program >= 17_493,
        "complete hero tree count fell to {}",
        heroes.program
    );
    heroes.report("heroes");
    if impact {
        rank.finish(prior);
    }
    if all {
        package.report("package");
    }
}

/// How many of the systems that the facts of a match start are complete.
fn table(path: &str, why: bool) {
    let mut seen = BTreeSet::new();
    let text = std::fs::read_to_string(path).expect("the table");
    let rows = text.lines().filter(|line| !line.starts_with('#'));
    let systems: BTreeSet<&str> = rows.filter_map(|row| row.split('\t').nth(3)).collect();
    let mut bound = Census::default();
    for system in systems {
        let tree = bridge::compile(system, install());
        let coverage = tree.as_ref().ok().map(|tree| &tree.coverage);
        bound.include(coverage);
        match coverage {
            None => println!("fails {system}"),
            Some(c) if !c.program_complete() => {
                let gaps = c.unsupported.iter().chain(&c.renderer_gaps);
                let gaps: Vec<_> = gaps.map(|(class, n)| format!("{class}*{n}")).collect();
                println!("partial {system} {}", gaps.join(" "));
                if let Some(tree) = tree.as_ref().ok().filter(|_| why) {
                    inspect(&tree.definition, &mut seen);
                }
            }
            Some(_) => {}
        }
    }
    bound.report("table");
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let all = args.first().is_some_and(|value| value == "--all");
    if all {
        args.remove(0);
    }
    if let [option, path, why @ ..] = args.as_slice()
        && option == "--table"
    {
        return table(path, why == ["--why"]);
    }
    if args.first().is_some_and(|value| value == "--impact") {
        return census(all, true, args.get(1).map(String::as_str));
    }
    if args.first().is_some_and(|value| value == "--frames") {
        frame_cost::run(&args[1..]);
    } else {
        for name in &args {
            let is_path = name.contains('/');
            let path = if is_path {
                name.clone()
            } else {
                install().hero(name)
            };
            let tree = bridge::compile(&path, install()).unwrap();
            println!("{name} {:?}", tree.coverage);
            inspect(&tree.definition, &mut BTreeSet::new());
        }
    }
    if all || args.is_empty() {
        census(all, false, None);
    }
}
