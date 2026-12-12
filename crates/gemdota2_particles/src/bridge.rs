//! The cook boundary. The host owns the archive, snapshot decoding and asset registry.
//! Paths are the uncompiled names from the resource, including the extension.

use heatel::particle as source;
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::Arc,
};

/// Lookup failures keep their path and cause. There is no substitute resource.
pub trait Resources {
    fn system(&self, path: &str) -> Result<source::System, String>;
    fn resolve(&self, kind: AssetKind, path: &str) -> Option<AssetId>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssetKind {
    Texture,
    Material,
    Model,
}

/// A slot in the host's immutable asset table. Zero is reserved for absence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetId(NonZeroU32);

impl AssetId {
    pub const fn new(raw: u32) -> Option<Self> {
        match NonZeroU32::new(raw) {
            Some(id) => Some(Self(id)),
            None => None,
        }
    }
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Debug)]
pub struct CompiledEffect {
    pub definition: Arc<SystemDefinition>,
    pub coverage: Coverage,
}

/// Counts are over expanded declarations. A repeated child contributes again, even on
/// a delay or in the end cap. Nothing here attests to the trigger or the final image.
#[derive(Default, Debug)]
pub struct Coverage {
    pub systems: usize,
    pub unique: usize,
    pub capacity: usize,
    pub delayed: usize,
    pub end_caps: usize,
    pub missing_children: BTreeMap<String, String>,
    pub unsupported: BTreeMap<String, usize>,
    pub unresolved: BTreeMap<String, usize>,
}

#[derive(Debug)]
pub struct SystemDefinition {
    pub path: Arc<str>,
    pub children: Vec<ChildSystem>,
    pub max_particles: usize,
}

#[derive(Debug)]
pub struct ChildSystem {
    pub definition: Arc<SystemDefinition>,
    pub ordinal: usize,
    pub delay: f32,
    pub end_cap: bool,
}

// Bounds on untrusted expanded graphs. Reject oversize definitions before allocation,
// without changing the declared particle count or silently truncating descendants.
const MAX_DEPTH: usize = 32;
const MAX_SYSTEMS: usize = 1024;
const MAX_TREE_CAPACITY: usize = 262_144;

pub fn compile(path: &str, resources: &impl Resources) -> Result<CompiledEffect, String> {
    let mut compiler = Compiler {
        resources,
        coverage: Coverage::default(),
        names: BTreeSet::new(),
        ancestors: Vec::new(),
        remaining: MAX_SYSTEMS,
    };
    let system = resources
        .system(path)
        .map_err(|error| format!("{path}: {error}"))?;
    let definition = compiler.expand(path, &system)?;
    compiler.coverage.unique = compiler.names.len();
    Ok(CompiledEffect {
        definition,
        coverage: compiler.coverage,
    })
}

struct Compiler<'a, R> {
    resources: &'a R,
    coverage: Coverage,
    names: BTreeSet<Arc<str>>,
    ancestors: Vec<Arc<str>>,
    remaining: usize,
}

impl<R: Resources> Compiler<'_, R> {
    fn expand(
        &mut self,
        path: &str,
        system: &source::System,
    ) -> Result<Arc<SystemDefinition>, String> {
        system
            .validate()
            .map_err(|error| format!("{path}: {error}"))?;
        let path = Arc::<str>::from(path);
        if self.ancestors.contains(&path) {
            return Err(format!("cycle in particle tree at {path}"));
        }
        if self.ancestors.len() == MAX_DEPTH {
            return Err(format!("particle tree deeper than {MAX_DEPTH} at {path}"));
        }
        self.ancestors.push(path.clone());
        self.names.insert(path.clone());
        self.coverage.systems += 1;
        self.coverage.capacity += system.max_particles as usize;
        if self.coverage.capacity > MAX_TREE_CAPACITY {
            return Err(format!(
                "particle tree capacity exceeds {MAX_TREE_CAPACITY} at {path}"
            ));
        }
        let mut children = Vec::with_capacity(system.children.len());
        for (ordinal, child) in system.children.iter().enumerate() {
            self.remaining -= 1;
            if self.remaining == 0 {
                return Err(format!(
                    "particle tree exceeds {MAX_SYSTEMS} systems at {path}"
                ));
            }
            self.coverage.delayed += usize::from(child.delay > 0.);
            self.coverage.end_caps += usize::from(child.end_cap);
            let source = match self.resources.system(&child.path) {
                Ok(source) => source,
                Err(error) => {
                    self.coverage
                        .missing_children
                        .insert(child.path.clone(), error);
                    continue;
                }
            };
            let definition = self.expand(&child.path, &source)?;
            children.push(ChildSystem {
                definition,
                ordinal,
                delay: child.delay,
                end_cap: child.end_cap,
            });
        }
        self.ancestors.pop();
        Ok(Arc::new(SystemDefinition {
            path,
            children,
            max_particles: system.max_particles as usize,
        }))
    }
}
