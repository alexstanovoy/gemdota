//! The ladder: which of the players it shows, in which order, and how one looks for a name in it.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::{expect_that, panel, place},
    menu_screens::menu_pack_dir,
    screen::Screen,
};
use gemdota_engine::api::Gesture;
use gemdota_testkit::{Expected, expect};
use gemdota_ui::{
    PlayerText,
    menu::{LadderRow, MAX_LADDER_ROWS},
};

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];

fn rest(screen: &mut Screen) {
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
}

/// The ladder with so many players, the best one first.
fn ladder(players: u32) -> Screen {
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SCREEN);
    let rows = (1..=players).map(|rank| LadderRow {
        rank,
        player: PlayerText::new(&format!("Player_{rank:03}")).expect("a name"),
        avatar: None,
        rating: 3000 - rank as i32,
        confidence: 60,
        games: 100 + rank,
        wins: 60,
        losses: 40 + rank,
    });
    screen.presenter.client_mut().list_ladder(rows.collect());
    screen.click(&["TopBarLearn"], 0);
    rest(&mut screen);
    screen
}

/// The names of the players that one can see without scrolling.
fn players(screen: &Screen) -> Vec<String> {
    let ui = screen.ui();
    let [_, top, _, height] = place(ui, &["LadderRows"]);
    let rows = (0..MAX_LADDER_ROWS).filter_map(|row| {
        let row = format!("LadderRow{row}");
        let line = ui.panel(panel(ui, &[&row])).unwrap();
        if !line.geometry.visible {
            return None;
        }
        let [_, y, _, high] = place(ui, &[&row]);
        (y + high / 2 >= top && y + high / 2 < top + height)
            .then(|| screen.says(&[&row])[1].clone())
    });
    rows.collect()
}

#[test]
fn the_modes_the_kinds_of_players_and_the_search_stand_on_one_line_over_the_table() {
    let _gpu = super::gpu_permit();
    let screen = ladder(100);
    screen.save("ladder");
    let ui = screen.ui();
    let named = |name: &str| {
        ui.panels()
            .iter()
            .any(|row| row.name.as_deref() == Some(name))
    };
    let gone = ["PageTitle", "LadderService", "LadderPrevious", "LadderNext"];
    expect(
        gone.map(named),
        Expected::contract("no second title, no address and no pages", [false; 4]),
    );
    let controls = [
        "LadderMode0",
        "LadderMode1",
        "HumansTab",
        "BotsTab",
        "LadderSearch",
    ];
    let words = controls[..4]
        .iter()
        .map(|control| screen.says(&[control])[0].to_uppercase());
    expect(
        words.collect::<Vec<_>>(),
        Expected::contract(
            "from left to right",
            ["SOLO MID", "ALL PICK", "HUMANS", "BOTS"]
                .map(str::to_owned)
                .to_vec(),
        ),
    );
    let places = controls.map(|control| place(ui, &[control]));
    let middle = |[_, y, _, height]: [usize; 4]| y + height / 2;
    let is_in_order = places
        .windows(2)
        .all(|pair| pair[0][0] + pair[0][2] <= pair[1][0]);
    let is_level = places
        .iter()
        .all(|&at| middle(at).abs_diff(middle(places[4])) <= 1);
    let table = place(ui, &["LadderTable"]);
    let search = places[4];
    expect_that(
        (places, table),
        is_in_order && is_level && (search[0] + search[2]).abs_diff(table[0] + table[2]) <= 1,
        "one after the other on one line, which ends where the table does",
    );
    let dock = place(ui, &["FriendlistBottom"]);
    expect_that(
        (table, dock),
        table[1] + table[3] <= dock[1],
        "the table ends over the dock of the player",
    );
}

