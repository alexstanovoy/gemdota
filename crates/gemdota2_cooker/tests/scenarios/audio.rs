//! What a pack carries to be heard: one bank for every match cue, on-demand themes that no
//! screen waits for, the ambience of each map and the voice of each speaker.
use gemdota2_assets::{
    AssetState, Assets, BucketId, BucketRole, Epoch, Kind, Link, Pack, Screen, SoundBank,
    SourceSound,
};
use gemdota2_audio::{Phonemes, Trigger, VoiceBank};
use gemdota2_cooker::{CookOptions, CookReport, HeroSelection, Install, MapChoice, cook_pack};
use std::{collections::BTreeSet, path::PathBuf, sync::OnceLock};

const MIB: u64 = 1 << 20;
const AXE: &str = "npc_dota_hero_axe";
const LINA: &str = "npc_dota_hero_lina";

struct Cook {
    report: CookReport,
    pack: Pack,
    assets: Assets,
    bank: gemdota2_audio::SoundBank,
}

/// Two heroes on the demo map, with everything but sound left out.
fn cook() -> &'static Cook {
    static COOK: OnceLock<Cook> = OnceLock::new();
    COOK.get_or_init(|| {
        let dota = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let heroes = HeroSelection::List(vec![AXE.into(), LINA.into()]);
        let mut options = CookOptions::for_map(dota, MapChoice::Demo, heroes);
        options.include_hud = false;
        options.include_particles = false;
        let report = cook_pack(&options).expect("audio cook");
        let store = &report.cooked.store;
        let pack = Pack::open_manifest(
            &store.manifest,
            Some(store.root_b3),
            Some(report.cooked.identity),
        )
        .expect("manifest");
        let mut assets = Assets::new(&pack, Epoch::new(1));
        let audible = [BucketRole::Boot, BucketRole::Audio];
        for request in pack.requests(assets.epoch()).collect::<Vec<_>>() {
            if audible.contains(&pack.buckets()[request.ordinal()].role) {
                let bytes = &store.bundles[request.ordinal()].bytes;
                assets
                    .publish(pack.decode(request, bytes).expect("bundle"))
                    .expect("publish");
            }
        }
        let link = report.boot_descriptor.sound_bank.expect("sound bank");
        let bank = gemdota2_audio::SoundBank::decode(&blob(&pack, &assets, link)).expect("bank");
        Cook {
            report,
            pack,
            assets,
            bank,
        }
    })
}

fn blob(pack: &Pack, assets: &Assets, link: Link<SoundBank>) -> Vec<u8> {
    let AssetState::Ready(blob) = assets.get(pack.key(link).expect("bank key")) else {
        panic!("bank not resident");
    };
    blob.bytes.to_vec()
}

fn voice(cook: &Cook, speaker: &str) -> VoiceBank {
    let link = Link::<SoundBank>::voice(speaker).unwrap();
    VoiceBank::decode(&blob(&cook.pack, &cook.assets, link)).expect("voice bank")
}

fn bucket_of(cook: &Cook, path: &str) -> (BucketId, String) {
    let link = Link::<SourceSound>::sound(path).unwrap();
    let key = cook.pack.key(link).unwrap_or_else(|| panic!("{path}"));
    let request = cook.pack.request(key, cook.assets.epoch()).unwrap();
    let bucket = &cook.pack.buckets()[request.ordinal()];
    (request.bucket(), bucket.name.clone())
}

/// The clips that `roles` of the wanted subjects can start.
fn started<'a>(
    roles: impl IntoIterator<Item = &'a Trigger>,
    wanted: impl Fn(&str) -> bool,
) -> BTreeSet<&'static str> {
    let (bindings, catalog) = (&cook().bank.bindings, &cook().bank.catalog);
    let mut clips = BTreeSet::new();
    for &role in roles {
        for subject in bindings.subjects(role).filter(|subject| wanted(subject)) {
            let events = bindings.events(role, subject);
            for event in events.filter_map(|name| catalog.event(name)) {
                catalog.reachable_clips(event, &mut clips);
            }
        }
    }
    clips.into_iter().map(|clip| catalog.path(clip)).collect()
}

