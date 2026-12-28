use gemdota2_assets::{AssetState, Assets, Epoch, Pack, Texture, Tier, texture::Class};
use gemdota2_cooker::Plan;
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
            gemdota2_assets::texture::Role::Colour,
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
    let core = gemdota2_cooker::Install::open(root.join("../core")).unwrap();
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
        let decoded = gemdota2_particles::bridge::Decoded::read(r)?;
        assert_eq!(
            decoded.system.children.len(),
            authored.get("m_Children").map_or(0, |v| v.slice().len())
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_system_is_cooked_though_a_field_that_does_not_matter_to_the_cooker_cannot_be_read() {
    let path =
        "particles/units/heroes/hero_largo/largo_amphibian_rhapsody_ui_background_feedback.vpcf";
    let install = super::install();
    install
        .resource(path, |r| {
            let error = heatel::particle::System::read(r).unwrap_err();
            assert!(error.to_string().contains("m_nChildGroupID"), "{error}");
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
    use gemdota2_assets::{Link, ParticleSet, SourceModel, Texture, texture::Role};
    use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice, cook_pack};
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
    use gemdota2_assets::{Link, Model, SourceModel};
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
        let graph = gemdota2_anim::SequenceGraph::read_lazy(&resource).unwrap();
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
