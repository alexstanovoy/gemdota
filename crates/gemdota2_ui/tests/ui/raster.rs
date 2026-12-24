use gemdota2_ui::{
    DocumentId, Fonts, GlyphMask, LayoutUnit as U, Rect, Ui, Viewport, draw::Source,
};
use heatel::{
    DirSource, Vpk,
    panorama::{Attribute, Layout, Panel},
};

fn label(font: &str, text: &str) -> Ui {
    label_with(font, text, "font-size:32px;")
}

fn label_with(font: &str, text: &str, style: &str) -> Ui {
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
                    value: style.into(),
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

/// The tag of an upgrade is 12 px high, and its word would need 18: the game writes it smaller.
#[test]
fn a_text_that_is_too_high_for_its_label_gets_smaller_too() {
    let em = |style: &str| {
        let ui = label_with("radiance-regular.otf", "UPGRADE", style);
        ui.panels()[0].label.as_ref().unwrap().em[1].raw()
    };
    let whole = em("font-size:16px; text-overflow:shrink;");
    let low = em("font-size:16px; height:12px; text-overflow:shrink;");
    let clipped = em("font-size:16px; height:12px; text-overflow:clip;");
    assert_eq!(whole, clipped);
    assert!(low < whole && 2 * low > whole, "{low:?} {whole:?}");
}

/// The masks of a letter and of its shadow, and how opaque the shadow is.
fn with_shadow(shadow: &str) -> (GlyphMask, GlyphMask, u8) {
    let style = format!("font-size:32px; text-shadow: {shadow};");
    let list = label_with("radiance-regular.otf", "O", &style).draw_list();
    let mask = |index: usize| {
        let quad = &list.quads()[index];
        let Source::Glyph { key, .. } = quad.source else {
            panic!("a letter");
        };
        (list.fonts().rasterize(key).unwrap(), quad.tint[3])
    };
    let [(shadow, opacity), (letter, _)] = [0, 1].map(mask);
    (letter, shadow, opacity)
}

/// How much there is of a mask, and how far it spreads from its middle: the variance of its rows.
fn spread(mask: &GlyphMask) -> (f64, f64) {
    let rows = mask.alpha.chunks_exact(mask.size[0] as usize);
    let rows: Vec<f64> = rows
        .map(|row| row.iter().map(|&cover| f64::from(cover)).sum())
        .collect();
    let total: f64 = rows.iter().sum();
    let mean = |of: &dyn Fn(f64) -> f64| {
        let parts = rows.iter().enumerate();
        parts
            .map(|(row, cover)| cover * of(row as f64))
            .sum::<f64>()
            / total
    };
    let middle = mean(&|row| row);
    (total, mean(&|row| (row - middle) * (row - middle)))
}

/// The glow of the level numbers in the talent tree of build 7029, of which a blur of 3 px has a
/// deviation of 2 px.
#[test]
fn a_shadow_is_the_letter_blurred_and_nothing_is_lost_of_it() {
    let (letter, shadow, opacity) = with_shadow("0px 0px 3px 1.0 #ff0000");
    let [(before, narrow), (after, wide)] = [spread(&letter), spread(&shadow)];
    assert!((after / before - 1.0).abs() < 0.02, "{before} {after}");
    let deviation = (wide - narrow).sqrt();
    assert!((deviation - 2.0).abs() < 0.2, "{deviation}");
    assert_eq!(opacity, 255);
    let middle = |mask: &GlyphMask| {
        let sides = [0, 1].map(|axis| 2 * mask.bearing[axis] + mask.size[axis] as i32);
        sides.map(|side| f64::from(side) / 2.0)
    };
    assert_eq!(middle(&letter), middle(&shadow));
}

#[test]
fn a_shadow_is_as_strong_as_the_root_of_its_alpha_times_its_strength() {
    let (_, plain, _) = with_shadow("0px 0px 3px 1.0 #ff0000");
    // The root of 0x40 / 255 is a half.
    let (_, faint, opacity) = with_shadow("0px 0px 3px 1.0 #ff000040");
    assert_eq!((faint, opacity), (plain.clone(), 128));
    let (_, strong, opacity) = with_shadow("0px 0px 3px 4.0 #ff000040");
    assert_eq!(opacity, 255);
    for (one, two) in plain.alpha.iter().zip(&strong.alpha) {
        let wanted = (2 * u32::from(*one)).min(255);
        assert!(u32::from(*two).abs_diff(wanted) <= 1, "{one} {two}");
    }
}

#[test]
fn a_shadow_that_is_not_blurred_is_the_letter_itself() {
    let (letter, shadow, opacity) = with_shadow("1px 1px 0px 1.0 #000000");
    assert_eq!((shadow, opacity), (letter, 255));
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
