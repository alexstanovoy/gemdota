use gemdota2_anim::SequenceGraph;
use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Tier, texture::Class};
use gemdota2_cooker::Plan;
use heatel::{
    Resource,
    model::{Model, ModelRig},
};

fn assert_sequence_graphs_equal(label: &str, stripped: &Resource, raw: &Resource) {
    let rig_stripped = ModelRig::read(stripped).expect("stripped ModelRig");
    let rig_raw = ModelRig::read(raw).expect("raw ModelRig");
    assert_eq!(
        rig_stripped, rig_raw,
        "{label}: stripped SourceModel ModelRig (bones, parents, bind poses, attachments, submodels) must equal raw"
    );

    let g_stripped = SequenceGraph::read(stripped).expect("stripped SequenceGraph");
    let g_raw = SequenceGraph::read(raw).expect("raw SequenceGraph");
    assert_eq!(
        g_stripped.sequence_count(),
        g_raw.sequence_count(),
        "{label} sequence_count"
    );
    assert_eq!(
        g_stripped.clip_count(),
        g_raw.clip_count(),
        "{label} clip_count"
    );
    assert_eq!(
        g_stripped.mask_count(),
        g_raw.mask_count(),
        "{label} mask_count"
    );
    assert_eq!(
        g_stripped.parameters(),
        g_raw.parameters(),
        "{label} parameters"
    );
    for (id, seq) in g_stripped.sequences() {
        assert_eq!(
            Some(seq),
            g_raw.sequence(id),
            "{label}: sequence {} differs after SourceModel stripping",
            seq.name
        );
    }
    assert_eq!(g_stripped.masks(), g_raw.masks(), "{label} masks");
    for (id, clip) in g_stripped.clips() {
        assert_eq!(
            Some(clip),
            g_raw.clip(id),
            "{label}: clip {} differs after SourceModel stripping",
            clip.name
        );
    }
    // Also verify lazy decoding on the stripped SourceModel succeeds with 0 decode errors and
    // equals eager decoding for every clip.
    let g_lazy = SequenceGraph::read_lazy(stripped).expect("stripped lazy SequenceGraph");
    for (id, raw_clip) in g_raw.clips() {
        assert_eq!(
            g_lazy.clip(id),
            Some(raw_clip),
            "{label}: lazy clip {} differs from raw",
            raw_clip.name
        );
    }
    assert_eq!(
        g_lazy.lazy_decode_errors(),
        0,
        "{label}: lazy decode on stripped SourceModel had errors"
    );
}