#[test]
fn a_hundred_players_are_in_one_list_that_scrolls_from_the_first_to_the_last() {
    let _gpu = super::gpu_permit();
    let mut screen = ladder(130);
    let first = players(&screen);
    let pixel = screen.middle_of(&["LadderRows"]);
    screen.hand(Gesture::Move, pixel);
    let before = screen.colours([320, 300, 700, 500]);
    screen.wheel(-200);
    for _ in 0..20 {
        screen.settle();
    }
    screen.save("ladder_scrolled");
    let last = players(&screen);
    let after = screen.colours([320, 300, 700, 500]);
    expect_that(
        (&first, &last),
        first.len() >= 10 && last.len() >= 10 && before != after,
        "a page full of players at either end",
    );
    expect(
        (first[0].as_str(), last[last.len() - 1].as_str()),
        Expected::contract("the best and the hundredth", ("Player_001", "Player_100")),
    );
    screen.wheel(200);
    rest(&mut screen);
    expect(
        players(&screen),
        Expected::contract("and back to the start", first),
    );
}

#[test]
fn the_list_follows_what_is_typed_letter_by_letter() {
    let _gpu = super::gpu_permit();
    let mut screen = ladder(100);
    let whole = players(&screen);
    screen.click(&["LadderSearch"], 2);
    screen.write("r_09");
    let tens = players(&screen);
    screen.write("7");
    rest(&mut screen);
    screen.save("ladder_search");
    let one = players(&screen);
    screen.write("x");
    let nobody = players(&screen);
    let notice = screen.says(&["LadderPage"]);
    screen.erase(6);
    let ten: Vec<_> = (90..100).map(|rank| format!("Player_{rank:03}")).collect();
    expect(
        (tens, one, nobody, players(&screen)),
        Expected::contract(
            "ten, then one, then nobody, and everybody again",
            (ten, vec!["Player_097".to_owned()], vec![], whole),
        ),
    );
    expect(
        notice.contains(&"No player has such a nickname.".to_owned()),
        Expected::contract("an empty list says why", true),
    );
}

#[test]
fn a_ladder_that_nobody_told_of_says_so() {
    let _gpu = super::gpu_permit();
    let mut screen = ladder(0);
    let chosen = |screen: &Screen| {
        ["LadderMode0", "LadderMode1", "HumansTab", "BotsTab"].map(|tab| {
            let tab = panel(screen.ui(), &[tab]);
            screen.ui().panel(tab).unwrap().state.selected
        })
    };
    let at_first = chosen(&screen);
    screen.click(&["LadderMode1"], 2);
    screen.click(&["BotsTab"], 2);
    let said = screen.says(&["LadderPage"]);
    expect(
        (
            at_first,
            chosen(&screen),
            said.iter()
                .any(|line| line.starts_with("Connect to a matchmaking service")),
        ),
        Expected::contract(
            "humans of Solo Mid at first, bots of All Pick after two clicks, and why the list is empty",
            ([true, false, true, false], [false, true, false, true], true),
        ),
    );
}

