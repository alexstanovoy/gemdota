//! What moves on a map by itself comes to the GPU once its map is there and leaves with it, however
//! late the files of the next map are, however little room there is, and whatever is called off.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    gpu_permit,
    loader_barrier::make_synthetic_multi_screen_pack,
    looks::hold,
    screen::{Screen, at},
};
use dotaoss_proto::HeroId;
use gemdota_draw::AmbientKind;
use gemdota_engine::api::{Perspective, Phase};
use gemdota_feed::Match;
use gemdota_present::TransitionState;
use gemdota_testkit::capture::cases::playable_combat_replay;
use std::collections::BTreeSet;

const SCREEN: [u32; 2] = [1280, 720];
/// Far longer than any map takes to load.
const PATIENCE: usize = 600;
/// Room for the heroes and for all that moves on the whole map by itself, but not for that map, which
/// takes some 360 MiB.
const TOO_LITTLE: u64 = 300 << 20;

fn menu() -> Screen {
    Screen::with_menu(playable_showcase_pack_dir(native_harness()), SCREEN)
}

/// What the map that is known has of such, and what the GPU does.
fn kinds(screen: &Screen) -> [BTreeSet<AmbientKind>; 2] {
    let shown = &screen.presenter;
    let known = shown.client().ambient().bodies().collect();
    [known, shown.ambient_pools().into_iter().collect()]
}

/// How many of these kinds there are, for a message.
fn counts(kinds: &[BTreeSet<AmbientKind>; 2]) -> [usize; 2] {
    kinds.each_ref().map(BTreeSet::len)
}

/// They stand on the ground of their map, and without that would hang in the air.
fn hold_that_none_is_without_its_map(screen: &Screen) {
    let held = screen.presenter.ambient_pools().len();
    let map = screen.presenter.last_world_upload_stats();
    hold(
        "animals wait for their map",
        held == 0 || map.is_some(),
        held,
    );
}

fn settle(screen: &mut Screen, frames: usize) {
    for _ in 0..frames {
        screen.settle();
    }
}

fn practise(screen: &mut Screen) {
    let launched = screen
        .presenter
        .launch_practice(at(screen.now), HeroId::LINA);
    launched.expect("launch a match on the whole map");
}

/// Waits for the match that was launched, and tells what of its map moves by itself.
fn play(screen: &mut Screen) -> BTreeSet<AmbientKind> {
    for _ in 0..PATIENCE {
        screen.settle();
        if screen.presenter.phase() == Phase::Playing {
            break;
        }
    }
    settle(screen, 20);
    let phase = screen.presenter.phase();
    let error = screen.presenter.last_load_error().map(str::to_owned);
    hold("the match is on", phase == Phase::Playing, (phase, error));
    let [known, held] = kinds(screen);
    let seen = (known.len(), held.len());
    hold("a map has animals", !known.is_empty(), seen);
    hold("the GPU has those of the map alone", known == held, seen);
    known
}

/// The files of the next map once came only after all that the last match had was let go of. What
/// moved on its map was still asked for then, and stayed for as long as the next match went on.
#[test]
fn animals_of_a_demo_leave_with_it_however_late_the_next_map_comes() {
    let _gpu = gpu_permit();
    // Without a frame of the menu in between, those of the last one are still drawn when the rest goes.
    for frames_between in [10, 0] {
        let mut screen = menu();
        screen.play_demo(HeroId::SHADOW_FIEND);
        let of_demo = play(&mut screen);
        let now = at(screen.now);
        screen.presenter.client_mut().leave_to_dashboard(now);
        settle(&mut screen, frames_between);
        practise(&mut screen);
        screen.is_cut_off = true;
        settle(&mut screen, 10);
        let left = counts(&kinds(&screen));
        hold(
            "none of the demo is left",
            left == [0; 2],
            (frames_between, left),
        );
        screen.is_cut_off = false;
        let of_match = play(&mut screen);
        hold(
            "another map has others",
            of_demo.is_disjoint(&of_match),
            frames_between,
        );
    }
}