#[test]
fn complete_pudge_graph_matches_both_lods_rig_and_authored_bindings() {
    let install = super::install();
    let path = "models/heroes/pudge/pudge.vmdl";
    let mut plan = Plan::new(Tier::Bc, 0);
    let link = plan.model(path, Class::Hero).unwrap();
    let cooked = plan.cook(install, [0; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(9));
    let key = pack.key(link).unwrap();
    for request in pack.closure(key, assets.epoch()).unwrap() {
        assets
            .publish(
                pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
    }
    let AssetState::Ready(model) = assets.get(key) else {
        panic!("missing model");
    };
    assert_eq!(
        model
            .levels()
            .map(|lod| model.triangles(lod, model.default_mask))
            .collect::<Vec<_>>(),
        [2242, 3574]
    );
    assert_eq!(model.switch_distances, [0.0, 1.0]);
    let AssetState::Ready(source) = assets.get(
        pack.key(model.source.expect("hero model keeps source"))
            .unwrap(),
    ) else {
        panic!("missing model source");
    };
    let raw_bytes = install.read(&format!("{path}_c")).unwrap();
    // The cooked `SourceModel` drops duplicate GPU mesh/editor blocks
    // while keeping rig/animation/morph blocks intact and valid for `Resource::parse` + `ModelRig`.
    assert!(
        source.bytes.len() < raw_bytes.len(),
        "SourceModel stripping must shrink cooked .vmdl_c ({} vs raw {})",
        source.bytes.len(),
        raw_bytes.len()
    );
    let stripped_resource = Resource::parse(&source.bytes).unwrap();
    let raw_resource = Resource::parse(&raw_bytes).unwrap();
    assert_sequence_graphs_equal(path, &stripped_resource, &raw_resource);
    let rig = ModelRig::read(&stripped_resource).unwrap();
    assert_eq!(model.bones.len(), rig.bones.len());
    assert_eq!(model.attachments.len(), rig.attachments.len());
    for (attachment, authored) in model.attachments.iter().zip(&rig.attachments) {
        assert_eq!(attachment.name, authored.name);
        assert_eq!(attachment.influences.len(), authored.influences.len());
        for (a, b) in attachment.influences.iter().zip(&authored.influences) {
            assert_eq!(a.bone.map(usize::from), b.bone);
            assert_eq!(a.weight, b.weight);
            assert_eq!(a.rotation, b.rotation);
        }
    }
    let reference = Model::read(&raw_resource).unwrap();
    let first = model.levels().next().unwrap();
    let mut active = model.visible(first, model.default_mask);
    for native in &reference.meshes {
        let mesh = active.next().unwrap();
        assert_eq!(mesh.name, native.name);
        for (call, expected) in mesh.primitives.iter().zip(&native.primitives) {
            assert_eq!(call.indices.as_slice(), expected.indices.as_slice());
            assert!(matches!(
                assets.surface(&pack, pack.key(call.material).unwrap()),
                AssetState::Ready(_)
            ));
        }
    }
    assert!(active.next().is_none());
    assert_eq!(assets.census().pending, 0);
}

#[test]
fn enabled_hero_geometry_agrees_with_build_7029_mdat_counts() {
    use heatel::keyvalues::{parse_ordered, text};
    let install = super::install();
    let mut models = 0;
    let (mut faces, mut cloth, mut nodes) = (0, 0, 0);
    let mut sockets = 0;
    let mut triangles = [0, 0];
    let mut switches = 0;
    let mut errors = vec![];
    for entry in install
        .entries()
        .filter(|entry| entry.dir() == "scripts/npc/heroes" && entry.ext() == "txt")
    {
        let bytes = install.read(&entry.path()).unwrap();
        let script = parse_ordered(text(&bytes).unwrap()).unwrap();
        for (_, hero) in script.children_of("DOTAHeroes") {
            if !hero.flag("Enabled") {
                continue;
            }
            let path = hero.nonempty("Model").unwrap();
            match gemdota2_cooker::model(install, path, Class::Hero) {
                Ok(model) => {
                    models += 1;
                    if model.meshes.iter().any(|mesh| mesh.face.is_some()) {
                        faces += 1;
                    }
                    if let Some(rig) = &model.cloth {
                        cloth += 1;
                        nodes += rig.bones.len();
                    }
                    sockets += model.attachments.len();
                    if model.switch_distances == [0.0, 1.0] {
                        switches += 1;
                    }
                    assert!(!model.bones.is_empty(), "{path}");
                    for level in model.levels().take(2) {
                        triangles[level.bit() as usize] +=
                            model.triangles(level, model.default_mask);
                    }
                }
                Err(error) => errors.push((path.to_owned(), error)),
            }
        }
    }
    assert!(
        errors.is_empty(),
        "{} failed: {:?}",
        errors.len(),
        &errors[..errors.len().min(8)]
    );
    assert_eq!((models, sockets, switches), (128, 1126, 118));
    assert_eq!(triangles, [601969, 364608]);
    assert_eq!((cloth, nodes), (100, 9900));
    assert_eq!(faces, 121);
}

#[test]
fn hitbox_corners_keep_the_authored_order_and_offer_sorted_bounds() {
    let install = super::install();
    let model = gemdota2_cooker::model(
        install,
        "models/heroes/muerta/muerta_base.vmdl",
        Class::Hero,
    )
    .unwrap();
    let hit = model
        .meshes
        .iter()
        .flat_map(|m| &m.hitboxes)
        .find(|h| h.name == "Weapon_0_R")
        .unwrap();
    let q = 1 << 16;
    assert_eq!(
        hit.corners,
        [[-10 * q, -3 * q, -2 * q], [-30 * q, 3 * q, 2 * q]]
    );
    assert_eq!(
        hit.ordered_corners(),
        [[-30 * q, -3 * q, -2 * q], [-10 * q, 3 * q, 2 * q]]
    );
}

#[test]
fn a_body_group_turns_to_another_choice_and_leaves_the_others_alone() {
    let path = "models/heroes/huskar/huskar_spear.vmdl";
    let mut model = gemdota2_cooker::model(super::install(), path, Class::Hero).unwrap();
    // The first choice is empty, the second the spear.
    assert_eq!(model.groups.len(), 2);
    assert_eq!(model.default_mask, 0b01);
    let more = ["autodefault", "shield_@0_#&none", "shield_@1_#&round"];
    model.groups.extend(more.map(str::to_owned));
    assert_eq!(model.with_choice(0b01101, 0, 1), 0b01110);
    assert_eq!(model.with_choice(0b01110, 0, 0), 0b01101);
    assert_eq!(model.with_choice(0b01101, 1, 1), 0b10101);
    assert_eq!(model.with_mesh_group(0b01101, 1), 0b01110);
    assert_eq!(model.with_mesh_group(0b01101, 4), 0b10101);
}

#[test]
fn a_choice_the_model_lacks_changes_nothing() {
    let path = "models/heroes/huskar/huskar_spear.vmdl";
    let mut model = gemdota2_cooker::model(super::install(), path, Class::Hero).unwrap();
    model.groups.push("autodefault".to_owned());
    for (group, choice) in [(0, 2), (1, 0), (1, 1)] {
        assert_eq!(model.with_choice(0b101, group, choice), 0b101);
    }
    for group in [2, 3, 64] {
        assert_eq!(model.with_mesh_group(0b101, group), 0b101);
    }
}

#[test]
fn named_empty_choices_after_bit_63_do_not_wrap_or_truncate_the_model() {
    let install = super::install();
    for (name, choices) in [("main", 153), ("tree", 77), ("vines", 142)] {
        let path = format!("models/props_structures/good_ancient_dest_{name}.vmdl");
        let model = gemdota2_cooker::model(install, &path, Class::World).unwrap();
        let authored = install
            .resource(&path, |r| {
                Ok(r.data()
                    .unwrap()?
                    .get("m_meshGroups")
                    .unwrap()
                    .slice()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>())
            })
            .unwrap();
        assert_eq!(model.groups, authored);
        assert_eq!(model.groups.len(), choices);
        assert_eq!(model.body_mask(Some(63)).unwrap(), 1u64 << 63);
        assert_eq!(model.body_mask(Some(64)).unwrap(), 0);
        assert_eq!(model.body_mask(Some(choices as u64 - 1)).unwrap(), 0);
        assert!(model.body_mask(Some(choices as u64)).is_err());
    }
}

#[test]
fn off_map_effect_models_retain_the_full_mesh_before_world_scaling() {
    for (path, max_z) in [
        ("models/ui/exclamation/questionmark.vmdl", 10402016256),
        (
            "models/ui/exclamation/questionmark_fall2022_deny.vmdl",
            10402016256,
        ),
        (
            "models/heroes/dawnbreaker/debut/models/cards/bm_sky1.vmdl",
            30811383808,
        ),
    ] {
        let game = super::install();
        let mut plan = Plan::new(Tier::Bc, 0);
        let link = plan.model(path, Class::World).unwrap();
        let cooked = plan.cook(game, [0; 32]).unwrap();
        let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
        let mut assets = Assets::new(&pack, Epoch::new(8));
        let key = pack.key(link).unwrap();
        let req = pack.request(key, assets.epoch()).unwrap();
        assets
            .publish(
                pack.decode(req, &cooked.store.bundles[req.ordinal()].bytes)
                    .unwrap(),
            )
            .unwrap();
        let AssetState::Ready(model) = assets.get(key) else {
            panic!("effect model absent")
        };
        let stream = &model.meshes[0].buffers[0];
        let (i, z) = (0..stream.positions.len())
            .map(|i| (i, stream.positions.get(i).unwrap()[2]))
            .max_by_key(|(_, z)| *z)
            .unwrap();
        assert_eq!(z, max_z, "{path}");
        assert_eq!(stream.position_q16(i), None);
    }
}

#[test]
fn stripped_source_models_preserve_full_rig_and_sequence_graph_across_heroes() {
    use heatel::keyvalues::{parse_ordered, text};
    let install = super::install();
    let mut hero_models: Vec<String> = Vec::new();
    for entry in install
        .entries()
        .filter(|entry| entry.dir() == "scripts/npc/heroes" && entry.ext() == "txt")
    {
        let bytes = install.read(&entry.path()).unwrap();
        let script = parse_ordered(text(&bytes).unwrap()).unwrap();
        for (_, hero) in script.children_of("DOTAHeroes") {
            if !hero.flag("Enabled") {
                continue;
            }
            if let Some(path) = hero.nonempty("Model") {
                hero_models.push(path.to_owned());
            }
        }
    }
    hero_models.sort();
    hero_models.dedup();
    // Deterministically sample 10 diverse heroes spanning the sorted 128-hero roster.
    assert!(hero_models.len() >= 100);
    let step = hero_models.len() / 10;
    let sampled: Vec<&str> = (0..10).map(|i| hero_models[i * step].as_str()).collect();

    let mut plan = Plan::new(Tier::Bc, 0);
    let mut links = Vec::new();
    for &path in &sampled {
        links.push((path, plan.model(path, Class::Hero).unwrap()));
    }
    let cooked = plan.cook(install, [0; 32]).unwrap();
    assert!(cooked.missing.is_empty(), "{:?}", cooked.missing);
    let pack = Pack::open(&cooked.store.manifest, cooked.identity).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(11));
    for &(path, link) in &links {
        let key = pack.key(link).unwrap();
        for request in pack.closure(key, assets.epoch()).unwrap() {
            if !assets.is_bucket_ready(request.bucket()) {
                assets
                    .publish(
                        pack.decode(request, &cooked.store.bundles[request.ordinal()].bytes)
                            .unwrap(),
                    )
                    .unwrap();
            }
        }
        let AssetState::Ready(model) = assets.get(key) else {
            panic!("missing cooked hero model {path}");
        };
        let AssetState::Ready(source) = assets.get(
            pack.key(model.source.expect("hero model keeps SourceModel"))
                .unwrap(),
        ) else {
            panic!("missing cooked SourceModel for {path}");
        };
        let raw_bytes = install.read(&format!("{path}_c")).unwrap();
        assert!(
            source.bytes.len() < raw_bytes.len(),
            "{path}: SourceModel stripping must shrink .vmdl_c ({} vs raw {})",
            source.bytes.len(),
            raw_bytes.len()
        );
        let stripped_res = Resource::parse(&source.bytes).unwrap();
        let raw_res = Resource::parse(&raw_bytes).unwrap();
        assert_sequence_graphs_equal(path, &stripped_res, &raw_res);
    }
}
