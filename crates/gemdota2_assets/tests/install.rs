#![cfg(all(feature = "cook", not(target_arch = "wasm32")))]

use gemdota2_assets::cook::Install;

#[test]
fn build_6997_has_the_model_archive_and_embedded_blocks() {
    let install = Install::open(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR")).unwrap();
    let models = install.entries().filter(|entry| entry.ext() == "vmdl_c");
    assert_eq!(models.count(), 18_683);
    let bytes = install.read("models/heroes/axe/axe.vmdl_c").unwrap();
    let resource = heatel::Resource::parse(&bytes).unwrap();
    for kind in [b"DATA", b"CTRL", b"MDAT", b"ASEQ", b"ANIM"] {
        assert!(resource.block(kind).is_some(), "{kind:?}");
    }
    assert!(install.read("../steam.inf").is_err());
}
