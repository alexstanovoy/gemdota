//! Gate `G45` (`pack_budgets`): synthetic partition invariant test + real Dota 7.42a
//! 128-hero + `dota` + `demo` Pack v13 bucket byte budget enforcement.
use std::collections::BTreeSet;

use gemdota2_assets::{
    BootDescriptor, BucketRole, Cache, Codec, Epoch, Identity, Link, MatchDescriptor, Material,
    Pack, SourcePanorama, SourceSound, Texture, TextureParts, Tier, Writer,
    material::{Parameter, Value},
    texture::{Format, Packing},
};
use gemdota2_cooker::{
    CookOptions, HeroSelection, MapChoice, audit_partition,
    codec::encode_frame,
    cook_cache_key_hex, cook_pack,
    partition::{HeroPartitionInput, PartitionRoots, ScenePartitionInput, build_partition_layout},
};

const MIB: u64 = 1 << 20;

fn solid_bc3_tex(seed: u8, dim: u32) -> Texture {
    let blocks = (dim as usize / 4) * (dim as usize / 4);
    let data: Vec<u8> = (0..blocks * 16)
        .map(|i| seed.wrapping_add((i * 13) as u8))
        .collect();
    Texture::new(TextureParts {
        format: Format::Bc3,
        packing: Packing::Plain,
        srgb: true,
        extent: [dim, dim],
        display: [dim, dim],
        layers: 1,
        cube: false,
        volume: false,
        levels: vec![data],
        sequences: Vec::new(),
    })
    .expect("valid synthetic texture")
}

