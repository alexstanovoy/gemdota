use super::*;
use crate::{
    AssetState, Assets, BootDescriptor, MatchDescriptor, MissingReason, SourceSound, Texture,
    TextureParts,
    texture::{Format, Packing},
};

fn identity() -> Identity {
    Identity::new([9; 32], [3; 32], [4; 32], Tier::Bc)
}

fn sound() -> Link<SourceSound> {
    Link::from_digest([7; 16])
}

#[test]
fn g47_schema_abi_rejects_mismatched_schema_format_shape_and_legacy_v12() {
    // 1. Legacy v12 GD2PACK\0 magic produces exact Error::Incompatible message.
    let mut legacy = b"GD2PACK\0".to_vec();
    12_u16.write(&mut legacy);
    let err = Pack::open_manifest(&legacy, None, None)
        .err()
        .expect("v12 must be rejected");
    assert!(matches!(
        err,
        Error::Incompatible {
            found: Abi {
                format: 12,
                schema: 12,
                ..
            },
            expected: CLIENT_ABI
        }
    ));
    assert_eq!(
        err.to_string(),
        "pack schema 12 ≠ client 45 — run gemdota_cooker cook"
    );

    // 2. Pack v13 manifest with wrong schema version fails immediately before body decode.
    let mut writer = Writer::new(identity(), 4096).unwrap();
    writer
        .insert(
            sound(),
            &SourceSound {
                bytes: vec![1, 2, 3, 4].into(),
            },
        )
        .unwrap();
    let encoded = writer.finish().unwrap();

    let mut wrong_schema = encoded.manifest.clone();
    wrong_schema[10..14].copy_from_slice(&99_u32.to_le_bytes());
    let err = Pack::open_manifest(&wrong_schema, None, None)
        .err()
        .expect("wrong schema must fail");
    assert!(matches!(
        err,
        Error::Incompatible {
            found: Abi { schema: 99, .. },
            expected: CLIENT_ABI
        }
    ));
    assert_eq!(
        err.to_string(),
        "pack schema 99 ≠ client 45 — run gemdota_cooker cook"
    );

    // 2b. Previous schema 44 manifest fails immediately so stale packs never open silently.
    let mut prior_schema = encoded.manifest.clone();
    prior_schema[10..14].copy_from_slice(&44_u32.to_le_bytes());
    let err = Pack::open_manifest(&prior_schema, None, None)
        .err()
        .expect("schema 44 must fail");
    assert!(matches!(
        err,
        Error::Incompatible {
            found: Abi { schema: 44, .. },
            expected: CLIENT_ABI
        }
    ));
    assert_eq!(
        err.to_string(),
        "pack schema 44 ≠ client 45 — run gemdota_cooker cook"
    );

    // 3. Wrong format version fails immediately with exact error.
    let mut wrong_format = encoded.manifest.clone();
    wrong_format[8..10].copy_from_slice(&14_u16.to_le_bytes());
    let err = Pack::open_manifest(&wrong_format, None, None)
        .err()
        .expect("wrong format must fail");
    assert!(matches!(
        err,
        Error::Incompatible {
            found: Abi { format: 14, .. },
            expected: CLIENT_ABI
        }
    ));
    assert_eq!(
        err.to_string(),
        "pack format 14 ≠ client 13 (schema 45) — run gemdota_cooker cook"
    );

    // 4. Mutated SCHEMA_SHAPE digest with same schema/format fails immediately.
    let mut wrong_shape = encoded.manifest.clone();
    wrong_shape[14] ^= 0xff;
    let err = Pack::open_manifest(&wrong_shape, None, None)
        .err()
        .expect("wrong shape must fail");
    assert!(matches!(err, Error::Incompatible { .. }));
    let msg = err.to_string();
    assert!(
        msg.starts_with("pack schema 45 ABI shape mismatch (expected ")
            && msg.ends_with(" — run gemdota_cooker cook"),
        "unexpected shape mismatch message: {msg}"
    );

    // 5. Golden SCHEMA_SHAPE pin (update ONLY alongside a SCHEMA_VERSION bump!).
    let shape_hex = blake3::Hash::from(SCHEMA_SHAPE).to_hex().to_string();
    assert_eq!(
        shape_hex, "8a69313e0a6ec805051b9ff92184173a4986e7eaa0a8dbd47a20de89063f1aa0",
        "G47 SCHEMA_SHAPE changed without bumping SCHEMA_VERSION ({SCHEMA_VERSION})!"
    );
}

#[test]
fn bundle_rejects_tampering_oversized_ratio_trailing_bytes_and_bad_zstd_headers() {
    let mut writer = Writer::new(identity(), 4096).unwrap();
    writer
        .insert(
            sound(),
            &SourceSound {
                bytes: vec![0xAB; 512].into(),
            },
        )
        .unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.manifest, identity()).unwrap();
    let epoch = Epoch::new(5);
    let req = pack.requests(epoch).next().unwrap();

    // Tampered wire byte fails BLAKE3 check.
    let mut bad = encoded.bundles[0].bytes.clone();
    *bad.last_mut().unwrap() ^= 0x01;
    assert!(matches!(
        pack.decode(req, &bad),
        Err(Error::Invalid("bundle digest"))
    ));

    // Trailing byte fails size check.
    let mut trailing = encoded.bundles[0].bytes.clone();
    trailing.push(0);
    assert!(matches!(
        pack.decode(req, &trailing),
        Err(Error::Invalid("bundle size"))
    ));

    // Expansion ratio > 1024x rejected by FrameRow::validate.
    assert!(matches!(
        FrameRow {
            codec: Codec::Lz4,
            stored: 10,
            raw: 10 * 1024 + 1,
        }
        .validate(),
        Err(Error::Limit("frame expansion ratio"))
    ));
    assert!(
        FrameRow {
            codec: Codec::Zstd,
            stored: 50_000,
            raw: 22_000_000, // 440x sparse BC3 mask fits <= 1024x
        }
        .validate()
        .is_ok()
    );

    // Zstd frame without Frame_Content_Size or with dictionary/checksum/window > 8 MiB is rejected.
    let zstd_magic = 0xFD2F_B528_u32.to_le_bytes();
    // No FCS, not single segment: fhd = 0x00, window = 0x00.
    let mut no_fcs = zstd_magic.to_vec();
    no_fcs.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x00]);
    let mut dst = vec![0u8; 64];
    assert!(matches!(
        bundle::decompress_frame(Codec::Zstd, &no_fcs, &mut dst),
        Err(Error::Invalid("zstd missing Frame_Content_Size"))
    ));
    // Dictionary flag set: fhd = 0b01_00_0001 (fcs_flag=1, dict_id_flag=1).
    let mut with_dict = zstd_magic.to_vec();
    with_dict.extend_from_slice(&[0x41, 0x00, 0x01, 0x00, 0x00, 0x00]);
    assert!(matches!(
        bundle::decompress_frame(Codec::Zstd, &with_dict, &mut dst),
        Err(Error::Invalid("zstd frame flags"))
    ));
    // Window > 8 MiB (exp=14 -> 2^(10+14) = 16 MiB): wd = 14 << 3 = 0x70.
    let mut huge_win = zstd_magic.to_vec();
    huge_win.extend_from_slice(&[0x80, 0x70, 64, 0, 0, 0]);
    assert!(matches!(
        bundle::decompress_frame(Codec::Zstd, &huge_win, &mut dst),
        Err(Error::Limit("zstd window size"))
    ));

    // Real ruzstd decode round-trip: inject RFC 8878 4-byte Frame_Content_Size into ruzstd's
    // test-encoded frame (in production, `gemdota_cooker` emits zstd frames with ContentSizeFlag).
    let sample: Vec<u8> = (0..8192).map(|i| ((i * 7) % 19) as u8).collect();
    let raw_zstd =
        ruzstd::encoding::compress_to_vec(&sample[..], ruzstd::encoding::CompressionLevel::Fastest);
    // ruzstd writes: magic[0..4], fhd[4] (0x00), window_desc[5], blocks[6..].
    assert_eq!(raw_zstd[4], 0x00);
    let mut zstd_bytes = Vec::with_capacity(raw_zstd.len() + 4);
    zstd_bytes.extend_from_slice(&raw_zstd[..4]);
    zstd_bytes.push(0x80); // FCS_Field_Size = 4 bytes, single_segment = 0, no dict/checksum
    zstd_bytes.push(raw_zstd[5]); // preserve window descriptor
    zstd_bytes.extend_from_slice(&(sample.len() as u32).to_le_bytes());
    zstd_bytes.extend_from_slice(&raw_zstd[6..]);
    let mut out = vec![0u8; sample.len()];
    bundle::decompress_frame(Codec::Zstd, &zstd_bytes, &mut out).unwrap();
    assert_eq!(out, sample);

    // Trailing byte on valid zstd frame must be rejected.
    let mut zstd_trailing = zstd_bytes.clone();
    zstd_trailing.push(0xFF);
    assert!(matches!(
        bundle::decompress_frame(Codec::Zstd, &zstd_trailing, &mut out),
        Err(Error::Invalid("zstd frame extent"))
    ));
}

