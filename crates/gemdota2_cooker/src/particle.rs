//! Mount the transitive resource references. Leave system semantics and all
//! child invocations to the particle compiler.
use super::{Install, Plan, fields::Fields, install::compiled};
use crate::{Error, Result};
use gemdota2_assets::{Cue, ParticleSet, Trigger, texture::Class};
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
        files.textures.push(plan.sprite(BASE_SPRITE, class)?);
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
        let animates_models = uses_model_animations(&resource)?;
        for entry in resource.external_refs()? {
            let name = compiled(&entry.name);
            if animates_models && name.ends_with(".vmdl_c") && model_has_animations(install, &name)
            {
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
                    files.textures.push(plan.sprite(&name, class)?);
                }
            }
            if pending.len() + seen.len() > 65536 {
                return Err(Error::Limit("particle dependencies"));
            }
        }
    }
    Ok(files)
}

/// Whether a system plays or picks animations on its models, which takes the models' own sources.
/// Nothing else is asked of its data: `heatel` rejects a field, `m_nChildGroupID`, of twelve systems
/// of build 7029, which has no bearing on this.
fn uses_model_animations(resource: &heatel::Resource<'_>) -> Result<bool> {
    let data = data_of(resource)?;
    let is_enabled =
        |stage: &Value| stage.get("m_bDisableOperator").and_then(Value::as_bool) != Some(true);
    let named_init = data.root.rows("m_Initializers").iter().any(|stage| {
        is_enabled(stage) && stage.text("_class") == Some("C_INIT_RandomNamedModelSequence")
    });
    let named_op = data.root.rows("m_Operators").iter().any(|stage| {
        is_enabled(stage)
            && matches!(
                stage.text("_class"),
                Some(
                    "C_OP_RemapNamedModelSequenceOnceTimed" | "C_OP_RemapNamedModelSequenceEndCap"
                )
            )
    });
    let animated_renderer = data.root.rows("m_Renderers").iter().any(|stage| {
        is_enabled(stage)
            && stage.text("_class") == Some("C_OP_RenderModels")
            && stage.get("m_bAnimated").and_then(Value::as_bool) == Some(true)
    });
    Ok(named_init || named_op || animated_renderer)
}

/// Whether a cooked particle model actually defines animated sequences beyond a single static pose.
fn model_has_animations(install: &Install, compiled_path: &str) -> bool {
    let raw = compiled_path.strip_suffix("_c").unwrap_or(compiled_path);
    install
        .resource(raw, |resource| {
            Ok(gemdota2_anim::SequenceGraph::read_lazy(resource)
                .is_ok_and(|graph| graph.sequences().count() > 1))
        })
        .unwrap_or(false)
}

/// A missile stands still that is not told how fast it flies.
pub(crate) fn check_velocity(install: &Install, system: &str, cue: &Cue) -> Result<()> {
    let bytes = install.read(&compiled(system))?;
    let velocity = velocity_point(&heatel::Resource::parse(&bytes)?)?;
    let given = |index: u8| {
        let is_flight = matches!(cue.on, Trigger::Flight | Trigger::Homing);
        is_flight || cue.points.iter().any(|point| point.index == index)
    };
    match velocity.filter(|index| !given(*index)) {
        Some(point) => Err(Error::CueVelocity {
            subject: cue.subject.clone(),
            system: system.to_owned(),
            point,
        }),
        None => Ok(()),
    }
}

/// The control point whose position is the velocity of what a system itself makes. None for one that
/// takes none.
fn velocity_point(resource: &heatel::Resource<'_>) -> Result<Option<u8>> {
    let data = data_of(resource)?;
    let mut initializers = data.root.rows("m_Initializers").iter();
    let velocity = initializers.find(|stage| {
        let disabled = stage.get("m_bDisableOperator").and_then(Value::as_bool);
        disabled != Some(true) && stage.text("_class") == Some("C_INIT_VelocityFromCP")
    });
    let Some(stage) = velocity else {
        return Ok(None);
    };
    let input = stage.get("m_velocityInput").unwrap_or(stage);
    let index = input.get("m_nControlPoint").and_then(Value::as_u64);
    let index = u8::try_from(index.unwrap_or(0));
    index
        .map(Some)
        .map_err(|_| Error::Invalid("control point of a velocity"))
}

fn data_of(resource: &heatel::Resource<'_>) -> Result<heatel::kv3::Document> {
    let data = resource.kv3(b"DATA");
    Ok(data.ok_or(Error::Invalid("particle system without data"))??)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A missile that its row leaves without a velocity stays where it is let go.
    #[test]
    fn every_row_tells_its_missile_how_fast_it_flies() {
        let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        let rows = crate::cues::rows().unwrap();
        let rows = rows
            .iter()
            .filter(|row| install.contains_resource(&row.system));
        let told: Vec<_> = rows
            .map(|row| (row, check_velocity(&install, &row.system, &row.cue)))
            .collect();
        let untold: Vec<_> = told
            .iter()
            .filter_map(|(_, told)| told.as_ref().err())
            .collect();
        assert!(untold.is_empty(), "{untold:#?}");
        // One that flies on its own account needs what is taken from it here.
        let (row, _) = told
            .iter()
            .find(|(row, _)| {
                row.cue.subject == "dawnbreaker_celestial_hammer" && row.cue.on == Trigger::Cast
            })
            .unwrap();
        let mut cue = row.cue.clone();
        cue.points.retain(|point| point.index != 1);
        let refused = check_velocity(&install, &row.system, &cue)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("control point 1"), "{refused}");
    }

    #[test]
    fn data_that_cannot_be_read_is_an_error_and_not_a_system_without_animations() {
        let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        // The data of a texture is of another kind.
        let texture = install.read(BASE_SPRITE).unwrap();
        let texture = heatel::Resource::parse(&texture).unwrap();
        let error = uses_model_animations(&texture).unwrap_err().to_string();
        assert!(error.contains("DATA"), "{error}");
    }
}
