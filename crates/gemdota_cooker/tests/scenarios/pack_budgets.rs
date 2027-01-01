//! Gate `G45` (`pack_budgets`): synthetic partition invariant test + real Dota 7.42a
//! 128-hero + `dota` + `demo` Pack v13 bucket byte budget enforcement. Sounds are fetched when
//! first needed, so they are accounted for and have no ceiling. So are the films of heroes, which
//! have one of their own.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use gemdota_assets::{
    AssetState, Assets, BootDescriptor, BucketId, BucketRole, Cache, Codec, Epoch, Identity, Link,
    MatchDescriptor, Material, Pack, Screen, SourcePanorama, SourceSound, TemplateId, Texture,
    TextureParts, Tier, Writer,
    material::{Parameter, Value},
    texture::{Format, Packing},
};
use gemdota_cooker::{
    CookOptions, HeroSelection, MapChoice, audit_partition,
    codec::encode_frame,
    cook_cache_key_hex, cook_pack,
    pack_cache::{FULL_PACKS, Limits, PackCache, default_root, is_ready_pack},
    partition::{HeroPartitionInput, PartitionRoots, ScenePartitionInput, build_partition_layout},
    store_pack,
};

const MIB: u64 = 1 << 20;

fn solid_bc3_tex_levels(seed: u8, dim: u32, mip_count: usize) -> Texture {
    let mut levels = Vec::with_capacity(mip_count.max(1));
    let mut side = dim;
    for level in 0..mip_count.max(1) {
        let blocks = ((side as usize).div_ceil(4)) * ((side as usize).div_ceil(4));
        let data: Vec<u8> = (0..blocks * 16)
            .map(|i| seed.wrapping_add((i * 13 + level) as u8))
            .collect();
        levels.push(data);
        side = (side / 2).max(1);
    }
    Texture::new(TextureParts {
        format: Format::Bc3,
        packing: Packing::Plain,
        srgb: true,
        extent: [dim, dim],
        display: [dim, dim],
        layers: 1,
        cube: false,
        volume: false,
        levels,
        sequences: Vec::new(),
    })
    .expect("valid synthetic texture")
}

fn solid_bc3_tex(seed: u8, dim: u32) -> Texture {
    solid_bc3_tex_levels(seed, dim, 1)
}

/// Inspect every texture in every `BucketRole::Hero` bucket and return any non-mipped
/// (`levels.len() == 1`) texture whose raw byte size exceeds `1 MiB`.
fn oversized_unmipped_hero_textures(
    pack: &Pack,
    mut load_bundle: impl FnMut(BucketId) -> Vec<u8>,
) -> Vec<(String, u64, [u32; 2])> {
    let mut offenders = Vec::new();
    for (idx, bucket) in pack.buckets().iter().enumerate() {
        if bucket.role != BucketRole::Hero {
            continue;
        }
        let mut tex_keys: Vec<_> = pack
            .keys_in::<Texture>(bucket.slot_start as usize..bucket.slot_end as usize)
            .collect();
        for &extra_slot in &bucket.extra_slots {
            let slot = extra_slot as usize;
            tex_keys.extend(pack.keys_in::<Texture>(slot..slot + 1));
        }
        if tex_keys.is_empty() {
            continue;
        }
        let bid = BucketId(idx as u16);
        let req = pack
            .request(tex_keys[0], Epoch::new(1))
            .expect("hero texture request");
        assert_eq!(
            req.ordinal(),
            idx,
            "primary texture bucket ordinal mismatch"
        );
        let bytes = load_bundle(bid);
        let decoded = pack.decode(req, &bytes).expect("decode hero bucket");
        let mut assets = Assets::new(pack, Epoch::new(1));
        assets.publish(decoded).expect("publish hero bucket");
        for key in tex_keys {
            let AssetState::Ready(tex) = assets.get(key) else {
                panic!(
                    "hero texture missing after publishing bucket {}",
                    bucket.name
                );
            };
            if tex.mip_count() == 1 {
                let raw = tex.gpu_bytes() as u64;
                if raw > MIB {
                    offenders.push((bucket.name.clone(), raw, tex.extent()));
                }
            }
        }
    }
    offenders
}

