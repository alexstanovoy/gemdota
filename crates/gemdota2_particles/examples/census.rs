//! No arguments scans all installed hero definitions as roots. With file stems,
//! report the exact unsupported occurrences in each chosen effect tree.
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
        "{name} initial={} capacity={} emit={:?}",
        s.initial_particles,
        s.max_particles,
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
        renderers
    );
    for c in &s.constraints {
        println!("  constraint {:?}", c.class);
    }
    for child in &def.children {
        inspect(&child.definition, seen);
    }
}

fn main() {
    let archive = install();
    let mut details = false;
    for name in std::env::args().skip(1) {
        details = true;
        let tree = bridge::compile(&archive.hero(&name), archive).unwrap();
        println!("{name} {:?}", tree.coverage);
        inspect(&tree.definition, &mut BTreeSet::new());
    }
    if details {
        return;
    }
    let mut classes = BTreeMap::new();
    let mut roots = 0;
    let mut errors = 0;
    let (mut full, mut resolved, mut simulated, mut rendered) = (0, 0, 0, 0);
    let (mut systems, mut capacity, mut stages, mut renderers) = (0, 0, 0, 0);
    for entry in archive.package.entries() {
        let path = entry.path();
        let Some(root) = path
            .strip_suffix("_c")
            .filter(|name| name.starts_with("particles/units/heroes/") && name.ends_with(".vpcf"))
        else {
            continue;
        };
        roots += 1;
        let tree = match bridge::compile(root, archive) {
            Ok(tree) => tree,
            Err(error) => {
                eprintln!("{error}");
                errors += 1;
                continue;
            }
        };
        let c = tree.coverage;
        full += usize::from(c.program_complete());
        resolved += usize::from(c.dependencies_resolved());
        simulated += usize::from(c.missing_children.is_empty() && c.unsupported.is_empty());
        rendered += usize::from(c.missing_children.is_empty() && c.renderer_gaps.is_empty());
        systems += c.systems;
        capacity += c.capacity;
        stages += c.stages;
        renderers += c.renderers;
        for (class, count) in c.unsupported.into_iter().chain(c.renderer_gaps) {
            *classes.entry(class).or_insert(0) += count;
        }
    }
    println!(
        "roots={roots} failed={errors} deps={resolved} stages={simulated} renderers={rendered} program={full}"
    );
    println!("expanded={systems} slots={capacity} stages={stages} renderers={renderers}");
    let mut classes: Vec<_> = classes.into_iter().collect();
    classes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (class, count) in classes {
        println!("{count} {class}");
    }
}