/// Generates a stylized `256x256` RGBA emblem avatar PNG (border + gradient + center diamond)
/// encoded cleanly through `save_png` and `Avatar::from_picture` for visual GPU verification.
fn emblem_avatar_png(
    scratch: &gemdota_scratch::Scratch,
    name: &str,
    bg: [u8; 3],
    fg: [u8; 3],
) -> gemdota_coordinator::AvatarBytes {
    /// Required square side length of coordinator avatar PNGs in pixels.
    const SIDE: usize = gemdota_coordinator::AVATAR_SIDE as usize;
    let mut pixels = vec![0u8; SIDE * SIDE * 4];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let idx = (y * SIDE + x) * 4;
            let border = !(14..SIDE - 14).contains(&x) || !(14..SIDE - 14).contains(&y);
            let dist = x.abs_diff(SIDE / 2) + y.abs_diff(SIDE / 2);
            let inner = dist < 76 && dist > 26;
            let core = dist <= 26;
            let [r, g, b] = if border || inner {
                fg
            } else if core {
                [
                    fg[0].saturating_add(45),
                    fg[1].saturating_add(45),
                    fg[2].saturating_add(45),
                ]
            } else {
                let shade = ((SIDE - y) / 6) as u8;
                [
                    bg[0].saturating_add(shade),
                    bg[1].saturating_add(shade),
                    bg[2].saturating_add(shade),
                ]
            };
            pixels[idx..idx + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    let path = scratch.join(format!("{name}.png"));
    gemdota_testkit::capture::save_png(&path, SIDE as u32, SIDE as u32, &pixels)
        .expect("save emblem png");
    let raw = std::fs::read(&path).expect("read emblem png");
    let clean = gemdota_client::Avatar::from_picture(&raw).expect("valid avatar png");
    gemdota_coordinator::AvatarBytes::new(clean.png().to_vec()).expect("bounded avatar bytes")
}

fn gpu_ladder_entries() -> (
    Vec<gemdota_coordinator::LadderRow>,
    gemdota_coordinator::LadderRow,
) {
    let entries = [
        (10, 1, "Valkyrie", 2415, 46, 48, 34, 14),
        (11, 2, "Sovereign", 2360, 48, 45, 30, 15),
        (12, 3, "Ironclad", 2295, 50, 42, 27, 15),
        (13, 4, "Tempest", 2240, 51, 39, 25, 14),
        (14, 5, "Aegis", 2185, 52, 37, 23, 14),
        (15, 6, "Obsidian", 2130, 54, 34, 21, 13),
        (16, 7, "Zephyr", 2075, 55, 32, 19, 13),
        (17, 8, "Crimson", 2020, 57, 30, 17, 13),
        (18, 9, "Solstice", 1965, 59, 28, 16, 12),
        (19, 10, "Meridian", 1910, 61, 26, 14, 12),
        (20, 11, "Cinder", 1850, 62, 24, 13, 11),
        (21, 12, "Bastion", 1790, 64, 22, 12, 10),
    ];
    let rows = entries
        .into_iter()
        .map(
            |(id, rank, nick, rating, dev, games, wins, losses)| gemdota_coordinator::LadderRow {
                player: gemdota_coordinator::PlayerId(id),
                rank,
                nickname: nick.into(),
                rating,
                deviation: dev,
                games,
                wins,
                losses,
            },
        )
        .collect();
    let own = gemdota_coordinator::LadderRow {
        player: gemdota_coordinator::PlayerId(1),
        rank: 42,
        nickname: "Midnight".into(),
        rating: 1685,
        deviation: 68,
        games: 19,
        wins: 11,
        losses: 8,
    };
    (rows, own)
}

fn build_gpu_avatar_deltas(
    scratch: &gemdota_scratch::Scratch,
) -> Vec<gemdota_coordinator::AvatarDelta> {
    use gemdota_coordinator::{AvatarData, AvatarDelta, AvatarVersion, PlayerId};
    let palettes: [(u64, &str, [u8; 3], [u8; 3]); 13] = [
        (10, "av10", [110, 24, 32], [235, 175, 60]),
        (11, "av11", [24, 52, 118], [130, 210, 250]),
        (12, "av12", [26, 86, 52], [140, 230, 150]),
        (13, "av13", [78, 34, 112], [225, 145, 245]),
        (14, "av14", [118, 64, 20], [248, 204, 96]),
        (15, "av15", [36, 44, 54], [180, 196, 214]),
        (16, "av16", [20, 88, 96], [116, 236, 230]),
        (17, "av17", [128, 22, 48], [245, 120, 140]),
        (18, "av18", [96, 78, 18], [244, 222, 112]),
        (19, "av19", [28, 68, 108], [156, 206, 248]),
        (20, "av20", [124, 46, 22], [246, 154, 88]),
        (21, "av21", [48, 68, 42], [182, 220, 148]),
        (1, "av_own", [22, 74, 88], [92, 224, 214]),
    ];
    palettes
        .into_iter()
        .map(|(id, name, bg, fg)| {
            let mut tag = [0u8; 32];
            tag[0] = id as u8;
            AvatarDelta {
                player: PlayerId(id),
                avatar: Some(AvatarData {
                    version: AvatarVersion(tag),
                    bytes: emblem_avatar_png(scratch, name, bg, fg),
                }),
            }
        })
        .collect()
}

fn avatar_has_pixel(screen: &Screen, path: &[&str], pred: impl Fn([u8; 3]) -> bool) -> bool {
    let rect = place(screen.ui(), path);
    screen.colours(rect).into_iter().any(pred)
}

fn is_gold_emblem(px: [u8; 3]) -> bool {
    px[0] >= 200 && px[1] >= 140 && px[2] <= 95
}

fn is_blue_emblem(px: [u8; 3]) -> bool {
    px[2] >= 200 && px[1] >= 170 && px[0] <= 155
}

fn is_green_emblem(px: [u8; 3]) -> bool {
    px[1] >= 195 && px[0] <= 165 && px[2] <= 170
}

fn is_teal_emblem(px: [u8; 3]) -> bool {
    px[1] >= 190 && px[2] >= 185 && px[0] <= 125
}

fn card_background_is_opaque(screen: &Screen) -> bool {
    let ui = screen.ui();
    let dialog = place(ui, &["PlayerCardDialog"]);
    let rating = place(ui, &["LadderRow3", "Rating"]);
    let x = rating[0].max(dialog[0] + 16);
    let right = (rating[0] + rating[2]).min(dialog[0] + dialog[2] - 16);
    let y = dialog[1] + 28;
    let height = 48usize.min(dialog[3].saturating_sub(40));
    if right <= x + 8 || height == 0 {
        return false;
    }
    let width = right - x;
    let pixels = screen.colours([x, y, width, height]);
    pixels.chunks_exact(width).all(|row| {
        let base = row[0];
        row.iter().all(|px| {
            px[0].abs_diff(base[0]) <= 1
                && px[1].abs_diff(base[1]) <= 1
                && px[2].abs_diff(base[2]) <= 1
        })
    })
}

fn verify_gpu_backdrop_blocks_clicks(
    screen: &mut Screen,
    handle: &gemdota_coordinator::fixture::ScriptHandle,
) -> (bool, bool) {
    let row5 = place(screen.ui(), &["LadderRow5"]);
    let dialog = place(screen.ui(), &["PlayerCardDialog"]);
    let backdrop_x = (row5[0] + 24).min(dialog[0].saturating_sub(16)) as u32;
    let backdrop_y = (row5[1] + row5[3] / 2) as u32;
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, [backdrop_x, backdrop_y]);
        screen.settle();
    }
    let row_blocked = handle.take_recorded().is_empty()
        && screen.says(&["PlayerCardName"]) == vec!["Valkyrie".to_owned()];

    let replays = screen.middle_of(&["TopBarReplays"]);
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, replays);
        screen.settle();
    }
    let tab_blocked = screen
        .ui()
        .panel(panel(screen.ui(), &["PlayerCardHost"]))
        .unwrap()
        .geometry
        .visible
        && screen
            .ui()
            .panel(panel(screen.ui(), &["LadderPage"]))
            .unwrap()
            .geometry
            .visible;
    (row_blocked, tab_blocked)
}

