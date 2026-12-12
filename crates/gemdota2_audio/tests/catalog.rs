mod support;
use gemdota2_audio::{Catalog, Cooker, Routing};
use support::Install;

#[test]
#[ignore = "requires the original build 6997 archives"]
fn manifests_npc_and_layers_resolve_playable_tracks_and_explicit_silence() {
    let install = Install::open();
    let mut read = |path: &str| install.read(path);
    let mut cook = Cooker::default();
    cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    eprintln!(
        "Manifest gaps {:?}, events {}, stacks {}",
        cook.unavailable,
        cook.graph.event_names().len(),
        cook.graph.stack_names().len()
    );
    let npc = cook
        .npc(
            &mut read,
            "scripts/npc/heroes/npc_dota_hero_axe.txt",
            "npc_dota_hero_axe",
        )
        .unwrap();
    assert_eq!(npc.set.as_deref(), Some("Hero_Axe"));
    assert_eq!(
        npc.ability_sounds["axe_berserkers_call"],
        "Hero_Axe.Berserkers_Call"
    );
    cook.load(
        &mut read,
        "soundevents/game_sounds_heroes/game_sounds_pudge.vsndevts",
    )
    .unwrap();
    let bank = Catalog::compile(
        &cook.graph,
        Routing::default(),
        [
            "Hero_Axe.Attack",
            "Hero_Pudge.Hook.Landed",
            "axe_axe_spawn_01",
        ],
    )
    .unwrap();
    let attack = bank.event("hero_axe.attack").unwrap();
    assert_eq!(
        bank.files(attack).map(|i| bank.path(i)).collect::<Vec<_>>(),
        [
            "sounds/weapons/hero/axe/attack01.vsnd_c",
            "sounds/weapons/hero/axe/attack02.vsnd_c",
            "sounds/weapons/hero/axe/attack03.vsnd_c"
        ]
    );
    assert!(bank.event("Hero_Axe.Attack.Post").is_some());
    assert!(bank.event("Damage_Melee.Gore").is_some());
    assert!(bank.silent(bank.event("Hero_Pudge.Hook.Landed").unwrap()));
    let line = bank.event("axe_axe_spawn_01").unwrap();
    let id = bank.files(line).next().unwrap();
    assert_eq!(bank.path(id), "sounds/vo/axe/axe_spawn_01.vsnd_c");
    let clip = gemdota2_audio::Clip::decode(&read(bank.path(id)).unwrap()).unwrap();
    assert!(clip.lips().is_some());
}
