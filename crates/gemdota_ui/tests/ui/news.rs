//! What a match tells besides its kills, bound into the installed layouts: rows of the feed and
//! lines of the chat.
use super::real::install;
use gemdota_ui::{
    DocumentId, Image, LayoutUnit, PanelId, PlayerText, TextureId, Ui, UiText, UiTime, Viewport,
    hud::{
        Channel, ChatView, Deed, Hud, HudFacts, LineValue, Message, News, NewsLook, Participant,
        Side,
    },
};

fn at(micros: u64) -> UiTime {
    UiTime::from_micros(micros)
}

fn mount(id: u32) -> Hud {
    let stock = install().mount(
        DocumentId::new(id).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    Hud::with_history(stock, 6, &[], 8).unwrap()
}

fn picture() -> Image {
    Image::loaded(TextureId::new(1).unwrap(), [32, 32]).unwrap()
}

fn player(name: &str) -> LineValue {
    LineValue::Player(Participant {
        seat: Some(0),
        team_prefix: None,
        name: UiText::Player(PlayerText::new(name).unwrap()),
        icon: Some(picture()),
    })
}

fn find(ui: &Ui, name: &str) -> PanelId {
    ui.resolve(ui.root(), name).unwrap()
}

/// What one reads in a row from the left: words, and pictures by the class or the name they have.
fn read(ui: &Ui, row: PanelId) -> Vec<String> {
    let pieces = ui.descendants(row).unwrap().iter();
    let shown = pieces.filter(|piece| piece.geometry.visible);
    let mut told: Vec<_> = shown
        .filter_map(|piece| {
            let told = match piece.kind.as_str() {
                "TextRun" => piece.text.clone()?,
                "Image" => piece.classes.last().or(piece.name.as_ref())?.clone(),
                _ => return None,
            };
            Some((piece.geometry.bounds().origin[0], told))
        })
        .collect();
    told.sort();
    told.into_iter().map(|(_, told)| told).collect()
}

/// Shows one line of the feed and reads its row.
fn row_of(
    hud: &mut Hud,
    now: u64,
    line: &str,
    values: Vec<(&'static str, LineValue)>,
) -> Vec<String> {
    let news = [News {
        at: at(now),
        side: Side::Ally,
        look: match line {
            "DOTA_HUD_BoughtBack" => NewsLook::Buyback,
            _ => NewsLook::Plain,
        },
        line: hud.ui.token(line).unwrap(),
        values,
    }];
    let facts = HudFacts {
        news: &news,
        ..HudFacts::default()
    };
    // Whatever was told before is over by now.
    hud.bind(at(now), &HudFacts::default()).unwrap();
    for frame in 1..40 {
        hud.bind(at(now + frame * 16_667), &facts).unwrap();
    }
    let row = find(&hud.ui, "Kill0");
    assert!(hud.ui.panel(row).unwrap().geometry.visible, "{line}");
    read(&hud.ui, row)
}

fn line(hud: &Hud, name: &str) -> LineValue {
    LineValue::Line(hud.ui.token(name).unwrap())
}

#[test]
fn a_row_has_the_words_and_the_pictures_of_a_line_in_its_order() {
    let mut hud = mount(71);
    let said = row_of(&mut hud, 1_000_000, "DOTA_HUD_RadiantGlyphUsed", Vec::new());
    assert_eq!(said, ["GlyphIcon", "Radiant structures fortified"]);

    let team = line(&hud, "DOTA_BadGuys");
    let said = row_of(
        &mut hud,
        21_000_000,
        "DOTA_HUD_ScanUsed",
        vec![("team", team)],
    );
    assert_eq!(said, ["The Dire", "RadarIcon", "Scan"]);

    let each = hud.ui.token("DOTA_HUD_Gold_Each").unwrap();
    let values = vec![
        ("rune_name", line(&hud, "DOTA_HUD_Rune_Bounty")),
        ("gold", LineValue::Gold(40, Some(each))),
        ("rune_icon", LineValue::Picture(picture())),
        ("player_name", player("left")),
    ];
    let said = row_of(&mut hud, 41_000_000, "DOTA_HUD_ActivatedRune", values);
    let hero = "CombatEventHeroIcon";
    let coin = "CombatEventGoldIcon";
    assert_eq!(
        said,
        [hero, "left", "RuneIcon", "Bounty rune", "40", coin, "each"]
    );
}

/// Of the lines with the picture of a rune only that of a bottled one in Russian has a space before it.
#[test]
fn the_picture_of_a_rune_stands_apart_from_the_words_where_the_line_has_a_space() {
    let gap = |id: u32, language: &str| {
        let mut hud = mount(id);
        hud.ui.set_locale(install().locale_of(language));
        let values = vec![
            ("player_name", player("left")),
            ("rune_icon", LineValue::Picture(picture())),
            ("rune_name", line(&hud, "DOTA_HUD_Rune_Haste")),
        ];
        row_of(&mut hud, 1_000_000, "DOTA_HUD_BottledRune", values);
        let edges = |piece: &gemdota_ui::Panel| {
            let bounds = piece.geometry.bounds();
            [bounds.origin[0], bounds.origin[0] + bounds.size[0]]
        };
        let row = find(&hud.ui, "Kill0");
        let icon = hud.ui.resolve(row, "RuneIcon").unwrap();
        let [left, _] = edges(hud.ui.panel(icon).unwrap());
        let row = hud.ui.descendants(row).unwrap();
        let words = row
            .iter()
            .filter(|piece| piece.geometry.visible && piece.kind == "TextRun");
        let ends = words.map(|piece| edges(piece)[1]);
        let before = ends.filter(|end| *end <= left).max().unwrap();
        left - before
    };
    let [close, apart] = [gap(78, "english"), gap(79, "russian")];
    // What the sheet has beside the picture, and as much as between two words.
    assert_eq!([close, apart], [2, 5].map(LayoutUnit::px));
}

#[test]
fn every_line_of_the_feed_is_told_whole_in_both_languages() {
    let plain = |names: &[&'static str]| names.to_vec();
    let lines = [
        ("DOTA_HUD_RadiantGlyphUsed", plain(&[])),
        ("DOTA_HUD_DireGlyphUsed", plain(&[])),
        ("DOTA_HUD_ScanUsed", plain(&["team"])),
        ("DOTA_HUD_BoughtBack", plain(&["player_name"])),
        (
            "DOTA_HUD_ActivatedRune",
            plain(&["player_name", "rune_icon", "rune_name"]),
        ),
        (
            "DOTA_HUD_BottledRune",
            plain(&["player_name", "rune_icon", "rune_name"]),
        ),
        (
            "DOTA_HUD_DenyRune",
            plain(&["player_name", "rune_icon", "rune_name"]),
        ),
        ("DOTA_HUD_PickedUpAegis", plain(&["player_name"])),
        ("DOTA_HUD_AegisStolen", plain(&["player_name"])),
        ("DOTA_HUD_DeniedAegis", plain(&["player_name"])),
        ("DOTA_HUD_KilledMinibossFirstGood", plain(&[])),
        ("DOTA_HUD_KilledMinibossFirstBad", plain(&[])),
        ("DOTA_HUD_RadiantRoshanRoar", plain(&[])),
        ("DOTA_HUD_DireRoshanRoar", plain(&[])),
        ("DOTA_HUD_RadiantBannerPlanted", plain(&[])),
        ("DOTA_HUD_DireBannerPlanted", plain(&[])),
        ("DOTA_HUD_RadiantCourierRespawned", plain(&[])),
        ("DOTA_HUD_DireCourierRespawned", plain(&[])),
        ("DOTA_HUD_OutpostCaptured", plain(&["outpost_name"])),
        ("DOTA_HUD_OutpostLost", plain(&["outpost_name"])),
        (
            "DOTA_HUD_OutpostCaptured_Spectator",
            plain(&["outpost_name", "team_name"]),
        ),
        (
            "DOTA_HUD_PlayerDenied",
            plain(&["killer_name", "victim_name"]),
        ),
        ("DOTA_HUD_PlayerDeniedSelf", plain(&["victim_name"])),
        ("DOTA_HUD_Tower_Denied", plain(&["killer", "tower_name"])),
    ];
    for (id, language) in [(72, "english"), (73, "russian")] {
        let mut hud = mount(id);
        hud.ui.set_locale(install().locale_of(language));
        for (n, (name, places)) in lines.iter().enumerate() {
            let value = |place: &&'static str| {
                let value = match *place {
                    "rune_icon" => LineValue::Picture(picture()),
                    "rune_name" => line(&hud, "DOTA_HUD_Rune_DenyInvisibility"),
                    "team" => line(&hud, "DOTA_GoodGuys"),
                    "team_name" => line(&hud, "DOTA_GoodGuysShort"),
                    "outpost_name" => line(&hud, "DOTA_OutpostName_Default"),
                    name => player(name),
                };
                (*place, value)
            };
            let values = places.iter().map(value).collect();
            let now = 1_000_000 + 20_000_000 * n as u64;
            let said = row_of(&mut hud, now, name, values);
            let text = hud.ui.locale().get(&hud.ui.token(name).unwrap()).unwrap();
            let places = text.matches('{').count();
            assert!(said.len() >= places.max(1), "{language} {name}: {said:?}");
            let is_raw = |piece: &String| piece.contains(['{', '<']) || piece.trim().is_empty();
            assert!(!said.iter().any(is_raw), "{language} {name}: {said:?}");
        }
    }
}

#[test]
fn the_chat_names_who_bought_back_and_who_paused() {
    let mut hud = mount(74);
    let deed = |sender: &str, deed, seat| Message {
        channel: Channel::All,
        sender: PlayerText::new(sender).unwrap(),
        body: PlayerText::default(),
        expired: false,
        deed: Some((deed, seat)),
    };
    let messages = [
        deed("left (Axe)", Deed::Paused, Some(0)),
        deed("right (Lina)", Deed::BoughtBack, None),
    ];
    let facts = HudFacts {
        chat: ChatView {
            messages: &messages,
            ..ChatView::default()
        },
        ..HudFacts::default()
    };
    hud.bind(at(1000), &facts).unwrap();
    let chat = find(&hud.ui, "HudChat");
    let lines = hud.ui.descendants(chat).unwrap().iter();
    let lines = lines.filter(|line| line.geometry.visible);
    let lines: Vec<_> = lines.filter_map(|line| line.text.as_deref()).collect();
    let told = |text: &str| lines.iter().any(|line| line.contains(text));
    assert!(told("left (Axe) paused the game."), "{lines:?}");
    assert!(
        told("right (Lina) just bought back into the game!"),
        "{lines:?}"
    );
}
