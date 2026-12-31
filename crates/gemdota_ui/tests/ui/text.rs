use gemdota_ui::{DocumentId, Fonts, LayoutUnit as U, Rect, Ui, Viewport, Work};
use heatel::panorama::{Attribute, Layout, Panel};
use std::{path::PathBuf, sync::Arc};

fn font(stem: &str) -> Arc<[u8]> {
    let root = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    std::fs::read(root.join("panorama/fonts").join(format!("{stem}.otf")))
        .unwrap()
        .into()
}

fn attribute(name: &str, value: &str) -> Attribute {
    Attribute {
        name: name.into(),
        value: value.into(),
    }
}

fn label_panel(text: &str, style: &str) -> Panel {
    Panel {
        kind: "Label".into(),
        attributes: vec![attribute("style", style), attribute("text", text)],
        ..Panel::default()
    }
}

fn document(root: Panel) -> Ui {
    let layout = Layout {
        root: Some(root),
        ..Layout::default()
    };
    Ui::new(
        DocumentId::new(2).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| None,
    )
    .unwrap()
}

fn label(text: &str, style: &str) -> Ui {
    document(label_panel(text, style))
}

#[test]
fn installed_font_advances_wrap_in_layout_units_and_an_idle_label_reuses_glyphs() {
    let mut fonts = Fonts::default();
    let mono = fonts
        .add("RadianceM", 400, false, font("radiancem-regular"))
        .unwrap();
    let mut ui = label(
        "01 23",
        "width: 23px; font-size: 20px; font-family: RadianceM;",
    );
    ui.set_fonts(Arc::new(fonts));
    assert_eq!(ui.flush().shaped, 1);
    let row = &ui.panels()[0];
    // RadianceM Regular OTF. head unitsPerEm 1000, hhea 849/-351, hmtx
    // advance 547. Glyphs of 20px are drawn at 19, where a digit is 10.39 pixels and takes ten.
    // Two lines of 24, the second of which starts a pixel closer, and the pixel below a wrapped one.
    assert_eq!(row.geometry.rect, Rect::px(0, 0, 23, 48));
    let run = row.label.as_ref().unwrap();
    assert_eq!(run.lines.len(), 2);
    assert_eq!(run.lines[1].width, U::px(20));
    let glyphs = run
        .glyphs
        .iter()
        .map(|g| (g.font, g.glyph, g.cluster, g.advance.raw()))
        .collect::<Vec<_>>();
    assert_eq!(
        glyphs,
        [
            (mono, 1, 0, 640),
            (mono, 2, 1, 640),
            (mono, 3, 3, 640),
            (mono, 4, 4, 640)
        ]
    );
    for _ in 0..300 {
        assert_eq!(ui.flush(), Work::default());
    }
    // Half a design pixel is one of the device there: drawn at 39, a digit is 21.33 and takes 21.
    ui.resize(Viewport::new(3840, 2160).unwrap());
    assert_eq!(ui.flush().shaped, 1);
    let run = ui.panels()[0].label.as_ref().unwrap();
    assert_eq!(run.glyphs[0].advance, U::from_raw(21 * 32));
    assert_eq!(
        ui.viewport()
            .physical(ui.panels()[0].geometry.rect)
            .map(|n| n.raw()),
        [0, 0, 46 * 64, 96 * 64]
    );
}

#[test]
fn font_fallback_preserves_utf8_clusters_and_visual_rtl_order() {
    let mut fonts = Fonts::default();
    let mono = fonts
        .add("RadianceM", 400, false, font("radiancem-regular"))
        .unwrap();
    let body = fonts
        .add("Radiance", 400, false, font("radiance-regular"))
        .unwrap();
    let mut ui = label("1Щ אב", "font-size: 20px; font-family: RadianceM,Radiance;");
    ui.set_fonts(Arc::new(fonts));
    ui.flush();
    let run = ui.panels()[0].label.as_ref().unwrap();
    assert_eq!(run.glyphs[0].font, mono);
    assert_eq!(run.glyphs[1].font, body);
    assert_eq!(run.glyphs[1].glyph, 376); // Radiance Regular cmap U+0429
    assert_eq!(
        run.glyphs.iter().map(|g| g.cluster).collect::<Vec<_>>(),
        [0, 1, 3, 6, 4]
    );
    // Neither face in this fixture covers Hebrew. Missing glyphs stay observable.
    assert_eq!(run.missing, 2);
}

