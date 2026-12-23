//! A cook on many threads makes what a cook on one makes.
use gemdota2_assets::{EncodedStore, Kind, Pack};
use gemdota2_cooker::{CookOptions, HeroSelection, MapChoice, cook_pack};
use rayon::ThreadPoolBuilder;
use std::collections::BTreeSet;

#[test]
fn a_pack_is_the_same_whatever_the_number_of_threads() {
    let hero = HeroSelection::List(vec!["npc_dota_hero_axe".to_owned()]);
    let mut options = CookOptions::for_map(super::dota_dir(), MapChoice::Demo, hero);
    // The interface alone takes longer than all others, and adds no other kind of import.
    options.include_hud = false;
    let on = |threads: usize| -> EncodedStore {
        let pool = ThreadPoolBuilder::new().num_threads(threads).build();
        let report = pool.expect("threads").install(|| cook_pack(&options));
        report.expect("cook a pack").cooked.store
    };
    // Two pools at once also take turns in whatever a process has only one of.
    let (alone, together) = rayon::join(|| on(1), || on(16));
    let names = |store: &EncodedStore| -> Vec<(String, [u8; 32])> {
        let bundles = store.bundles.iter();
        bundles.map(|b| (b.name.clone(), b.bundle_b3)).collect()
    };
    assert_eq!(names(&alone), names(&together));
    assert_eq!(alone.root_b3, together.root_b3);
    assert!(alone == together, "the bytes of a pack");

    let pack = Pack::open_manifest(&alone.manifest, Some(alone.root_b3), Some(alone.identity));
    let pack = pack.expect("open the pack");
    let kinds: BTreeSet<Kind> = pack.slots().map(|(kind, _)| kind).collect();
    for kind in [
        Kind::World,
        Kind::WorldChunk,
        Kind::ParticleSet,
        Kind::Model,
        Kind::Material,
        Kind::Texture,
        Kind::SourceSound,
        Kind::SoundBank,
    ] {
        assert!(kinds.contains(&kind), "the comparison covers {kind:?}");
    }
}
