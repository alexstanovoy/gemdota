//! One match after another on the same client: what an earlier one took of the GPU is there for the
//! next, and whoever stands in the last of them moves as those of the first did.
use super::{
    deterministic_capture::native_harness,
    gpu_permit,
    looks::hold,
    pack_cache::ensure_dual_pack,
    screen::{Screen, at},
};
use dotaoss_proto::{HeroId, UnitKind};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Phase;
use gemdota_testkit::{capture::NativeHarness, resolve_dota_dir};
use std::{path::PathBuf, sync::OnceLock};

const SCREEN: [u32; 2] = [1280, 720];
/// What a client has of the GPU beyond what the largest of the matches takes. The renderer keeps up to
/// 64 MiB for poses, and another hero takes some 10.
const SPARE_BYTES: u64 = 80 << 20;
/// Those of the matches, no two of whom wear the same.
const HEROES: [&str; 12] = [
    "npc_dota_hero_nevermore",
    "npc_dota_hero_axe",
    "npc_dota_hero_terrorblade",
    "npc_dota_hero_arc_warden",
    "npc_dota_hero_abaddon",
    "npc_dota_hero_invoker",
    "npc_dota_hero_chaos_knight",
    "npc_dota_hero_phantom_lancer",
    "npc_dota_hero_naga_siren",
    "npc_dota_hero_rattletrap",
    "npc_dota_hero_sven",
    "npc_dota_hero_pudge",
];

fn hero(key: &str) -> HeroId {
    let mut heroes = dotaoss_core::HEROES.iter();
    let hero = heroes.find(|hero| hero.key == key);
    hero.expect("a hero of the game").id
}

pub(super) fn rematch_pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = HeroSelection::List(HEROES.map(str::to_owned).to_vec());
        let mut options = CookOptions::for_map(resolve_dota_dir(), MapChoice::Dota, heroes);
        options.include_audio = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

/// What the client holds of the GPU.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    bytes: u64,
    models: usize,
    pages: usize,
}

impl Held {
    fn by(screen: &Screen) -> Self {
        let shown = &screen.presenter;
        Self {
            bytes: shown.gpu_resident_bytes(),
            models: shown.resident_model_count(),
            pages: shown.world_page_count(),
        }
    }
}

fn leave(screen: &mut Screen) {
    let now = at(screen.now);
    screen.presenter.client_mut().leave_to_dashboard(now);
    for _ in 0..10 {
        screen.settle();
    }
}

/// Of the heroes of the match that are there, how many are drawn and how many move.
fn heroes(screen: &Screen) -> [usize; 3] {
    let shown = screen.presenter.match_snapshot(at(screen.now));
    let frame = shown.frame.as_ref().expect("a match is on");
    let heroes = frame.units().filter(|unit| {
        let seen = unit.observation();
        seen.kind == UnitKind::Hero && seen.hp > 0
    });
    let bodies = heroes.map(|hero| screen.presenter.body_of(hero.key()));
    bodies.fold([0; 3], |[there, drawn, moving], [is_drawn, moves]| {
        [
            there + 1,
            drawn + usize::from(is_drawn),
            moving + usize::from(moves),
        ]
    })
}

/// Plays the demo of a hero, and tells what the client holds of the GPU meanwhile and once it is left.
fn try_out(screen: &mut Screen, key: &str) -> [Held; 2] {
    screen.play_demo(hero(key));
    let on = Held::by(screen);
    let seen = heroes(screen);
    hold(
        "the hero is drawn and moves",
        seen == [1; 3],
        (key, seen, on),
    );
    screen.save(&format!("demo_{key}"));
    leave(screen);
    [on, Held::by(screen)]
}

