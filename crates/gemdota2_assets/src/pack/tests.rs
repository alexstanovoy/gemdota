use super::*;
use crate::{AssetState, Assets, MissingReason, SourceSound};

fn identity() -> Identity {
    Identity::new([9; 32], [3; 32], [4; 32], Tier::Bc)
}

fn index(entries: Vec<Entry>, shards: Vec<Shard>) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    VERSION.write(&mut out);
    identity().write(&mut out);
    entries.write(&mut out);
    shards.write(&mut out);
    out.extend(blake3::hash(&out).as_bytes());
    out
}

fn sound() -> Link<SourceSound> {
    Link::from_digest([7; 16])
}
fn row(stored: u32, raw: u32, codec: Codec) -> Entry {
    Entry {
        id: sound().id(),
        refs: vec![],
        location: Some(Location {
            shard: 0,
            stored,
            raw,
            codec,
        }),
    }
}

#[test]
fn checksummed_but_inconsistent_indexes_are_rejected() {
    let shard = || Shard {
        len: 4,
        digest: [0; 32],
    };
    let entry = || row(4, 4, Codec::Raw);
    let open = |entries| Pack::open(&index(entries, vec![shard()]), identity());
    assert!(matches!(
        open(vec![entry(), entry()]),
        Err(Error::Invalid("index order"))
    ));
    let mut cycle = entry();
    cycle.refs.push(cycle.id);
    assert!(matches!(open(vec![cycle]), Err(Error::Dependency)));
    assert!(matches!(
        open(vec![row(4, 4097, Codec::Deflate)]),
        Err(Error::Invalid("codec sizes"))
    ));
    assert!(matches!(
        open(vec![row(4, 8, Codec::Raw)]),
        Err(Error::Invalid("codec sizes"))
    ));
    assert!(matches!(
        open(vec![row(3, 3, Codec::Raw)]),
        Err(Error::Invalid("shard order or size"))
    ));
    let mut count = MAGIC.to_vec();
    VERSION.write(&mut count);
    identity().write(&mut count);
    u32::MAX.write(&mut count);
    count.extend(blake3::hash(&count).as_bytes());
    assert!(matches!(
        Pack::open(&count, identity()),
        Err(Error::Limit("entries"))
    ));
}

#[test]
fn trailing_deflate_and_oversized_nested_collection_never_publish() {
    let reject = |payload: Vec<u8>, raw: u32, codec| {
        let len = payload.len() as u32;
        let shard = Shard {
            len,
            digest: *blake3::hash(&payload).as_bytes(),
        };
        let pack = Pack::open(&index(vec![row(len, raw, codec)], vec![shard]), identity()).unwrap();
        let mut assets = Assets::new(&pack, Epoch::new(5));
        let key = pack.key(sound()).unwrap();
        let req = pack.request(key, assets.epoch()).unwrap();
        let error = pack.decode(req, &payload).err().unwrap();
        assert!(matches!(assets.get(key), AssetState::Pending));
        assets.failed(&pack, req, true).unwrap();
        assert!(matches!(
            assets.get(key),
            AssetState::Missing(MissingReason::Rejected)
        ));
        assert!(matches!(
            assets.failed(&pack, req, true),
            Err(Error::Duplicate)
        ));
        error
    };
    let mut compressed = miniz_oxide::deflate::compress_to_vec(&[1; 128], 6);
    compressed.push(0);
    assert!(matches!(
        reject(compressed, 128, Codec::Deflate),
        Error::Invalid("DEFLATE stream extent")
    ));
    assert!(matches!(
        reject(u32::MAX.to_le_bytes().to_vec(), 4, Codec::Raw),
        Error::Invalid("collection length")
    ));
}

