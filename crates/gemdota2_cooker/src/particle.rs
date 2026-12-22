//! Mount the transitive resource references. Leave system semantics and all
//! child invocations to the particle compiler.
use super::{Install, Plan, install::compiled};
use crate::{Error, Result};
use gemdota2_assets::{
    ParticleSet,
    texture::{Class, Role},
};
use heatel::particle::{Initializer, System};
use std::collections::BTreeSet;

/// What a renderer that names no texture draws, which no system lists among its references.
const BASE_SPRITE: &str = "materials/particle/base_sprite.vtex_c";

pub(super) fn read(
    install: &Install,
    plan: &mut Plan,
    root: &str,
    class: Class,
) -> Result<ParticleSet> {
    let mut files = ParticleSet {
        root: plan.source_particle(root)?,
        systems: Vec::new(),
        snapshots: Vec::new(),
        materials: Vec::new(),
        models: Vec::new(),
        textures: Vec::new(),
    };
    let mut pending = BTreeSet::from([root.to_owned()]);
    let mut seen = BTreeSet::new();
    if install.contains(BASE_SPRITE) {
        files
            .textures
            .push(plan.texture(BASE_SPRITE, class, Role::Colour)?);
        seen.insert(BASE_SPRITE.to_owned());
    }
    let mut remaining = 256_u64 << 20;
    while let Some(path) = pending.pop_first() {
        if !seen.insert(path.clone()) {
            continue;
        }
        if files.systems.len() >= 4096 {
            return Err(Error::Limit("particle systems"));
        }
        files.systems.push(plan.source_particle(&path)?);
        if !install.contains(&path) {
            continue;
        }
        let bytes = install.read(&path)?;
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .ok_or(Error::Limit("particle closure bytes"))?;
        let resource = heatel::Resource::parse(&bytes)?;
        let names_animations = names_animations(&resource);
        for entry in resource.external_refs()? {
            let name = compiled(&entry.name);
            if names_animations && name.ends_with(".vmdl_c") {
                plan.model(&name, class)?;
            }
            if name.ends_with(".vpcf_c") {
                if !seen.contains(&name) {
                    pending.insert(name);
                }
            } else if seen.insert(name.clone()) {
                if name.ends_with(".vsnap_c") {
                    files.snapshots.push(plan.source_snapshot(&name)?);
                }
                if name.ends_with(".vmdl_c") {
                    files.models.push(plan.static_model(&name, class)?);
                }
                if name.ends_with(".vmat_c") {
                    files.materials.push(plan.material(&name, class)?);
                }
                if name.ends_with(".vtex_c") {
                    files
                        .textures
                        .push(plan.texture(&name, class, Role::Colour)?);
                }
            }
            if pending.len() + seen.len() > 65536 {
                return Err(Error::Limit("particle dependencies"));
            }
        }
    }
    Ok(files)
}

/// Whether a system picks animations of its models by name, which takes the models' own sources.
fn names_animations(resource: &heatel::Resource<'_>) -> bool {
    System::read(resource).is_ok_and(|system| {
        let mut initializers = system.initializers.iter();
        initializers.any(|stage| matches!(stage.class, Initializer::RandomNamedModelSequence(_)))
    })
}
