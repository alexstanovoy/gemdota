//! Mount the transitive resource references. Leave system semantics and all
//! child invocations to the particle compiler.
use super::{Install, Plan, fields::Fields, install::compiled};
use crate::{Error, Result};
use gemdota2_assets::{
    ParticleSet,
    texture::{Class, Role},
};
use heatel::kv3::Value;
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
        let names_animations = names_animations(&resource)?;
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
/// Nothing else is asked of its data: `heatel` rejects a field, `m_nChildGroupID`, of twelve systems
/// of build 7029, which has no bearing on this.
fn names_animations(resource: &heatel::Resource<'_>) -> Result<bool> {
    let data = resource.kv3(b"DATA");
    let data = data.ok_or(Error::Invalid("particle system without data"))??;
    let mut initializers = data.root.rows("m_Initializers").iter();
    Ok(initializers.any(|stage| {
        let disabled = stage.get("m_bDisableOperator").and_then(Value::as_bool);
        disabled != Some(true) && stage.text("_class") == Some("C_INIT_RandomNamedModelSequence")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_that_cannot_be_read_is_an_error_and_not_a_system_without_animations() {
        let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        // The data of a texture is of another kind.
        let texture = install.read(BASE_SPRITE).unwrap();
        let texture = heatel::Resource::parse(&texture).unwrap();
        let error = names_animations(&texture).unwrap_err().to_string();
        assert!(error.contains("DATA"), "{error}");
    }
}
