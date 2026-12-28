//! Mount the transitive resource references. Leave system semantics and all
//! child invocations to the particle compiler.
use super::{Install, Plan, fields::Fields, install::compiled};
use crate::{Error, Result};
use gemdota2_assets::{Cue, ParticleSet, Trigger, texture::Class};
use heatel::kv3::Value;
use std::collections::{BTreeMap, BTreeSet};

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
        let data = data_of(&resource)?;
        let animates_models = uses_model_animations(&data);
        let needed_models = needed_models(&data);
        for entry in resource.external_refs()? {
            let name = compiled(&entry.name);
            let is_needed_model = name.ends_with(".vmdl_c") && needed_models.contains(&name);
            if animates_models && is_needed_model && model_has_animations(install, &name)? {
                plan.model(&name, class)?;
            }
            if name.ends_with(".vpcf_c") {
                if !seen.contains(&name) {
                    pending.insert(name);
                }
            } else if name.ends_with(".vmdl_c") {
                if is_needed_model && seen.insert(name.clone()) {
                    files.models.push(plan.static_model(&name, class)?);
                }
            } else if seen.insert(name.clone()) {
                if name.ends_with(".vsnap_c") {
                    files.snapshots.push(plan.source_snapshot(&name)?);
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
fn uses_model_animations(data: &heatel::kv3::Document) -> bool {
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
    named_init || named_op || animated_renderer
}

/// Compiled `.vmdl_c` paths actually rendered or queried at runtime by this particle system.
///
/// Skips editor-only preview models (`m_controlPointConfigurations`) and `m_ModelList` preview
/// placeholders on `C_OP_RenderModels` that bind a runtime control point (`m_modelInput` or
/// legacy `m_nModelCP`) without an `m_EconSlotName` fallback, while keeping genuine `m_ModelList`
/// models and `m_hModel` references.
fn needed_models(data: &heatel::kv3::Document) -> BTreeSet<String> {
    let mut needed = BTreeSet::new();
    let is_enabled =
        |stage: &Value| stage.get("m_bDisableOperator").and_then(Value::as_bool) != Some(true);
    for stage in data.root.rows("m_Renderers") {
        if !is_enabled(stage) || stage.text("_class") != Some("C_OP_RenderModels") {
            continue;
        }
        let has_equipment_slot = stage
            .text("m_EconSlotName")
            .is_some_and(|slot| !slot.is_empty());
        let has_model_input = if let Some(input) = stage.get("m_modelInput") {
            input.text("m_nType") == Some("PM_TYPE_CONTROL_POINT")
        } else {
            stage
                .get("m_nModelCP")
                .and_then(value_to_cp)
                .is_some_and(|cp| cp < 64)
        };
        if !has_model_input || has_equipment_slot {
            for entry in stage.rows("m_ModelList") {
                if let Some(model) = entry.text("m_model").filter(|p| !p.is_empty()) {
                    needed.insert(compiled(model));
                }
            }
        }
    }
    for list in [
        "m_PreEmissionOperators",
        "m_Emitters",
        "m_Initializers",
        "m_Operators",
        "m_ForceGenerators",
        "m_Constraints",
        "m_Renderers",
    ] {
        for stage in data.root.rows(list) {
            if !is_enabled(stage) {
                continue;
            }
            if let Some(model) = stage.text("m_hModel").filter(|p| !p.is_empty()) {
                needed.insert(compiled(model));
            }
        }
    }
    needed
}

/// Whether a cooked particle model actually defines animated sequences beyond a single static pose.
/// Fails loudly if an existing model cannot be parsed or its animation graph cannot be decoded.
fn model_has_animations(install: &Install, compiled_path: &str) -> Result<bool> {
    if !install.contains(compiled_path) {
        return Ok(false);
    }
    let raw = compiled_path.strip_suffix("_c").unwrap_or(compiled_path);
    install
        .resource(raw, |resource| {
            let graph = gemdota2_anim::SequenceGraph::read_lazy(resource)?;
            Ok(graph.sequences().count() > 1)
        })
        .map_err(|source| Error::Import {
            path: compiled_path.to_owned(),
            source: Box::new(source),
        })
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

/// A path whose start or end control point is never given stretches to the map origin `(0, 0, 0)`.
pub(crate) fn check_path_points(install: &Install, system: &str, cue: &Cue) -> Result<()> {
    let mut available = BTreeSet::from([0_u8]);
    match cue.on {
        Trigger::Flight => {
            available.insert(1);
        }
        Trigger::Homing => {
            available.extend([1, 2, 3, 9]);
        }
        _ => {}
    }
    available.extend(cue.points.iter().map(|point| point.index));
    let mut ancestors = BTreeSet::new();
    check_path_node(install, system, system, cue, &available, &mut ancestors)
}

fn check_path_node(
    install: &Install,
    root_system: &str,
    node: &str,
    cue: &Cue,
    inherited: &BTreeSet<u8>,
    ancestors: &mut BTreeSet<String>,
) -> Result<()> {
    let compiled_path = compiled(node);
    if !install.contains(&compiled_path) || !ancestors.insert(compiled_path.clone()) {
        return Ok(());
    }
    let bytes = install.read(&compiled_path)?;
    let resource = heatel::Resource::parse(&bytes)?;
    let data = data_of(&resource)?;
    let (own_written, child_written) = written_control_points(&data.root);
    let mut available = inherited.clone();
    available.extend(own_written);

    for (list, class_filter, param_key, supports_pairs) in [
        (
            "m_Initializers",
            &[
                "C_INIT_CreateSequentialPath",
                "C_INIT_CreateSequentialPathV2",
                "C_INIT_CreateAlongPath",
            ][..],
            "m_PathParams",
            true,
        ),
        (
            "m_Operators",
            &[
                "C_OP_MaintainSequentialPath",
                "C_OP_LockToSavedSequentialPath",
                "C_OP_LockToSavedSequentialPathV2",
            ][..],
            "m_PathParams",
            true,
        ),
        (
            "m_Constraints",
            &["C_OP_ConstrainDistanceToPath"][..],
            "m_PathParameters",
            false,
        ),
    ] {
        for stage in data.root.rows(list) {
            if stage.get("m_bDisableOperator").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(class) = stage.text("_class") else {
                continue;
            };
            if !class_filter.contains(&class) {
                continue;
            }
            let params = stage.get(param_key);
            let start = params
                .and_then(|p| cp_field(p, "m_nStartControlPointNumber", 0))
                .unwrap_or(0);
            let end = params
                .and_then(|p| cp_field(p, "m_nEndControlPointNumber", 0))
                .unwrap_or(0);
            let mid = params
                .and_then(|p| p.get("m_nMidControlPointNumber"))
                .and_then(value_to_cp);
            let pairs =
                supports_pairs && stage.get("m_bCPPairs").and_then(Value::as_bool) == Some(true);
            let mut endpoints = Vec::new();
            if pairs {
                let (lo, hi) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                endpoints.extend(lo..=hi);
            } else {
                endpoints.push(start);
                endpoints.push(end);
            }
            if let Some(mid) = mid {
                endpoints.push(mid);
            }
            for point in endpoints {
                if !available.contains(&point) {
                    ancestors.remove(&compiled_path);
                    return Err(Error::CuePathPoint {
                        subject: cue.subject.clone(),
                        system: root_system.to_owned(),
                        node: node.to_owned(),
                        point,
                    });
                }
            }
        }
    }

    for child in data.root.rows("m_Children") {
        if child.get("m_bDisableChild").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(child_ref) = child.text("m_ChildRef") else {
            continue;
        };
        let mut child_available = available.clone();
        if !child_written.is_empty() {
            let group = child_group_id(install, child_ref)?.unwrap_or(0);
            if let Some(extra) = child_written.get(&group) {
                child_available.extend(extra);
            }
        }
        check_path_node(
            install,
            root_system,
            child_ref,
            cue,
            &child_available,
            ancestors,
        )?;
    }

    ancestors.remove(&compiled_path);
    Ok(())
}

fn child_group_id(install: &Install, child_ref: &str) -> Result<Option<i64>> {
    let compiled_path = compiled(child_ref);
    if !install.contains(&compiled_path) {
        return Ok(None);
    }
    let bytes = install.read(&compiled_path)?;
    let resource = heatel::Resource::parse(&bytes).map_err(|source| Error::Import {
        path: compiled_path.clone(),
        source: Box::new(source.into()),
    })?;
    let data = data_of(&resource).map_err(|source| Error::Import {
        path: compiled_path,
        source: Box::new(source),
    })?;
    Ok(data.root.get("m_nGroupID").and_then(value_to_i64))
}

fn value_to_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|u| i64::try_from(u).ok()))
}

fn value_to_cp(value: &Value) -> Option<u8> {
    value_to_i64(value).and_then(|n| u8::try_from(n).ok())
}

fn cp_field(stage: &Value, key: &str, default: i64) -> Option<u8> {
    let value = stage.get(key).and_then(value_to_i64).unwrap_or(default);
    u8::try_from(value).ok()
}

fn i64_field(stage: &Value, key: &str, default: i64) -> i64 {
    stage.get(key).and_then(value_to_i64).unwrap_or(default)
}

fn insert_cp_range(out: &mut BTreeSet<u8>, first: i64, count: i64) {
    let capped = count.clamp(0, 64);
    for offset in 0..capped {
        if let Ok(cp) = u8::try_from(first.saturating_add(offset)) {
            out.insert(cp);
        }
    }
}

/// Control points written internally by this node (`own`) or pushed into children of a group.
fn written_control_points(root: &Value) -> (BTreeSet<u8>, BTreeMap<i64, BTreeSet<u8>>) {
    let mut own = BTreeSet::new();
    let mut children: BTreeMap<i64, BTreeSet<u8>> = BTreeMap::new();
    for list in ["m_PreEmissionOperators", "m_Operators"] {
        for stage in root.rows(list) {
            if stage.get("m_bDisableOperator").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(class) = stage.text("_class") else {
                continue;
            };
            match class {
                "C_OP_SetControlPointPositions" => {
                    for (key, default) in
                        [("m_nCP1", 1), ("m_nCP2", 2), ("m_nCP3", 3), ("m_nCP4", 4)]
                    {
                        if let Some(cp) = cp_field(stage, key, default) {
                            own.insert(cp);
                        }
                    }
                }
                "C_OP_SetSingleControlPointPosition" | "C_OP_SetControlPointToCenter" => {
                    if let Some(cp) = cp_field(stage, "m_nCP1", 1) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetRandomControlPointPosition" => {
                    let interp = stage.get("m_flInterpolation").map_or(Some(1.0), |v| {
                        v.as_f64().or_else(|| {
                            (v.get("m_nType").and_then(Value::as_str) == Some("PF_TYPE_LITERAL"))
                                .then(|| v.get("m_flLiteralValue").and_then(Value::as_f64))
                                .flatten()
                        })
                    });
                    if interp == Some(1.0)
                        && let Some(cp) = cp_field(stage, "m_nCP1", 1)
                    {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointFromObjectScale" => {
                    if let Some(cp) = cp_field(stage, "m_nCPOutput", 1) {
                        own.insert(cp);
                    }
                }
                "C_OP_HSVShiftToCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutputCP", 62) {
                        own.insert(cp);
                    }
                }
                "C_OP_RemapCPtoCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutputControlPoint", 0) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointFieldToScalarExpression"
                | "C_OP_DistanceBetweenCPsToCP"
                | "C_OP_SetControlPointToVectorExpression"
                | "C_OP_CPOffsetToPercentageBetweenCPs" => {
                    if let Some(cp) = cp_field(stage, "m_nOutputCP", 2) {
                        own.insert(cp);
                    }
                }
                "C_OP_RemapSpeedtoCP" => {
                    if let Some(cp) = cp_field(stage, "m_nOutControlPointNumber", -1) {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointToImpactPoint" => {
                    if stage
                        .get("m_bTraceToClosestSurface")
                        .and_then(Value::as_bool)
                        != Some(true)
                        && let Some(cp) = cp_field(stage, "m_nCPOut", 1)
                    {
                        own.insert(cp);
                    }
                }
                "C_OP_SetControlPointsToParticle" => {
                    let first = i64_field(stage, "m_nFirstControlPoint", 0);
                    let count = i64_field(stage, "m_nNumControlPoints", 1);
                    insert_cp_range(&mut own, first, count);
                }
                "C_OP_SetControlPointsToModelParticles" => {
                    let first = i64_field(stage, "m_nFirstControlPoint", 0);
                    insert_cp_range(&mut own, first, 16);
                }
                "C_OP_SetParentControlPointsToChildCP" => {
                    let group = i64_field(stage, "m_nChildGroupID", 0);
                    let first = i64_field(stage, "m_nChildControlPoint", 0);
                    let count = i64_field(stage, "m_nNumControlPoints", 1);
                    insert_cp_range(children.entry(group).or_default(), first, count);
                }
                "C_OP_SetChildControlPoints" | "C_OP_SetPerChildControlPoint" => {
                    let group = i64_field(stage, "m_nChildGroupID", 0);
                    let first = i64_field(stage, "m_nFirstControlPoint", 0);
                    let count = i64_field(stage, "m_nNumControlPoints", 1);
                    insert_cp_range(children.entry(group).or_default(), first, count);
                }
                _ => {}
            }
        }
    }
    (own, children)
}

