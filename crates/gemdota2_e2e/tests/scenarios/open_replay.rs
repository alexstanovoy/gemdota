//! A recording that a player opens from their own files, from the button in the menu to its first
//! frame, and what the menu says of a file that is not one.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    gpu_permit,
    hud_heroes::{expect_that, place},
    screen::{Screen, at},
};
use dotaoss_proto::HeroId;
use gemdota2_engine::api::{Gesture, Phase};
use gemdota2_native::recording::RecordingLoad;
use gemdota2_present::api::{HostCommand, LocalRecording, LocalRecordings, MAX_RECORDINGS};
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
    screen.click(&["TopBarReplays"], 30);
    screen
}

/// Chooses a file or drops it, as the desktop client takes it.
fn choose(screen: &mut Screen, loads: &mut RecordingLoad, file: &Path) {
    let view = screen.presenter.recording_perspective();
    let now = at(screen.now);
    loads.begin(&mut screen.presenter, now, file.to_owned(), view);
}

/// Waits until the file is read, and tells whether it plays.
fn finish(screen: &mut Screen, loads: &mut RecordingLoad) -> bool {
    let now = at(screen.now);
    let plays = loads.finish(&mut screen.presenter, now, hang_guard());
    if plays {
        screen.mount_again();
    }
    for _ in 0..30 {
        screen.settle();
    }
    plays
}

