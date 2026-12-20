use gemdota2_ui::{DocumentId, Fonts, LayoutUnit as U, Rect, Ui, Viewport, Work};
use heatel::panorama::{Attribute, Layout, Panel};
use std::{path::PathBuf, sync::Arc};

fn font(stem: &str) -> Arc<[u8]> {
    let root = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    std::fs::read(root.join("panorama/fonts").join(format!("{stem}.otf")))
        .unwrap()
        .into()
}

fn label(text: &str, style: &str) -> Ui {
    let label = Panel {
        kind: "Label".into(),
        attributes: vec![
            Attribute {
                name: "style".into(),
                value: style.into(),
            },
            Attribute {
                name: "text".into(),
                value: text.into(),
            },
        ],
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(label),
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
    // advance 547. Two digits at 20px occupy 2 * round(547 * 1280 / 1000).
    assert_eq!(row.geometry.rect, Rect::px(0, 0, 23, 48));
    let run = row.label.as_ref().unwrap();
    assert_eq!(run.lines.len(), 2);
    assert_eq!(run.lines[1].width, U::from_raw(1400));
    let glyphs = run
        .glyphs
        .iter()
        .map(|g| (g.font, g.glyph, g.cluster, g.advance.raw()))
        .collect::<Vec<_>>();
    assert_eq!(
        glyphs,
        [
            (mono, 1, 0, 700),
            (mono, 2, 1, 700),
            (mono, 3, 3, 700),
            (mono, 4, 4, 700)
        ]
    );
    for _ in 0..300 {
        assert_eq!(ui.flush(), Work::default());
    }
    ui.resize(Viewport::new(3840, 2160).unwrap());
    assert_eq!(ui.flush().shaped, 0);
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
    assert_eq!(label.lines[0].width, U::from_raw(1400));
    assert_eq!(
        label.glyphs.iter().map(|g| g.glyph).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(label.missing, 0);
}

#[test]
fn inline_markup_uses_the_same_cascade_and_keeps_user_content_literal() {
    use gemdota2_ui::{PlayerText, UiText};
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
    assert_eq!(glyph.em, [U::px(24); 2]);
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
    assert_eq!(ui.panels()[0].geometry.rect.size[0], U::from_raw(700));
    ui.set_integer(&n, 10).unwrap();
    ui.flush();
    assert_eq!(ui.panels()[0].geometry.rect.size[0], U::from_raw(1400));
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