#[test]
fn a_foreign_graph_cannot_address_an_equal_slot_in_another_pack() {
    let build = |data| {
        let mut writer = Writer::new(identity(), 1024).unwrap();
        writer
            .insert(sound(), &SourceSound { bytes: vec![data] })
            .unwrap();
        let bytes = writer.finish().unwrap();
        Pack::open(&bytes.index, identity()).unwrap()
    };
    let first = build(1);
    let second = build(2);
    let key = first.key(sound()).unwrap();
    let mut assets = Assets::new(&second, Epoch::new(1));
    assert!(matches!(
        assets.get(key),
        AssetState::Missing(MissingReason::ForeignGraph)
    ));
    assert!(second.request(key, assets.epoch()).is_none());
    let foreign = first.request(key, assets.epoch()).unwrap();
    assert!(matches!(
        assets.failed(&first, foreign, false),
        Err(Error::Stale)
    ));
}

#[test]
fn older_pack_and_descriptor_versions_rejected_with_specific_error() {
    for old_pack_ver in 7_u16..crate::PACK_VERSION {
        let mut pack_old = MAGIC.to_vec();
        old_pack_ver.write(&mut pack_old);
        identity().write(&mut pack_old);
        Vec::<Entry>::new().write(&mut pack_old);
        Vec::<Shard>::new().write(&mut pack_old);
        pack_old.extend(blake3::hash(&pack_old).as_bytes());
        let pack_err = match Pack::open(&pack_old, identity()) {
            Ok(_) => panic!("pack v{old_pack_ver} must be rejected"),
            Err(err) => err,
        };
        assert!(matches!(pack_err, Error::Version(v) if v == old_pack_ver));
        assert_eq!(
            pack_err.to_string(),
            format!(
                "pack schema {old_pack_ver}, expected {}",
                crate::PACK_VERSION
            )
        );
    }

    for old_ver in 1_u16..crate::DESCRIPTOR_VERSION {
        let mut desc_old = b"GD2DESC\0".to_vec();
        old_ver.write(&mut desc_old);
        desc_old.extend(blake3::hash(&desc_old).as_bytes());
        let desc_err = crate::Descriptor::decode(&desc_old).unwrap_err();
        assert!(matches!(desc_err, Error::DescriptorVersion(v) if v == old_ver));
        assert_eq!(
            desc_err.to_string(),
            format!(
                "descriptor schema {old_ver}, expected {}",
                crate::DESCRIPTOR_VERSION
            )
        );
    }
}