#[test]
fn word_joiner_is_shaping_input_without_its_own_glyph_or_advance() {
    let mut fonts = Fonts::default();
    fonts
        .add("RadianceM", 400, false, font("radiancem-regular"))
        .unwrap();
    let text = "0\u{2060}1";
    assert!(fonts.covers(text));
    let mut ui = label(text, "font-size:20px;font-family:RadianceM;");
    ui.set_fonts(Arc::new(fonts));
    ui.flush();
    let label = ui.panels()[0].label.as_ref().unwrap();
    assert_eq!(label.lines[0].width, U::px(20));
    assert_eq!(
        label.glyphs.iter().map(|g| g.glyph).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(label.missing, 0);
}

#[test]
fn inline_markup_uses_the_same_cascade_and_keeps_user_content_literal() {
    use gemdota_ui::{PlayerText, UiText};
    use heatel::panorama::{StyleInclude, parse_css};
    let mut fonts = Fonts::default();
    let regular = fonts.add_opentype(font("radiance-regular")).unwrap();
    let bold = fonts.add_opentype(font("radiance-bold")).unwrap();
    let label = Panel {
        kind: "Label".into(),
        attributes: vec![
            Attribute {
                name: "html".into(),
                value: "true".into(),
            },
            Attribute {
                name: "text".into(),
                value: "A &amp; <span class='Bonus'><b>{s:user}</b></span><br/>B".into(),
            },
        ],
        ..Panel::default()
    };
    let xml = Layout {
        root: Some(label),
        styles: vec![StyleInclude {
            path: "example.css".into(),
        }],
        ..Layout::default()
    };
    let mut ui=Ui::from_styles(DocumentId::new(5).unwrap(),Viewport::new(1920,1080).unwrap(),xml,|_|Ok(parse_css(
        "Label {font-family:Radiance;font-size:20px;} Label .Bonus {color:#aabbcc; font-size:24px;} .Hot .Bonus {color:red;}").unwrap())).unwrap();
    ui.set_fonts(Arc::new(fonts));
    ui.set_text(
        &ui.text_var(ui.root(), "user").unwrap(),
        UiText::Player(PlayerText::new("<b>").unwrap()),
    )
    .unwrap();
    ui.flush();
    let label = ui.panel(ui.root()).unwrap();
    assert_eq!(label.text.as_deref(), Some("A & <b>\nB"));
    let shaped = label.label.as_ref().unwrap();
    assert_eq!(shaped.lines.len(), 2);
    assert_eq!(shaped.glyphs[0].font, regular);
    let glyph = shaped.glyphs.iter().find(|g| g.cluster == 4).unwrap();
    assert_eq!(glyph.font, bold);
    assert_eq!(glyph.em, [U::px(23); 2]); // one device pixel less than declared
    let run = label.runs.iter().find(|r| r.bytes.contains(&4)).unwrap();
    assert_eq!(run.style.color, [170, 187, 204, 255]);
    ui.set_class(ui.root(), &ui.class("Hot").unwrap(), true)
        .unwrap();
    ui.flush();
    assert_eq!(
        ui.panels()[0]
            .runs
            .iter()
            .find(|r| r.bytes.contains(&4))
            .unwrap()
            .style
            .color,
        [255, 0, 0, 255]
    );
}

#[test]
fn changing_intrinsic_digits_reflows_only_if_the_measured_extent_changes() {
    let mut fonts = Fonts::default();
    fonts.add_opentype(font("radiancem-regular")).unwrap();
    let child = Panel {
        kind: "Label".into(),
        attributes: vec![
            Attribute {
                name: "text".into(),
                value: "{d:n}".into(),
            },
            Attribute {
                name: "style".into(),
                value: "font-family:RadianceM;font-size:20px;".into(),
            },
        ],
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            children: vec![child],
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let mut ui = Ui::new(
        DocumentId::new(10).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| None,
    )
    .unwrap();
    ui.set_fonts(Arc::new(fonts));
    let n = ui.integer_var(ui.root(), "n").unwrap();
    ui.set_integer(&n, 8).unwrap();
    ui.flush();
    ui.set_integer(&n, 9).unwrap();
    assert_eq!(ui.flush().arranged, 0);
    // A digit is 10.39 pixels wide and takes ten.
    assert_eq!(ui.panels()[0].geometry.rect.size[0], U::px(10));
    ui.set_integer(&n, 10).unwrap();
    ui.flush();
    assert_eq!(ui.panels()[0].geometry.rect.size[0], U::px(20));
}

#[test]
fn shaper_data_initializes_lazily_only_for_faces_that_shape_glyphs() {
    let mut fonts = Fonts::default();
    fonts.add_opentype(font("radiance-regular")).unwrap();
    fonts.add_opentype(font("radiance-bold")).unwrap();
    assert_eq!(fonts.len(), 2);
    assert_eq!(fonts.shaper_initialized_count(), 0);

    let shared = Arc::new(fonts);
    let mut ui = label("Hello", "font-family:Radiance;font-size:20px;");
    ui.set_fonts(Arc::clone(&shared));
    ui.flush();

    assert_eq!(shared.shaper_initialized_count(), 1);
    assert!(!ui.has_missing_glyphs());
}

/// How high the game (build 7029) makes one line and where in it the text stands, in device pixels.
/// Found by laying the outlines of its fonts over what it shows: the hero page in 1080p and in 4K.
#[test]
fn a_line_is_as_high_and_its_baseline_as_deep_as_in_the_game() {
    // (face, style, 1080p: height, baseline, 4K: height, baseline)
    let measured = [
        (
            "radiance-regular",
            "font-size: 16px; line-height: 20px;",
            [20, 16],
            [40, 32],
        ),
        (
            "radiance-regular",
            "font-size: 18px; line-height: 24px;",
            [24, 19],
            [48, 38],
        ),
        (
            "radiance-regular",
            "font-size: 22px; line-height: 26px;",
            [26, 20],
            [53, 41],
        ),
        ("radiance-regular", "font-size: 16px;", [19, 13], [38, 27]),
        ("radiance-regular", "font-size: 13px;", [15, 11], [31, 22]),
        (
            "reaver-bold",
            "font-size: 17px; line-height: 1.2;",
            [24, 18],
            [49, 37],
        ),
    ];
    for (face, style, at_1080, at_2160) in measured {
        for (screen, [height, baseline]) in [([1920, 1080], at_1080), ([3840, 2160], at_2160)] {
            let mut fonts = Fonts::default();
            fonts.add("Face", 400, false, font(face)).unwrap();
            let mut ui = label("Carry", &format!("font-family: Face; {style}"));
            ui.set_fonts(Arc::new(fonts));
            ui.resize(Viewport::new(screen[0], screen[1]).unwrap());
            ui.flush();
            let row = &ui.panels()[0];
            let line = &row.label.as_ref().unwrap().lines[0];
            let device = |v| ui.viewport().scale(v).raw();
            assert_eq!(
                [device(row.geometry.rect.size[1]), device(line.baseline)],
                [height * 64, baseline * 64],
                "{face} {style} at {screen:?}"
            );
        }
    }
}

/// The biographies of heroes are written with a line break of the file and tabs before each `<br>`.
/// In the game (build 7029) one empty line stands between their paragraphs, not two.
#[test]
fn a_line_break_of_the_file_beside_a_break_is_not_one_of_the_text() {
    let read = |text: &str| {
        let label = Panel {
            kind: "Label".into(),
            attributes: [("text", text), ("html", "true")]
                .map(|(name, value)| Attribute {
                    name: name.into(),
                    value: value.into(),
                })
                .into(),
            ..Panel::default()
        };
        let layout = Layout {
            root: Some(label),
            ..Layout::default()
        };
        let viewport = Viewport::new(1920, 1080).unwrap();
        let mut ui = Ui::new(DocumentId::new(7).unwrap(), viewport, layout, |_| None).unwrap();
        ui.flush();
        ui.panels()[0]
            .text
            .as_deref()
            .unwrap_or_default()
            .to_owned()
    };
    assert_eq!(read("One<br><br>Two"), "One\n\nTwo");
    assert_eq!(read("One\r\n\t\t<br><br>Two"), "One\n\nTwo");
    assert_eq!(read("One<br>\r\n\t<br>Two"), "One\n\nTwo");
    assert_eq!(read("One <br>Two"), "One \nTwo");
    assert_eq!(read("One\nTwo"), "One\nTwo");
}

/// How far down the game (build 7029) puts what follows the headings of the hero page and those of the
/// settings: a line without a `line-height` is a pixel higher than its glyphs, which are a pixel
/// smaller than declared.
#[test]
fn a_heading_takes_as_many_pixels_as_in_the_game() {
    for (face, size, height) in [("radiance-semibold", 19, 23), ("radiance-light", 24, 29)] {
        let mut fonts = Fonts::default();
        fonts.add("Face", 400, false, font(face)).unwrap();
        let mut ui = label("Roles", &format!("font-family: Face; font-size: {size}px;"));
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let taken = ui.panels()[0].geometry.rect.size[1];
        assert_eq!(taken, U::px(height), "{face} at {size}");
    }
}

/// Letters of the lobbies in the game (build 7029), whose sheets tell no `line-height`: in a line of
/// 20 pixels they stand 17 deep, though the font reaches up only 16.98.
#[test]
fn a_line_without_a_height_is_as_high_and_as_deep_as_its_glyphs_reach() {
    for (face, size, height, baseline) in [
        ("radiance-semibold", 16, 19, 13),
        ("radiance-regular", 18, 21, 15),
        ("radiance-regular", 20, 24, 17),
        ("radiance-regular", 22, 26, 18),
        ("radiance-regular", 28, 33, 23),
        ("reaver-semibold", 18, 25, 19),
    ] {
        let mut fonts = Fonts::default();
        fonts.add("Face", 400, false, font(face)).unwrap();
        let mut ui = label("LOBBY", &format!("font-family: Face; font-size: {size}px;"));
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let row = &ui.panels()[0];
        let line = &row.label.as_ref().unwrap().lines[0];
        assert_eq!(
            [row.geometry.rect.size[1], line.baseline],
            [height, baseline].map(U::px),
            "{face} at {size}"
        );
    }
}

/// Labels of build 7029 laid out by the game itself, one for each size and `line-height`: a sheet can
/// give letters more room than they need and never less. Larger letters that take over the lines of
/// smaller ones stay where they stand without them, and do not climb out of the middle of a button.
#[test]
fn a_line_height_lower_than_the_letters_does_not_lift_them() {
    // (face, size, line-height, height, baseline)
    let measured = [
        ("radiance-regular", 18, 16, 21, 15),
        ("radiance-regular", 24, 16, 29, 20),
        ("radiance-regular", 24, 20, 29, 20),
        ("radiance-regular", 28, 20, 33, 23),
        ("radiance-regular", 36, 24, 43, 30),
        ("radiance-regular", 36, 30, 43, 30),
        ("reaver-regular", 24, 20, 34, 26),
        ("reaver-regular", 30, 24, 43, 32),
        // The letters go down as far as such a line takes them, and the box does not follow.
        ("radiance-regular", 18, 20, 21, 16),
        ("radiance-regular", 22, 24, 26, 19),
        ("radiance-regular", 28, 30, 33, 24),
        ("radiance-regular", 36, 40, 43, 32),
        ("reaver-regular", 30, 40, 43, 32),
        // There is more room than the letters need.
        ("radiance-regular", 16, 24, 24, 19),
        ("radiance-regular", 20, 30, 30, 24),
        ("radiance-regular", 24, 30, 30, 24),
        ("radiance-regular", 28, 40, 40, 32),
    ];
    for (face, size, line_height, height, baseline) in measured {
        let mut fonts = Fonts::default();
        fonts.add("Face", 400, false, font(face)).unwrap();
        let style =
            format!("font-family: Face; font-size: {size}px; line-height: {line_height}px;");
        let mut ui = label("HHH", &style);
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let row = &ui.panels()[0];
        let line = &row.label.as_ref().unwrap().lines[0];
        assert_eq!(
            [row.geometry.rect.size[1], line.baseline],
            [height, baseline].map(U::px),
            "{face} at {size} in lines of {line_height}"
        );
    }
}

/// The same in 4K with lines that wrap, as the game lays them out: where the letters of the first three
/// stand and how high the label is. Its box never gets lower than without a `line-height`, while the
/// lines in it do follow each other closer.
#[test]
fn lines_too_low_for_their_letters_close_up_in_a_box_that_stays_as_high() {
    // (size, line-height, height, baselines)
    let measured: [(i32, Option<i32>, i32, &[i32]); 9] = [
        (22, None, 106, &[37, 89]),
        (22, Some(23), 106, &[37, 82]),
        (22, Some(25), 106, &[40, 89]),
        (22, Some(26), 106, &[41, 92]),
        (22, Some(28), 111, &[44, 99]),
        (24, Some(26), 114, &[41, 92]),
        (28, None, 200, &[47, 113, 179]),
        (28, Some(31), 200, &[49, 110, 171]),
        (28, Some(34), 202, &[54, 121, 188]),
    ];
    for (size, line_height, height, baselines) in measured {
        let mut fonts = Fonts::default();
        fonts
            .add("Face", 400, false, font("radiance-regular"))
            .unwrap();
        let line_height = line_height.map(|height| format!("line-height: {height}px;"));
        let line_height = line_height.unwrap_or_default();
        let text = "HHH HHH HHH";
        let style = format!("font-family: Face; font-size: {size}px; width: 124px; {line_height}");
        let mut ui = label(text, &style);
        ui.set_fonts(Arc::new(fonts));
        ui.resize(Viewport::new(3840, 2160).unwrap());
        ui.flush();
        let row = &ui.panels()[0];
        let device = |v| ui.viewport().scale(v).raw() / 64;
        let lines = &row.label.as_ref().unwrap().lines;
        let found: Vec<i32> = lines.iter().map(|line| device(line.baseline)).collect();
        assert_eq!(found, baselines, "letters of {size} {line_height}");
        assert_eq!(
            device(row.geometry.rect.size[1]),
            height,
            "a label of {size} {line_height}"
        );
    }
}

/// Labels of build 7029 with 0, 1, 1.5, 2, 3, 4 and 5 pixels between their letters. The first letter stays
/// where it is, and there is the room of two spacings behind the last one. In a label of 200 pixels that has
/// its text in the middle or at the end nothing is behind it.
#[test]
fn letters_are_spaced_as_in_the_game() {
    const SPACINGS: [f32; 7] = [0.0, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0];
    // (text, size, how wide the labels are, how far from the left the text in the middle starts)
    let measured = [
        (
            "HHH",
            16,
            [33, 37, 39, 41, 45, 49, 53],
            [84, 83, 82, 82, 81, 80, 79],
        ),
        (
            "HHH",
            18,
            [36, 40, 42, 44, 48, 52, 56],
            [82, 81, 81, 80, 79, 78, 77],
        ),
        (
            "HHH",
            20,
            [42, 46, 48, 50, 54, 58, 62],
            [79, 78, 78, 77, 76, 75, 74],
        ),
    ];
    for (text, size, widths, starts) in measured {
        let shown = |rules: &str| {
            let mut fonts = Fonts::default();
            let regular = font("radiance-regular");
            fonts.add("Face", 400, false, regular).unwrap();
            let style = format!("font-family: Face; font-size: {size}px; {rules}");
            let mut ui = label(text, &style);
            ui.set_fonts(Arc::new(fonts));
            ui.flush();
            let row = &ui.panels()[0];
            let [first, .., last] = &row.label.as_ref().unwrap().glyphs[..] else {
                panic!("a label with letters");
            };
            let width = row.geometry.rect.size[0];
            // Every letter is as wide as an H, whose sides are alike.
            (
                width,
                first.origin[0],
                width - last.origin[0] - first.advance,
            )
        };
        for ((spacing, width), start) in SPACINGS.into_iter().zip(widths).zip(starts) {
            let rule = format!("letter-spacing: {spacing}px;");
            let context = format!("{text} of {size} with {spacing}");
            let (fitting, at, _) = shown(&rule);
            assert_eq!((fitting, at), (U::px(width), U::ZERO), "{context}");
            let (_, at, _) = shown(&format!("{rule} width: 200px; text-align: center;"));
            assert_eq!(at, U::px(start), "{context} in the middle");
            let (_, _, behind) = shown(&format!("{rule} width: 200px; text-align: right;"));
            let behind = behind + U::from_raw((spacing * 64.0) as i32);
            assert_eq!(behind, U::ZERO, "{context} at the end");
        }
    }
}

/// Some sheets of the game push letters together, by 0.3 of a pixel in the words about a hero. The label is as
/// wide as the same rule makes it, which is less than its letters, and still has all of them on one line.
#[test]
fn letters_that_are_pushed_together_stay_on_their_line_and_in_the_middle() {
    const TEXT: &str = "HHH HHH HHH HHH";
    let shown = |rules: &str| {
        let mut fonts = Fonts::default();
        fonts
            .add("Face", 400, false, font("radiance-regular"))
            .unwrap();
        let mut ui = label(
            TEXT,
            &format!("font-family: Face; font-size: 20px; {rules}"),
        );
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let row = &ui.panels()[0];
        let label = row.label.as_ref().unwrap();
        let [first, .., last] = &label.glyphs[..] else {
            panic!("a label with letters");
        };
        let ends = [first.origin[0], last.origin[0] + first.advance];
        let letters = (label.lines.len(), label.glyphs.len());
        (letters, row.geometry.rect.size[0], ends)
    };
    let (_, natural, _) = shown("");
    for spacing in [-0.3_f32, -1.0, -2.0] {
        let together = U::from_raw((spacing * 64.0) as i32);
        let length = natural + (0..14).fold(U::ZERO, |sum, _| sum + together);
        for wrapping in ["", "white-space: nowrap;"] {
            let rule = format!("letter-spacing: {spacing}px; {wrapping}");
            let (letters, width, [start, end]) = shown(&rule);
            assert_eq!(letters, (1, TEXT.len()), "one whole line with {rule}");
            assert_eq!(start, U::ZERO, "{rule}");
            assert_eq!(end - together, length, "fourteen gaps with {rule}");
            let off = (width - (length + together + together)).raw();
            assert!(
                (0..64).contains(&off),
                "{width:?} for {length:?} with {rule}"
            );
            let (letters, _, [start, end]) =
                shown(&format!("{rule} width: 400px; text-align: center;"));
            assert_eq!(
                letters,
                (1, TEXT.len()),
                "one whole line in the middle with {rule}"
            );
            let behind = U::px(400) - (end - together);
            let off = (start - behind).raw().abs();
            assert!(
                off <= 64,
                "{start:?} before and {behind:?} behind with {rule}"
            );
        }
    }
}

/// Where the game (build 7029) starts letters in the middle of something with an odd number of pixels
/// left: the half of one is dropped above them, and is one more on their left. Between two pixels the
/// letters would be soft.
#[test]
fn a_label_in_the_middle_starts_on_a_whole_device_pixel_up_and_to_the_right_of_the_half() {
    let cases = [
        ("CANCEL", "radiance-semibold", 16, 26, 0, 3),
        ("SUBMIT", "radiance-regular", 18, 32, 2, 6),
        ("JOIN", "radiance-regular", 20, 41, 4, 10),
        ("HEROES", "reaver-semibold", 18, 60, 1, 18),
    ];
    for (text, face, size, room, margin, start) in cases {
        for screen in [[1920, 1080], [3840, 2160]] {
            let mut fonts = Fonts::default();
            fonts.add("Face", 400, false, font(face)).unwrap();
            let style = format!(
                "font-family: Face; font-size: {size}px; align: center center; margin-top: {margin}px;"
            );
            let mut ui = document(Panel {
                kind: "Panel".into(),
                attributes: vec![attribute(
                    "style",
                    &format!("width: 201px; height: {room}px;"),
                )],
                children: vec![label_panel(text, &style)],
                ..Panel::default()
            });
            ui.set_fonts(Arc::new(fonts));
            ui.resize(Viewport::new(screen[0], screen[1]).unwrap());
            ui.flush();
            let top = ui.panels()[1].geometry.rect.origin[1];
            let device = ui.viewport().scale(top).raw();
            assert_eq!(device % 64, 0, "{text} at {screen:?}");
            if screen[1] == 1080 {
                assert_eq!(device / 64, start, "{text}");
                let label = ui.panels()[1].geometry.rect;
                let [left, room] = [label.origin[0], U::px(201) - label.size[0]].map(U::raw);
                assert_eq!(left, (room / 64 + 1) / 2 * 64, "{text} in {room}");
            }
        }
    }
}

/// Where the last letter of a line starts in the game (build 7029), in pixels from the first. These
/// are lines of a biography in 1080p, where each letter takes a whole number of pixels: with exact
/// advances the letters would be 345.3 and 349.9 pixels in.
#[test]
fn every_letter_takes_whole_device_pixels_as_in_the_game() {
    for (line, last) in [
        ("As a grunt in the Army of Red Mist, Mogul Khan", 348),
        ("set his sights on the rank of Red Mist General. In", 354),
    ] {
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        let mut ui = label(line, "font-family: Radiance; font-size: 18px;");
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let glyphs = &ui.panels()[0].label.as_ref().unwrap().glyphs;
        assert_eq!(glyphs.last().unwrap().origin[0], U::px(last), "{line}");
    }
}

/// The lines of a paragraph follow each other as those of the biography on the hero page do: every
/// 23 pixels in 1080p and every 47 in 4K, with a `line-height` of 24. The box ends with the last of
/// them: what follows eighteen such lines stands 17 pixels higher than eighteen times 24.
#[test]
fn lines_of_a_paragraph_follow_each_other_as_in_the_game() {
    for (screen, pitch) in [([1920, 1080], 23), ([3840, 2160], 47)] {
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        let mut ui = label(
            "one\ntwo\nthree\nfour",
            "font-family: Radiance; font-size: 18px; line-height: 24px;",
        );
        ui.set_fonts(Arc::new(fonts));
        ui.resize(Viewport::new(screen[0], screen[1]).unwrap());
        ui.flush();
        let row = &ui.panels()[0];
        let lines = &row.label.as_ref().unwrap().lines;
        let device = |v| ui.viewport().scale(v).raw();
        let steps = lines
            .array_windows()
            .map(|[a, b]| device(b.baseline) - device(a.baseline));
        assert_eq!(steps.collect::<Vec<_>>(), [pitch * 64; 3], "at {screen:?}");
        let height = device(row.geometry.rect.size[1]);
        assert_eq!(
            height,
            3 * pitch * 64 + ui.viewport().scale(U::px(24)).raw(),
            "at {screen:?}"
        );
    }
}

/// How high Dota (build 7029) makes labels of 14 px without a `line-height`, in lines of 16 pixels:
/// those that tell of an upgrade in the window to choose one from, and in tooltips. Where the last
/// paragraph takes more than one line there is one more pixel under it. An earlier one adds nothing.
#[test]
fn a_label_that_ends_in_a_wrapped_paragraph_has_a_pixel_more_below_it() {
    const WRAPS: &str = "Creates a Cataclysm when Sun Strike is double tapped.";
    let height = |text: &str, line_height: &str| {
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        let style = "font-family: Radiance; font-size: 14px; width: 232px;";
        let mut ui = label(text, &format!("{style} {line_height}"));
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let row = &ui.panels()[0];
        let lines = row.label.as_ref().unwrap().lines.len();
        (lines, row.geometry.rect.size[1].raw() / 64)
    };
    let two = format!("one\n{WRAPS}");
    let wraps_first = format!("{WRAPS}\none");
    for (text, wanted) in [
        ("one", (1, 17)),
        ("one\ntwo", (2, 33)),
        (WRAPS, (2, 34)),
        (&two, (3, 50)),
        (&wraps_first, (3, 49)),
    ] {
        assert_eq!(height(text, ""), wanted, "{text:?}");
    }
    // Eighteen lines of a biography, whose sheet tells their height, have nothing more below them.
    assert_eq!(height(WRAPS, "line-height: 24px;"), (2, 47));
}

/// How small a text is made depends on the height of its box as well as on its width.
#[test]
fn a_text_gets_smaller_when_its_box_gets_lower_and_larger_again_with_it() {
    use heatel::panorama::{StyleInclude, parse_css};
    let css = "Panel { width: 200px; height: 40px; } Panel.Low { height: 12px; }
        Label { height: 100%; font-family: Radiance; font-size: 16px; text-overflow: shrink; }";
    let size = |steps: &[bool]| {
        let layout = Layout {
            root: Some(Panel {
                kind: "Panel".into(),
                children: vec![label_panel("UPGRADE", "")],
                ..Panel::default()
            }),
            styles: vec![StyleInclude {
                path: "example.css".into(),
            }],
            ..Layout::default()
        };
        let viewport = Viewport::new(1920, 1080).unwrap();
        let sheet = |_: &str| Ok(parse_css(css).unwrap());
        let mut ui = Ui::from_styles(DocumentId::new(6).unwrap(), viewport, layout, sheet).unwrap();
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        ui.set_fonts(Arc::new(fonts));
        let low = ui.class("Low").unwrap();
        for &is_low in steps {
            ui.set_class(ui.root(), &low, is_low).unwrap();
            ui.flush();
        }
        ui.panels()[1].label.as_ref().unwrap().em[1]
    };
    let [high, low] = [size(&[false]), size(&[true])];
    assert!(low < high, "{low:?} {high:?}");
    assert_eq!(size(&[false, true]), low, "it was high before");
    assert_eq!(size(&[true, false]), high, "it was low before");
}

/// The size of the letters of `text` and of the text itself, in a box this wide and high.
fn set_in([width, height]: [i32; 2], text: &str, style: &str) -> ([U; 2], [U; 2]) {
    let mut root = Panel {
        kind: "Panel".into(),
        attributes: vec![attribute(
            "style",
            &format!("width: {width}px; height: {height}px;"),
        )],
        ..Panel::default()
    };
    let style = format!("height: 100%; font-family: Radiance; {style}");
    root.children = vec![label_panel(text, &style)];
    let mut ui = document(root);
    let mut fonts = Fonts::default();
    fonts.add_opentype(font("radiance-regular")).unwrap();
    ui.set_fonts(Arc::new(fonts));
    ui.flush();
    let label = ui.panels()[1].label.as_ref().unwrap();
    (label.em, label.size)
}

#[test]
fn a_text_in_a_small_box_is_as_large_as_it_can_be_there() {
    let text = "UPGRADE THE COURIER";
    let long = "Upgrade the courier to let it fly over trees and cliffs";
    for room in [[60, 12], [200, 40], [300, 90]] {
        for (text, size) in [text, long]
            .iter()
            .flat_map(|text| [40, 77, 900].map(|size| (text, size)))
        {
            let shrinking = format!("font-size: {size}px; text-overflow: shrink;");
            let ([_, em], _) = set_in(room, text, &shrinking);
            assert!(em < U::px(size), "{size} for {text} in {room:?} is {em:?}");
            let is_whole = |em: U| {
                let style = format!("font-size: {}px;", em.raw() / U::px(1).raw());
                let (_, size) = set_in(room, text, &style);
                (0..2).all(|axis| size[axis] <= U::px(room[axis]))
            };
            let sizes = [is_whole(em), is_whole(em + U::px(1))];
            assert_eq!(sizes, [true, false], "{em:?} for {size} in {room:?}");
        }
    }
}

#[test]
fn letters_that_are_drawn_wider_stay_as_much_wider_when_they_get_smaller() {
    for shrink in ["", "text-overflow: shrink;"] {
        let style = format!("font-size: 40px; ui-scale-x: 200%; {shrink}");
        let ([wide, high], _) = set_in([120, 30], "UPGRADE", &style);
        assert_eq!(wide, high + high, "{style}");
        assert_eq!(high < U::px(40), !shrink.is_empty(), "{style}");
    }
}

/// The description of an ability has `paragraph-spacing: 12px`. In the game (build 7029) the lines on
/// both sides of a `<br>` are 18 pixels apart as any others, and an empty line adds 14 pixels.
#[test]
fn the_spacing_of_paragraphs_is_how_large_an_empty_line_between_them_is() {
    for (text, step) in [("one\ntwo", 18), ("one\n\ntwo", 32), ("one\n\n\ntwo", 46)] {
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        let mut ui = label(
            text,
            "font-family: Radiance; font-size: 16px; paragraph-spacing: 12px;",
        );
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let lines = &ui.panels()[0].label.as_ref().unwrap().lines;
        let [first, last] = [lines.first(), lines.last()].map(|line| line.unwrap().baseline);
        assert_eq!(last - first, U::px(step), "{text:?}");
    }
}

/// A bold word reaches a pixel higher than the text around it in 1080p, and pushes its line down by
/// that pixel. In 4K both round to the same height. Baselines of the summary of a hero in the game.
#[test]
fn a_line_with_bold_words_stands_as_deep_as_in_the_game() {
    let html = |text: &str| Panel {
        attributes: [("text", text), ("html", "true")]
            .map(|(name, value)| Attribute {
                name: name.into(),
                value: value.into(),
            })
            .into(),
        ..Panel::default()
    };
    for (screen, steps) in [
        ([1920, 1080], [25, 26, 26, 26, 25, 25]),
        ([3840, 2160], [51; 6]),
    ] {
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        fonts.add_opentype(font("radiance-bold")).unwrap();
        let mut panel = html("a<br/>a<br/><b>a</b> a<br/>a <b>a</b><br/>a <b>a</b><br/>a<br/>a");
        panel.kind = "Label".into();
        panel.attributes.push(Attribute {
            name: "style".into(),
            value: "font-family: Radiance; font-size: 22px; line-height: 26px;".into(),
        });
        let layout = Layout {
            root: Some(panel),
            ..Layout::default()
        };
        let viewport = Viewport::new(screen[0], screen[1]).unwrap();
        let mut ui = Ui::new(DocumentId::new(2).unwrap(), viewport, layout, |_| None).unwrap();
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let lines = &ui.panels()[0].label.as_ref().unwrap().lines;
        let device = |v| ui.viewport().scale(v).raw();
        let found = lines
            .array_windows()
            .map(|[a, b]| device(b.baseline) - device(a.baseline));
        assert_eq!(
            found.collect::<Vec<_>>(),
            steps.map(|step| step * 64),
            "at {screen:?}"
        );
    }
}

/// Lines of a biography break in a column of 380 pixels where they do in the game (build 7029), and
/// so also before a last word that would just fit without the space after it.
#[test]
fn a_line_has_room_for_its_last_word_and_the_space_after_it() {
    for [line, next] in [
        [
            "by the fact that he never hesitated to decapitate",
            "a superior.",
        ],
        [
            "many had died in battle, but a significant number",
            "had also",
        ],
        [
            "matters not a whit to Axe, who knows that a one-",
            "man army",
        ],
    ] {
        let mut fonts = Fonts::default();
        fonts.add_opentype(font("radiance-regular")).unwrap();
        let style = "font-family: Radiance; font-size: 18px; width: 380px;";
        let glue = if line.ends_with('-') { "" } else { " " };
        let mut ui = label(&format!("{line}{glue}{next}"), style);
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        let shaped = ui.panels()[0].label.as_ref().unwrap();
        let second = &shaped.glyphs[shaped.lines[1].glyphs.clone()][0];
        assert_eq!(second.cluster as usize, line.len() + glue.len(), "{line}");
    }
}

/// Sheets of the game name the tags of a text as they name panels: `Label.Active h1` is what gives
/// the heading of an active item its colour.
#[test]
fn tags_in_a_text_have_the_style_that_the_sheet_gives_them() {
    use heatel::panorama::{StyleInclude, parse_css};
    let attributes = [
        ("html", "true"),
        ("text", "<h1>Active</h1>Blinks <b>1200</b> away"),
    ];
    let xml = Layout {
        root: Some(Panel {
            kind: "Label".into(),
            classes: vec!["Active".into()],
            attributes: attributes
                .map(|(name, value)| Attribute {
                    name: name.into(),
                    value: value.into(),
                })
                .into(),
            ..Panel::default()
        }),
        styles: vec![StyleInclude {
            path: "example.css".into(),
        }],
        ..Layout::default()
    };
    let css = "Label { color: #7a80a7; } h1 { color: #91a0b4; } Label.Active h1 { color: #b0b0ff; }
        b { font-weight: normal; }";
    let document = DocumentId::new(6).unwrap();
    let viewport = Viewport::new(1920, 1080).unwrap();
    let mut ui = Ui::from_styles(document, viewport, xml, |_| Ok(parse_css(css).unwrap())).unwrap();
    ui.flush();
    let label = &ui.panels()[0];
    let text = label.text.as_deref().unwrap();
    let runs = label.runs.iter();
    let styled = runs.map(|run| (&text[run.bytes.clone()], run.style.color, run.style.weight));
    let body = [122, 128, 167, 255];
    assert_eq!(
        styled
            .filter(|(text, ..)| !text.trim().is_empty())
            .collect::<Vec<_>>(),
        [("Active", [176, 176, 255, 255], 700), ("1200", body, 400)]
    );
}

/// `{d:}` is how the game writes a vision of 1,800, and `{d:r:}` one of 1800.
#[test]
fn a_number_has_its_thousands_apart_unless_it_is_asked_for_raw() {
    for (pattern, shown) in [
        ("{d:n}", "1,234,567"),
        ("{d:r:n}", "1234567"),
        ("{i:n}", "1234567"),
    ] {
        let mut ui = label(pattern, "font-size: 18px;");
        ui.set_integer(&ui.integer_var(ui.root(), "n").unwrap(), 1_234_567)
            .unwrap();
        ui.flush();
        assert_eq!(ui.panels()[0].text.as_deref(), Some(shown), "{pattern}");
    }
}

/// Texts in the font of the numbers, which has no letters, as the Pango that comes with the game lays
/// them out at 18 pixels in its three weights: how wide they are, and how high. A space is of the
/// face of what stands before it, or after it at the start, and letters of the other face make the
/// line higher.
#[test]
fn numbers_among_words_are_as_wide_and_as_high_as_in_the_game() {
    const WEIGHTS: [u16; 3] = [400, 600, 700];
    let measured = [
        ("Channeling 1.8s", [122, 124, 124], 22),
        ("2.5s / 12.0s", [81, 86, 86], 22),
        ("106 \u{2212}74", [64, 69, 69], 22),
        ("106 +276", [73, 79, 79], 22),
        ("Level 12", [61, 65, 65], 20),
        ("1 234 567", [83, 90, 90], 20),
        ("15 / 30 / 45", [94, 100, 100], 22),
        ("+ 5", [22, 23, 23], 22),
        (" 7 a", [38, 39, 39], 20),
        ("Cooldown: 12.5", [117, 122, 122], 22),
    ];
    // The light face alone has the signs, and the game takes them from there for each weight.
    let mut fonts = Fonts::default();
    for family in ["radiancem", "radiance"] {
        for weight in ["regular", "light", "semibold", "bold"] {
            let face = font(&format!("{family}-{weight}"));
            fonts.add_opentype(face).unwrap();
        }
    }
    let fonts = Arc::new(fonts);
    let mut wrong = Vec::new();
    for (text, widths, height) in measured {
        for (weight, width) in WEIGHTS.into_iter().zip(widths) {
            let style = format!(
                "font-family: RadianceM, Radiance; font-size: 18px; font-weight: {weight};"
            );
            let mut ui = label(text, &style);
            ui.set_fonts(Arc::clone(&fonts));
            ui.flush();
            let row = &ui.panels()[0];
            let line = &row.label.as_ref().unwrap().lines[0];
            let [across, down] = row.geometry.rect.size;
            let seen = [across, down, line.baseline].map(|length| length.raw() / 64);
            // A label is a pixel higher than what Pango lays out in it.
            let wanted = [width, height + 1, 15];
            if seen != wanted {
                wrong.push((text, weight, seen, wanted));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
