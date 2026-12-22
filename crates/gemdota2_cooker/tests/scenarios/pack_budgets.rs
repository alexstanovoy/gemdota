//! Gate `G45` (`pack_budgets`): synthetic partition invariant test + real Dota 7.42a
//! 128-hero + `dota` + `demo` Pack v13 bucket byte budget enforcement. Sounds are fetched when
//! first needed, so they are accounted for and have no ceiling.
use std::collections::{BTreeMap, BTreeSet};

use gemdota2_assets::{
    BootDescriptor, BucketId, BucketRole, Cache, Codec, Epoch, Identity, Link, MatchDescriptor,
    Material, Pack, Screen, SourcePanorama, SourceSound, TemplateId, Texture, TextureParts, Tier,
    Writer,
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
    // Texture shared by hero 1 AND map_dota MUST promote to match_core (zero hero->map bleed!).
    let hero_dota_shared = Link::<Texture>::from_digest([18; 16]);
    let mat_dota_map = Link::<Material>::from_digest([19; 16]);
    // Unit with two roots across different buckets must be fully covered by `unit_buckets`.
    let unit_body_tex = Link::<Texture>::from_digest([20; 16]);
    let unit_proj_tex = Link::<Texture>::from_digest([21; 16]);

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
    writer
        .insert(hero_dota_shared, &solid_bc3_tex(10, 64))
        .unwrap();
    writer
        .insert(unit_body_tex, &solid_bc3_tex(11, 64))
        .unwrap();
    writer
        .insert(unit_proj_tex, &solid_bc3_tex(12, 64))
        .unwrap();
    writer
        .insert(
            mat_dota_map,
            &Material {
                shader: "world.vfx".into(),
                parameters: vec![
                    Parameter {
                        name: "g_tMain".into(),
                        value: Value::Texture(map_dota_only),
                    },
                    Parameter {
                        name: "g_tShared".into(),
                        value: Value::Texture(hero_dota_shared),
                    },
                ],
                attributes: Vec::new(),
                render_attributes: Vec::new(),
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
    roots.map_dota.insert(mat_dota_map.id());
    roots.match_core.insert(unit_proj_tex.id());
    roots.units.insert(
        "npc_dota_creep_goodguys_melee".into(),
        BTreeSet::from([unit_body_tex.id(), unit_proj_tex.id()]),
    );
    roots.unit_groups.insert(
        "npc_dota_creep_goodguys_melee".into(),
        BucketRole::UnitsLane,
    );
    roots.map_unit_templates.insert(
        0,
        BTreeSet::from(["npc_dota_creep_goodguys_melee".to_owned()]),
    );
    roots.map_unit_templates.insert(
        1,
        BTreeSet::from(["npc_dota_creep_goodguys_melee".to_owned()]),
    );

    for (hid, slug, mat, extra_roots) in [
        (
            1,
            "alpha",
            mat_h1,
            vec![hero1_sfx.id(), hero_dota_shared.id()],
        ),
        (2, "beta", mat_h2, Vec::new()),
        (3, "gamma", mat_h3, Vec::new()),
        (4, "delta", mat_h4, Vec::new()),
        (5, "epsilon", mat_h5, Vec::new()),
        (6, "zeta", mat_h6, Vec::new()),
    ] {
        let mut hroots = BTreeSet::new();
        hroots.insert(mat.id());
        hroots.extend(extra_roots);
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
    let audit = audit_partition(&pack, &store, Some(&roots));

    assert_eq!(audit.unreachable_buckets, 0);
    assert_eq!(audit.cross_hero_dep_edges, 0);
    assert_eq!(audit.cross_map_bleed_buckets, 0);
    assert_eq!(audit.hero_map_bleed_buckets, 0);
    assert_eq!(audit.menu_match_bleed_edges, 0);
    assert_eq!(audit.unclosed_plan_buckets, 0);
    assert_eq!(audit.uncovered_lookup_roots, 0);

    // Hero∩map_dota shared texture promoted to `match_core`; hero 1 has ZERO Map* deps.
    let shared_hm_req = pack
        .request(pack.key(hero_dota_shared).unwrap(), Epoch::new(1))
        .unwrap();
    assert_eq!(
        pack.buckets()[shared_hm_req.ordinal()].role,
        BucketRole::MatchCore
    );
    let h1_expanded = pack.expand_bucket_requests(pack.hero_buckets(1), Epoch::new(1));
    assert!(h1_expanded.iter().all(|r| !matches!(
        pack.buckets()[r.ordinal()].role,
        BucketRole::MapCommon | BucketRole::MapDemo | BucketRole::MapDota
    )));

    // Multi-bucket unit covers BOTH `units_lane` body and `match_core` projectile.
    let creep_buckets = pack.unit_buckets(TemplateId::named("npc_dota_creep_goodguys_melee"));
    assert_eq!(creep_buckets.len(), 2);

    // `Screen::Selection` never blocks on `MatchCore`; `Screen::MatchCore` omits unrelated `Menu`.
    assert!(
        pack.plan_buckets(Screen::Selection)
            .iter()
            .all(|b| pack.buckets()[b.index()].role != BucketRole::MatchCore)
    );
    assert!(
        pack.plan_buckets(Screen::MatchCore)
            .iter()
            .all(|b| pack.buckets()[b.index()].role != BucketRole::Menu)
    );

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

/// A screen waits for the bundles of its plan, for those of what it looks up, and for all that
/// these need.
fn no_screen_waits_for_a_sound(pack: &Pack) {
    let plans = pack.plans().iter().map(|plan| &plan.buckets[..]);
    let maps = pack.maps().iter().map(|map| &map.buckets[..]);
    let heroes = pack.heroes().iter().map(|hero| &hero.buckets[..]);
    let units = pack.units().iter().map(|unit| &unit.buckets[..]);
    let scenes = pack.scenes().iter().map(|scene| &scene.buckets[..]);
    let particles = pack.ui_particles().iter();
    let particles = particles.map(|particle| std::slice::from_ref(&particle.bucket));
    let core = pack.buckets().iter();
    let core = core.filter(|bucket| bucket.role != BucketRole::Audio);
    let needs = core.map(|bucket| &bucket.deps[..]);
    let ways: [(&str, Vec<&[BucketId]>); 7] = [
        ("its plan", plans.collect()),
        ("a map", maps.collect()),
        ("a hero", heroes.collect()),
        ("a unit", units.collect()),
        ("a scene", scenes.collect()),
        ("a particle of the interface", particles.collect()),
        ("what another bundle needs", needs.collect()),
    ];
    for (way, bundles) in ways {
        let awaited: Vec<&BucketId> = bundles.into_iter().flatten().collect();
        assert!(!awaited.is_empty(), "G45: a screen waits for {way}");
        let is_sound = |id: &&BucketId| pack.buckets()[id.index()].role == BucketRole::Audio;
        let sounds = awaited.into_iter().filter(is_sound).count();
        assert_eq!(sounds, 0, "G45: 0 sounds a screen waits for with {way}");
    }
}

/// Tell what the on-demand sounds of a pack take, by theme and for each speaker.
fn account_for_sounds(pack: &Pack) {
    let mut themes: BTreeMap<&str, [u64; 3]> = BTreeMap::new();
    let mut voices: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    let sounds = pack.buckets().iter();
    for bucket in sounds.filter(|bucket| bucket.role == BucketRole::Audio) {
        let name = bucket.name.trim_start_matches("audio_");
        // The bundles of one theme are numbered.
        let numbered = name.rsplit_once('_');
        let numbered = numbered.filter(|(_, number)| number.parse::<u16>().is_ok());
        let theme = numbered.map_or(name, |(theme, _)| theme);
        let (stored, raw) = (u64::from(bucket.stored_len), u64::from(bucket.raw_len));
        let speaker = theme.strip_prefix("voice_");
        if let Some(speaker) = speaker {
            let size = voices.entry(speaker).or_default();
            *size = (size.0 + stored, size.1 + raw);
        }
        let row = themes.entry(speaker.map_or(theme, |_| "voices"));
        let row = row.or_default();
        *row = [row[0] + 1, row[1] + stored, row[2] + raw];
    }
    let mib = |bytes: u64| bytes as f64 / MIB as f64;
    for (theme, [bundles, stored, raw]) in themes {
        let (stored, raw) = (mib(stored), mib(raw));
        println!(
            "    sounds of {theme}: bundles={bundles}, stored={stored:.2} MiB, raw={raw:.2} MiB"
        );
    }
    let mut voices: Vec<(&str, (u64, u64))> = voices.into_iter().collect();
    voices.sort_unstable_by_key(|&(_, size)| size);
    let last = voices.len().saturating_sub(1);
    for (rank, place) in [("least", 0), ("p50", voices.len() / 2), ("most", last)] {
        if let Some((speaker, (stored, raw))) = voices.get(place) {
            let (stored, raw) = (mib(*stored), mib(*raw));
            println!("    voice, {rank}: {speaker}, stored={stored:.2} MiB, raw={raw:.2} MiB");
        }
    }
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
            .join("v14-g45")
            .join(&key_hex);
        let ready = store_dir.join(".ready");
        let audit_file = store_dir.join("g45_audit.json");
        let cache = Cache::new(&store_dir);
        let parse_json_u64 = |json: &str, key: &str| -> Option<u64> {
            let needle = format!("\"{key}\":");
            let rest = json.split_once(&needle)?.1.trim_start();
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().ok()
        };
        if ready.is_file()
            && audit_file.is_file()
            && let Ok(pack) = cache.open_current()
            && let Ok(saved_json) = std::fs::read_to_string(&audit_file)
            && let Some(saved_uncovered) = parse_json_u64(&saved_json, "uncovered_lookup_roots")
        {
            let synthetic_store = gemdota2_assets::EncodedStore {
                identity: pack.identity(),
                root_b3: pack.graph(),
                manifest: Vec::new(),
                bundles: Vec::new(),
            };
            let mut audit = audit_partition(&pack, &synthetic_store, None);
            audit.uncovered_lookup_roots = saved_uncovered as usize;
            (pack, audit)
        } else {
            let report = cook_pack(&opts).expect("cook full 128-hero Pack v14 store");
            let tmp_dir = std::path::PathBuf::from(&cache_root)
                .join("v14-g45")
                .join(format!(".tmp-{key_hex}-{}", std::process::id()));
            drop(std::fs::remove_dir_all(&tmp_dir));
            if std::fs::create_dir_all(&tmp_dir).is_ok() {
                let tmp_cache = Cache::new(&tmp_dir);
                let audit_json = format!(
                    "{{\"unreachable_buckets\":{},\"cross_hero_dep_edges\":{},\"cross_map_bleed_buckets\":{},\"hero_map_bleed_buckets\":{},\"menu_match_bleed_edges\":{},\"unclosed_plan_buckets\":{},\"uncovered_lookup_roots\":{},\"extra_duplicated_bytes\":{}}}\n",
                    report.audit.unreachable_buckets,
                    report.audit.cross_hero_dep_edges,
                    report.audit.cross_map_bleed_buckets,
                    report.audit.hero_map_bleed_buckets,
                    report.audit.menu_match_bleed_edges,
                    report.audit.unclosed_plan_buckets,
                    report.audit.uncovered_lookup_roots,
                    report.audit.extra_duplicated_bytes,
                );
                if tmp_cache.store_encoded(&report.cooked.store).is_ok()
                    && std::fs::write(tmp_dir.join("g45_audit.json"), &audit_json).is_ok()
                    && std::fs::write(tmp_dir.join(".ready"), format!("{key_hex}\n")).is_ok()
                {
                    drop(std::fs::remove_dir_all(&store_dir));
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
        "=== G45 Pack v14 Budgets (buckets={}, entries={}, total_stored={:.2} MiB, total_raw={:.2} MiB) ===",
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

    assert_eq!(
        audit.unreachable_buckets, 0,
        "G45: unreachable buckets must be 0"
    );
    assert_eq!(audit.cross_hero_dep_edges, 0, "G45: 0 cross-hero deps");
    assert_eq!(audit.cross_map_bleed_buckets, 0, "G45: 0 cross-map bleed");
    assert_eq!(audit.hero_map_bleed_buckets, 0, "G45: 0 hero->map bleed");
    assert_eq!(
        audit.menu_match_bleed_edges, 0,
        "G45: 0 menu/selection->match/ui_extras bleed"
    );
    assert_eq!(
        audit.unclosed_plan_buckets, 0,
        "G45: all plans must be closed"
    );
    assert_eq!(
        audit.uncovered_lookup_roots, 0,
        "G45: all lookup roots covered"
    );

    // That is why sounds stay out of the ceiling below.
    no_screen_waits_for_a_sound(&pack);
    account_for_sounds(&pack);

    // Tight size budgets (locking in stripped SourceModel, collapsed constant textures, and
    // compact binary CookedLocale).
    let core_stored = pack.stored_bytes() - stored(BucketRole::Audio);
    let core_raw = pack.raw_bytes() - raw(BucketRole::Audio);
    println!(
        "  core without sounds: stored={:.2} MiB, raw={:.2} MiB",
        core_stored as f64 / MIB as f64,
        core_raw as f64 / MIB as f64,
    );
    assert!(
        core_stored <= 1450 * MIB && core_raw <= 3050 * MIB,
        "G45 core pack diet budget exceeded: stored={core_stored} raw={core_raw}"
    );
    assert!(
        stored(BucketRole::Boot) <= 7 * MIB && raw(BucketRole::Boot) <= 21 * MIB,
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
    // Hard budget on the full `Screen::Menu` critical-path plan (Boot + Menu + dashboard-reachable
    // Scene buckets) so critical-path Boot -> Menu growth cannot hide inside `BucketRole::Scene`.
    let menu_plan_buckets: BTreeSet<gemdota2_assets::BucketId> = pack
        .plan_buckets(gemdota2_assets::Screen::Menu)
        .iter()
        .copied()
        .collect();
    let menu_plan_stored: u64 = menu_plan_buckets
        .iter()
        .map(|bid| u64::from(pack.buckets()[bid.index()].stored_len))
        .sum();
    let menu_plan_raw: u64 = menu_plan_buckets
        .iter()
        .map(|bid| u64::from(pack.buckets()[bid.index()].raw_len))
        .sum();
    println!(
        "  Screen::Menu critical-path plan ({} buckets): stored={:.2} MiB, raw={:.2} MiB",
        menu_plan_buckets.len(),
        menu_plan_stored as f64 / MIB as f64,
        menu_plan_raw as f64 / MIB as f64,
    );
    assert!(
        menu_plan_stored <= 38 * MIB && menu_plan_raw <= 120 * MIB,
        "G45 Screen::Menu critical-path plan budget exceeded: stored={menu_plan_stored} raw={menu_plan_raw}"
    );
    // Stock `PopupSettingsReborn` includes one unmodified 3839x1441 BC3 hotkey background image
    // (`settings_ability_bar_background_png.vtex_c`: 5.29 MiB raw, ~4.5 MiB zstd); Settings is
    // prefetched off the critical path on Menu.
    assert!(
        stored(BucketRole::Settings) <= 6 * MIB,
        "G45 settings budget exceeded: stored={}",
        stored(BucketRole::Settings)
    );
    assert!(
        stored(BucketRole::HudIcons) <= 16 * MIB,
        "G45 hud_icons budget exceeded: stored={}",
        stored(BucketRole::HudIcons)
    );
    assert!(
        stored(BucketRole::MatchCore) <= 72 * MIB,
        "G45 match_core budget exceeded: stored={}",
        stored(BucketRole::MatchCore)
    );
    assert!(
        stored(BucketRole::MapDemo) + stored(BucketRole::MapCommon) <= 74 * MIB,
        "G45 map_demo budget exceeded: stored={}",
        stored(BucketRole::MapDemo) + stored(BucketRole::MapCommon)
    );
    assert!(
        stored(BucketRole::MapDota) + stored(BucketRole::MapCommon) <= 175 * MIB,
        "G45 map_dota budget exceeded: stored={}",
        stored(BucketRole::MapDota) + stored(BucketRole::MapCommon)
    );
    let core_units_stored = stored(BucketRole::UnitsCommon)
        + stored(BucketRole::UnitsLane)
        + stored(BucketRole::UnitsNeutrals)
        + stored(BucketRole::UnitsRoshan);
    assert!(
        core_units_stored <= 130 * MIB,
        "G45 core units budget exceeded: stored={core_units_stored}"
    );
    assert!(
        stored(BucketRole::UnitsExtras) <= 80 * MIB,
        "G45 units_extras budget exceeded: stored={}",
        stored(BucketRole::UnitsExtras)
    );
    assert!(
        stored(BucketRole::Scene) <= 130 * MIB,
        "G45 scenes total budget exceeded: stored={}",
        stored(BucketRole::Scene)
    );
    assert!(
        stored(BucketRole::UiExtras) <= 32 * MIB,
        "G45 ui_extras budget exceeded: stored={}",
        stored(BucketRole::UiExtras)
    );
    assert!(
        audit.hero_p50_stored <= 6 * MIB,
        "G45 hero p50 stored exceeded: {}",
        audit.hero_p50_stored
    );
    assert!(
        audit.hero_max_stored <= 80 * MIB && audit.hero_max_raw <= 150 * MIB,
        "G45 hero max exceeded: stored={} raw={}",
        audit.hero_max_stored,
        audit.hero_max_raw
    );
}