/// They came before the ground they are on. When there was no room for that, they stayed.
#[test]
fn a_map_that_does_not_fit_is_given_up_with_its_animals_and_comes_with_them_later() {
    let _gpu = gpu_permit();
    let mut screen = menu();
    let menu_takes = screen.presenter.gpu_resident_bytes();
    screen.presenter.set_gpu_max_bytes(menu_takes + TOO_LITTLE);
    practise(&mut screen);
    for _ in 0..PATIENCE {
        screen.trickle();
        hold_that_none_is_without_its_map(&screen);
        if screen.presenter.transition_state() == TransitionState::Idle {
            break;
        }
    }
    let state = screen.presenter.transition_state();
    let error = screen.presenter.last_load_error().is_some();
    hold(
        "the launch is called off",
        (state, error) == (TransitionState::Idle, true),
        (state, error),
    );
    settle(&mut screen, 10);
    let left = counts(&kinds(&screen));
    hold("no animal without a map", left == [0; 2], left);

    screen.presenter.set_gpu_max_bytes(u64::MAX);
    practise(&mut screen);
    let _ = play(&mut screen);
}

/// A match that is on already comes piece by piece as well, and goes on without its map.
#[test]
fn a_recording_whose_map_does_not_fit_goes_on_without_its_animals() {
    let _gpu = gpu_permit();
    let mut screen = menu();
    let menu_takes = screen.presenter.gpu_resident_bytes();
    screen.presenter.set_gpu_max_bytes(menu_takes + TOO_LITTLE);
    let now = at(screen.now);
    let replay = playable_combat_replay().bytes.clone();
    let recording = Match::recording(replay, now, Perspective::Spectator);
    let recording = recording.expect("open the recording");
    screen.presenter.install_recording_session(now, recording);
    screen.mount_again();
    for _ in 0..PATIENCE {
        screen.trickle();
        hold_that_none_is_without_its_map(&screen);
        if screen.presenter.is_presenting_match_hud() {
            break;
        }
    }
    settle(&mut screen, 20);
    let is_on = screen.presenter.is_presenting_match_hud();
    let map = screen.presenter.last_world_upload_stats();
    hold(
        "the match is on without its map",
        is_on && map.is_none(),
        (is_on, map),
    );
    let [known, held] = kinds(&screen);
    let seen = (known.len(), held.len());
    hold("its map would have animals", !known.is_empty(), seen);
    hold("none of them is there", held.is_empty(), seen);
}

/// What is there for the next try is what the last one left, so it has to be asked for again.
#[test]
fn a_launch_that_is_called_off_leaves_the_map_its_animals_for_the_next() {
    let _gpu = gpu_permit();
    let mut screen = menu();
    screen.play_demo(HeroId::SHADOW_FIEND);
    let before = play(&mut screen);
    let now = at(screen.now);
    screen.presenter.client_mut().leave_to_dashboard(now);
    settle(&mut screen, 10);
    let now = at(screen.now);
    let launched = screen.presenter.launch_demo(now, HeroId::SHADOW_FIEND);
    launched.expect("launch the demo again");
    let client = screen.presenter.client_mut();
    client.abort_pending_transition("called off");
    settle(&mut screen, 10);
    screen.play_demo(HeroId::SHADOW_FIEND);
    let after = play(&mut screen);
    hold(
        "they are the same",
        before == after,
        (before.len(), after.len()),
    );
}

#[test]
fn another_pack_has_none_of_the_animals_of_the_last_one() {
    let _gpu = gpu_permit();
    let mut screen = menu();
    screen.play_demo(HeroId::SHADOW_FIEND);
    let _ = play(&mut screen);
    let (other, _, _) = make_synthetic_multi_screen_pack();
    let mounted = screen.presenter.mount_pack(at(screen.now), other);
    mounted.expect("mount another pack");
    let known = kinds(&screen)[0].len();
    hold(
        "a client forgets those of a pack with it",
        known == 0,
        known,
    );
}