#[test]
fn a_foreign_graph_cannot_address_an_equal_slot_in_another_pack() {
    let build = |data| {
        let mut writer = Writer::new(identity(), 1024).unwrap();
        writer
            .insert(
                sound(),
                &SourceSound {
                    bytes: vec![data].into(),
                },
            )
            .unwrap();
        let bytes = writer.finish().unwrap();
        Pack::open(&bytes.manifest, identity()).unwrap()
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
fn partitioned_buckets_shared_entry_dedup_transient_recovery_and_flat_worker_handoff() {
    let shared_tex_link = Link::<Texture>::from_digest([1; 16]);
    let hero_a_sound = Link::<SourceSound>::from_digest([2; 16]);
    let hero_b_sound = Link::<SourceSound>::from_digest([3; 16]);
    let tex = Texture::new(TextureParts {
        format: Format::Bc1,
        packing: Packing::Plain,
        srgb: true,
        extent: [8, 8],
        display: [8, 8],
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![vec![0x11; 32], vec![0x22; 8], vec![0x33; 8]],
        sequences: Vec::new(),
    })
    .unwrap();
    // Contiguous mip layout: mip0 || mip1 || mip2.
    assert_eq!(tex.mip_count(), 3);
    assert_eq!(tex.data().len(), 48);
    assert_eq!(tex.level(0), Some(&[0x11; 32][..]));
    assert_eq!(tex.level(1), Some(&[0x22; 8][..]));
    assert_eq!(tex.level(2), Some(&[0x33; 8][..]));

    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    writer.insert(shared_tex_link, &tex).unwrap();
    writer
        .insert(
            hero_a_sound,
            &SourceSound {
                bytes: vec![0xAA; 128].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            hero_b_sound,
            &SourceSound {
                bytes: vec![0xBB; 128].into(),
            },
        )
        .unwrap();

    // Shared texture lives primarily in hero_a AND is duplicated via `extra` into hero_b!
    let layout = PartitionLayout {
        buckets: vec![
            BucketSpec {
                role: BucketRole::Hero,
                name: "hero_a".into(),
                deps: Vec::new(),
                primary: vec![shared_tex_link.id(), hero_a_sound.id()],
                extra: Vec::new(),
            },
            BucketSpec {
                role: BucketRole::Hero,
                name: "hero_b".into(),
                deps: Vec::new(),
                primary: vec![hero_b_sound.id()],
                extra: vec![shared_tex_link.id()],
            },
        ],
        heroes: vec![
            HeroBuckets {
                hero_id: 1,
                buckets: vec![BucketId(0)],
            },
            HeroBuckets {
                hero_id: 2,
                buckets: vec![BucketId(1)],
            },
        ],
        ..PartitionLayout::default()
    };
    let encoded = writer
        .finish_partitioned(layout, bundle::compress_frame_lz4)
        .unwrap();
    let pack = Pack::open(&encoded.manifest, identity()).unwrap();
    let epoch = Epoch::new(1);
    let mut assets = Assets::new(&pack, epoch);

    let tex_key = pack.key(shared_tex_link).unwrap();
    let a_key = pack.key(hero_a_sound).unwrap();
    let b_key = pack.key(hero_b_sound).unwrap();
    let req_a = pack.request_for_bucket(BucketId(0), epoch).unwrap();
    let req_b = pack.request_for_bucket(BucketId(1), epoch).unwrap();

    // Transiently fail hero_a first: texture census increments, then recovers cleanly!
    assets.failed(&pack, req_a, false).unwrap();
    assert_eq!(assets.census().missing, 2);
    assert_eq!(assets.census().missing_textures, 1);
    assert!(!assets.is_request_ready(req_a));
    assert_eq!(
        assets.request_failure(req_a),
        Some(MissingReason::FetchFailed)
    );

    // Load ONLY hero_b via worker flat handoff + OPFS LZ4 transcode: shared texture becomes Ready!
    let decoded_b = bundle::decode_bundle_wire(
        1,
        Some(req_b.digest()),
        req_b.raw_len(),
        req_b.raw_digest(),
        &encoded.bundles[1].bytes,
    )
    .unwrap();
    let lz4_b = bundle::transcode_decoded_to_lz4_bundle(1, &decoded_b).unwrap();
    let decoded_b_opfs =
        bundle::decode_bundle_wire(1, None, req_b.raw_len(), req_b.raw_digest(), &lz4_b).unwrap();
    let flat_b = bundle::pack_decoded_bundle_flat(1, &decoded_b_opfs).unwrap();
    let comp_b = pack.decode_flat(req_b, &flat_b).unwrap();
    assets.publish(comp_b).unwrap();

    assert!(matches!(assets.get(b_key), AssetState::Ready(_)));
    assert!(matches!(assets.get(tex_key), AssetState::Ready(t) if t.data() == tex.data()));
    assert_eq!(assets.census().missing_textures, 0);
    assert!(matches!(
        assets.get(a_key),
        AssetState::Missing(MissingReason::FetchFailed)
    ));

    // Publishing hero_a AFTER a transient failure succeeds and restores all slots!
    let comp_a = pack.decode(req_a, &encoded.bundles[0].bytes).unwrap();
    assets.publish(comp_a).unwrap();
    assert!(assets.is_request_ready(req_a));
    assert_eq!(assets.request_failure(req_a), None);
    assert_eq!(assets.census().ready, 3);
    assert_eq!(assets.census().missing, 0);
    assert_eq!(assets.census().missing_textures, 0);
    assert_eq!(assets.census().pending, 0);
}

#[test]
fn pack_v13_zero_copy_world_model_and_split_descriptors_roundtrip() {
    use crate::{
        DefaultKeymap, HeightField, HeroArt, IconArt, KeyBinding, KeymapTemplate, MapFrame, Model,
        ShopCatalog, ShopCategory, ShopItem, ShopTab, SourceModel, World,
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
        water: vec![16 << 16, i32::MIN, i32::MIN, i32::MIN],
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
    let hero_link = Link::<Model>::from_digest([12; 16]);
    let source_link = Link::<SourceModel>::from_digest([13; 16]);
    let tex_link = Link::<Texture>::from_digest([14; 16]);
    let mat_link = Link::<crate::Material>::from_digest([15; 16]);
    let static_chunk_link = Link::<crate::WorldChunk>::from_digest([16; 16]);
    let terrain_chunk_link = Link::<crate::WorldChunk>::from_digest([17; 16]);
    let boot_desc_link = Link::<BootDescriptor>::boot_descriptor();
    let match_desc_link = Link::<MatchDescriptor>::match_descriptor();

    let material = crate::Material {
        shader: "global_lit_simple.vfx".into(),
        parameters: Vec::new(),
        attributes: Vec::new(),
        render_attributes: Vec::new(),
    };
    let hero_model = Model {
        source: Some(source_link),
        bones: Vec::new(),
        attachments: Vec::new(),
        groups: Vec::new(),
        default_mask: 0,
        skins: Vec::new(),
        switch_distances: Vec::new(),
        meshes: vec![crate::model::Mesh {
            name: "body".into(),
            lod_mask: 1,
            group_mask: 0,
            bindings: Vec::new(),
            buffers: vec![crate::model::VertexBuffer {
                positions: crate::model::Positions::Compact(
                    vec![[0, 0, 0], [1, 0, 0], [0, 1, 0]].into(),
                ),
                normals: vec![[0.0, 0.0, 1.0]; 3].into(),
                tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3].into(),
                attributes: Vec::new(),
                skin: Vec::new().into(),
                secondary: Vec::new().into(),
            }],
            primitives: vec![crate::model::Primitive {
                vertices: 0,
                material: mat_link,
                indices: vec![0_u32, 1, 2].into(),
                tint: [1.0; 4],
            }],
            hitboxes: Vec::new(),
            face: None,
        }],
        cloth: None,
    };
    let static_chunk = crate::WorldChunk {
        priority: 2,
        layer: 0,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16: [0, 0, 0],
        radius: 64,
        vertices: crate::WorldChunkVertices::Static(
            vec![
                crate::StaticVertex {
                    position: [0.0, 0.0, 0.0],
                    normal_oct: crate::world::encode_oct16([0.0, 0.0, 1.0]),
                    tangent_oct: crate::world::encode_tangent_oct16([1.0, 0.0, 0.0, -1.0]),
                    uv: [0.0, 0.0],
                    color: [255; 4],
                };
                3
            ]
            .into(),
        ),
        indices: vec![0_u32, 1, 2].into(),
    };
    let terrain_chunk = crate::WorldChunk {
        priority: 0,
        layer: 0,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16: [0, 0, 0],
        radius: 64,
        vertices: crate::WorldChunkVertices::Terrain(
            vec![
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
            ]
            .into(),
        ),
        indices: vec![0_u32, 1, 2].into(),
    };
    let world = World {
        chunks: vec![static_chunk_link, terrain_chunk_link],
        prop_groups: Vec::new(),
        cook_stats: crate::WorldCookStats::default(),
        water_z: Some(16.0),
        particles: Vec::new(),
        sky: None,
        sky_yaw_deg: 34.9567,
        lighting: Some(lighting.clone()),
        point_lights: Vec::new(),
        fow_blockers: Vec::new(),
        trees: Vec::new(),
        planted_tree: Vec::new(),
        tree_fall: None,
        ambient: Vec::new(),
        camps: Vec::new(),
        map_frame: Some(map_frame),
        heightfield: Some(heightfield.clone()),
    };
    let boot_desc = BootDescriptor {
        primary_map_id: 0,
        maps: vec![crate::MapAssets {
            map_id: 0,
            world: world_link,
            water_flow: None,
            map_frame: Some(map_frame),
            minimap: Some(tex_link),
            realistic_minimap: Some(tex_link),
            placed_units: vec![crate::PlacedUnit {
                name: "tower".into(),
                at: [7982, 7984],
                z: 128 << 16,
                facing: 8192,
                colour: [206, 204, 192],
            }],
        }],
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
        hero_art: vec![HeroArt {
            hero_id: 2,
            portrait: Some(tex_link),
            selection_portrait: Some(tex_link),
            minimap_icon: Some(tex_link),
            film: None,
            loadout: None,
        }],
        ..BootDescriptor::default()
    };
    let match_desc = MatchDescriptor {
        minimap: Some(tex_link),
        ability_icons: vec![IconArt {
            id: 1,
            texture: tex_link,
        }],
        item_icons: vec![IconArt {
            id: 46,
            texture: tex_link,
        }],
        shop_catalog: ShopCatalog {
            categories: vec![ShopCategory {
                name: "consumables".into(),
                tab: ShopTab::Basic,
                items: vec![ShopItem {
                    item_id: 46,
                    key: "item_tpscroll".into(),
                    secret_shop: false,
                    game_number: 46,
                }],
            }],
        },
        ..MatchDescriptor::default()
    };

    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    writer
        .insert(
            source_link,
            &SourceModel {
                bytes: vec![1, 2, 3].into(),
            },
        )
        .unwrap();
    let sample_tex = Texture::new(TextureParts {
        format: Format::Bc1,
        packing: Packing::Plain,
        srgb: true,
        extent: [4, 4],
        display: [4, 4],
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![vec![0x42; 8]],
        sequences: Vec::new(),
    })
    .unwrap();
    writer.insert(tex_link, &sample_tex).unwrap();
    writer.insert(mat_link, &material).unwrap();
    writer.insert(hero_link, &hero_model).unwrap();
    writer.insert(static_chunk_link, &static_chunk).unwrap();
    writer.insert(terrain_chunk_link, &terrain_chunk).unwrap();
    writer.insert(world_link, &world).unwrap();
    writer.insert(boot_desc_link, &boot_desc).unwrap();
    writer.insert(match_desc_link, &match_desc).unwrap();
    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.manifest, identity()).unwrap();

    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let comp = pack
            .decode(req, &encoded.bundles[req.ordinal()].bytes)
            .unwrap();
        assets.publish(comp).unwrap();
    }
    assert_eq!(assets.boot_descriptor(&pack), Some(&boot_desc));
    assert_eq!(assets.match_descriptor(&pack), Some(&match_desc));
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
    let AssetState::Ready(dec_model) = assets.get(pack.key(hero_link).unwrap()) else {
        panic!("decoded model missing");
    };
    assert_eq!(
        dec_model.meshes[0].primitives[0].indices.as_slice(),
        &[0, 1, 2]
    );
}

#[test]
fn crafted_zero_extent_volume_texture_returns_err_without_panic() {
    let tex_link = Link::<Texture>::from_digest([0x5A; 16]);
    let valid_tex = Texture::new(TextureParts {
        format: Format::Bc1,
        packing: Packing::Plain,
        srgb: false,
        extent: [4, 4],
        display: [4, 4],
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![vec![0; 8]],
        sequences: Vec::new(),
    })
    .unwrap();
    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    writer.insert(tex_link, &valid_tex).unwrap();
    let encoded = writer.finish().unwrap();

    // Craft exact reproducer metadata:
    // entry_count=1, format=Bc1, packing=Plain, srgb=false, extent=[0,0], display=[0,0],
    // layers=0, cube=false, volume=true, mip_count=0, data=ByteSpan{0,0}, sequences=[].
    let mut bad_meta = Vec::new();
    1_u32.write(&mut bad_meta);
    Format::Bc1.write(&mut bad_meta);
    Packing::Plain.write(&mut bad_meta);
    false.write(&mut bad_meta);
    [0_u32, 0].write(&mut bad_meta);
    [0_u32, 0].write(&mut bad_meta);
    0_u16.write(&mut bad_meta);
    false.write(&mut bad_meta);
    true.write(&mut bad_meta);
    0_u8.write(&mut bad_meta);
    crate::ByteSpan { offset: 0, len: 0 }.write(&mut bad_meta);
    0_u32.write(&mut bad_meta); // sequences.len() = 0

    let bad_raw_digest = bundle::bundle_raw_digest(&bad_meta, &[]);
    let (bad_wire, bad_raw_len, bad_codec) =
        bundle::encode_bundle(0, &bad_meta, &[], bundle::compress_frame_lz4).unwrap();
    let bad_b3 = *blake3::hash(&bad_wire).as_bytes();

    // Rewrite manifest bucket 0 to point at the crafted bundle so digest + length pass
    // and decoding reaches `Texture::validate` on both `Pack::decode` and `Pack::decode_flat`.
    let mut pack = Pack::open(&encoded.manifest, identity()).unwrap();
    pack.buckets[0].codec = bad_codec;
    pack.buckets[0].bundle_b3 = bad_b3;
    pack.buckets[0].stored_len = bad_wire.len() as u32;
    pack.buckets[0].raw_len = bad_raw_len;
    pack.buckets[0].raw_digest = bad_raw_digest;
    let req = pack.request_for_bucket(BucketId(0), Epoch::new(1)).unwrap();

    let wire_err = pack
        .decode(req, &bad_wire)
        .err()
        .expect("crafted zero-extent volume texture must fail without panicking");
    assert!(matches!(wire_err, Error::Invalid("texture dimensions")));

    let decoded = DecodedBundle {
        meta: bad_meta,
        bulk: crate::AlignedBuf::empty(),
        raw_digest: bad_raw_digest,
    };
    let flat = bundle::pack_decoded_bundle_flat(0, &decoded).unwrap();
    let flat_err = pack
        .decode_flat(req, &flat)
        .err()
        .expect("crafted flat texture must fail without panicking");
    assert!(matches!(flat_err, Error::Invalid("texture dimensions")));
}

#[test]
fn schema_shape_detects_field_type_order_tag_and_pod_layout_drift() {
    use crate::wire::{Shape, wire};

    #[derive(Clone, Copy)]
    struct ScaleI32 {
        q16: i32,
    }
    wire!(ScaleI32 { q16 });
    #[derive(Clone, Copy)]
    struct ScaleU32 {
        q16: u32,
    }
    wire!(ScaleU32 { q16 });
    // Even with identical struct+field names inside distinct modules, field type drift flips SHAPE!
    mod a {
        use crate::wire::wire;
        pub struct SameName {
            pub q16: i32,
            pub len: u32,
            pub normal_oct: [i16; 2],
        }
        wire!(SameName {
            q16,
            len,
            normal_oct
        });
    }
    mod b_type {
        use crate::wire::wire;
        pub struct SameName {
            pub q16: u32,
            pub len: u32,
            pub normal_oct: [i16; 2],
        }
        wire!(SameName {
            q16,
            len,
            normal_oct
        });
    }
    mod b_width {
        use crate::wire::wire;
        pub struct SameName {
            pub q16: i32,
            pub len: u64,
            pub normal_oct: [i16; 2],
        }
        wire!(SameName {
            q16,
            len,
            normal_oct
        });
    }
    mod b_signedness {
        use crate::wire::wire;
        pub struct SameName {
            pub q16: i32,
            pub len: u32,
            pub normal_oct: [u16; 2],
        }
        wire!(SameName {
            q16,
            len,
            normal_oct
        });
    }
    mod b_order {
        use crate::wire::wire;
        pub struct SameName {
            pub len: u32,
            pub q16: i32,
            pub normal_oct: [i16; 2],
        }
        wire!(SameName {
            len,
            q16,
            normal_oct
        });
    }
    mod e1 {
        use crate::wire::tags;
        tags! { pub enum Tag { Alpha = 0, Beta = 1 } }
    }
    mod e2 {
        use crate::wire::tags;
        tags! { pub enum Tag { Alpha = 0, Beta = 2 } }
    }

    assert_ne!(ScaleI32::SHAPE, ScaleU32::SHAPE);
    assert_ne!(a::SameName::SHAPE, b_type::SameName::SHAPE);
    assert_ne!(a::SameName::SHAPE, b_width::SameName::SHAPE);
    assert_ne!(a::SameName::SHAPE, b_signedness::SameName::SHAPE);
    assert_ne!(a::SameName::SHAPE, b_order::SameName::SHAPE);
    assert_ne!(e1::Tag::SHAPE, e2::Tag::SHAPE);
    assert_ne!(
        crate::BulkSlice::<crate::StaticVertex>::SHAPE,
        crate::BulkSlice::<crate::TerrainVertex>::SHAPE
    );
    assert_ne!(Link::<Texture>::SHAPE, Link::<crate::Material>::SHAPE);

    // 5. Enum variant payload type drift via `wire_enum!` MUST flip `SHAPE`.
    #[derive(Clone, Debug, PartialEq)]
    enum EnumVec4 {
        Vector([f32; 4]),
        NWay(u16),
        Add,
    }
    crate::wire::wire_enum!(EnumVec4 {
        0 => Vector(v),
        1 => NWay(v),
        2 => Add,
    });
    #[derive(Clone, Debug, PartialEq)]
    enum EnumVec3 {
        Vector([f32; 3]),
        NWay(u16),
        Add,
    }
    crate::wire::wire_enum!(EnumVec3 {
        0 => Vector(v),
        1 => NWay(v),
        2 => Add,
    });
    #[derive(Clone, Debug, PartialEq)]
    enum EnumNWay32 {
        Vector([f32; 4]),
        NWay(u32),
        Add,
    }
    crate::wire::wire_enum!(EnumNWay32 {
        0 => Vector(v),
        1 => NWay(v),
        2 => Add,
    });
    assert_ne!(EnumVec4::SHAPE, EnumVec3::SHAPE);
    assert_ne!(EnumVec4::SHAPE, EnumNWay32::SHAPE);
}

#[test]
fn golden_all_16_kinds_and_adversarial_fuzz_decode() {
    use crate::{
        Appearance, HeroId, Kind, Material, Model, ParticleSet, Placement, Scale, SoundBank,
        SourceMap, SourceModel, SourcePanorama, SourceParticle, SourceSnapshot, TemplateId, World,
        WorldChunk, appearance::Part,
    };

    let src_model = Link::<SourceModel>::from_digest([1; 16]);
    let src_part = Link::<SourceParticle>::from_digest([2; 16]);
    let src_sound = Link::<SourceSound>::from_digest([3; 16]);
    let src_pano = Link::<SourcePanorama>::from_digest([4; 16]);
    let tex_link = Link::<Texture>::from_digest([5; 16]);
    let mat_link = Link::<Material>::from_digest([6; 16]);
    let model_link = Link::<Model>::from_digest([7; 16]);
    let src_snap = Link::<SourceSnapshot>::from_digest([8; 16]);
    let pset_link = Link::<ParticleSet>::from_digest([9; 16]);
    let app_link = Link::<Appearance>::from_digest([10; 16]);
    let src_map = Link::<SourceMap>::from_digest([11; 16]);
    let chunk_link = Link::<WorldChunk>::from_digest([12; 16]);
    let chunk_terrain_link = Link::<WorldChunk>::from_digest([15; 16]);
    let world_link = Link::<World>::from_digest([13; 16]);
    let sbank_link = Link::<SoundBank>::from_digest([14; 16]);
    let boot_link = Link::<BootDescriptor>::boot_descriptor();
    let match_link = Link::<MatchDescriptor>::match_descriptor();

    let tex = Texture::new(TextureParts {
        format: Format::Bc3,
        packing: Packing::Plain,
        srgb: true,
        extent: [4, 4],
        display: [4, 4],
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![vec![0x77; 16]],
        sequences: Vec::new(),
    })
    .unwrap();
    let mat = Material {
        shader: "hero.vfx".into(),
        parameters: vec![
            crate::material::Parameter {
                name: "g_tColor".into(),
                value: crate::material::Value::Texture(tex_link),
            },
            crate::material::Parameter {
                name: "g_flOpacity".into(),
                value: crate::material::Value::Float(0.75),
            },
            crate::material::Parameter {
                name: "g_vTint".into(),
                value: crate::material::Value::Vector([1.0, 0.5, 0.25, 1.0]),
            },
            crate::material::Parameter {
                name: "g_sTag".into(),
                value: crate::material::Value::Text("hero".into()),
            },
            crate::material::Parameter {
                name: "g_dynExpr".into(),
                value: crate::material::Value::Dynamic(vec![1, 2, 3]),
            },
            crate::material::Parameter {
                name: "g_dynTex".into(),
                value: crate::material::Value::DynamicTexture(vec![4, 5]),
            },
        ],
        attributes: vec![crate::material::Parameter {
            name: "skin".into(),
            value: crate::material::Value::Int(0),
        }],
        render_attributes: vec!["blend".into()],
    };
    let model = Model {
        source: Some(src_model),
        bones: vec![crate::model::Bone {
            name: "root".into(),
            parent: None,
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
            flags: 0,
        }],
        attachments: Vec::new(),
        groups: Vec::new(),
        default_mask: 0,
        skins: vec![crate::model::Skin {
            name: "default".into(),
            materials: vec![mat_link],
        }],
        switch_distances: Vec::new(),
        meshes: vec![crate::model::Mesh {
            name: "m0".into(),
            lod_mask: 1,
            group_mask: 0,
            bindings: Vec::new(),
            buffers: vec![
                crate::model::VertexBuffer {
                    positions: crate::model::Positions::Wide(vec![[0, 0, 0]; 3].into()),
                    normals: vec![[0.0, 0.0, 1.0]; 3].into(),
                    tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3].into(),
                    attributes: Vec::new(),
                    skin: vec![
                        crate::model::Weights {
                            joints: [0, 0, 0, 0],
                            weights: [32768, 0, 0, 0],
                        };
                        3
                    ]
                    .into(),
                    secondary: Vec::new().into(),
                },
                crate::model::VertexBuffer {
                    positions: crate::model::Positions::Compact(vec![[1, 2, 3]; 3].into()),
                    normals: vec![[0.0, 0.0, 1.0]; 3].into(),
                    tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3].into(),
                    attributes: Vec::new(),
                    skin: vec![
                        crate::model::Weights {
                            joints: [0, 0, 0, 0],
                            weights: [32768, 0, 0, 0],
                        };
                        3
                    ]
                    .into(),
                    secondary: Vec::new().into(),
                },
            ],
            primitives: vec![
                crate::model::Primitive {
                    vertices: 0,
                    material: mat_link,
                    indices: vec![0_u32, 1, 2].into(),
                    tint: [1.0; 4],
                },
                crate::model::Primitive {
                    vertices: 1,
                    material: mat_link,
                    indices: vec![0_u32, 1, 2].into(),
                    tint: [1.0; 4],
                },
            ],
            hitboxes: Vec::new(),
            face: Some(crate::deform::Face {
                names: vec!["smile".into()],
                controllers: vec![crate::deform::Controller {
                    name: "c0".into(),
                    min: 0.0,
                    max: 1.0,
                }],
                rules: vec![crate::deform::Rule {
                    flex: 0,
                    ops: vec![
                        crate::deform::Op::Constant(0.5),
                        crate::deform::Op::Controller(0),
                        crate::deform::Op::Add,
                        crate::deform::Op::Flex(0),
                        crate::deform::Op::Sub,
                        crate::deform::Op::Constant(2.0),
                        crate::deform::Op::Mul,
                        crate::deform::Op::Constant(1.0),
                        crate::deform::Op::Div,
                        crate::deform::Op::Neg,
                        crate::deform::Op::Constant(0.25),
                        crate::deform::Op::Max,
                        crate::deform::Op::Constant(0.75),
                        crate::deform::Op::Min,
                        crate::deform::Op::Constant(0.1),
                        crate::deform::Op::Constant(0.2),
                        crate::deform::Op::Constant(0.3),
                        crate::deform::Op::Constant(0.4),
                        crate::deform::Op::NWay(0),
                    ],
                }],
                targets: vec![crate::deform::Target {
                    flex: 0,
                    deltas: vec![crate::deform::Delta {
                        vertex: 0,
                        position: [1, 0, 0],
                        normal: [0.0, 0.0, 1.0],
                    }],
                }],
            }),
        }],
        cloth: None,
    };
    let pset = ParticleSet {
        root: src_part,
        systems: vec![src_part],
        textures: vec![tex_link],
        materials: vec![mat_link],
        models: vec![model_link],
        snapshots: vec![src_snap],
    };
    let app = Appearance {
        template: TemplateId::named("unit_sample"),
        hero: HeroId::new(1),
        placement: Some(Placement {
            class: "unit_sample".into(),
            target: String::new(),
            origin: [0, 0, 0],
            angles: [0, 0, 0],
            scales: [65536, 65536, 65536],
            skin: String::new(),
            body: None,
        }),
        scale: Scale::ONE,
        base: Part {
            model: model_link,
            skin: 0,
            groups: Vec::new(),
            bone_merge: Vec::new(),
        },
        equipment: Vec::new(),
        changes: Vec::new(),
        worn_effects: vec![crate::WornEffect {
            system: crate::NamedParticle {
                path: "particles/sample.vpcf".into(),
                set: pset_link,
            },
            points: vec![crate::BodyPoint {
                index: 1,
                place: crate::BodyPlace::Bone("head".into()),
                follows: true,
                offset: [1.0, 2.0, 3.0],
                turn: [0.0, 0.0, 0.0, 1.0],
            }],
        }],
        portrait: None,
        expression: Some(crate::Expression {
            looping: Some([0.5, 2.0]),
            moves: vec![crate::ExpressionMove {
                span: [0.0, 2.0],
                ramp: vec![[0.0, 1.0, 0.0, 0.0]],
                controls: vec![crate::ExpressionControl {
                    name: "blink".into(),
                    range: [0.0, 1.0],
                    keys: vec![[0.25, 1.0]],
                }],
            }],
        }),
        anim: crate::AnimBindings::default(),
    };
    let chunk = WorldChunk {
        priority: 1,
        layer: 0,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16: [0, 0, 0],
        radius: 32,
        vertices: crate::WorldChunkVertices::Static(
            vec![
                crate::StaticVertex {
                    position: [0.0, 0.0, 0.0],
                    normal_oct: [0, 0],
                    tangent_oct: [0, 0],
                    uv: [0.0, 0.0],
                    color: [255; 4],
                };
                3
            ]
            .into(),
        ),
        indices: vec![0_u32, 1, 2].into(),
    };
    let chunk_terrain = WorldChunk {
        priority: 0,
        layer: 0,
        material: mat_link,
        tint: [1.0; 4],
        origin_q16: [0, 0, 0],
        radius: 32,
        vertices: crate::WorldChunkVertices::Terrain(
            vec![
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
            ]
            .into(),
        ),
        indices: vec![0_u32, 1, 2].into(),
    };
    let world = World {
        chunks: vec![chunk_link, chunk_terrain_link],
        prop_groups: Vec::new(),
        cook_stats: crate::WorldCookStats::default(),
        water_z: None,
        particles: Vec::new(),
        sky: None,
        sky_yaw_deg: 0.0,
        lighting: None,
        point_lights: Vec::new(),
        fow_blockers: Vec::new(),
        trees: Vec::new(),
        planted_tree: Vec::new(),
        tree_fall: None,
        ambient: vec![crate::AmbientProp {
            model: model_link,
            skin: 1,
            mask: 3,
            sequence: 2,
            bone: 4,
            phase: crate::AMBIENT_PHASES - 1,
            place: crate::StaticPropInstance {
                origin_q16: [-65536, 0, 65536],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 0.5,
                radius: 5_800,
                tint: [1.0; 4],
            },
            by_day: false,
            by_night: true,
            in_fog: false,
        }],
        camps: Vec::new(),
        map_frame: None,
        heightfield: None,
    };
    let boot = BootDescriptor {
        primary_map_id: 0,
        maps: vec![crate::MapAssets {
            map_id: 0,
            world: world_link,
            water_flow: None,
            map_frame: None,
            minimap: Some(tex_link),
            realistic_minimap: Some(tex_link),
            placed_units: Vec::new(),
        }],
        sound_bank: Some(sbank_link),
        appearances: vec![crate::AppearanceBinding {
            name: "unit_sample".into(),
            appearance: app_link,
        }],
        ..BootDescriptor::default()
    };
    let match_desc = MatchDescriptor {
        minimap: Some(tex_link),
        ability_particles: vec![crate::ParticleBinding {
            ability: "sample_ability".into(),
            path: "particles/sample.vpcf_c".into(),
            set: pset_link,
            cue: crate::Cue {
                on: crate::Trigger::Cast,
                subject: "sample_ability".into(),
                level: Some(2),
                bearers: crate::Bearers::All,
                delay: None,
                until: crate::Until::Itself,
                is_cut: true,
                points: Vec::new(),
                caught: Vec::new(),
                repeat: None,
                spread: None,
                fan_out: None,
                sector: None,
                given: None,
            },
        }],
        forms: vec![crate::FormBinding {
            cause: crate::FormCause::AbilityAtNight,
            name: "sample".into(),
            level: 2,
            scale: crate::Scale::ONE,
            side: Some(crate::FormSide::Dire),
            roll: Some(3),
            poses: vec![crate::PoseCue {
                parameter: "sample".into(),
                modifier: "sample".into(),
                value_bp: -10_000,
            }],
            outlasts_death: true,
            shows_own_face: false,
            appearance: app_link,
        }],
        gestures: vec![crate::GestureBinding {
            cause: crate::GestureCause::Modifier,
            name: "sample".into(),
            moment: crate::GestureMoment::Gained,
            is_of_caster: true,
            activity: "ACT_SAMPLE".into(),
        }],
        body_changes: vec![crate::BodyChange {
            modifier: "sample".into(),
            source: Some("sample_item".into()),
            size_bp: 3_000,
            size_bp_per_stack: -100,
            millis: Some(200),
            full_millis: Some(4_000),
            takes_scepter: true,
            word: Some("sample".into()),
        }],
        body_limits: vec![crate::BodyLimit {
            unit: "sample".into(),
            most: crate::Scale::ONE,
        }],
        pings: vec![crate::PingLook {
            number: 4,
            system: "particles/sample.vpcf".into(),
            colour: Some([1, 2, 3]),
            radius: 100.0,
            seconds: 5.0,
            lift: 150.0,
            lift_over_unit: 50.0,
        }],
        ..MatchDescriptor::default()
    };

    // Dangling descriptor link MUST fail cook-time validation!
    {
        let mut bad_writer = Writer::new(identity(), 1 << 20).unwrap();
        bad_writer.insert(boot_link, &boot).unwrap();
        assert!(matches!(bad_writer.finish(), Err(Error::Dependency)));
    }

    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    writer
        .insert(
            src_model,
            &SourceModel {
                bytes: vec![1, 2, 3].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            src_part,
            &SourceParticle {
                bytes: vec![4, 5, 6].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            src_sound,
            &SourceSound {
                bytes: vec![7, 8, 9].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            src_pano,
            &SourcePanorama {
                bytes: vec![10, 11, 12].into(),
            },
        )
        .unwrap();
    writer.insert(tex_link, &tex).unwrap();
    writer.insert(mat_link, &mat).unwrap();
    writer.insert(model_link, &model).unwrap();
    writer
        .insert(
            src_snap,
            &SourceSnapshot {
                bytes: vec![13, 14, 15].into(),
            },
        )
        .unwrap();
    writer.insert(pset_link, &pset).unwrap();
    writer.insert(app_link, &app).unwrap();
    writer
        .insert(
            src_map,
            &SourceMap {
                bytes: vec![16, 17, 18].into(),
            },
        )
        .unwrap();
    writer.insert(chunk_link, &chunk).unwrap();
    writer.insert(chunk_terrain_link, &chunk_terrain).unwrap();
    writer.insert(world_link, &world).unwrap();
    writer
        .insert(
            sbank_link,
            &SoundBank {
                bytes: vec![19, 20, 21].into(),
                clips: vec![src_sound],
            },
        )
        .unwrap();
    writer.insert(boot_link, &boot).unwrap();
    writer.insert(match_link, &match_desc).unwrap();

    let encoded = writer.finish().unwrap();
    let pack = Pack::open(&encoded.manifest, identity()).unwrap();

    // Verify all 16 Kinds are covered in this golden sample pack!
    let kinds: BTreeSet<Kind> = pack.slots().map(|(k, _)| k).collect();
    assert_eq!(
        kinds.len(),
        16,
        "golden sample must cover all 16 Asset Kinds"
    );

    let epoch = Epoch::new(1);
    let mut flats = Vec::new();
    let mut decoded_bundles = Vec::new();
    for req in pack.requests(epoch) {
        let wire = &encoded.bundles[req.ordinal()].bytes;
        let _ = pack.decode(req, wire).unwrap();
        let dec = bundle::decode_bundle_wire(
            req.ordinal() as u16,
            Some(req.digest()),
            req.raw_len(),
            req.raw_digest(),
            wire,
        )
        .unwrap();
        let flat = bundle::pack_decoded_bundle_flat(req.ordinal() as u16, &dec).unwrap();
        let _ = pack.decode_flat(req, &flat).unwrap();
        flats.push((req, flat));
        decoded_bundles.push((req, dec));
    }

    // Golden deterministic digest across all 16 Kind encodings + every enum variant.
    let mut hasher = blake3::Hasher::new();
    for b in &encoded.bundles {
        hasher.update(&b.raw_digest);
    }
    let sample_digest = hasher.finalize().to_hex().to_string();
    assert_eq!(
        sample_digest, "d306c34d53f33314f3b23d1a814a69c1e4b466178f4ac1975cd1e9a95e20b061",
        "16-Kind golden sample encoding changed!"
    );

    // Adversarial fuzz: 1,024 deterministic mutations over flat + re-signed wire
    // decodes so EVERY mode (including modes 3 & 4) bypasses outer checksum/header guards and
    // exercises the frame decompressor and every Asset::validate path without panicking.
    let mut rng = 0xD07A_5EED_CAFE_BABE_u64;
    let next_u64 = |s: &mut u64| -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    };
    for iter in 0..1024_usize {
        let idx = iter % flats.len();
        let (req, orig_flat) = &flats[idx];
        let mut mutated = orig_flat.clone();
        let mode = next_u64(&mut rng) % 5;
        match mode {
            0 => {
                // Single-byte corruption inside payload (post-header).
                if mutated.len() > bundle::FLAT_HEADER_LEN {
                    let pos = bundle::FLAT_HEADER_LEN
                        + (next_u64(&mut rng) as usize % (mutated.len() - bundle::FLAT_HEADER_LEN));
                    mutated[pos] ^= (next_u64(&mut rng) as u8) | 1;
                }
            }
            1 => {
                // Zero-out a 4-byte word in metadata (triggers 0-extent/0-count validators).
                if mutated.len() > bundle::FLAT_HEADER_LEN + 4 {
                    let pos = bundle::FLAT_HEADER_LEN
                        + (next_u64(&mut rng) as usize
                            % (mutated.len() - bundle::FLAT_HEADER_LEN - 4));
                    mutated[pos..pos + 4].fill(0);
                }
            }
            2 => {
                // 0xFF-fill a 4-byte word in metadata (triggers u32::MAX overflow guards).
                if mutated.len() > bundle::FLAT_HEADER_LEN + 4 {
                    let pos = bundle::FLAT_HEADER_LEN
                        + (next_u64(&mut rng) as usize
                            % (mutated.len() - bundle::FLAT_HEADER_LEN - 4));
                    mutated[pos..pos + 4].fill(0xFF);
                }
            }
            3 => {
                // Mutate meta length/boundary while preserving valid flat total length -> hits
                // `Page::decode_from_bundle` truncated/trailing reader guards directly!
                let orig_meta_len =
                    u32::from_le_bytes(mutated[10..14].try_into().unwrap()) as usize;
                let orig_bulk_len =
                    u32::from_le_bytes(mutated[14..18].try_into().unwrap()) as usize;
                let total_raw = orig_meta_len + orig_bulk_len;
                if total_raw > 4 {
                    let shift = ((next_u64(&mut rng) as usize) % total_raw.min(64)).max(1);
                    let new_meta = orig_meta_len.saturating_sub(shift);
                    let new_bulk = total_raw - new_meta;
                    mutated[10..14].copy_from_slice(&(new_meta as u32).to_le_bytes());
                    mutated[14..18].copy_from_slice(&(new_bulk as u32).to_le_bytes());
                }
            }
            _ => {
                // Mutate meta/bulk bytes, re-encode + re-sign BLAKE3 so `decode_bundle_wire`
                // passes integrity checks and hands mutated payload straight to validators!
                let (_, dec) = &decoded_bundles[idx];
                let mut bad_meta = dec.meta.clone();
                if !bad_meta.is_empty() {
                    let pos = (next_u64(&mut rng) as usize) % bad_meta.len();
                    bad_meta[pos] ^= (next_u64(&mut rng) as u8) | 1;
                }
                let mut bad_bulk = dec.bulk.as_bytes().to_vec();
                if !bad_bulk.is_empty() {
                    let pos = (next_u64(&mut rng) as usize) % bad_bulk.len();
                    bad_bulk[pos] ^= (next_u64(&mut rng) as u8) | 1;
                }
                let raw_digest = bundle::bundle_raw_digest(&bad_meta, &[&bad_bulk]);
                let bulk_frames = if bad_bulk.is_empty() {
                    Vec::new()
                } else {
                    vec![bad_bulk]
                };
                if let Ok((resigned_wire, raw_len, _)) = bundle::encode_bundle(
                    req.ordinal() as u16,
                    &bad_meta,
                    &bulk_frames,
                    bundle::compress_frame_lz4,
                ) {
                    let wire_b3 = *blake3::hash(&resigned_wire).as_bytes();
                    if let Ok(re_dec) = bundle::decode_bundle_wire(
                        req.ordinal() as u16,
                        Some(wire_b3),
                        raw_len,
                        raw_digest,
                        &resigned_wire,
                    ) {
                        drop(pack.decode_parts(*req, &re_dec.meta, re_dec.bulk));
                    }
                }
                continue;
            }
        }
        drop(pack.decode_flat(*req, &mutated));
    }
}

#[test]
fn release_blobs_drops_80pct_cpu_ram_and_lru_eviction_rehydrates_cleanly() {
    use crate::{
        BucketRole, BucketSpec, PartitionLayout, SourceModel, SourceSound, Texture, TextureParts,
        texture::{Format, Packing},
    };
    use std::collections::BTreeSet;

    let mut writer = Writer::new(identity(), 8 << 20).unwrap();
    let tex_a = Link::<Texture>::from_digest([0x11; 16]);
    let tex_b = Link::<Texture>::from_digest([0x22; 16]);
    let snd_a = Link::<SourceSound>::from_digest([0x33; 16]);
    let sm_b = Link::<SourceModel>::from_digest([0x44; 16]);

    let make_tex = |seed: u8| {
        Texture::new(TextureParts {
            format: Format::Bc3,
            packing: Packing::Plain,
            srgb: true,
            extent: [512, 512],
            display: [512, 512],
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![vec![seed; 128 * 128 * 16]],
            sequences: Vec::new(),
        })
        .unwrap()
    };
    writer.insert(tex_a, &make_tex(0xAA)).unwrap();
    writer
        .insert(
            snd_a,
            &SourceSound {
                bytes: vec![0x55; 1024].into(),
            },
        )
        .unwrap();
    writer.insert(tex_b, &make_tex(0xBB)).unwrap();
    writer
        .insert(
            sm_b,
            &SourceModel {
                bytes: vec![0x77; 128 * 1024].into(),
            },
        )
        .unwrap();

    let layout = PartitionLayout {
        boot_descriptor: None,
        match_descriptor: None,
        buckets: vec![
            BucketSpec {
                name: "bucket_a".into(),
                role: BucketRole::Hero,
                primary: vec![tex_a.id(), snd_a.id()],
                extra: Vec::new(),
                deps: Vec::new(),
            },
            BucketSpec {
                name: "bucket_b".into(),
                role: BucketRole::MapDemo,
                primary: vec![tex_b.id(), sm_b.id()],
                extra: Vec::new(),
                deps: Vec::new(),
            },
        ],
        plans: Vec::new(),
        maps: Vec::new(),
        heroes: Vec::new(),
        units: Vec::new(),
        scenes: Vec::new(),
        ui_particles: Vec::new(),
    };
    let encoded = writer
        .finish_partitioned(layout, |raw| {
            Ok((Codec::Lz4, lz4_flex::block::compress(raw)))
        })
        .unwrap();
    let pack =
        Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(identity())).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let reqs: Vec<Request> = pack.requests(assets.epoch()).collect();
    for &req in &reqs {
        let comp = pack
            .decode(req, &encoded.bundles[req.ordinal()].bytes)
            .unwrap();
        assets.publish(comp).unwrap();
    }

    let before_bytes = assets.census().resident_bytes;
    let slot_tex_a = pack.lookup(tex_a.id()).unwrap();
    let slot_tex_b = pack.lookup(tex_b.id()).unwrap();
    let slot_sm_b = pack.lookup(sm_b.id()).unwrap();
    // Phase 1: Release ONLY the consumed textures (`tex_a`, `tex_b`); leave `sm_b` unconsumed!
    let (freed, touched) = assets.release_consumed_entries(&pack, &[slot_tex_a, slot_tex_b]);
    let after_phase1 = assets.census().resident_bytes;
    assert!(freed > 0);
    assert_eq!(touched, vec![BucketId(0), BucketId(1)]);
    assert!(
        after_phase1 * 4 < before_bytes,
        "partial per-entry release must free consumed textures immediately (before={before_bytes}, after={after_phase1})"
    );
    assert!(assets.is_bucket_blob_released(BucketId(0)));
    assert!(assets.is_bucket_blob_released(BucketId(1)));
    let AssetState::Ready(t_a) = assets.get(pack.key(tex_a).unwrap()) else {
        panic!("tex_a metadata must remain Ready");
    };
    assert_eq!(t_a.display(), [512, 512]);
    assert!(t_a.is_blob_released());
    let AssetState::Ready(s_a) = assets.get(pack.key(snd_a).unwrap()) else {
        panic!("snd_a must remain Ready");
    };
    assert_eq!(s_a.bytes.as_slice(), &[0x55; 1024]);
    // Unconsumed SourceModel in bucket 1 MUST stay completely intact for late spawns!
    let AssetState::Ready(sm) = assets.get(pack.key(sm_b).unwrap()) else {
        panic!("unconsumed sm_b must remain Ready");
    };
    assert!(!sm.is_blob_released());
    assert_eq!(sm.bytes.as_slice(), &[0x77; 128 * 1024]);

    // Phase 2: Once sm_b is consumed by a late rig decode, releasing it compacts further (>80% drop).
    let (freed2, touched2) = assets.release_consumed_entries(&pack, &[slot_sm_b]);
    let after_release = assets.census().resident_bytes;
    assert!(freed2 > 0);
    assert_eq!(touched2, vec![BucketId(1)]);
    assert!(
        after_release * 5 < before_bytes,
        "release_consumed_entries must cut resident CPU RAM by >80% once consumed (before={before_bytes}, after={after_release})"
    );

    assets.touch_buckets([BucketId(0)]);
    let pinned = BTreeSet::new();
    let tight_budget = assets.census().resident_bytes.saturating_sub(1);
    let evicted = assets.plan_lru_evictions(&pinned, tight_budget);
    assert_eq!(evicted, vec![BucketId(1)]);
    for bid in &evicted {
        let _ = assets.evict_bucket(&pack, *bid);
    }
    assert!(!assets.is_bucket_ready(BucketId(1)));
    assert!(matches!(
        assets.get(pack.key(tex_b).unwrap()),
        AssetState::Pending
    ));

    let comp_b = pack.decode(reqs[1], &encoded.bundles[1].bytes).unwrap();
    assets.publish(comp_b).unwrap();
    assert!(assets.is_bucket_ready(BucketId(1)));
    assert!(!assets.is_bucket_blob_released(BucketId(1)));
    let AssetState::Ready(t_b) = assets.get(pack.key(tex_b).unwrap()) else {
        panic!("tex_b must be Ready after re-hydration");
    };
    assert_eq!(t_b.gpu_bytes(), 128 * 128 * 16);
}

