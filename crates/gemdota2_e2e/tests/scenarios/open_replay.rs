//! A recording that a player opens from their own files, from the button in the menu to its first
//! frame, and what the menu says of a file that is not one.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::Phase;
use gemdota2_native::loader::spawn_recording_load;
use gemdota2_present::api::HostCommand;
use gemdota2_scratch::{Scratch, hang_guard};
use gemdota2_testkit::{Expected, capture::cases::playable_combat_replay, expect};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

const SCREEN: [u32; 2] = [1920, 1080];

/// A good recording and three files that only look like one.
struct Files {
    scratch: Scratch,
}

impl Files {
    fn new() -> Self {
        let scratch = Scratch::new("open_replay");
        let good = &playable_combat_replay().bytes;
        let cut = &good[..good.len() * 2 / 3];
        let foreign = [b"PK\x03\x04".as_slice(), &[7; 400]].concat();
        for (name, bytes) in [
            ("good", good.as_slice()),
            ("cut", cut),
            ("foreign", &foreign),
        ] {
            fs::write(scratch.join(format!("{name}.drp")), bytes).expect("write a file");
        }
        let large = File::create(scratch.join("large.drp")).expect("create a file");
        let size = gemdota2_feed::MAX_RECORDING_BYTES + 1;
        large.set_len(size).expect("make it large without a byte");
        Self { scratch }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.scratch.join(format!("{name}.drp"))
    }
}

/// What the menu says of each of them.
const REFUSED: [(&str, &str); 3] = [
    (
        "cut",
        "Cannot open recording: the file ends within the recording",
    ),
    ("foreign", "Cannot open recording: not a DotaOSS replay"),
    (
        "large",
        "Cannot open recording: the file is larger than 256 MiB",
    ),
];

/// The replays of the menu, before a click on "Open Replay...".
fn replays() -> Screen {
    let pack = playable_showcase_pack_dir(native_harness());
    let mut screen = Screen::with_menu(pack, SCREEN);
    screen.click(&["FriendlistBottom"], 10);
    screen
}

/// Opens a file as the desktop client does once it is chosen or dropped.
fn open(screen: &mut Screen, file: &Path) {
    let view = screen.presenter.recording_perspective();
    let loading = spawn_recording_load(file.to_owned(), at(screen.now), view);
    match loading.recv_timeout(hang_guard()).expect("an answer") {
        Ok(recording) => screen.install_recording(recording),
        Err(reason) => {
            let reason = format!("Cannot open recording: {reason}");
            screen.presenter.report_host_error(reason);
        }
    }
    for _ in 0..30 {
        screen.settle();
    }
}

/// The red line at the top of the menu, if one can see it.
fn notice(screen: &Screen) -> Option<String> {
    let ui = screen.ui();
    let label = ui.resolve(ui.root(), "TopBarStatusMessage");
    let label = label.expect("the notice");
    let label = ui.panel(label).expect("a panel that was found");
    let text = label.text.as_deref().filter(|text| !text.is_empty());
    text.filter(|_| label.geometry.visible).map(str::to_owned)
}

#[test]
fn a_replay_chosen_in_the_menu_plays() {
    let _gpu = gpu_permit();
    let files = Files::new();
    let mut screen = replays();
    screen.presenter.drain_host_commands();
    screen.click(&["OpenReplay"], 5);
    let asked = screen.presenter.drain_host_commands();
    expect(
        asked,
        Expected::contract(
            "the button has the host ask for a file",
            vec![HostCommand::ChooseRecording],
        ),
    );
    open(&mut screen, &files.path("good"));
    screen.save("open_replay_playing");
    let now = at(screen.now);
    let shown = screen.presenter.match_snapshot(now);
    let heroes = shown.frame.as_ref().map(|frame| {
        let units = frame.units().map(|unit| unit.observation());
        units.filter(|unit| unit.hero.is_some()).count()
    });
    expect(
        (screen.presenter.phase(), heroes),
        Expected::contract(
            "both heroes of the recording are on",
            (Phase::Playing, Some(2)),
        ),
    );
}