#[test]
fn pack_v8_wire_schema_roundtrip() {
    use crate::{
        AbilitySpecialEntry, AbilitySpecials, DefaultKeymap, Descriptor, HeightField, HeroArt,
        HudArt, IconArt, KeyBinding, KeymapTemplate, MapFrame, Model, ShopCatalog, ShopCategory,
        ShopItem, ShopTab, SourceModel, SpecialValue, Texture, World,
        world::{LightZone, WorldLighting, ZoneShade},
    };
    let map_frame = MapFrame {
        sim_offset: [9216, 9216],
        world_bounds: [-256, -256, 18944, 18944],
        fog_bounds: [-256, -256, 18944, 18944],
        minimap_bounds: [-256, -256, 18944, 18944],
    };
    let heightfield = HeightField {
        min_xy: [-256, -256],
        cell_q16: 65536,
        size: [2, 2],
        heights: vec![0, 128 << 16, 128 << 16, 256 << 16],
    };
    let shade = ZoneShade {
        sun_direction: [0.0, 0.0, 1.0],
        ambient_direction: [0.0, 0.0, 1.0],
        specular_direction: [0.0, 0.0, 1.0],
        sun: [1.0, 0.9, 0.8],
        sun_scale: 5.0,
        ambient: [0.2, 0.25, 0.3],
        ambient_unscaled: [0.04, 0.05, 0.06],
        shade: [0.1, 0.1, 0.15],
        shade_unscaled: [0.06, 0.06, 0.1],
        ground: [0.15, 0.12, 0.1],
        specular: [0.5, 0.5, 0.5],
        specular_power: 28.0,
        specular_independence: 0.0,
        ambient_shadow_amount: 0.0,
        fog: [0.3, 0.4, 0.5],
        sky_tint: [0.6, 0.7, 0.9],
        fog_start: 1000.0,
        fog_end: 4000.0,
        height_fog_color: [0.2, 0.3, 0.5],
        height_fog_density: 0.1,
        height_fog_max_z: 512.0,
        height_fog_falloff: 0.125,
        height_fog_exclusion_inner_radius: 1024.0,
        height_fog_exclusion_height_bias: 128.0,
        height_fog_scale: [1024.0, 1024.0],
        height_fog_rotation: [-33.0, 0.0],
        height_fog_type: 0,
        height_fog_scroll0: [33.0, -33.0],
        height_fog_scroll1: [33.0, -33.0],
        veil_darkness: 0.5,
        veil_tint: [0.2, 0.3, 0.4],
    };
    let lighting = WorldLighting {
        zones: vec![LightZone {
            center: [0.0, 0.0],
            inner: 100.0,
            outer: 1000.0,
            day: shade,
            night: shade,
        }],
        fog_exponent: 1.0,
        fog_max_density: 1.0,
        no_reflection_fog: true,
        turn_secs: 6.0,
        exposure: 1.0,
        specular_power: 28.0,
        bloom_scale: 20.0,
        color_lut: Some(vec![128; crate::COLOR_LUT_BYTES]),
        cloud_texture: None,
        cloud_scale: 8000.0,
        cloud1_dir: [1.0, 0.0],
        cloud1_speed: 15.0,
        cloud2_dir: [0.0707, 0.9975],
        cloud2_speed: 10.0,
        fow_clouds_texture: None,
        height_fog_texture0: None,
        height_fog_texture1: None,
        height_fog_opacity_map: None,
        height_fog_flow_map: None,
    };
    let world_link = Link::<World>::world("maps/dota/world.vwrld_c").unwrap();
    let static_link = Link::<Model>::from_digest([11; 16]);
    let hero_link = Link::<Model>::from_digest([12; 16]);
    let source_link = Link::<SourceModel>::from_digest([13; 16]);
    let tex_link = Link::<Texture>::from_digest([14; 16]);

    let static_model = Model {
        source: None,
        bones: Vec::new(),
        attachments: Vec::new(),
        groups: Vec::new(),
        default_mask: 0,
        skins: Vec::new(),
        switch_distances: Vec::new(),
        meshes: Vec::new(),
        cloth: None,
    };
    let hero_model = Model {
        source: Some(source_link),
        bones: Vec::new(),
        attachments: Vec::new(),
        groups: Vec::new(),
        default_mask: 0,
        skins: Vec::new(),
        switch_distances: Vec::new(),
        meshes: Vec::new(),
        cloth: None,
    };
    let mat_link = Link::<crate::Material>::from_digest([15; 16]);
    let static_chunk_link = Link::<crate::WorldChunk>::from_digest([16; 16]);
    let terrain_chunk_link = Link::<crate::WorldChunk>::from_digest([17; 16]);
    let material = crate::Material {
        shader: "global_lit_simple.vfx".into(),
        parameters: Vec::new(),
        attributes: Vec::new(),
        render_attributes: Vec::new(),
    };
    let static_chunk = crate::WorldChunk {
        priority: 2,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16: [0, 0, 0],
        radius: 64,
        vertices: crate::WorldChunkVertices::Static(vec![
            crate::StaticVertex {
                position: [0.0, 0.0, 0.0],
                normal_oct: crate::world::encode_oct16([0.0, 0.0, 1.0]),
                tangent_oct: crate::world::encode_tangent_oct16([1.0, 0.0, 0.0, -1.0]),
                uv: [0.0, 0.0],
                color: [255; 4],
            };
            3
        ]),
        indices: vec![0, 1, 2],
    };
    let terrain_chunk = crate::WorldChunk {
        priority: 0,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16: [0, 0, 0],
        radius: 64,
        vertices: crate::WorldChunkVertices::Terrain(vec![
            crate::TerrainVertex {
                base: crate::StaticVertex {
                    position: [0.0, 0.0, 0.0],
                    normal_oct: [0, 0],
                    tangent_oct: [0, 0],
                    uv: [0.0, 0.0],
                    color: [255; 4],
                },
                blend: [255, 0, 0, 0],
                softness: [128; 4],
            };
            3
        ]),
        indices: vec![0, 1, 2],
    };
    assert_eq!(size_of::<crate::StaticVertex>(), 32);
    assert_eq!(size_of::<crate::TerrainVertex>(), 40);
    let world = World {
        chunks: vec![static_chunk_link, terrain_chunk_link],
        prop_groups: Vec::new(),
        cook_stats: crate::WorldCookStats::default(),
        water_z: Some(16.0),
        grass: Vec::new(),
        particles: Vec::new(),
        sky: None,
        sky_yaw_deg: 34.9567,
        lighting: Some(lighting.clone()),
        point_lights: vec![crate::PointLight {
            id: 0,
            origin: [1130.9, 289.0, 256.0],
            color: [1.5, 0.06, 0.09],
            radius: 360.0,
            start_falloff: 0.5,
        }],
        fow_blockers: vec![crate::FowBlocker {
            origin: [-2870.5, 1983.9],
            next: None,
        }],
        trees: vec![[8896.0, -9088.0]],
        map_frame: Some(map_frame),
        heightfield: Some(heightfield.clone()),
    };

    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    writer
        .insert(
            source_link,
            &SourceModel {
                bytes: vec![1, 2, 3],
            },
        )
        .unwrap();
    writer.insert(mat_link, &material).unwrap();
    writer.insert(static_link, &static_model).unwrap();
    writer.insert(hero_link, &hero_model).unwrap();
    writer.insert(static_chunk_link, &static_chunk).unwrap();
    writer.insert(terrain_chunk_link, &terrain_chunk).unwrap();
    writer.insert(world_link, &world).unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.index, identity()).unwrap();

    let desc = Descriptor {
        identity: identity(),
        graph: pack.graph(),
        primary_map_id: 0,
        maps: vec![crate::MapAssets {
            map_id: 0,
            world: world_link,
            water_flow: None,
            map_frame: Some(map_frame),
            minimap: Some(tex_link),
        }],
        hud_layouts: Vec::new(),
        hud_layout_manifest: Vec::new(),
        fonts: Vec::new(),
        locales: Vec::new(),
        hud_art: HudArt {
            minimap: Some(tex_link),
            minimap_art: crate::MinimapArt::default(),
            heroes: vec![HeroArt {
                hero_id: 2,
                portrait: Some(tex_link),
                selection_portrait: Some(tex_link),
                minimap_icon: Some(tex_link),
            }],
            abilities: vec![IconArt {
                id: 1,
                texture: tex_link,
            }],
            items: vec![IconArt {
                id: 46,
                texture: tex_link,
            }],
        },
        shop_catalog: ShopCatalog {
            categories: vec![ShopCategory {
                name: "consumables".into(),
                tab: ShopTab::Basic,
                items: vec![ShopItem {
                    item_id: 46,
                    key: "item_tpscroll".into(),
                    secret_shop: false,
                }],
            }],
        },
        default_keymap: DefaultKeymap {
            default_template: "ARROW".into(),
            templates: vec![KeymapTemplate {
                name: "ARROW".into(),
                bindings: vec![KeyBinding {
                    chord: "Q".into(),
                    action: "AbilityPrimary1".into(),
                }],
            }],
        },
        ability_specials: AbilitySpecials {
            entries: vec![AbilitySpecialEntry {
                key: "item_tpscroll".into(),
                values: vec![SpecialValue {
                    name: "tooltip_channel_time".into(),
                    levels: vec!["3".into()],
                }],
            }],
        },
        sound_bank: None,
        hero_meta: Vec::new(),
        ability_particles: Vec::new(),
        ability_fx_params: Vec::new(),
        appearances: Vec::new(),
        unit_combat_meta: vec![crate::UnitCombatMeta {
            name: "sample_unit".into(),
            health_bar_offset: Some(190),
            ring_radius: Some(70),
            attack_attach_z: Some(92),
            hitloc_z: Some(76),
            bounds_height: Some(154),
            bounds_radius: Some(48),
            projectile_path: Some("particles/base_attacks/ranged_goodguy.vpcf_c".into()),
            projectile_set: Some(Link::<crate::ParticleSet>::from_digest([21; 16])),
        }],
        default_portrait: None,
        scene_worlds: Vec::new(),
        ui_particles: Vec::new(),
        selection_particles: Vec::new(),
    };
    let decoded_desc = Descriptor::decode(&desc.encode()).unwrap();
    assert_eq!(decoded_desc, desc);
    assert!(decoded_desc.map_assets(Some(999)).is_none());
    let mut dup_desc = desc.clone();
    dup_desc.maps.push(dup_desc.maps[0].clone());
    assert!(matches!(
        Descriptor::decode(&dup_desc.encode()),
        Err(crate::Error::Invalid("duplicate map id"))
    ));
    assert_eq!(
        decoded_desc
            .ability_specials
            .value("item_tpscroll", "tooltip_channel_time"),
        Some(&["3".to_owned()][..])
    );

    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let comp = pack.decode(req, &encoded.shards[req.ordinal()]).unwrap();
        assets.publish(comp).unwrap();
    }
    let AssetState::Ready(dec_world) = assets.get(pack.key(world_link).unwrap()) else {
        panic!("decoded world missing");
    };
    assert_eq!(dec_world.map_frame, Some(map_frame));
    assert_eq!(dec_world.heightfield.as_ref(), Some(&heightfield));
    assert_eq!(dec_world.lighting.as_ref(), Some(&lighting));
    assert_eq!(
        dec_world.chunks,
        vec![static_chunk_link, terrain_chunk_link]
    );
    assert_eq!(dec_world.water_z, Some(16.0));
    let AssetState::Ready(dec_static_chunk) = assets.get(pack.key(static_chunk_link).unwrap())
    else {
        panic!("decoded static chunk missing");
    };
    assert_eq!(dec_static_chunk, &static_chunk);
    let AssetState::Ready(dec_terrain_chunk) = assets.get(pack.key(terrain_chunk_link).unwrap())
    else {
        panic!("decoded terrain chunk missing");
    };
    assert_eq!(dec_terrain_chunk, &terrain_chunk);
    let AssetState::Ready(dec_static) = assets.get(pack.key(static_link).unwrap()) else {
        panic!("decoded static model missing");
    };
    assert!(dec_static.source.is_none());
    let AssetState::Ready(dec_hero) = assets.get(pack.key(hero_link).unwrap()) else {
        panic!("decoded hero model missing");
    };
    assert_eq!(dec_hero.source, Some(source_link));

    // Reject unsorted or duplicate appearance bindings and invalid scene-camera clip planes.
    let mut bad_order = desc.clone();
    bad_order.appearances = vec![
        crate::AppearanceBinding {
            name: "unit_b".into(),
            appearance: Link::from_digest([1; 16]),
        },
        crate::AppearanceBinding {
            name: "unit_a".into(),
            appearance: Link::from_digest([2; 16]),
        },
    ];
    assert!(matches!(
        Descriptor::decode(&bad_order.encode()),
        Err(Error::Invalid("appearance bindings order"))
    ));
    let mut dup_app = desc.clone();
    dup_app.appearances = vec![
        crate::AppearanceBinding {
            name: "unit_a".into(),
            appearance: Link::from_digest([1; 16]),
        },
        crate::AppearanceBinding {
            name: "unit_a".into(),
            appearance: Link::from_digest([2; 16]),
        },
    ];
    assert!(matches!(
        Descriptor::decode(&dup_app.encode()),
        Err(Error::Invalid("appearance bindings order"))
    ));

    let mut bad_cam = desc.clone();
    bad_cam.scene_worlds.push(crate::SceneWorldEntry {
        name: "scenes/home_button".into(),
        world: world_link,
        cameras: vec![crate::SceneCamera {
            name: "cam".into(),
            origin: [0.0; 3],
            angles: [0.0; 3],
            fov: 70.0,
            near: 100.0,
            far: 50.0,
            use_screen_aspect: true,
        }],
        particles: Vec::new(),
    });
    assert!(matches!(
        Descriptor::decode(&bad_cam.encode()),
        Err(Error::Invalid("scene camera"))
    ));
}
