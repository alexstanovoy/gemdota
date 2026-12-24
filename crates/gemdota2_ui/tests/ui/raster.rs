use gemdota2_ui::{DocumentId, Fonts, LayoutUnit as U, Rect, Ui, Viewport};
use heatel::{
    DirSource, Vpk,
    panorama::{Attribute, Layout, Panel},
};

fn label(font: &str, text: &str) -> Ui {
    let dir = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let bytes = if font.ends_with(".ttf") {
        let core = DirSource::new(dir.join("../core"));
        Vpk::open(&core, "pak01_dir.vpk")
            .unwrap()
            .read_file(&core, &format!("vgui/fonts/{font}"))
            .unwrap()
    } else {
        std::fs::read(dir.join("panorama/fonts").join(font)).unwrap()
    };
    let mut faces = Fonts::default();
    faces.add_opentype(bytes.into()).unwrap();
    let xml = Layout {
        root: Some(Panel {
            kind: "Label".into(),
            attributes: vec![
                Attribute {
                    name: "text".into(),
                    value: text.into(),
                },
                Attribute {
                    name: "style".into(),
                    value: "font-size:32px;".into(),
                },
            ],
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let mut ui = Ui::new(
        DocumentId::new(5).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        xml,
        |_| None,
    )
    .unwrap();
    ui.set_fonts(faces.into());
    ui.flush();
    ui
}

#[test]
fn truetype_stem_has_exact_font_bounds_and_fractional_edge_coverage() {
    // Installed arial.ttf head 2048 units/em, hhea ascent 1854. Declared as 32px and
    // drawn at 31, one font unit equals 31/32 of a layout subpixel. cmap I=44, hmtx=569 is 8.61
    // pixels and takes nine,
    // glyf is a single rectangle [191,0,385,1466] in y-up font space.
    // The baseline is below every pixel that they reach into, ceil(31 * 1854 / 2048) = 29.
    let ui = label("arial.ttf", "I ");
    let row = &ui.panels()[0];
    let run = row.label.as_ref().unwrap();
    let stem = run.glyphs[0];
    assert_eq!(stem.glyph, 44);
    assert_eq!(stem.advance, U::px(9));
    assert_eq!(
        row.text_box(),
        Some(Rect {
            origin: [185, 29 * 64 - 1420].map(U::from_raw),
            size: [188, 1420].map(U::from_raw)
        })
    );
    assert_eq!(run.glyphs[1].ink, None);
    let key = stem.raster_key(ui.viewport()).unwrap();
    let mask = ui.fonts().rasterize(key).unwrap();
    // At 31px the stem covers x from 2.89 to 5.83 and 22.19 rows.
    assert_eq!(mask.bearing, [2, -23]);
    assert_eq!(mask.size, [4, 23]);
    assert_eq!(mask.alpha.len(), 92);
    assert_eq!(&mask.alpha[..4], &[5, 48, 48, 40]);
    for row in mask.alpha[4..].as_chunks::<4>().0 {
        assert_eq!(row, &[28, 255, 255, 211]);
    }
    assert!(run.glyphs[1].raster_key(ui.viewport()).is_none());
    let high = ui
        .fonts()
        .rasterize(stem.raster_key(Viewport::new(3840, 2160).unwrap()).unwrap())
        .unwrap();
    assert_eq!(high.size, [7, 45]);
}

#[test]
fn cff_and_truetype_curves_keep_the_counter_and_repeat_exactly() {
    for font in ["radiance-regular.otf", "arial.ttf"] {
        let ui = label(font, "O");
        let glyph = ui.panels()[0].label.as_ref().unwrap().glyphs[0];
        let key = glyph.raster_key(ui.viewport()).unwrap();
        let mask = ui.fonts().rasterize(key).unwrap();
        let [w, h] = mask.size.map(|v| v as usize);
        assert_eq!(mask.alpha[(h / 2) * w + w / 2], 0);
        assert!(mask.alpha.contains(&255));
        assert_eq!(ui.fonts().rasterize(key).unwrap(), mask);
    }
}

#[test]
fn every_stock_uifont_member_is_bounded_and_a_failed_import_is_atomic() {
    use gemdota2_ui::{Error, UiFontPackage};
    let dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap()).join("panorama/fonts");
    let mut count = 0;
    for (name, expected) in [
        ("broadcast", 1),
        ("dota_trajan", 1),
        ("nexon", 1),
        ("pw_body", 1),
        ("pw_title", 1),
        ("thai", 4),
    ] {
        let bytes = std::fs::read(dir.join(format!("{name}.uifont"))).unwrap();
        let package = UiFontPackage::parse(&bytes).unwrap();
        assert_eq!(package.members().len(), expected);
        count += expected;
        assert!(matches!(
            UiFontPackage::parse(&bytes[..bytes.len() - 1]),
            Err(Error::Font("truncated uifont field"))
        ));
        if expected > 1 {
            // Exercise the asset-provider boundary with an installed OpenType face.
            // The test does not claim to open the encrypted Thai bodies.
            let font = std::fs::read(dir.join("radiance-regular.otf")).unwrap();
            let mut message = vec![10, 1, b'R', 18];
            let mut len = font.len();
            while len >= 128 {
                message.push((len as u8) | 128);
                len >>= 7;
            }
            message.push(len as u8);
            message.extend_from_slice(&font);
            let mut fonts = Fonts::default();
            let mut first = true;
            let result = package.register(&mut fonts, |_| {
                if std::mem::take(&mut first) {
                    Ok(message.clone())
                } else {
                    Err(Error::Font("unavailable member"))
                }
            });
            assert!(matches!(result, Err(Error::Font("unavailable member"))));
            assert!(fonts.is_empty());
            let imported = package
                .register(&mut fonts, |_| Ok(message.clone()))
                .unwrap();
            assert_eq!(fonts.bytes(imported[3].id), Some(font.as_slice()));
        }
    }
    assert_eq!(count, 9);
}
