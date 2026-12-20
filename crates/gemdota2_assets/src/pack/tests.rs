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
        "pack schema 12 ≠ client 13 — run gemdota2_cooker cook"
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
        "pack schema 99 ≠ client 13 — run gemdota2_cooker cook"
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
        "pack format 14 ≠ client 13 (schema 13) — run gemdota2_cooker cook"
    );

    // 4. Mutated SCHEMA_SHAPE digest with same schema/format fails immediately.
    let mut wrong_shape = encoded.manifest.clone();
    wrong_shape[14] ^= 0xff;
    let err = Pack::open_manifest(&wrong_shape, None, None)
        .err()
        .expect("wrong shape must fail");
    assert!(matches!(err, Error::Incompatible { .. }));
    assert_eq!(
        err.to_string(),
        "pack schema 13 shape mismatch ≠ client 13 — run gemdota2_cooker cook"
    );

    // 5. Golden SCHEMA_SHAPE pin (update ONLY alongside a SCHEMA_VERSION bump!).
    let shape_hex = blake3::Hash::from(SCHEMA_SHAPE).to_hex().to_string();
    assert_eq!(
        shape_hex, "19498c9f9d378536eb46d98f3e58f7aa33c16228a9686bdeb1e2ab8af706b16e",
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
    // test-encoded frame (in production, `gemdota2_cooker` emits zstd frames with ContentSizeFlag).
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
fn partitioned_buckets_shared_entry_dedup_eviction_and_flat_worker_handoff() {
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

    // Load ONLY hero_b via worker flat handoff + OPFS LZ4 transcode: shared texture is Ready without hero_a!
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
    assert!(matches!(assets.get(a_key), AssetState::Pending));

    // Now load hero_a too (shared texture refcount becomes 2).
    let comp_a = pack.decode(req_a, &encoded.bundles[0].bytes).unwrap();
    assets.publish(comp_a).unwrap();
    assert_eq!(assets.census().ready, 3);
    assert_eq!(assets.census().pending, 0);

    // Evict hero_a: hero_a_sound returns to Pending, while shared_tex stays Ready for hero_b!
    let evicted_a = assets.evict(&pack, BucketId(0)).unwrap();
    assert_eq!(evicted_a, vec![a_key.slot()]);
    assert!(matches!(assets.get(a_key), AssetState::Pending));
    assert!(matches!(assets.get(tex_key), AssetState::Ready(_)));
    assert!(assets.is_request_pending(&pack, req_a));

    // Evict hero_b: both hero_b_sound and shared_tex return to Pending!
    let evicted_b = assets.evict(&pack, BucketId(1)).unwrap();
    assert_eq!(evicted_b.len(), 2);
    assert_eq!(assets.census().ready, 0);
    assert_eq!(assets.census().pending, 3);

    // Reload hero_a cleanly after eviction.
    let comp_a2 = pack.decode(req_a, &encoded.bundles[0].bytes).unwrap();
    assets.publish(comp_a2).unwrap();
    assert!(matches!(assets.get(a_key), AssetState::Ready(_)));
    assert!(matches!(assets.get(tex_key), AssetState::Ready(_)));
}

#[test]
fn pack_v13_zero_copy_world_model_and_split_descriptors_roundtrip() {
    use crate::{
        AbilitySpecialEntry, AbilitySpecials, DefaultKeymap, HeightField, HeroArt, IconArt,
        KeyBinding, KeymapTemplate, MapFrame, Model, ShopCatalog, ShopCategory, ShopItem, ShopTab,
        SourceModel, SpecialValue, World,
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
        grass: Vec::new(),
        particles: Vec::new(),
        sky: None,
        sky_yaw_deg: 34.9567,
        lighting: Some(lighting.clone()),
        point_lights: Vec::new(),
        fow_blockers: Vec::new(),
        trees: Vec::new(),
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