#[test]
fn release_consumed_entries_amortizes_small_releases_until_threshold_or_final_flush() {
    use crate::{
        BucketRole, BucketSpec, Codec, Link, PartitionLayout, SourceModel, SourceSound, Texture,
        texture::{Format, Packing, TextureParts},
    };

    // Single bucket with ~20 MiB total bulk arena:
    // - 5 small 512 KiB SourceModels (< 25% and < 4 MiB individually)
    // - 1 large 4 MiB texture (triggers >= 4 MiB threshold)
    // - 1 large 14 MiB remaining SourceModel (stays unconsumed until final flush)
    // - 1 tiny 1 KiB retained SourceSound (non-GPU payload)
    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    let mut small_sms = Vec::new();
    for i in 0..5u8 {
        let link = Link::<SourceModel>::from_digest([0x10 + i; 16]);
        writer
            .insert(
                link,
                &SourceModel {
                    bytes: vec![0x20 + i; 512 * 1024].into(),
                },
            )
            .unwrap();
        small_sms.push(link);
    }
    let big_tex = Link::<Texture>::from_digest([0x80; 16]);
    // 2048x2048 BC3 = 4 MiB
    writer
        .insert(
            big_tex,
            &Texture::new(TextureParts {
                format: Format::Bc3,
                packing: Packing::Plain,
                srgb: true,
                extent: [2048, 2048],
                display: [2048, 2048],
                layers: 1,
                cube: false,
                volume: false,
                levels: vec![vec![0xAB; 512 * 512 * 16]],
                sequences: Vec::new(),
            })
            .unwrap(),
        )
        .unwrap();
    let tail_sm = Link::<SourceModel>::from_digest([0x90; 16]);
    writer
        .insert(
            tail_sm,
            &SourceModel {
                bytes: vec![0xCD; 14 * 1024 * 1024].into(),
            },
        )
        .unwrap();
    let snd = Link::<SourceSound>::from_digest([0xA0; 16]);
    writer
        .insert(
            snd,
            &SourceSound {
                bytes: vec![0x55; 1024].into(),
            },
        )
        .unwrap();

    let mut primary = Vec::new();
    primary.extend(small_sms.iter().map(|l| l.id()));
    primary.push(big_tex.id());
    primary.push(tail_sm.id());
    primary.push(snd.id());
    let layout = PartitionLayout {
        boot_descriptor: None,
        match_descriptor: None,
        buckets: vec![BucketSpec {
            name: "neutrals".into(),
            role: BucketRole::UnitsNeutrals,
            primary,
            extra: Vec::new(),
            deps: Vec::new(),
        }],
        plans: Vec::new(),
        maps: Vec::new(),
        heroes: Vec::new(),
        units: Vec::new(),
        scenes: Vec::new(),
        ui_particles: Vec::new(),
    };
    let encoded = writer
        .finish_partitioned(layout, |raw| {
            Ok((Codec::Lz4, lz4_flex::block::compress(raw)))
        })
        .unwrap();
    let pack =
        Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(identity())).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let req = pack.requests(assets.epoch()).next().unwrap();
    let comp = pack.decode(req, &encoded.bundles[0].bytes).unwrap();
    assets.publish(comp).unwrap();

    let before_bytes = assets.census().resident_bytes;

    // 1. Releasing 5 small 512 KiB entries one by one (2.5 MiB total < 4 MiB and < 25% of 20.5 MiB)
    //    must clear each blob and mark the bucket released WITHOUT doing 5 wasteful 18-20 MiB copies!
    for &link in &small_sms {
        let slot = pack.lookup(link.id()).unwrap();
        let (freed, touched) = assets.release_consumed_entries(&pack, &[slot]);
        assert_eq!(freed, 0, "sub-threshold release must defer arena repack");
        assert!(touched.is_empty());
        assert_eq!(assets.repack_count(), 0);
        assert_eq!(assets.repacked_bytes(), 0);
        assert!(assets.is_bucket_blob_released(BucketId(0)));
        let AssetState::Ready(sm) = assets.get(pack.key(link).unwrap()) else {
            panic!("small SourceModel must stay Ready");
        };
        assert!(sm.is_blob_released());
    }

    // 2. Releasing the 4 MiB texture crosses >= 4 MiB (6.5 MiB reclaimable) -> triggers 1 repack!
    let slot_big_tex = pack.lookup(big_tex.id()).unwrap();
    let (freed_mid, touched_mid) = assets.release_consumed_entries(&pack, &[slot_big_tex]);
    assert!(freed_mid >= 6 * 1024 * 1024);
    assert_eq!(touched_mid, vec![BucketId(0)]);
    assert_eq!(assets.repack_count(), 1);
    let AssetState::Ready(tail) = assets.get(pack.key(tail_sm).unwrap()) else {
        panic!("unconsumed tail SourceModel must stay intact after repack");
    };
    assert_eq!(tail.bytes.len(), 14 * 1024 * 1024);

    // 3. Releasing the final GPU/rig entry (`tail_sm`) triggers final-flush compaction,
    //    leaving only the 1 KiB retained sound!
    let slot_tail = pack.lookup(tail_sm.id()).unwrap();
    let (freed_end, touched_end) = assets.release_consumed_entries(&pack, &[slot_tail]);
    assert!(freed_end >= 13 * 1024 * 1024);
    assert_eq!(touched_end, vec![BucketId(0)]);
    assert_eq!(assets.repack_count(), 2);
    assert!(assets.census().resident_bytes * 10 < before_bytes);
    let AssetState::Ready(s) = assets.get(pack.key(snd).unwrap()) else {
        panic!("retained sound must survive final compaction");
    };
    assert_eq!(s.bytes.as_slice(), &[0x55; 1024]);
}