/// Models and pictures of every hero ever played once stayed on the GPU. After some demos there was
/// no room for another hero, who then was not seen at all, or stood there with their arms out.
#[test]
fn demos_that_are_left_again_and_again_leave_nothing_behind_and_their_heroes_move() {
    const ROUNDS: usize = 3;
    let heroes = &HEROES[..8];
    let native = native_harness();
    let pack = rematch_pack_dir(native);
    let _gpu = gpu_permit();
    // Every hero has been played once by a client that never ran short.
    let needs = heroes.iter().map(|key| {
        let mut alone = Screen::with_menu(pack, SCREEN);
        try_out(&mut alone, key)[0].bytes
    });
    let most = needs.max().expect("some heroes");
    let mut screen = Screen::with_menu(pack, SCREEN);
    screen.presenter.set_gpu_max_bytes(most + SPARE_BYTES);
    let rounds: [Vec<Held>; ROUNDS] = std::array::from_fn(|_| {
        let left = heroes.iter().map(|key| try_out(&mut screen, key)[1]);
        left.collect()
    });
    let refused = screen.presenter.residency_failures();
    hold("there was room for everybody", refused == 0, refused);
    // The menu and shared match core keep pictures of whoever has been there, which by the second
    // round is everybody; the page table high-water mark settles once the largest hero runs with
    // all of them resident in the second round, and must not grow again in the third.
    let [_, second, third] = &rounds;
    let peak_pages = second.last().expect("heroes").pages;
    let steady = second
        .iter()
        .zip(third)
        .all(|(a, b)| a.bytes == b.bytes && a.models == b.models)
        && third.iter().all(|h| h.pages == peak_pages);
    hold("another round leaves nothing behind", steady, &rounds);
}

/// The whole map once was refused after some demos, and the lobby ended in the menu with "Target map
/// exceeded GPU residency budget".
#[test]
fn a_lobby_on_the_whole_map_opens_however_many_demos_were_played_before() {
    let native = native_harness();
    let pack = rematch_pack_dir(native);
    let _gpu = gpu_permit();
    let lineup: [HeroId; 10] = std::array::from_fn(|seat| hero(HEROES[seat]));
    let play = |screen: &mut Screen| {
        let now = at(screen.now);
        let launched = screen.presenter.launch_all_pick_5v5(now, lineup);
        launched.expect("start the match");
        for _ in 0..600 {
            screen.settle();
            if screen.presenter.phase() == Phase::Playing {
                break;
            }
        }
        for _ in 0..30 {
            screen.settle();
        }
    };
    let fresh = {
        let mut screen = Screen::with_menu(pack, SCREEN);
        play(&mut screen);
        let seen = heroes(&screen);
        hold("the own side is there", seen == [5; 3], seen);
        Held::by(&screen)
    };
    let mut screen = Screen::with_menu(pack, SCREEN);
    screen
        .presenter
        .set_gpu_max_bytes(fresh.bytes + SPARE_BYTES);
    for key in HEROES {
        try_out(&mut screen, key);
    }
    play(&mut screen);
    let error = screen.presenter.last_load_error().map(str::to_owned);
    let phase = screen.presenter.phase();
    hold("the match is on", phase == Phase::Playing, (phase, error));
    screen.save("lobby_after_demos");
    let seen = heroes(&screen);
    hold(
        "the own side is there and moves",
        seen == [5; 3],
        (seen, Held::by(&screen)),
    );
    let map = screen.presenter.last_world_upload_stats();
    hold("the whole map is there", map.is_some(), map);
}