fn lies_in_a_bundle_of_sounds(path: &str) {
    let (bucket, name) = bucket_of(cook(), path);
    let role = cook().pack.buckets()[bucket.index()].role;
    assert_eq!(role, BucketRole::Audio, "{path} is in {name}");
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn the_bank_binds_every_feedback_category_to_stock_events() {
    let bindings = &cook().bank.bindings;
    for (trigger, subject) in [
        (Trigger::PreAttack, AXE),
        (Trigger::AttackLaunched, AXE),
        (Trigger::ProjectileImpact, LINA),
        (Trigger::Death, "npc_dota_roshan"),
        (Trigger::Death, "npc_dota_neutral_kobold"),
        (Trigger::AttackLaunched, "npc_dota_creep_goodguys_ranged"),
        (Trigger::ItemUsed, "item_blink"),
        (Trigger::ItemProc, "item_greater_crit"),
        (Trigger::GoldAward, ""),
        (Trigger::RuneActivated, "haste"),
        (Trigger::World, "Radiant.Horn"),
        (Trigger::World, "Dire.Tower"),
        (Trigger::BossRoared, "Roshan"),
        (Trigger::Music, "director"),
        (Trigger::Music, "menu"),
        (Trigger::Interface, "no_mana"),
        (Trigger::HeardPing, "Danger"),
        (Trigger::Pick, AXE),
        (Trigger::Marker, "Creep_Good_Engine.Attack"),
    ] {
        assert!(
            bindings.events(trigger, subject).next().is_some(),
            "{trigger:?} {subject}"
        );
    }
    // An absent hero has no place in this pack.
    assert_eq!(
        bindings
            .events(Trigger::PreAttack, "npc_dota_hero_sven")
            .next(),
        None
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_shot_the_animation_starts_itself_is_not_bound_to_the_attack_as_well() {
    let bindings = &cook().bank.bindings;
    let bound = |role, subject| bindings.events(role, subject).count();
    for (siege, shot) in [
        ("npc_dota_goodguys_siege", "Creep_Good_Engine.Attack"),
        ("npc_dota_badguys_siege", "Creep_Bad_Engine.Attack"),
    ] {
        assert_eq!(bound(Trigger::Marker, shot), 1, "{siege}");
        assert_eq!(bound(Trigger::AttackLaunched, siege), 0, "{siege}");
        assert_eq!(bound(Trigger::ProjectileImpact, siege), 1, "{siege}");
    }
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn the_bank_tells_a_face_what_to_do_with_each_sound_of_speech() {
    let install = Install::open(std::env::var_os("DOTA_DIR").expect("DOTA_DIR")).expect("install");
    let table = install.read("expressions/heroes/phonemes.txt");
    let table = table.expect("phoneme table");
    let stock = Phonemes::read(&table).expect("phonemes");
    assert_ne!(stock, Phonemes::default());
    assert_eq!(cook().bank.phonemes, stock);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn no_screen_waits_for_an_on_demand_sound() {
    let cook = cook();
    for screen in [
        Screen::Boot,
        Screen::Menu,
        Screen::Selection,
        Screen::MatchCore,
    ] {
        for bucket in cook.pack.plan_buckets(screen) {
            let role = cook.pack.buckets()[bucket.index()].role;
            assert_ne!(role, BucketRole::Audio, "{screen:?}");
        }
    }
    for (path, theme) in [
        ("sounds/ui/scan.vsnd", "audio_match"),
        ("sounds/vo/axe/axe_move_01.vsnd", "audio_voice_"),
    ] {
        let (_, name) = bucket_of(cook, path);
        assert!(name.starts_with(theme), "{path} is in {name}");
    }
    let largest = cook
        .report
        .audit
        .bucket_stats
        .iter()
        .filter(|b| b.role == BucketRole::Audio && b.primary_entries > 1)
        .map(|b| b.raw_bytes)
        .max();
    assert!(largest.is_some_and(|raw| raw <= 2 * MIB), "{largest:?}");
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_sound_both_heroes_use_is_stored_once_and_with_neither() {
    let of = |hero: &str| {
        let ability = format!("{}_", hero.trim_start_matches("npc_dota_hero_"));
        started(Trigger::UNIT.iter().chain(&Trigger::ABILITY), |subject| {
            subject == hero || subject.starts_with(&ability)
        })
    };
    let (axe, lina) = (of(AXE), of(LINA));
    assert!(axe.intersection(&lina).next().is_some());
    axe.intersection(&lina)
        .for_each(|path| lies_in_a_bundle_of_sounds(path));
    let sound = |slot: &&u32| {
        let id = cook().pack.entry_id(**slot as usize);
        id.is_some_and(|id| id.kind() == Kind::SourceSound)
    };
    let buckets = cook().pack.buckets().iter();
    let repeated = buckets.flat_map(|bucket| &bucket.extra_slots);
    assert_eq!(repeated.filter(sound).count(), 0);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_sound_that_needs_no_hero_never_lies_with_one() {
    let interface = [Trigger::Interface, Trigger::Panorama, Trigger::Music];
    let roles = Trigger::ITEM.iter().chain(&Trigger::MATCH);
    let roles = roles.chain(&Trigger::UNIT).chain(&interface);
    let clips = started(roles, |subject| ![AXE, LINA].contains(&subject));
    assert!(clips.len() > 500, "{}", clips.len());
    clips.into_iter().for_each(lies_in_a_bundle_of_sounds);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn the_demo_map_places_one_soundscape_that_ignores_the_time_of_day() {
    let map = &cook().bank.ambience[&dotaoss_core::DEMO_ID.0];
    assert_eq!(map.zones.len(), 1);
    assert!(map.zones[0].program.events().next().is_some());
    assert_eq!(
        map.day.events().count() + map.night.events().count(),
        0,
        "the demo map places no default_day or default_night"
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_small_roster_carries_each_heros_whole_voice_and_the_announcer() {
    let cook = cook();
    for hero in [AXE, LINA] {
        let voice = voice(cook, hero);
        assert_eq!((voice.speaker.as_str(), voice.books.len()), (hero, 1));
        assert!(voice.clips().len() > 100, "{hero} {}", voice.clips().len());
        let stacks: BTreeSet<&str> = cook.bank.catalog.stack_names().collect();
        assert!(voice.stacks().is_subset(&stacks), "{hero}");
        let bank = cook.pack.key(Link::<SoundBank>::voice(hero).unwrap());
        let asked = cook.pack.closure(bank.unwrap(), Epoch::new(1)).unwrap();
        let brought: BTreeSet<BucketId> = asked.iter().map(|r| r.bucket()).collect();
        for clip in voice.clips() {
            let (bucket, name) = bucket_of(cook, clip);
            assert!(brought.contains(&bucket), "{hero} {clip} in {name}");
        }
    }
    let announcer = voice(cook, "announcer");
    assert_eq!(announcer.books.len(), 2);
    assert!(announcer.clips().any(|p| p.contains("announcer_1stblood")));
}