#[test]
fn release_consumed_entries_budgeted_spreads_repacks_across_frames_without_losing_ram_drop() {
    use crate::{AssetState, Assets, BucketRole, Epoch, Pack, SourceModel, SourceSound};

    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    let mut consumed_links = Vec::new();
    let mut retained_links = Vec::new();
    let mut buckets = Vec::new();

    // 4 buckets, each holding a 6 MiB consumed GPU/rig blob + a 4 MiB retained non-GPU sound.
    // Total retained across all 4 buckets = 16 MiB; with a 5 MiB per-frame repack budget,
    // repacking MUST spread across 4 separate calls (1 bucket per frame) while still achieving
    // the exact same total CPU RAM drop (>55%) once drained!
    for i in 0..4u8 {
        let sm = Link::<SourceModel>::from_digest([0x30 + i; 16]);
        let snd = Link::<SourceSound>::from_digest([0x40 + i; 16]);
        writer
            .insert(
                sm,
                &SourceModel {
                    bytes: vec![0xAA + i; 6 << 20].into(),
                },
            )
            .unwrap();
        writer
            .insert(
                snd,
                &SourceSound {
                    bytes: vec![0x55 + i; 4 << 20].into(),
                },
            )
            .unwrap();
        consumed_links.push(sm);
        retained_links.push(snd);
        buckets.push(BucketSpec {
            name: format!("hero_{i}"),
            role: BucketRole::Hero,
            primary: vec![sm.id(), snd.id()],
            extra: Vec::new(),
            deps: Vec::new(),
        });
    }
    let layout = PartitionLayout {
        boot_descriptor: None,
        match_descriptor: None,
        buckets,
        plans: Vec::new(),
        maps: Vec::new(),
        heroes: Vec::new(),
        units: Vec::new(),
        scenes: Vec::new(),
        ui_particles: Vec::new(),
    };
    let encoded = writer
        .finish_partitioned(layout, |raw| {
            Ok((Codec::Lz4, lz4_flex::block::compress(raw)))
        })
        .unwrap();
    let pack =
        Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(identity())).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for (req, bundle) in pack.requests(assets.epoch()).zip(&encoded.bundles) {
        let comp = pack.decode(req, &bundle.bytes).unwrap();
        assets.publish(comp).unwrap();
    }

    let before_bytes = assets.census().resident_bytes;
    let all_consumed_slots: Vec<usize> = consumed_links
        .iter()
        .map(|l| pack.lookup(l.id()).unwrap())
        .collect();

    // Frame 1: hand all 4 buckets' consumed slots at once with a 5 MiB per-frame repack budget.
    let (freed_1, touched_1) =
        assets.release_consumed_entries_budgeted(&pack, &all_consumed_slots, 5 << 20);
    assert_eq!(
        touched_1.len(),
        1,
        "first call must repack only 1 bucket within 5 MiB budget"
    );
    assert!(freed_1 >= (5 << 20));
    assert!(
        assets.has_pending_repacks(),
        "remaining 3 buckets must stay queued"
    );
    assert_eq!(assets.repack_count(), 1);

    // Frames 2..4: drain remaining queued buckets with empty consumed_slots.
    let mut extra_frames = 0usize;
    while assets.has_pending_repacks() {
        let (freed_k, touched_k) = assets.release_consumed_entries_budgeted(&pack, &[], 5 << 20);
        assert_eq!(touched_k.len(), 1);
        assert!(freed_k >= (5 << 20));
        extra_frames += 1;
        assert!(extra_frames <= 4);
    }
    assert_eq!(
        extra_frames, 3,
        "4 buckets at 4 MiB retained each must drain across 1 + 3 frames"
    );
    assert_eq!(assets.repack_count(), 4);
    assert!(
        assets.census().resident_bytes * 2 < before_bytes,
        "total CPU RAM must still drop >50% after paced drain: before={before_bytes} after={}",
        assets.census().resident_bytes
    );
    for (i, &snd) in retained_links.iter().enumerate() {
        let AssetState::Ready(s) = assets.get(pack.key(snd).unwrap()) else {
            panic!("retained sound {i} must survive paced compaction");
        };
        assert_eq!(s.bytes.len(), 4 << 20);
        assert_eq!(s.bytes[0], 0x55 + i as u8);
    }
}