fn open_signed_in_gpu_ladder() -> (
    Box<Screen>,
    gemdota_coordinator::fixture::ScriptHandle,
    gemdota_coordinator::LinkId,
) {
    use gemdota_client::{HostCommand, account_service_descriptor, plain_server};
    use gemdota_coordinator::{Descriptor, Dial, Event, Me, PlayerId, Secret, fixture::Scripted};
    static LEAGUE: Descriptor = account_service_descriptor("league");
    /// Saved accounts text pointing the active profile at the scripted league service.
    const ACCOUNTS: &str = "gemdota accounts 1
service\tdotaoss\tLocal server\t127.0.0.1:7420
service\tleague\tArena League\tplay.example.org:7070
profile\t0\tPlayer\t
profile\t1\tMidnight\tmidnight_01
active\t1
";
    /// Saved session token for the scripted league profile.
    const SESSIONS: &str =
        "gemdota sessions 1\nleague\tplay.example.org:7070\tmidnight_01\ttok_midnight\n";

    let (scripted, handle) = Scripted::new(&LEAGUE);
    let scripted = scripted.with_dial(Dial {
        url: "wss://play.example.org:7070/control".into(),
        max_message_bytes: 65_536,
    });
    let mut screen = Box::new(Screen::with_coordinators(
        menu_pack_dir(native_harness()),
        SCREEN,
        vec![plain_server(), Box::new(scripted)],
    ));
    screen.presenter.restore_sessions(SESSIONS);
    screen.presenter.restore_accounts(ACCOUNTS);
    screen.settle();
    let link = screen
        .presenter
        .drain_host_commands()
        .into_iter()
        .find_map(|cmd| match cmd {
            HostCommand::Dial { link, .. } => Some(link),
            _ => None,
        })
        .expect("coordinator dial link");
    handle.push_event(Event::Welcome {
        name: "Arena League".into(),
        queues: vec![],
    });
    handle.push_event(Event::LoggedIn {
        me: Me {
            player: PlayerId(1),
            login: "midnight_01".into(),
            nickname: "Midnight".into(),
        },
        session: Secret::new("tok_midnight".into()),
    });
    screen
        .presenter
        .client_mut()
        .on_coordinator_message(super::screen::at(screen.now), link, b"logged_in")
        .expect("deliver login");
    drop(handle.take_recorded());
    screen.click(&["TopBarLearn"], 30);
    (screen, handle, link)
}