fn data_of(resource: &heatel::Resource<'_>) -> Result<heatel::kv3::Document> {
    let data = resource.kv3(b"DATA");
    Ok(data.ok_or(Error::Invalid("particle system without data"))??)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every path initializer endpoint must be bound by its cue, runtime flight/homing placement,
    /// or an ancestor/self control-point writer so paths never collapse toward `(0, 0, 0)`.
    #[test]
    fn every_row_binds_its_path_endpoints() {
        let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        let rows = crate::cues::rows().unwrap();
        let rows = rows
            .iter()
            .filter(|row| install.contains_resource(&row.system));
        let checked: Vec<_> = rows
            .map(|row| (row, check_path_points(&install, &row.system, &row.cue)))
            .collect();
        let unbound: Vec<_> = checked
            .iter()
            .filter_map(|(_, result)| result.as_ref().err())
            .collect();
        assert!(unbound.is_empty(), "{unbound:#?}");
        // Removing Earth Splitter's path destination must be refused.
        let (row, _) = checked
            .iter()
            .find(|(row, _)| {
                row.cue.subject == "elder_titan_earth_splitter" && row.cue.on == Trigger::Cast
            })
            .unwrap();
        let mut cue = row.cue.clone();
        cue.points.retain(|point| point.index != 1);
        let refused = check_path_points(&install, &row.system, &cue)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("control point 1"), "{refused}");
        // Removing a C_OP_ConstrainDistanceToPath endpoint (m_PathParameters) must also be refused.
        let (orb, _) = checked
            .iter()
            .find(|(row, _)| row.system.ends_with("invoker_quas_orb.vpcf"))
            .unwrap();
        let mut orb_cue = orb.cue.clone();
        orb_cue.points.retain(|point| point.index != 1);
        let refused_orb = check_path_points(&install, &orb.system, &orb_cue)
            .unwrap_err()
            .to_string();
        assert!(refused_orb.contains("control point 1"), "{refused_orb}");
    }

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
        let error = data_of(&texture).unwrap_err().to_string();
        assert!(error.contains("DATA"), "{error}");
    }
}