#[test]
fn extra_slot_blob_release_tracking_rebinds_on_publish_and_eviction() {
    use crate::{
        BucketRole, BucketSpec, Codec, Link, PartitionLayout, SourceSound, Texture,
        texture::{Format, Packing, TextureParts},
    };

    let make_tex = |fill: u8| {
        Texture::new(TextureParts {
            format: Format::Bc3,
            packing: Packing::Plain,
            srgb: true,
            extent: [128, 128],
            display: [128, 128],
            layers: 1,
            cube: false,
            volume: false,
            levels: vec![vec![fill; 32 * 32 * 16]],
            sequences: Vec::new(),
        })
        .unwrap()
    };

    let shared_tex = Link::<Texture>::from_digest([0xE1; 16]);
    let scene_a_snd = Link::<SourceSound>::from_digest([0xE2; 16]);
    let scene_b_snd = Link::<SourceSound>::from_digest([0xE3; 16]);

    let mut writer = Writer::new(identity(), 1 << 20).unwrap();
    writer.insert(shared_tex, &make_tex(0x7A)).unwrap();
    writer
        .insert(
            scene_a_snd,
            &SourceSound {
                bytes: vec![0x11; 256].into(),
            },
        )
        .unwrap();
    writer
        .insert(
            scene_b_snd,
            &SourceSound {
                bytes: vec![0x22; 256].into(),
            },
        )
        .unwrap();

    let layout = PartitionLayout {
        boot_descriptor: None,
        match_descriptor: None,
        buckets: vec![
            BucketSpec {
                name: "match_core".into(),
                role: BucketRole::MatchCore,
                primary: vec![shared_tex.id()],
                extra: Vec::new(),
                deps: Vec::new(),
            },
            BucketSpec {
                name: "scene_a".into(),
                role: BucketRole::Scene,
                primary: vec![scene_a_snd.id()],
                extra: vec![shared_tex.id()],
                deps: Vec::new(),
            },
            BucketSpec {
                name: "scene_b".into(),
                role: BucketRole::Scene,
                primary: vec![scene_b_snd.id()],
                extra: vec![shared_tex.id()],
                deps: Vec::new(),
            },
        ],
        plans: Vec::new(),
        maps: Vec::new(),
        heroes: Vec::new(),
        units: Vec::new(),
        scenes: Vec::new(),
        ui_particles: Vec::new(),
    };
    let encoded = writer
        .finish_partitioned(layout, |raw| {
            Ok((Codec::Lz4, lz4_flex::block::compress(raw)))
        })
        .unwrap();
    let pack =
        Pack::open_manifest(&encoded.manifest, Some(encoded.root_b3), Some(identity())).unwrap();
    let mut assets = Assets::new(&pack, Epoch::new(1));
    let reqs: Vec<_> = pack.requests(assets.epoch()).collect();
    let shared_slot = pack.lookup(shared_tex.id()).unwrap();
    let shared_key = pack.key(shared_tex).unwrap();

    // 1. Scene A loads first via extra_slots and releases its copy of shared_tex.
    let comp_a = pack.decode(reqs[1], &encoded.bundles[1].bytes).unwrap();
    assets.publish(comp_a).unwrap();
    let _ = assets.release_consumed_entries(&pack, &[shared_slot]);
    assert!(assets.is_blob_released(shared_slot));
    assert_eq!(
        assets
            .released_slots_in_bucket(BucketId(1))
            .collect::<Vec<_>>(),
        vec![shared_slot],
        "released_slots_in_bucket must report released extra_slots entries"
    );

    // 2. Publishing MatchCore with an intact copy must rebind shared_slot off released Scene A.
    let comp_core = pack.decode(reqs[0], &encoded.bundles[0].bytes).unwrap();
    assets.publish(comp_core).unwrap();
    assert!(
        !assets.is_blob_released(shared_slot),
        "freshly published primary bucket must restore unreleased payload"
    );
    let AssetState::Ready(tex) = assets.get(shared_key) else {
        panic!("shared_tex must remain Ready");
    };
    assert_eq!(tex.gpu_bytes(), 32 * 32 * 16);

    // 3. Publish intact Scene B too, then evict MatchCore: eviction must prefer intact Scene B
    //    over the still-resident blob-released Scene A copy.
    let comp_b = pack.decode(reqs[2], &encoded.bundles[2].bytes).unwrap();
    assets.publish(comp_b).unwrap();
    let _ = assets.evict_bucket(&pack, BucketId(0));
    assert!(
        !assets.is_blob_released(shared_slot),
        "evicting primary bucket must rebind to intact extra_slots duplicate before released one"
    );
    let AssetState::Ready(tex_after) = assets.get(shared_key) else {
        panic!("shared_tex must remain Ready via Scene B");
    };
    assert_eq!(tex_after.gpu_bytes(), 32 * 32 * 16);
}