#[test]
fn g45_synthetic_partition_invariants_zero_orphans_no_bleed_and_dedup() {
    let id = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
    let mut writer = Writer::new(id, 8 << 20).unwrap();

    let boot_layout = Link::<SourcePanorama>::from_digest([1; 16]);
    let menu_img = Link::<Texture>::from_digest([2; 16]);
    let settings_img = Link::<Texture>::from_digest([3; 16]);
    let icon_img = Link::<Texture>::from_digest([4; 16]);
    let shared_2_heroes_small = Link::<Texture>::from_digest([5; 16]);
    let shared_6_heroes = Link::<Texture>::from_digest([6; 16]);
    let mat_h1 = Link::<Material>::from_digest([7; 16]);
    let mat_h2 = Link::<Material>::from_digest([8; 16]);
    let mat_h3 = Link::<Material>::from_digest([9; 16]);
    let mat_h4 = Link::<Material>::from_digest([10; 16]);
    let mat_h5 = Link::<Material>::from_digest([16; 16]);
    let mat_h6 = Link::<Material>::from_digest([17; 16]);
    let map_shared = Link::<Texture>::from_digest([11; 16]);
    let map_demo_only = Link::<Texture>::from_digest([12; 16]);
    let map_dota_only = Link::<Texture>::from_digest([13; 16]);
    let scene_tex = Link::<Texture>::from_digest([14; 16]);
    let hero1_sfx = Link::<SourceSound>::from_digest([15; 16]);

    writer
        .insert(
            boot_layout,
            &SourcePanorama {
                bytes: vec![b'<'; 512].into(),
            },
        )
        .unwrap();
    writer.insert(menu_img, &solid_bc3_tex(1, 64)).unwrap();
    writer.insert(settings_img, &solid_bc3_tex(2, 64)).unwrap();
    writer.insert(icon_img, &solid_bc3_tex(3, 64)).unwrap();
    writer
        .insert(shared_2_heroes_small, &solid_bc3_tex(4, 64))
        .unwrap();
    writer
        .insert(shared_6_heroes, &solid_bc3_tex(5, 64))
        .unwrap();
    writer.insert(map_shared, &solid_bc3_tex(6, 64)).unwrap();
    writer.insert(map_demo_only, &solid_bc3_tex(7, 64)).unwrap();
    writer.insert(map_dota_only, &solid_bc3_tex(8, 64)).unwrap();
    writer.insert(scene_tex, &solid_bc3_tex(9, 64)).unwrap();
    writer
        .insert(
            hero1_sfx,
            &SourceSound {
                bytes: vec![0x55; 1024].into(),
            },
        )
        .unwrap();

    let make_mat = |tex_a: Option<Link<Texture>>, tex_b: Link<Texture>| Material {
        shader: "hero.vfx".into(),
        parameters: tex_a
            .into_iter()
            .map(|t| Parameter {
                name: "g_tSmall".into(),
                value: Value::Texture(t),
            })
            .chain(std::iter::once(Parameter {
                name: "g_tCommon".into(),
                value: Value::Texture(tex_b),
            }))
            .collect(),
        attributes: Vec::new(),
        render_attributes: Vec::new(),
    };
    writer
        .insert(
            mat_h1,
            &make_mat(Some(shared_2_heroes_small), shared_6_heroes),
        )
        .unwrap();
    writer
        .insert(
            mat_h2,
            &make_mat(Some(shared_2_heroes_small), shared_6_heroes),
        )
        .unwrap();
    writer
        .insert(mat_h3, &make_mat(None, shared_6_heroes))
        .unwrap();
    writer
        .insert(mat_h4, &make_mat(None, shared_6_heroes))
        .unwrap();
    writer
        .insert(mat_h5, &make_mat(None, shared_6_heroes))
        .unwrap();
    writer
        .insert(mat_h6, &make_mat(None, shared_6_heroes))
        .unwrap();

    let boot_desc = Link::boot_descriptor();
    let match_desc = Link::match_descriptor();
    writer
        .insert(boot_desc, &BootDescriptor::default())
        .unwrap();
    writer
        .insert(match_desc, &MatchDescriptor::default())
        .unwrap();

    let mut roots = PartitionRoots {
        boot_descriptor: Some(boot_desc),
        match_descriptor: Some(match_desc),
        ..PartitionRoots::default()
    };
    roots.boot.insert(boot_layout.id());
    roots.menu.insert(menu_img.id());
    roots.settings.insert(settings_img.id());
    roots.hud_icons.insert(icon_img.id());
    roots.map_demo.insert(map_shared.id());
    roots.map_demo.insert(map_demo_only.id());
    roots.map_dota.insert(map_shared.id());
    roots.map_dota.insert(map_dota_only.id());
    roots.map_unit_templates.insert(0, BTreeSet::new());
    roots.map_unit_templates.insert(1, BTreeSet::new());

    for (hid, slug, mat, extra_sfx) in [
        (1, "alpha", mat_h1, Some(hero1_sfx.id())),
        (2, "beta", mat_h2, None),
        (3, "gamma", mat_h3, None),
        (4, "delta", mat_h4, None),
        (5, "epsilon", mat_h5, None),
        (6, "zeta", mat_h6, None),
    ] {
        let mut hroots = BTreeSet::new();
        hroots.insert(mat.id());
        if let Some(sfx) = extra_sfx {
            hroots.insert(sfx);
        }
        roots.heroes.insert(
            hid,
            HeroPartitionInput {
                hero_id: hid,
                slug: slug.into(),
                template_name: format!("unit_{slug}"),
                summon_templates: BTreeSet::new(),
                roots: hroots,
            },
        );
    }
    let mut sroots = BTreeSet::new();
    sroots.insert(scene_tex.id());
    sroots.insert(map_shared.id()); // Scene sharing a map texture must NOT bleed into map_common!
    roots.scenes.insert(
        "dash_bg".into(),
        ScenePartitionInput {
            name: "dash_bg".into(),
            dashboard_reachable: true,
            roots: sroots,
        },
    );

    let layout = build_partition_layout(&writer, &roots).expect("partition layout");
    let store = writer
        .finish_partitioned(layout, |raw| encode_frame(Codec::Zstd, raw))
        .expect("encode Zstd partitioned store");
    let pack = Pack::open_manifest(&store.manifest, Some(store.root_b3), Some(id)).unwrap();
    let audit = audit_partition(&pack, &store);

    assert_eq!(audit.orphan_entries, 0);
    assert_eq!(audit.unreachable_buckets, 0);
    assert_eq!(audit.cross_hero_dep_edges, 0);
    assert_eq!(audit.cross_map_dep_edges, 0);
    assert_eq!(audit.menu_match_bleed_edges, 0);
    assert_eq!(audit.max_fetch_amplification_milli, 1000);

    // 6-hero shared texture promoted to `match_core`, 2-hero small texture duplicated in hero_beta `extra`.
    let shared6_req = pack
        .request(pack.key(shared_6_heroes).unwrap(), Epoch::new(1))
        .unwrap();
    let shared6_bucket = pack.buckets()[shared6_req.ordinal()].role;
    assert_eq!(shared6_bucket, BucketRole::MatchCore);

    let h2_bids = pack.hero_buckets(2);
    assert!(!h2_bids.is_empty());
    assert!(
        !pack.buckets()[h2_bids[0].index()].extra_slots.is_empty(),
        "2-hero <1 MiB texture should duplicate via extra into hero_beta"
    );
    // Loading hero_beta must never pull hero_alpha!
    let h2_expanded = pack.expand_bucket_requests(h2_bids, Epoch::new(1));
    assert!(
        h2_expanded
            .iter()
            .all(|r| pack.buckets()[r.ordinal()].name != "hero_alpha")
    );
}

