use gemdota_assets::{AssetState, Assets, Epoch, Pack, Texture, Tier, texture::Class};
use gemdota_cooker::Plan;
use heatel::texture::TextureMeta;

#[test]
fn installed_ability_roots_include_every_referenced_definition_and_sheet() {
    let install = super::install();
    let mut plan = Plan::new(Tier::Bc, 0);
    // Independent, unique definitions counted in the build 6997 child graphs.
    let mut roots = Vec::new();
    for (name, count) in [
        ("hero_pudge/pudge_meathook", 5),
        ("hero_faceless_void/faceless_void_chronosphere", 22),
        ("hero_phoenix/phoenix_supernova_egg", 20),
        ("hero_legion_commander/legion_duel_ring", 23),
        ("hero_legion_commander/legion_commander_duel_victory", 6),
    ] {
        let path = format!("particles/units/heroes/{name}.vpcf");
        roots.push((plan.particle(&path, Class::Hero).unwrap(), path, count));
    }
    let cooked = plan.cook(install, [1; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for request in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    for (link, path, count) in roots {
        let AssetState::Ready(files) = assets.get(pack.key(link).unwrap()) else {
            panic!("missing particle")
        };
        assert_eq!(files.systems.len(), count, "{path}");
        let AssetState::Ready(source) = assets.get(pack.key(files.root).unwrap()) else {
            panic!("missing definition")
        };
        assert_eq!(
            source.bytes.as_slice(),
            install.read(&format!("{path}_c")).unwrap().as_slice()
        );
        for &child in &files.systems {
            let AssetState::Ready(source) = assets.get(pack.key(child).unwrap()) else {
                panic!("missing child")
            };
            heatel::particle::System::read(&heatel::Resource::parse(&source.bytes).unwrap())
                .unwrap();
        }
    }
    let original = install
        .read("materials/particle/legion/legion_messages.vtex_c")
        .unwrap();
    let sheet = TextureMeta::read(&original).unwrap().sheet.unwrap();
    let mut links = Plan::new(Tier::Bc, 0);
    let link = links
        .texture(
            "materials/particle/legion/legion_messages.vtex",
            Class::Hero,
            gemdota_assets::texture::Role::Colour,
        )
        .unwrap();
    let AssetState::Ready(texture) = assets.get(pack.key::<Texture>(link).unwrap()) else {
        panic!("missing sheet")
    };
    assert_eq!(texture.sequences().len(), sheet.sequences.len());
    for (sequence, expected) in texture.sequences().iter().zip(sheet.sequences) {
        assert_eq!(sequence.id, expected.id);
        assert_eq!(sequence.frames.len(), expected.frames.len());
        for (frame, reference) in sequence.frames.iter().zip(expected.frames) {
            assert_eq!(frame.images.len(), reference.images.len());
            for (image, original) in frame.images.iter().zip(reference.images) {
                assert_eq!(image.cropped, original.cropped);
                assert_eq!(image.uncropped, original.uncropped);
            }
        }
    }
}

#[test]
fn legacy_snapshot_carries_authored_stream_offsets() {
    let root = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let core = gemdota_cooker::Install::open(root.join("../core")).unwrap();
    core.resource("particles/dev/placeholder.vsnap", |r| {
        let d = r.kv3(b"DATA").unwrap()?.root;
        let fields = d.get("attributes").unwrap().slice();
        assert_eq!(d.get("num_particles").unwrap().as_usize(), Some(900));
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[3].get("name").unwrap().as_str(), Some("hitbox"));
        assert_eq!(fields[3].get("type").unwrap().as_str(), Some("string"));
        assert_eq!(
            fields[3].get("data_offset").unwrap().as_usize(),
            Some(32400)
        );
        assert!(d.get("string_list").is_none());
        let error = heatel::particle::Snapshot::read(r).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid attribute stream values")
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn the_client_decoder_accepts_source_literal_group_operands_for_world_pings() {
    let game = super::install();
    game.resource("particles/ui_mouseactions/ping_world.vpcf", |r| {
        let authored = r.kv3(b"DATA").unwrap()?.root;
        let decoded = gemdota_particles::bridge::Decoded::read(r)?;
        assert_eq!(
            decoded.system.children.len(),
            authored.get("m_Children").map_or(0, |v| v.slice().len())
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_system_whose_child_group_is_an_input_is_read_and_cooked() {
    let path =
        "particles/units/heroes/hero_largo/largo_amphibian_rhapsody_ui_background_feedback.vpcf";
    let install = super::install();
    install
        .resource(path, |r| {
            heatel::particle::System::read(r)?;
            Ok(())
        })
        .unwrap();
    let mut plan = Plan::new(Tier::Bc, 2);
    let link = plan.particle(path, Class::Hero).unwrap();
    let cooked = plan.cook(install, [1; 32]).unwrap();
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    assert!(pack.key(link).is_some());
}

/// A pack carries what the windups of its units start: the systems their attack animations name,
/// and those the tower class starts by itself. Where a missile names an animation of its model, it
/// carries that too.
#[test]
fn a_pack_holds_every_effect_the_attacks_of_its_units_start() {
    use gemdota_assets::{Link, ParticleSet, SourceModel, Texture, texture::Role};
    use gemdota_cooker::{CookOptions, HeroSelection, MapChoice, cook_pack};
    let heroes = ["nevermore", "bex", "lone_druid"].map(|name| format!("npc_dota_hero_{name}"));
    let mut options = CookOptions::for_map(
        super::dota_dir(),
        MapChoice::Dota,
        HeroSelection::List(heroes.to_vec()),
    );
    options.skip_mips = 2;
    options.include_world = false;
    options.include_hud = false;
    options.include_audio = false;
    let report = cook_pack(&options).expect("cook a pack of three heroes");
    let pack = Pack::open(&report.cooked.store.manifest, report.cooked.identity).unwrap();
    for system in [
        "particles/units/heroes/hero_nevermore/nvm_atk_blur.vpcf",
        "particles/units/heroes/hero_nevermore/nvm_atk_blur_b.vpcf",
        "particles/units/heroes/hero_bex/bex_attack_animation.vpcf",
        "particles/units/heroes/hero_lone_druid/lone_druid_attack_start.vpcf",
        "particles/base_attacks/ranged_tower_anticipation_good.vpcf",
        "particles/base_attacks/ranged_tower_anticipation_bad.vpcf",
    ] {
        let link = Link::<ParticleSet>::particle(system, Class::Hero).unwrap();
        assert!(pack.key(link).is_some(), "{system} is not in the pack");
    }
    // The missile of Bex has a glow and a core that name no texture.
    let base = Link::<Texture>::texture(
        "materials/particle/base_sprite.vtex",
        Class::Hero,
        Role::Colour,
    );
    assert!(pack.key(base.unwrap()).is_some());
    let animated = |model| {
        let link = Link::<SourceModel>::source_model(model).unwrap();
        pack.key(link).is_some()
    };
    assert!(animated(
        "models/heroes/lone_druid/lone_druid_weapon_fx.vmdl"
    ));
    assert!(!animated(
        "models/props_gameplay/tower_dire_projectiles.vmdl"
    ));
}

#[test]
fn particle_grip_models_retain_source_sequences_in_cooked_pack() {
    use gemdota_assets::{Link, Model, SourceModel};
    let install = super::install();
    let mut plan = Plan::new(Tier::Bc, 2);
    for system in [
        "particles/units/heroes/hero_bane/bane_fiends_grip.vpcf",
        "particles/units/heroes/hero_warlock/warlock_upheaval_debuff.vpcf",
    ] {
        plan.particle(system, Class::Hero).unwrap();
    }
    let cooked = plan.cook(install, [2; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(req, &cooked.store.bundles[req.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    for model_path in [
        "models/heroes/bane/grip.vmdl",
        "models/particle/generic_grip.vmdl",
    ] {
        let model_link = Link::<Model>::model(model_path, Class::Hero).unwrap();
        let AssetState::Ready(model) = assets.get(pack.key(model_link).unwrap()) else {
            panic!("missing cooked model {model_path}");
        };
        let source_link: Link<SourceModel> = model
            .source
            .unwrap_or_else(|| panic!("{model_path} must keep its SourceModel for animations"));
        let AssetState::Ready(source) = assets.get(pack.key(source_link).unwrap()) else {
            panic!("missing SourceModel for {model_path}");
        };
        let resource = heatel::Resource::parse(&source.bytes).unwrap();
        let graph = gemdota_anim::SequenceGraph::read_lazy(&resource).unwrap();
        assert!(
            graph.sequence_count() > 1,
            "{model_path} must have non-empty animated sequences in cooked pack"
        );
    }
}

#[test]
fn editor_placeholder_particle_models_are_skipped_while_authored_models_cook() {
    let install = super::install();
    let mut plan = Plan::new(Tier::Bc, 0);
    let forced_link = plan
        .particle(
            "particles/generic_gameplay/hero_generic_forced_move.vpcf",
            Class::Hero,
        )
        .unwrap();
    let grip_link = plan
        .particle(
            "particles/units/heroes/hero_bane/bane_fiends_grip.vpcf",
            Class::Hero,
        )
        .unwrap();
    let cooked = plan.cook(install, [3; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        assets
            .publish(
                pack.decode(req, &cooked.store.bundles[req.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(forced) = assets.get(pack.key(forced_link).unwrap()) else {
        panic!("missing forced_move ParticleSet");
    };
    assert!(
        forced.models.is_empty(),
        "editor-placeholder model must not be cooked: {:?}",
        forced.models
    );
    let AssetState::Ready(grip) = assets.get(pack.key(grip_link).unwrap()) else {
        panic!("missing fiends_grip ParticleSet");
    };
    assert!(
        !grip.models.is_empty(),
        "genuine authored particle model renderer must cook its model"
    );
}

const STAGE_LISTS: [&str; 7] = [
    "m_PreEmissionOperators",
    "m_Emitters",
    "m_Initializers",
    "m_Operators",
    "m_ForceGenerators",
    "m_Constraints",
    "m_Renderers",
];

const IGNORED_STAGE_META: [&str; 5] = [
    "_class",
    "m_bDisableOperator",
    "m_Notes",
    "m_nToolsState",
    "m_nAssociatedEmitterIndex",
];

struct AblationResources {
    decoded: gemdota_particles::bridge::Decoded,
}

impl gemdota_particles::bridge::Resources for AblationResources {
    fn system(&self, _path: &str) -> Result<gemdota_particles::bridge::Decoded, String> {
        Ok(self.decoded.clone())
    }

    fn sequence_frames(&self, _path: &str) -> Option<Vec<u32>> {
        Some(vec![16; 8])
    }

    fn model_sequences(&self, _model: &str, names: &[String]) -> Option<Vec<u32>> {
        Some((0..names.len() as u32).collect())
    }

    fn resolve(
        &self,
        _kind: gemdota_particles::bridge::AssetKind,
        path: &str,
    ) -> Option<gemdota_particles::bridge::AssetId> {
        let hash = blake3::hash(path.as_bytes());
        let raw = u32::from_le_bytes(hash.as_bytes()[..4].try_into().expect("4 bytes")).max(1);
        gemdota_particles::bridge::AssetId::new(raw)
    }
}

fn compile_single_stage(
    format: [u8; 16],
    list_name: &str,
    behavior_version: Option<heatel::kv3::Value>,
    max_particles: Option<heatel::kv3::Value>,
    stage: heatel::kv3::Value,
) -> Result<(String, bool), String> {
    use heatel::kv3::{Document, Object, Value};
    let mut root = Object::new();
    if let Some(version) = behavior_version {
        root.push("m_nBehaviorVersion".to_owned(), version);
    }
    if let Some(max_p) = max_particles {
        root.push("m_nMaxParticles".to_owned(), max_p);
    }
    root.push(list_name.to_owned(), Value::Array(vec![stage]));
    let doc = Document {
        format,
        root: Value::Object(root),
    };
    let decoded =
        gemdota_particles::bridge::Decoded::from_document(doc).map_err(|e| e.to_string())?;
    let resources = AblationResources { decoded };
    let compiled = gemdota_particles::bridge::compile("particles/ablation.vpcf", &resources)?;
    let supported =
        compiled.coverage.unsupported.is_empty() && compiled.coverage.renderer_gaps.is_empty();
    let signature = format!(
        "{:?}|{:?}|{:?}|{:?}",
        compiled.definition,
        compiled.coverage.unsupported,
        compiled.coverage.renderer_gaps,
        compiled.coverage.unresolved
    );
    Ok((signature, supported))
}

fn object_without(obj: &heatel::kv3::Object, drop_key: &str) -> heatel::kv3::Value {
    let mut out = heatel::kv3::Object::with_capacity(obj.len());
    for (k, v) in obj.iter() {
        if k != drop_key {
            out.push(k.to_owned(), v.clone());
        }
    }
    heatel::kv3::Value::Object(out)
}

fn perturb_value(value: &heatel::kv3::Value) -> heatel::kv3::Value {
    use heatel::kv3::{FlaggedValue, Object, Value};
    match value {
        Value::Bool(b) => Value::Bool(!b),
        Value::Int(i) => Value::Int(if *i == 0 { 3 } else { i.wrapping_add(3) }),
        Value::UInt(u) => Value::UInt(if *u == 0 { 3 } else { u.wrapping_add(3) }),
        Value::Float(f) => Value::Float(f + 1.375),
        Value::String(s) => Value::String(format!("{s}_ablation")),
        Value::Array(items) => Value::Array(items.iter().map(perturb_value).collect()),
        Value::TypedArray {
            encoding,
            element,
            items,
        } => Value::TypedArray {
            encoding: *encoding,
            element: *element,
            items: items.iter().map(perturb_value).collect(),
        },
        Value::Flagged(flagged) => Value::Flagged(Box::new(FlaggedValue {
            flag: flagged.flag.clone(),
            value: perturb_value(&flagged.value),
        })),
        Value::Object(obj) => {
            let mut out = Object::with_capacity(obj.len());
            for (k, v) in obj.iter() {
                if k == "m_nType" || k == "_class" {
                    out.push(k.to_owned(), v.clone());
                } else {
                    out.push(k.to_owned(), perturb_value(v));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn object_with_perturbed(obj: &heatel::kv3::Object, target_key: &str) -> heatel::kv3::Value {
    let mut out = heatel::kv3::Object::with_capacity(obj.len());
    for (k, v) in obj.iter() {
        if k == target_key {
            out.push(k.to_owned(), perturb_value(v));
        } else {
            out.push(k.to_owned(), v.clone());
        }
    }
    heatel::kv3::Value::Object(out)
}

fn expand_bound_systems(
    install: &gemdota_cooker::Install,
    roots: &std::collections::BTreeSet<String>,
) -> std::collections::BTreeSet<String> {
    use std::collections::{BTreeSet, VecDeque};
    let mut visited = BTreeSet::new();
    let mut queue: VecDeque<String> = roots.iter().cloned().collect();
    while let Some(path) = queue.pop_front() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let Ok(bytes) = install.read(&format!("{path}_c")) else {
            continue;
        };
        let Ok(resource) = heatel::Resource::parse(&bytes) else {
            continue;
        };
        let Some(Ok(doc)) = resource.kv3(b"DATA") else {
            continue;
        };
        for child in doc
            .root
            .get("m_Children")
            .map(heatel::kv3::Value::slice)
            .unwrap_or_default()
        {
            if child
                .get("m_bDisableChild")
                .and_then(heatel::kv3::Value::as_bool)
                == Some(true)
            {
                continue;
            }
            if let Some(child_ref) = child.str_field("m_ChildRef") {
                let normalized = child_ref.replace('\\', "/").to_ascii_lowercase();
                let normalized = normalized.strip_suffix("_c").unwrap_or(&normalized);
                if normalized.starts_with("particles/") && normalized.ends_with(".vpcf") {
                    queue.push_back(normalized.to_owned());
                }
            }
        }
    }
    visited
}

fn live_unread_stage_settings(
    install: &gemdota_cooker::Install,
    bound_roots: &std::collections::BTreeSet<String>,
) -> std::collections::BTreeMap<(String, String), (usize, String)> {
    use rayon::prelude::*;
    use std::collections::{BTreeMap, BTreeSet};

    let all_systems: Vec<String> = expand_bound_systems(install, bound_roots)
        .into_iter()
        .collect();

    struct Sample {
        format: [u8; 16],
        list_name: &'static str,
        behavior_version: Option<heatel::kv3::Value>,
        max_particles: Option<heatel::kv3::Value>,
        stage: heatel::kv3::Object,
        example: String,
    }

    let per_file: Vec<Vec<(String, String, Sample)>> = all_systems
        .par_iter()
        .map(|path| {
            let mut out = Vec::new();
            let Ok(bytes) = install.read(&format!("{path}_c")) else {
                return out;
            };
            let Ok(resource) = heatel::Resource::parse(&bytes) else {
                return out;
            };
            let Some(Ok(doc)) = resource.kv3(b"DATA") else {
                return out;
            };
            let format = doc.format;
            let behavior_version = doc.root.get("m_nBehaviorVersion").cloned();
            let max_particles = doc.root.get("m_nMaxParticles").cloned();
            for list_name in STAGE_LISTS {
                for stage in doc
                    .root
                    .get(list_name)
                    .map(heatel::kv3::Value::slice)
                    .unwrap_or_default()
                {
                    if stage
                        .get("m_bDisableOperator")
                        .and_then(heatel::kv3::Value::as_bool)
                        == Some(true)
                    {
                        continue;
                    }
                    let Some(obj) = stage.as_object() else {
                        continue;
                    };
                    let Some(class) = stage.str_field("_class") else {
                        continue;
                    };
                    for (member, _) in obj.iter() {
                        if IGNORED_STAGE_META.contains(&member) {
                            continue;
                        }
                        out.push((
                            class.to_owned(),
                            member.to_owned(),
                            Sample {
                                format,
                                list_name,
                                behavior_version: behavior_version.clone(),
                                max_particles: max_particles.clone(),
                                stage: obj.clone(),
                                example: path.clone(),
                            },
                        ));
                    }
                }
            }
            out
        })
        .collect();

    let mut counts: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut samples: BTreeMap<(String, String), Vec<Sample>> = BTreeMap::new();
    for group in per_file {
        for (class, member, sample) in group {
            let key = (class, member);
            counts
                .entry(key.clone())
                .or_default()
                .insert(sample.example.clone());
            let bucket = samples.entry(key).or_default();
            bucket.push(sample);
        }
    }

    let keys: Vec<(String, String)> = samples.keys().cloned().collect();
    let unread_keys: Vec<(String, String)> = keys
        .par_iter()
        .filter_map(|key| {
            let bucket = &samples[key];
            let mut saw_supported = false;
            for sample in bucket {
                let base = compile_single_stage(
                    sample.format,
                    sample.list_name,
                    sample.behavior_version.clone(),
                    sample.max_particles.clone(),
                    heatel::kv3::Value::Object(sample.stage.clone()),
                );
                let Ok((base_sig, supported)) = base else {
                    continue;
                };
                if !supported {
                    continue;
                }
                saw_supported = true;
                let without = compile_single_stage(
                    sample.format,
                    sample.list_name,
                    sample.behavior_version.clone(),
                    sample.max_particles.clone(),
                    object_without(&sample.stage, &key.1),
                );
                if without.as_ref().map(|(sig, _)| sig) != Ok(&base_sig) {
                    return None;
                }
                let perturbed = compile_single_stage(
                    sample.format,
                    sample.list_name,
                    sample.behavior_version.clone(),
                    sample.max_particles.clone(),
                    object_with_perturbed(&sample.stage, &key.1),
                );
                if perturbed.as_ref().map(|(sig, _)| sig) != Ok(&base_sig) {
                    return None;
                }
            }
            saw_supported.then(|| key.clone())
        })
        .collect();

    let mut result = BTreeMap::new();
    for key in unread_keys {
        let files = &counts[&key];
        let example = files
            .iter()
            .next()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or("unknown")
            .to_owned();
        result.insert(key, (files.len(), example));
    }
    result
}

#[test]
fn bound_particle_stage_settings_match_unread_baseline() {
    use gemdota_cooker::{Install, ParticleCoverage, ParticleStatus};
    use std::collections::BTreeSet;

    let report = ParticleCoverage::parse(include_str!("../../coverage/particles.tsv"))
        .expect("parse coverage/particles.tsv");
    let bound: BTreeSet<String> = report
        .rows
        .iter()
        .filter(|(_, row)| row.status == ParticleStatus::Bound)
        .map(|(system, _)| system.clone())
        .collect();

    let dota_dir = super::dota_dir();
    let core_dir = dota_dir.parent().expect("dota parent").join("core");
    let mut install = Install::open(&dota_dir).expect("open install");
    if core_dir.join("pak01_dir.vpk").is_file() {
        install = install.with_core(&core_dir).expect("mount core pak01");
    }

    let observed = live_unread_stage_settings(&install, &bound);
    let observed_keys: BTreeSet<(String, String)> = observed.keys().cloned().collect();
    println!("unread_stage_settings: {}", observed.len());
    report
        .verify_unread_settings(&observed_keys)
        .expect("unread stage settings must match coverage/particles.tsv");
}