/// A host may start another match while one is still running, without returning to the menu first:
/// the scene rebases for the new session and sequence instead of refusing the first frame.
#[test]
fn a_match_started_over_a_running_demo_rebases_instead_of_refusing_the_frame() {
    let native = native_harness();
    let pack = rematch_pack_dir(native);
    let _gpu = gpu_permit();
    let mut screen = Screen::with_menu(pack, SCREEN);
    screen.play_demo(hero(HEROES[0]));

    let mut switch_over = |label: &'static str, launch: &dyn Fn(&mut Screen)| {
        let before_session = screen.presenter.client().shown_session();
        let before_rebases = screen.presenter.scene_rebase_count();
        launch(&mut screen);
        for _ in 0..600 {
            screen.settle();
            if screen.presenter.client().shown_session() != before_session {
                break;
            }
        }
        for _ in 0..10 {
            screen.settle();
        }
        let after_session = screen.presenter.client().shown_session();
        let after_rebases = screen.presenter.scene_rebase_count();
        let seen = heroes(&screen);
        hold(
            label,
            (
                screen.presenter.phase(),
                after_session.is_some() && after_session != before_session,
                after_rebases > before_rebases,
                screen.presenter.scene_rebuild_count(),
                screen.presenter.residency_failures(),
                seen,
            ) == (Phase::Playing, true, true, 1, 0, [1; 3]),
            (
                screen.presenter.phase(),
                before_session,
                after_session,
                before_rebases,
                after_rebases,
                screen.presenter.scene_rebuild_count(),
                screen.presenter.residency_failures(),
                seen,
            ),
        );
    };

    switch_over("practice over running demo", &|screen| {
        let now = at(screen.now);
        screen
            .presenter
            .launch_practice(now, hero(HEROES[1]))
            .expect("launch practice over running demo");
    });
    switch_over("demo over running practice", &|screen| {
        let now = at(screen.now);
        screen
            .presenter
            .launch_demo(now, hero(HEROES[0]))
            .expect("launch demo over running practice");
    });
    switch_over("demo over running demo", &|screen| {
        let now = at(screen.now);
        screen
            .presenter
            .launch_demo(now, hero(HEROES[1]))
            .expect("launch demo over running demo");
    });
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use gemdota_testkit::capture::PlayedPage;

    /// The time of the last frame, as the client takes it.
    const NOW: &str = "BigInt(Math.round(document.timeline.currentTime * 1000))";
    const STATUS: &str = "JSON.parse(window.__client.pack_status())";

    /// The bytes the client holds of the GPU.
    fn held(page: &mut PlayedPage) -> u64 {
        let told = page.eval(&format!("{STATUS}.gpu_bytes"));
        let told = told.expect("the status of the client");
        told.as_u64().expect("a number of bytes")
    }

    /// Where the HUD menu button and the in-match disconnect button sit at `SCREEN`.
    fn leave_buttons(pack: &std::path::Path) -> [[u32; 2]; 2] {
        let mut screen = Screen::with_menu(pack, SCREEN);
        screen.play_demo(hero(HEROES[0]));
        let dashboard = screen.middle_of(&["DashboardButton"]);
        screen.click(&["DashboardButton"], 10);
        let disconnect = screen.middle_of(&["DisconnectButton"]);
        [dashboard, disconnect]
    }

    /// Waits for `condition` on `page`, reporting console and page errors if it never arrives.
    fn wait_for(page: &mut PlayedPage, condition: &str, what: &'static str) {
        if let Err(err) = page.wait_for(condition) {
            let errors = page.errors().unwrap_or_default();
            let warnings = page
                .eval("window.__gemdotaCanvasSpy?.consoleWarnings ?? []")
                .ok();
            hold(what, false, (err.to_string(), errors, warnings));
        }
    }

    /// Plays the demo of a hero, and tells what is held once it is left.
    fn try_out(
        page: &mut PlayedPage,
        key: &str,
        [dashboard, disconnect]: [[u32; 2]; 2],
    ) -> [u64; 2] {
        page.eval(&format!("window.__client.launch_demo('{key}', {NOW})"))
            .expect("start the demo");
        wait_for(
            page,
            &format!(
                "window.__client.phase() === 'Playing' && window.__client.is_screen_ready()
                    && {STATUS}.blocking_pending === 0"
            ),
            "the demo is on",
        );
        page.frames(30).expect("draw it");
        let on = held(page);
        page.click(dashboard).expect("open the menu over the match");
        page.frames(10).expect("draw the menu over the match");
        page.click(disconnect).expect("leave the demo");
        wait_for(
            page,
            "window.__client.phase() === 'Offline'",
            "the menu is back",
        );
        page.frames(30).expect("draw the menu");
        [on, held(page)]
    }

    #[test]
    fn demos_that_are_left_again_and_again_leave_nothing_behind_in_the_browser() {
        const ROUNDS: usize = 3;
        /// A page draws by the clock, so the poses it has room for vary by some KiB. The model of a
        /// hero takes at least ten times this.
        const VARIES: u64 = 1 << 20;
        let heroes = &HEROES[..4];
        let pack = rematch_pack_dir(native_harness());
        let _gpu = gpu_permit();
        let leave = leave_buttons(pack);
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu");
        let rounds: [Vec<[u64; 2]>; ROUNDS] = std::array::from_fn(|_| {
            let demos = heroes.iter().map(|key| try_out(&mut page, key, leave));
            demos.collect()
        });
        let errors = page.errors().expect("read the console");
        hold("without an error", errors.is_empty(), errors);
        let [_, second, third] = &rounds;
        let both = second.iter().flatten().zip(third.iter().flatten());
        let is_alike = both
            .into_iter()
            .all(|(second, third)| second.abs_diff(*third) < VARIES);
        hold("another round leaves nothing behind", is_alike, &rounds);
        let refused = page.eval(&format!("{STATUS}.residency_failures"));
        let refused = refused.expect("the status of the client");
        hold(
            "there was room for everybody",
            refused.as_u64() == Some(0),
            refused,
        );
    }
}