#[test]
fn a_file_that_is_no_replay_leaves_the_menu_with_the_reason_in_sight() {
    let _gpu = gpu_permit();
    let files = Files::new();
    let mut screen = replays();
    let mut told = Vec::new();
    for (name, _) in REFUSED {
        open(&mut screen, &files.path(name));
        screen.save(&format!("open_replay_{name}"));
        told.push((screen.presenter.phase(), notice(&screen)));
    }
    // The bar at the top writes in capitals.
    let wanted = REFUSED.map(|(_, reason)| (Phase::Offline, Some(reason.to_uppercase())));
    expect(
        told,
        Expected::contract("the menu stays and says why", wanted.to_vec()),
    );
    open(&mut screen, &files.path("good"));
    expect(
        screen.presenter.phase(),
        Expected::contract("a good file after that still plays", Phase::Playing),
    );
}

#[test]
fn a_file_dropped_on_a_match_does_not_end_it() {
    let _gpu = gpu_permit();
    let mut screen = replays();
    let in_menu = screen.presenter.admits_recording();
    screen.play_demo(HeroId::SHADOW_FIEND);
    let in_match = screen.presenter.admits_recording();
    expect(
        (
            in_menu,
            in_match,
            screen.presenter.client().menu_status_message(),
        ),
        Expected::contract(
            "it is not even read, and the menu says what to do first",
            (
                true,
                false,
                Some("Cannot open recording: leave the match first"),
            ),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::deterministic_capture::capture_out_dir;
    use gemdota2_testkit::capture::PlayedPage;

    fn save(page: &mut PlayedPage, name: &str) -> Vec<u8> {
        let picture = page.picture().expect("a picture of the page");
        if let Some(out) = capture_out_dir() {
            let file = out.join("chromium").join(format!("{name}.png"));
            fs::create_dir_all(out.join("chromium")).expect("a directory for pictures");
            fs::write(file, &picture).expect("write the picture");
        }
        picture
    }

    #[test]
    fn a_page_plays_a_replay_that_is_chosen_and_one_that_is_dropped() {
        let _gpu = gpu_permit();
        let files = Files::new();
        let pack = playable_showcase_pack_dir(native_harness());
        // It knows where everything is, also once the bar at the top has moved the page down.
        let mut twin = Screen::with_menu(pack, SCREEN);
        let dock = twin.middle_of(&["FriendlistBottom"]);
        twin.click(&["FriendlistBottom"], 10);
        open(&mut twin, &files.path("large"));
        let button = twin.middle_of(&["OpenReplay"]);
        for is_dropped in [false, true] {
            let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu");
            page.click(dock).expect("go to the replays");
            page.frames(20).expect("let the page change");
            let before = save(&mut page, "open_replay_menu");
            // A dialog of the browser is outside of the page, so the page only counts that it opens.
            page.eval(
                "document.getElementById('recording').addEventListener('click', event => {
                    event.preventDefault();
                    window.__asked = (window.__asked ?? 0) + 1;
                })",
            )
            .expect("watch the button");
            for (name, _) in REFUSED {
                page.drop_file([900, 500], &files.path(name))
                    .expect("drop a file");
                page.frames(20).expect("let it be read");
                let refused = save(&mut page, &format!("open_replay_{name}"));
                expect(
                    (page.phase().expect("the phase"), refused != before),
                    Expected::contract("the menu stays and says why", ("Offline".to_owned(), true)),
                );
            }
            let good = files.path("good");
            if is_dropped {
                page.drop_file([900, 500], &good).expect("drop the replay");
            } else {
                page.click(button).expect("click");
                page.wait_for("window.__asked === 1")
                    .expect("the page asks");
                page.choose_file("recording", &good)
                    .expect("choose the replay");
            }
            page.wait_for(
                "window.__client.phase() === 'Playing' && window.__client.is_screen_ready()",
            )
            .expect("the replay plays");
            page.frames(10).expect("draw it");
            save(&mut page, "open_replay_playing");
            expect(
                page.errors().expect("read the console"),
                Expected::contract("without an error", Vec::<String>::new()),
            );
        }
    }
}