#[test]
fn g45_real_install_pack_budgets() {
    let mut opts = CookOptions::for_map(super::dota_dir(), MapChoice::Dota, HeroSelection::All);
    opts.tier = Tier::Bc;
    opts.codec = Codec::Zstd;
    opts.skip_mips = 0;
    opts.include_all_units = true;
    opts.include_world = true;
    opts.include_demo_map = true;
    opts.include_hud = true;
    opts.include_particles = true;
    opts.include_audio = true;

    let (pack, audit) = if let Some(cache_root) =
        std::env::var_os("GEMDOTA_PACK_CACHE").filter(|v| !v.is_empty())
        && let Ok(key_hex) = cook_cache_key_hex(&opts)
    {
        let store_dir = std::path::PathBuf::from(&cache_root)
            .join("v13-g45")
            .join(&key_hex);
        let ready = store_dir.join(".ready");
        let cache = Cache::new(&store_dir);
        if ready.is_file()
            && let Ok(pack) = cache.open_current()
        {
            let synthetic_store = gemdota2_assets::EncodedStore {
                identity: pack.identity(),
                root_b3: pack.graph(),
                manifest: Vec::new(),
                bundles: Vec::new(),
            };
            let audit = audit_partition(&pack, &synthetic_store);
            (pack, audit)
        } else {
            let report = cook_pack(&opts).expect("cook full 128-hero Pack v13 store");
            let tmp_dir = std::path::PathBuf::from(&cache_root)
                .join("v13-g45")
                .join(format!(".tmp-{key_hex}-{}", std::process::id()));
            drop(std::fs::remove_dir_all(&tmp_dir));
            if std::fs::create_dir_all(&tmp_dir).is_ok() {
                let tmp_cache = Cache::new(&tmp_dir);
                if tmp_cache.store_encoded(&report.cooked.store).is_ok()
                    && std::fs::write(tmp_dir.join(".ready"), format!("{key_hex}\n")).is_ok()
                {
                    drop(std::fs::rename(&tmp_dir, &store_dir));
                }
                drop(std::fs::remove_dir_all(&tmp_dir));
            }
            let pack = Pack::open_manifest(
                &report.cooked.store.manifest,
                Some(report.cooked.store.root_b3),
                Some(report.cooked.identity),
            )
            .expect("open cooked pack");
            (pack, report.audit)
        }
    } else {
        let report = cook_pack(&opts).expect("cook full 128-hero Pack v13 store");
        let pack = Pack::open_manifest(
            &report.cooked.store.manifest,
            Some(report.cooked.store.root_b3),
            Some(report.cooked.identity),
        )
        .expect("open cooked pack");
        (pack, report.audit)
    };

    let stored = |role: BucketRole| audit.role_stored_bytes.get(&role).copied().unwrap_or(0);
    let raw = |role: BucketRole| audit.role_raw_bytes.get(&role).copied().unwrap_or(0);

    println!(
        "=== G45 Pack v13 Budgets (buckets={}, entries={}, total_stored={:.2} MiB, total_raw={:.2} MiB) ===",
        pack.bucket_count(),
        pack.entry_count(),
        pack.stored_bytes() as f64 / MIB as f64,
        pack.raw_bytes() as f64 / MIB as f64,
    );
    for (role, &st) in &audit.role_stored_bytes {
        let rw = raw(*role);
        println!(
            "  role={:?}: stored={:.2} MiB, raw={:.2} MiB",
            role,
            st as f64 / MIB as f64,
            rw as f64 / MIB as f64,
        );
    }
    println!(
        "  heroes ({}): p50_stored={:.2} MiB, max_stored={:.2} MiB, max_raw={:.2} MiB",
        audit.hero_stored_bytes.len(),
        audit.hero_p50_stored as f64 / MIB as f64,
        audit.hero_max_stored as f64 / MIB as f64,
        audit.hero_max_raw as f64 / MIB as f64,
    );

    assert_eq!(audit.orphan_entries, 0, "G45: orphans must be 0");
    assert_eq!(audit.unreachable_buckets, 0, "G45: unreachable must be 0");
    assert_eq!(audit.cross_hero_dep_edges, 0, "G45: 0 cross-hero deps");
    assert_eq!(audit.cross_map_dep_edges, 0, "G45: 0 cross-map deps");
    assert_eq!(audit.menu_match_bleed_edges, 0, "G45: 0 menu->match bleed");
    assert_eq!(
        audit.max_fetch_amplification_milli, 1000,
        "G45: fetch amplification must be exact 1.000x"
    );

    assert!(
        stored(BucketRole::Boot) <= 8 * MIB && raw(BucketRole::Boot) <= 24 * MIB,
        "G45 boot budget exceeded: stored={} raw={}",
        stored(BucketRole::Boot),
        raw(BucketRole::Boot)
    );
    assert!(
        stored(BucketRole::Menu) <= 24 * MIB && raw(BucketRole::Menu) <= 72 * MIB,
        "G45 menu budget exceeded: stored={} raw={}",
        stored(BucketRole::Menu),
        raw(BucketRole::Menu)
    );
    // Stock `PopupSettingsReborn` includes one unmodified 3839x1441 BC3 hotkey preview image
    // (`settings_ability_bar_background_png.vtex_c`: 5.29 MiB raw, 4.52 MiB zstd-6, 4.31 MiB zstd-19
    // physical lower bound without lossy downscaling); all other 26 Settings textures total 1.01 MiB.
    assert!(
        stored(BucketRole::Settings) <= 6 * MIB,
        "G45 settings budget exceeded (4.52 MiB single stock 4K hotkey bg + <= 1.48 MiB rest): stored={}",
        stored(BucketRole::Settings)
    );
    assert!(
        stored(BucketRole::HudIcons) <= 16 * MIB,
        "G45 hud_icons budget exceeded: stored={}",
        stored(BucketRole::HudIcons)
    );
    assert!(
        stored(BucketRole::MatchCore) <= 80 * MIB,
        "G45 match_core budget exceeded: stored={}",
        stored(BucketRole::MatchCore)
    );
    assert!(
        stored(BucketRole::MapDemo) + stored(BucketRole::MapCommon) <= 80 * MIB,
        "G45 map_demo budget exceeded: stored={}",
        stored(BucketRole::MapDemo) + stored(BucketRole::MapCommon)
    );
    assert!(
        stored(BucketRole::MapDota) + stored(BucketRole::MapCommon) <= 200 * MIB,
        "G45 map_dota budget exceeded: stored={}",
        stored(BucketRole::MapDota) + stored(BucketRole::MapCommon)
    );
    assert!(
        audit.hero_p50_stored <= 12 * MIB,
        "G45 hero p50 stored exceeded: {}",
        audit.hero_p50_stored
    );
    assert!(
        audit.hero_max_stored <= 96 * MIB && audit.hero_max_raw <= 160 * MIB,
        "G45 hero max exceeded: stored={} raw={}",
        audit.hero_max_stored,
        audit.hero_max_raw
    );
}