#[test]
fn g45_forbids_unmipped_hero_texture_over_1_mib() {
    let build_hero_pack = |dim: u32, mip_count: usize| {
        let id = Identity::new([9; 32], [8; 32], [7; 32], Tier::Bc);
        let mut writer = Writer::new(id, 16 << 20).unwrap();
        let tex = Link::<Texture>::from_digest([42; 16]);
        writer
            .insert(tex, &solid_bc3_tex_levels(3, dim, mip_count))
            .unwrap();
        let boot = Link::boot_descriptor();
        let played = Link::match_descriptor();
        writer.insert(boot, &BootDescriptor::default()).unwrap();
        writer.insert(played, &MatchDescriptor::default()).unwrap();
        let mut roots = PartitionRoots {
            boot_descriptor: Some(boot),
            match_descriptor: Some(played),
            ..PartitionRoots::default()
        };
        roots.heroes.insert(
            1,
            HeroPartitionInput {
                hero_id: 1,
                slug: "probe".into(),
                template_name: "unit_probe".into(),
                summon_templates: BTreeSet::new(),
                roots: BTreeSet::from([tex.id()]),
            },
        );
        let layout = build_partition_layout(&writer, &roots).expect("partition layout");
        let store = writer
            .finish_partitioned(layout, |raw| encode_frame(Codec::Zstd, raw))
            .expect("encode store");
        let pack = Pack::open_manifest(&store.manifest, Some(store.root_b3), Some(id)).unwrap();
        (pack, store)
    };

    // 2048x2048 1-mip BC3 (4 MiB) in a hero bucket MUST fail closed.
    let (bad_pack, bad_store) = build_hero_pack(2048, 1);
    let bad = oversized_unmipped_hero_textures(&bad_pack, |bid| {
        bad_store.bundles[bid.index()].bytes.clone()
    });
    assert_eq!(
        bad.len(),
        1,
        "2048x2048 non-mipped hero texture must be caught"
    );
    assert_eq!(bad[0].1, 4 * MIB);

    // 1024x1024 1-mip BC3 (exact 1 MiB) passes cleanly.
    let (ok_1m, ok_1m_store) = build_hero_pack(1024, 1);
    assert!(
        oversized_unmipped_hero_textures(&ok_1m, |bid| {
            ok_1m_store.bundles[bid.index()].bytes.clone()
        })
        .is_empty()
    );

    // 2048x2048 mipped BC3 (levels > 1) passes cleanly.
    let (ok_mipped, ok_mipped_store) = build_hero_pack(2048, 4);
    assert!(
        oversized_unmipped_hero_textures(&ok_mipped, |bid| {
            ok_mipped_store.bundles[bid.index()].bytes.clone()
        })
        .is_empty()
    );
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
    roots.insert_match_core("unit_proj", unit_proj_tex.id());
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

/// A menu must not load what belongs to a match, so what a scene has in common with one is copied.
#[test]
fn what_scenes_share_is_stored_once_and_what_a_match_has_too_is_copied() {
    let id = Identity::new([1; 32], [2; 32], [3; 32], Tier::Bc);
    let mut writer = Writer::new(id, 8 << 20).unwrap();
    let textures = [(1, 512), (2, 64), (3, 512), (4, 64), (5, 64)];
    let [shared, shared_small, of_match, own_first, own_second] = textures.map(|(seed, side)| {
        let link = Link::<Texture>::from_digest([seed; 16]);
        writer.insert(link, &solid_bc3_tex(seed, side)).unwrap();
        link.id()
    });
    let (boot, played) = (Link::boot_descriptor(), Link::match_descriptor());
    writer.insert(boot, &BootDescriptor::default()).unwrap();
    writer.insert(played, &MatchDescriptor::default()).unwrap();
    let mut roots = PartitionRoots {
        boot_descriptor: Some(boot),
        match_descriptor: Some(played),
        ..PartitionRoots::default()
    };
    roots.insert_match_core("of_match", of_match);
    for (name, own) in [("first", own_first), ("second", own_second)] {
        let scene = ScenePartitionInput {
            name: name.into(),
            dashboard_reachable: true,
            roots: BTreeSet::from([shared, shared_small, of_match, own]),
        };
        roots.scenes.insert(name.into(), scene);
    }
    let layout = build_partition_layout(&writer, &roots).expect("partition layout");
    let copies = [shared, shared_small, of_match].map(|id| {
        let holds = |bucket: &&gemdota_assets::BucketSpec| {
            bucket.primary.contains(&id) || bucket.extra.contains(&id)
        };
        layout.buckets.iter().filter(holds).count()
    });
    assert_eq!(copies, [1, 2, 3], "large and shared, small, and of a match");

    let store = writer
        .finish_partitioned(layout, |raw| encode_frame(Codec::Zstd, raw))
        .expect("encode the store");
    let pack = Pack::open_manifest(&store.manifest, Some(store.root_b3), Some(id)).unwrap();
    let audit = audit_partition(&pack, &store, Some(&roots));
    assert_eq!(
        audit.uncovered_lookup_roots, 0,
        "a scene finds what it shares"
    );
    assert_eq!(audit.menu_match_bleed_edges, 0);
    for scene in ["first", "second"] {
        let loaded = pack.expand_bucket_requests(pack.scene_buckets(scene), Epoch::new(1));
        let roles = loaded
            .iter()
            .map(|asked| pack.buckets()[asked.ordinal()].role);
        assert!(roles.clone().all(|role| role == BucketRole::Scene));
        assert_eq!(roles.count(), 2, "its own bundle and the shared one");
    }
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
        let group = if speaker.is_some() {
            "voices"
        } else if theme.starts_with("hero_") {
            "heroes"
        } else {
            theme
        };
        let row = themes.entry(group);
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

/// The bundles of the films of heroes. Each comes alone and only when its hero is pointed at: no
/// plan, no other scene and no other bundle may bring it.
fn film_bundles(pack: &Pack) -> BTreeSet<BucketId> {
    let is_film = |name: &str| name.starts_with("film_");
    let films = pack.scenes().iter().filter(|scene| is_film(&scene.name));
    let films: Vec<_> = films.collect();
    let bundles: BTreeSet<BucketId> = films
        .iter()
        .flat_map(|film| film.buckets.iter().copied())
        .collect();
    assert_eq!(films.len(), 128, "a film for every hero");
    assert_eq!(bundles.len(), films.len(), "a bundle for every film");

    let plans = pack.plans().iter().flat_map(|plan| &plan.buckets);
    let maps = pack.maps().iter().flat_map(|map| &map.buckets);
    let heroes = pack.heroes().iter().flat_map(|hero| &hero.buckets);
    let units = pack.units().iter().flat_map(|unit| &unit.buckets);
    let scenes = pack.scenes().iter().filter(|scene| !is_film(&scene.name));
    let scenes = scenes.flat_map(|scene| &scene.buckets);
    let needs = pack.buckets().iter().flat_map(|bucket| &bucket.deps);
    let awaited = plans
        .chain(maps)
        .chain(heroes)
        .chain(units)
        .chain(scenes)
        .chain(needs);
    let awaited = awaited.filter(|id| bundles.contains(id)).count();
    assert_eq!(awaited, 0, "0 films that anything but their hero brings");
    bundles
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

    // What is known only while a pack is cooked is kept beside it.
    const UNCOVERED: &str = "uncovered_lookup_roots";
    let read_uncovered = |directory: &Path| -> Option<usize> {
        let text = fs::read_to_string(directory.join(UNCOVERED)).ok()?;
        text.trim().parse().ok()
    };
    let packs = PackCache::new(default_root().join(FULL_PACKS), Limits::full());
    let key = cook_cache_key_hex(&opts).expect("key of the full pack");
    let store = packs.entry(
        &key,
        |directory| is_ready_pack(directory) && read_uncovered(directory).is_some(),
        |stage| {
            let report = cook_pack(&opts)?;
            store_pack(&Cache::new(stage), report.cooked.complete()?)?;
            let uncovered = report.audit.uncovered_lookup_roots.to_string();
            Ok(fs::write(stage.join(UNCOVERED), uncovered)?)
        },
    );
    let store = store.expect("cook the full 128-hero pack");
    let pack = Cache::new(&store).open_current().expect("open the pack");
    let manifest_only = gemdota_assets::EncodedStore {
        identity: pack.identity(),
        root_b3: pack.graph(),
        manifest: Vec::new(),
        bundles: Vec::new(),
    };
    let mut audit = audit_partition(&pack, &manifest_only, None);
    audit.uncovered_lookup_roots = read_uncovered(&store).expect("validated above");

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

    // The game keeps its films packed already, 1.6 MiB each on average.
    let films = film_bundles(&pack);
    let films_iter = films.iter().map(|id| &pack.buckets()[id.index()]);
    let [film_stored, film_raw] = films_iter.fold([0, 0], |[stored, raw], bundle| {
        [
            stored + u64::from(bundle.stored_len),
            raw + u64::from(bundle.raw_len),
        ]
    });
    println!("  films: stored={:.2} MiB", film_stored as f64 / MIB as f64);

    // Report top-5 heaviest heroes (summed across hero chunks) and top-5 largest shared buckets.
    let mut hero_totals: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for bucket in pack.buckets().iter().filter(|b| b.role == BucketRole::Hero) {
        let slug = bucket
            .name
            .rsplit_once('_')
            .filter(|(_, suffix)| suffix.parse::<u16>().is_ok())
            .map_or(bucket.name.as_str(), |(base, _)| base);
        let entry = hero_totals.entry(slug.to_owned()).or_default();
        entry.0 += u64::from(bucket.raw_len);
        entry.1 += u64::from(bucket.stored_len);
    }
    let mut hero_buckets: Vec<(String, u64, u64)> = hero_totals
        .into_iter()
        .map(|(name, (rw, st))| (name, rw, st))
        .collect();
    hero_buckets.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    println!("  top-5 heaviest heroes (by raw):");
    for (name, rw, st) in hero_buckets.iter().take(5) {
        println!(
            "    {name}: raw={:.2} MiB, stored={:.2} MiB",
            *rw as f64 / MIB as f64,
            *st as f64 / MIB as f64
        );
    }

    let mut shared_buckets: Vec<(&str, BucketRole, u64, u64)> = pack
        .buckets()
        .iter()
        .enumerate()
        .filter(|(idx, b)| {
            !matches!(b.role, BucketRole::Hero | BucketRole::Audio)
                && !films.contains(&BucketId(*idx as u16))
        })
        .map(|(_, b)| {
            (
                b.name.as_str(),
                b.role,
                u64::from(b.stored_len),
                u64::from(b.raw_len),
            )
        })
        .collect();
    shared_buckets.sort_unstable_by(|a, b| b.2.cmp(&a.2).then_with(|| b.3.cmp(&a.3)));
    println!("  top-5 largest shared buckets (by stored):");
    for (name, role, st, rw) in shared_buckets.iter().take(5) {
        println!(
            "    {name} ({role:?}): stored={:.2} MiB, raw={:.2} MiB",
            *st as f64 / MIB as f64,
            *rw as f64 / MIB as f64
        );
    }

    // Forbid any non-mipped texture exceeding 1 MiB raw inside a hero bucket.
    let cache = Cache::new(&store);
    let oversized_unmipped = oversized_unmipped_hero_textures(&pack, |bid| {
        let bucket = &pack.buckets()[bid.index()];
        fs::read(cache.blob_path(bucket.bundle_b3)).expect("read hero bundle from pack cache")
    });
    assert!(
        oversized_unmipped.is_empty(),
        "G45: hero bucket(s) contain non-mipped texture(s) > 1 MiB raw: {oversized_unmipped:?}"
    );
    println!("  unmipped hero textures > 1 MiB: 0");
    assert!(
        film_stored <= 230 * MIB && film_raw <= 230 * MIB,
        "film budget exceeded: stored={film_stored} raw={film_raw}"
    );

    // Tight size budgets (locking in stripped SourceModel, collapsed constant textures, and
    // compact binary CookedLocale).
    let core_stored = pack.stored_bytes() - stored(BucketRole::Audio) - film_stored;
    let core_raw = pack.raw_bytes() - raw(BucketRole::Audio) - film_raw;
    println!(
        "  core without sounds and films: stored={:.2} MiB, raw={:.2} MiB",
        core_stored as f64 / MIB as f64,
        core_raw as f64 / MIB as f64,
    );
    assert!(
        core_stored <= 1950 * MIB && core_raw <= 4096 * MIB,
        "G45 core pack diet budget exceeded: stored={core_stored} raw={core_raw}"
    );
    assert!(
        stored(BucketRole::Boot) <= 7 * MIB && raw(BucketRole::Boot) <= 21 * MIB,
        "G45 boot budget exceeded: stored={} raw={}",
        stored(BucketRole::Boot),
        raw(BucketRole::Boot)
    );
    // Zstd level 5 stores the same 66.93 MiB in 24.93 MiB, where level 9 took 23.55 MiB.
    assert!(
        stored(BucketRole::Menu) <= 25 * MIB && raw(BucketRole::Menu) <= 72 * MIB,
        "G45 menu budget exceeded: stored={} raw={}",
        stored(BucketRole::Menu),
        raw(BucketRole::Menu)
    );
    // Hard budget on the full `Screen::Menu` critical-path plan (Boot + Menu + dashboard-reachable
    // Scene buckets) so critical-path Boot -> Menu growth cannot hide inside `BucketRole::Scene`.
    let menu_plan_buckets: BTreeSet<gemdota_assets::BucketId> = pack
        .plan_buckets(gemdota_assets::Screen::Menu)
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
    // Zstd level 5 stores the same 24.85 MiB in 16.18 MiB, where level 9 took 15.98 MiB.
    assert!(
        stored(BucketRole::HudIcons) <= 17 * MIB,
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
    // All 38 Panorama scenes (including the 6 beyond the old 32-VPK cap: ~141 MiB stored).
    let scenes_stored = stored(BucketRole::Scene) - film_stored;
    assert!(
        scenes_stored <= 155 * MIB,
        "scenes total budget exceeded: stored={scenes_stored}"
    );
    assert!(
        stored(BucketRole::UiExtras) <= 32 * MIB,
        "G45 ui_extras budget exceeded: stored={}",
        stored(BucketRole::UiExtras)
    );
    assert!(
        stored(BucketRole::HeroShared) <= 48 * MIB,
        "hero_shared budget exceeded: stored={}",
        stored(BucketRole::HeroShared)
    );
    assert!(
        stored(BucketRole::Item) <= 8 * MIB,
        "item budget exceeded: stored={}",
        stored(BucketRole::Item)
    );
    // Pin hero audio bucket routing: hero clips must live in dedicated on-demand `audio_hero_*`
    // bundles rather than inflating hero or shared buckets.
    let hero_audio_buckets: Vec<_> = pack
        .buckets()
        .iter()
        .filter(|b| b.role == BucketRole::Audio && b.name.starts_with("audio_hero_"))
        .collect();
    let hero_audio_stored: u64 = hero_audio_buckets
        .iter()
        .map(|b| u64::from(b.stored_len))
        .sum();
    let hero_audio_raw: u64 = hero_audio_buckets
        .iter()
        .map(|b| u64::from(b.raw_len))
        .sum();
    println!(
        "  hero audio (audio_hero_*): {} bundles, stored={:.2} MiB, raw={:.2} MiB",
        hero_audio_buckets.len(),
        hero_audio_stored as f64 / MIB as f64,
        hero_audio_raw as f64 / MIB as f64,
    );
    assert!(
        hero_audio_buckets.len() >= 128 && hero_audio_stored > 0,
        "G45: hero audio must route into dedicated audio_hero_* bundles (got {} bundles, {} bytes)",
        hero_audio_buckets.len(),
        hero_audio_stored
    );

    // Pin all 38 overlaid Panorama scenes (including the 6 beyond the old 32-VPK cap).
    let scene_names: BTreeSet<&str> = pack.scenes().iter().map(|s| s.name.as_str()).collect();
    let overlaid_scene_count = pack
        .scenes()
        .iter()
        .filter(|s| {
            !s.name.starts_with("film_")
                && !s.name.starts_with("backdrop_")
                && s.name != gemdota_assets::HERO_LOADOUT_SCENE_BUCKET
        })
        .count();
    assert_eq!(
        overlaid_scene_count, 38,
        "G45: expected all 38 overlaid Panorama scenes in cooked pack (got {overlaid_scene_count})"
    );
    for expected_scene in [
        "scenes/play_searching_high_priority",
        "scenes/plus_logo",
        "scenes/rank_divine_ambient",
        "scenes/rank_tier_ambient",
        "scenes/team_cheers",
        "scenes/versus/versus_default",
    ] {
        assert!(
            scene_names.contains(expected_scene),
            "G45: expected Panorama scene `{expected_scene}` in cooked pack (got {} scenes)",
            scene_names.len()
        );
    }

    assert!(
        audit.hero_p50_stored <= 6 * MIB,
        "G45 hero p50 stored exceeded: {}",
        audit.hero_p50_stored
    );
    assert!(
        audit.hero_max_stored <= 80 * MIB && audit.hero_max_raw <= 144 * MIB,
        "G45 hero max exceeded: stored={} raw={}",
        audit.hero_max_stored,
        audit.hero_max_raw
    );
    let bex_raw = hero_buckets
        .iter()
        .find(|(name, _, _)| name == "hero_bex")
        .map_or(0, |&(_, rw, _)| rw);
    assert!(
        bex_raw > 0 && bex_raw <= 144 * MIB,
        "G45 hero_bex raw budget exceeded (portrait downscale / placeholder skip regression): raw={bex_raw}"
    );
}