fn open(screen: &mut Screen, file: &Path) -> bool {
    let mut loads = RecordingLoad::default();
    choose(screen, &mut loads, file);
    finish(screen, &mut loads)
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

/// The replays of this computer have a page of their own behind WATCH, which lists them, plays them and
/// says why one cannot be played. With none there it tells what to do.
#[test]
fn the_page_behind_watch_lists_the_replays_of_this_computer() {
    let _gpu = gpu_permit();
    let mut screen = replays();
    let said = |screen: &Screen| screen.says(&["DOTAWatchDownloadsPage"]);
    screen.save("watch_empty");
    let empty = said(&screen);
    let replay = |name: &str, compatible, note: Option<&str>| LocalRecording {
        label: name.to_owned(),
        path: format!("replays/{name}"),
        players: 10,
        capacity: 10,
        compatible,
        status_note: note.map(str::to_owned),
    };
    screen.presenter.set_local_recordings(vec![
        replay("friday.drp", true, None),
        replay("old.drp", false, None),
        replay(
            "broken.drp",
            false,
            Some("the file ends within the recording"),
        ),
    ]);
    screen.presenter.drain_host_commands();
    screen.click(&["Replay0"], 10);
    screen.save("watch_replays");
    let rows = [0, 1, 2].map(|n| screen.says(&[&format!("Replay{n}")]));
    let is_there =
        |words: &[String], line: &str| words.iter().any(|word| word.eq_ignore_ascii_case(line));
    let of_page = said(&screen);
    expect(
        (
            is_there(
                &empty,
                "No local replays found. Open one, or drop its file here.",
            ),
            is_there(&empty, "Replays on disk: 0"),
            is_there(&of_page, "Replays on disk: 3"),
            is_there(
                &of_page,
                "No local replays found. Open one, or drop its file here.",
            ),
        ),
        Expected::contract(
            "how many there are, and what to do without any",
            (true, true, true, false),
        ),
    );
    expect(
        [
            is_there(&rows[0], "friday.drp"),
            is_there(&rows[0], "10 of 10 players"),
            is_there(&rows[1], "Recorded with a different build"),
            is_there(&rows[2], "the file ends within the recording"),
        ],
        Expected::contract("a name, the players, and what is wrong", [true; 4]),
    );
    for row in ["Replay1", "Replay2", "Replay0"] {
        screen.click(&[row, "Watch"], 5);
    }
    let opened: Vec<_> = screen
        .presenter
        .drain_host_commands()
        .into_iter()
        .filter_map(|command| match command {
            HostCommand::OpenRecording { path, .. } => Some(path),
            _ => None,
        })
        .collect();
    screen.click(&["RefreshReplays"], 5);
    expect(
        (
            opened,
            screen
                .presenter
                .drain_host_commands()
                .contains(&HostCommand::RefreshRecordings),
        ),
        Expected::contract(
            "only the good one is opened, and the list is read again when asked for",
            (vec!["replays/friday.drp".to_owned()], true),
        ),
    );
}

/// The game writes the date under such a note and has the two in the middle of the row together.
#[test]
fn why_a_replay_cannot_be_played_stands_in_the_middle_of_its_row() {
    let _gpu = gpu_permit();
    let mut screen = replays();
    let mut old = LocalRecording::compatible("old.drp".into(), "replays/old.drp".into(), 0, 10);
    old.compatible = false;
    screen.presenter.set_local_recordings(vec![old]);
    screen.hand(Gesture::Move, [960, 1070]);
    for _ in 0..30 {
        screen.settle();
    }
    let at = |path: &[&str]| place(screen.ui(), path);
    let row = at(&["Replay0"]);
    // The line under the letters is that of the row.
    let middle = |[_, top, _, height]: [usize; 4]| 2 * top + height;
    let parts = [
        at(&["Replay0", "NoMatchDetailsText"]),
        at(&["Replay0", "Watch"]),
    ];
    let off = parts.map(|part| middle(part).abs_diff(middle(row)));
    expect_that(
        (row, parts, off),
        off.iter().all(|&off| off <= 2),
        "the note and the button are no more than a pixel off the middle",
    );
    expect(
        screen.says(&["Replay0"]),
        Expected::contract(
            "nothing is said of players whom nobody has counted",
            ["old.drp", "Recorded with a different build", "WATCH"]
                .map(str::to_owned)
                .to_vec(),
        ),
    );
}

/// The list has room for the newest ones. How many there are is said of all.
#[test]
fn replays_with_no_room_in_the_list_are_counted() {
    let _gpu = gpu_permit();
    let mut screen = replays();
    let newest = (0..MAX_RECORDINGS).map(|n| {
        let name = format!("{n}.drp");
        LocalRecording::compatible(name.clone(), format!("replays/{name}"), 10, 10)
    });
    screen.presenter.set_local_recordings(LocalRecordings {
        newest: newest.collect(),
        on_disk: 1207,
    });
    for _ in 0..5 {
        screen.settle();
    }
    let count = screen.says(&["ReplayCount"]);
    let last = format!("Replay{}", MAX_RECORDINGS - 1);
    expect(
        (count, screen.says(&[&last])[0].clone()),
        Expected::contract(
            "all are counted, and the list is full",
            (
                vec!["Replays on disk: 1207".to_owned()],
                "63.drp".to_owned(),
            ),
        ),
    );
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

/// What the HUD says of a file while a match is on.
const LEAVE_FIRST: &str = "Cannot open recording: leave the match first";

/// The line in the middle of the HUD, if one can read it, and how many of its pixels are white.
fn refusal(screen: &Screen) -> Option<(String, bool)> {
    let ui = screen.ui();
    let line = ui.resolve(ui.root(), "ErrorMsg").expect("the stock line");
    let line = ui.panel(line).expect("a panel that was found");
    if !line.geometry.visible {
        return None;
    }
    let [[left, top], [width, height]] = {
        let rect = line.geometry.bounds();
        [rect.origin, rect.size].map(|pair| pair.map(|v| (v.raw() / 64) as usize))
    };
    let picture = screen.picture();
    let pixels = (top..top + height).flat_map(|y| (left..left + width).map(move |x| (x, y)));
    let bright = pixels.filter(|(x, y)| {
        let at = 4 * (y * SCREEN[0] as usize + x);
        picture[at..at + 3].iter().all(|&channel| channel > 200)
    });
    Some((line.text.clone()?, bright.count() > 300))
}

#[test]
fn a_file_dropped_on_a_match_does_not_end_it_and_the_hud_says_why() {
    let _gpu = gpu_permit();
    let files = Files::new();
    let mut screen = replays();
    screen.play_demo(HeroId::SHADOW_FIEND);
    let before = refusal(&screen);
    let mut loads = RecordingLoad::default();
    choose(&mut screen, &mut loads, &files.path("good"));
    // It takes a moment to appear.
    for _ in 0..40 {
        screen.settle();
    }
    screen.save("open_replay_in_a_match");
    let told = refusal(&screen);
    for _ in 0..150 {
        screen.settle();
    }
    expect(
        (before, told, refusal(&screen), screen.presenter.phase()),
        Expected::contract(
            "white letters say what to do first, and go again; the match goes on",
            (
                None,
                Some((LEAVE_FIRST.to_owned(), true)),
                None,
                Phase::Playing,
            ),
        ),
    );
    expect(
        finish(&mut screen, &mut loads),
        Expected::contract("the file was not even read", false),
    );
}

#[test]
fn a_match_that_begins_while_a_replay_is_read_goes_on() {
    let _gpu = gpu_permit();
    let files = Files::new();
    let mut screen = replays();
    let mut loads = RecordingLoad::default();
    choose(&mut screen, &mut loads, &files.path("good"));
    screen.play_demo(HeroId::SHADOW_FIEND);
    let plays = finish(&mut screen, &mut loads);
    let told = refusal(&screen).map(|(text, _)| text);
    // Who watches a recording has no seat.
    let shown = screen.presenter.match_snapshot(at(screen.now));
    let is_player = shown.authority.seat.is_some();
    expect(
        (plays, is_player, screen.presenter.phase(), told),
        Expected::contract(
            "the replay does not take the place of the match, and the HUD says why",
            (false, true, Phase::Playing, Some(LEAVE_FIRST.to_owned())),
        ),
    );
}

#[test]
fn of_many_files_dropped_at_once_the_first_is_opened() {
    let _gpu = gpu_permit();
    let files = Files::new();
    let mut screen = replays();
    let mut loads = RecordingLoad::default();
    for name in ["good", "cut", "foreign", "large"] {
        choose(&mut screen, &mut loads, &files.path(name));
    }
    let first = finish(&mut screen, &mut loads);
    let second = finish(&mut screen, &mut loads);
    expect(
        ([first, second], screen.presenter.phase()),
        Expected::contract(
            "the first plays, and the rest is not read",
            ([true, false], Phase::Playing),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::deterministic_capture::capture_out_dir;
    use gemdota2_testkit::capture::PlayedPage;

    /// The time of the last frame, as the client takes it.
    const NOW: &str = "BigInt(Math.round(document.timeline.currentTime * 1000))";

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
        let tab = twin.middle_of(&["TopBarReplays"]);
        twin.click(&["TopBarReplays"], 30);
        open(&mut twin, &files.path("large"));
        let button = twin.middle_of(&["OpenReplay"]);
        for is_dropped in [false, true] {
            let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu");
            page.click(tab).expect("go to the replays");
            page.frames(40).expect("let the page change");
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
            // It is short, and can be over by the time that a slow machine has loaded its map.
            page.wait_for(
                "window.__client.phase() !== 'Offline' && window.__client.is_screen_ready()",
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

    #[test]
    fn a_match_that_begins_while_a_page_reads_a_replay_goes_on() {
        let _gpu = gpu_permit();
        let files = Files::new();
        let pack = playable_showcase_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu");
        // The page gets the bytes of a file only when the test lets it.
        page.eval(
            "(() => {
                const read = File.prototype.arrayBuffer;
                window.__reads = 0;
                window.__gate = new Promise(open => { window.__open = open; });
                File.prototype.arrayBuffer = async function () {
                    window.__reads += 1;
                    await window.__gate;
                    const bytes = await read.call(this);
                    setTimeout(() => { window.__read = true; });
                    return bytes;
                };
                return true;
            })()",
        )
        .expect("hold the files back");
        for name in ["good", "cut"] {
            page.drop_file([900, 500], &files.path(name))
                .expect("drop a file");
        }
        page.eval(&format!(
            "window.__client.launch_demo('nevermore', {NOW}), true"
        ))
        .expect("begin a match");
        let is_on =
            "window.__client.phase() === 'Playing' && window.__client.is_screen_ready() || null";
        page.wait_for(is_on).expect("the match is on");
        let before = save(&mut page, "open_replay_in_a_match_before");
        page.eval("window.__open(), true").expect("let it read");
        page.wait_for("window.__read").expect("it was read");
        page.frames(12).expect("let the page say something");
        let after = save(&mut page, "open_replay_in_a_match");
        let reads = page.eval("window.__reads").expect("count the files");
        // Only a recording can be told whom to watch.
        let watch = format!("window.__client.watch_player({NOW}, 0, 1)");
        let watch =
            format!("(() => {{ try {{ {watch}; return true; }} catch {{ return false; }} }})()");
        let watches = page.eval(&watch).expect("ask for a recording");
        expect(
            (
                page.phase().expect("the phase"),
                reads.as_u64(),
                watches.as_bool(),
                before != after,
            ),
            Expected::contract(
                "one file is read, and the match that has begun meanwhile stays",
                ("Playing".to_owned(), Some(1), Some(false), true),
            ),
        );
    }
}