fn gpu_card_avatar_is_hi_res_gold(screen: &Screen) -> bool {
    let gold = avatar_has_pixel(screen, &["PlayerCardAvatar"], is_gold_emblem)
        && !avatar_has_pixel(screen, &["PlayerCardAvatar"], is_blue_emblem);
    let hi_res = screen
        .ui()
        .descendants(panel(screen.ui(), &["PlayerCardAvatar"]))
        .unwrap()
        .iter()
        .find(|p| p.kind == "Image" && p.name.as_deref() == Some("AvatarImage"))
        .and_then(|p| p.image.as_ref()?.dimensions())
        == Some([128, 128]);
    gold && hi_res
}

fn deliver_gpu_player_card(
    screen: &mut Screen,
    handle: &gemdota_coordinator::fixture::ScriptHandle,
    link: gemdota_coordinator::LinkId,
    solo_row: &gemdota_coordinator::LadderRow,
) -> (bool, bool, bool, bool, bool, bool) {
    use gemdota_coordinator::{Answer, AvatarVersion, Command, Event, Mode, PlayerCard, PlayerId};
    screen.click(&["LadderRow0"], 5);
    let card_req = handle
        .take_recorded()
        .into_iter()
        .rev()
        .find(|r| matches!(r.command, Command::Player(_)))
        .expect("player card query")
        .request;
    let mut valk_tag = [0u8; 32];
    valk_tag[0] = 10;
    let mut all_pick_row = solo_row.clone();
    (
        all_pick_row.rank,
        all_pick_row.rating,
        all_pick_row.deviation,
    ) = (1, 2580, 42);
    (all_pick_row.games, all_pick_row.wins, all_pick_row.losses) = (62, 45, 17);
    handle.push_event(Event::Answered {
        request: card_req,
        result: Ok(Answer::Player(PlayerCard {
            player: PlayerId(10),
            nickname: "Valkyrie".into(),
            avatar: Some(AvatarVersion(valk_tag)),
            ratings: vec![
                (Mode::AllPick, all_pick_row),
                (Mode::SoloMid, solo_row.clone()),
            ],
        })),
    });
    screen
        .presenter
        .client_mut()
        .on_coordinator_message(super::screen::at(screen.now), link, b"player_card")
        .expect("deliver player card");
    rest(screen);
    screen.save("player-profile-card");
    let card_avatar = gpu_card_avatar_is_hi_res_gold(screen);
    let card_modes = screen.says(&["PlayerCardName"]) == vec!["Valkyrie".to_owned()]
        && screen.says(&["PlayerCardRating0"]) == ["All Pick", "#1", "2580", "±42", "62", "45-17"]
        && screen.says(&["PlayerCardRating1"]) == ["Solo Mid", "#1", "2415", "±46", "48", "34-14"];
    let opaque = card_background_is_opaque(screen);
    let (row_blocked, tab_blocked) = verify_gpu_backdrop_blocks_clicks(screen, handle);
    screen.key("Escape", gemdota_present::Modifiers::default(), true);
    screen.key("Escape", gemdota_present::Modifiers::default(), false);
    rest(screen);
    let closed = !screen
        .ui()
        .panel(panel(screen.ui(), &["PlayerCardHost"]))
        .unwrap()
        .geometry
        .visible;
    (
        card_avatar,
        card_modes,
        opaque,
        row_blocked,
        tab_blocked,
        closed,
    )
}

fn deliver_gpu_ladder_and_avatars(
    screen: &mut Screen,
    handle: &gemdota_coordinator::fixture::ScriptHandle,
    link: gemdota_coordinator::LinkId,
    scratch: &gemdota_scratch::Scratch,
    rows: &[gemdota_coordinator::LadderRow],
    own: gemdota_coordinator::LadderRow,
) {
    use gemdota_coordinator::{Answer, Command, Event, Group, LadderPage, Mode};
    let ladder_recorded = handle
        .take_recorded()
        .into_iter()
        .rev()
        .find(|r| matches!(r.command, Command::Ladder { .. }))
        .expect("ladder query");
    expect(
        ladder_recorded.command,
        Expected::contract(
            "initial ladder query requests Solo Mid Humans",
            Command::Ladder {
                mode: Mode::SoloMid,
                group: Group::Humans,
                prefix: String::new(),
            },
        ),
    );
    handle.push_event(Event::Answered {
        request: ladder_recorded.request,
        result: Ok(Answer::Ladder(LadderPage {
            mode: Mode::SoloMid,
            group: Group::Humans,
            prefix: String::new(),
            rows: rows.to_vec(),
            own: Some(own),
        })),
    });
    screen
        .presenter
        .client_mut()
        .on_coordinator_message(super::screen::at(screen.now), link, b"ladder_page")
        .expect("deliver ladder page");
    let av_req = handle
        .take_recorded()
        .into_iter()
        .rev()
        .find(|r| matches!(r.command, Command::Avatars(_)))
        .expect("avatars query")
        .request;
    handle.push_event(Event::Answered {
        request: av_req,
        result: Ok(Answer::Avatars(build_gpu_avatar_deltas(scratch))),
    });
    screen
        .presenter
        .client_mut()
        .on_coordinator_message(super::screen::at(screen.now), link, b"avatars_page")
        .expect("deliver avatars");
    rest(screen);
}

#[test]
fn live_ladder_and_player_profile_card_render_decoded_remote_avatars() {
    let _gpu = super::gpu_permit();
    let scratch = gemdota_scratch::Scratch::new("ladder_gpu_avatars");
    let (mut screen, handle, link) = open_signed_in_gpu_ladder();
    let (rows, own) = gpu_ladder_entries();
    deliver_gpu_ladder_and_avatars(&mut screen, &handle, link, &scratch, &rows, own);
    screen.save("ladder-with-avatars");
    let row0_gold = avatar_has_pixel(&screen, &["LadderRow0", "Avatar"], is_gold_emblem)
        && !avatar_has_pixel(&screen, &["LadderRow0", "Avatar"], is_blue_emblem);
    let row1_blue = avatar_has_pixel(&screen, &["LadderRow1", "Avatar"], is_blue_emblem)
        && !avatar_has_pixel(&screen, &["LadderRow1", "Avatar"], is_gold_emblem);
    let row2_green = avatar_has_pixel(&screen, &["LadderRow2", "Avatar"], is_green_emblem);
    let own_teal = avatar_has_pixel(&screen, &["LadderOwnRow", "Avatar"], is_teal_emblem);
    let dock_teal = avatar_has_pixel(&screen, &["FriendlistBottom"], is_teal_emblem);
    let card = deliver_gpu_player_card(&mut screen, &handle, link, &rows[0]);

    expect(
        (row0_gold, row1_blue, row2_green, own_teal, dock_teal, card),
        Expected::contract(
            "GPU ladder rows, own rank, dock, and opaque modal player card render per-player colors, exact mode pairings, and block backdrop clicks",
            (
                true,
                true,
                true,
                true,
                true,
                (true, true, true, true, true, true),
            ),
        ),
    );
}
