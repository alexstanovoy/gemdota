use gemdota2_client::hud::{OffscreenAvailability, UiSurface};
use gemdota2_ui::{DocumentId, Fonts, Ui, Viewport};
use heatel::panorama::{Attribute, Layout, Panel as XmlPanel, StyleInclude};
use std::{collections::BTreeMap, sync::Arc};

/// Build a self-contained minimal TrueType font mapping `'A'..='Z'` to 26 distinct
/// 800×800 UPM solid-square glyphs so `UiSurface` glyph-atlas overflow and modal-thrash
/// tests run deterministically with zero external font files.
fn minimal_test_ttf() -> Vec<u8> {
    const N_GLYPHS: u16 = 27; // .notdef + 'A'..='Z'
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5_u32.to_be_bytes());
    head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
    head[40..42].copy_from_slice(&800_i16.to_be_bytes());
    head[42..44].copy_from_slice(&800_i16.to_be_bytes());
    head[50..52].copy_from_slice(&1_i16.to_be_bytes()); // long loca

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800_i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200_i16).to_be_bytes());
    hhea[10..12].copy_from_slice(&900_u16.to_be_bytes());
    hhea[34..36].copy_from_slice(&N_GLYPHS.to_be_bytes());

    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&N_GLYPHS.to_be_bytes());
    maxp[6..8].copy_from_slice(&4_u16.to_be_bytes());
    maxp[8..10].copy_from_slice(&1_u16.to_be_bytes());

    let mut hmtx = Vec::with_capacity(usize::from(N_GLYPHS) * 4);
    for _ in 0..N_GLYPHS {
        hmtx.extend_from_slice(&900_u16.to_be_bytes());
        hmtx.extend_from_slice(&0_i16.to_be_bytes());
    }

    // One simple 4-point square contour `[0,0]..[800,800]` (28 bytes per glyph).
    let mut rect_glyph = Vec::with_capacity(28);
    rect_glyph.extend_from_slice(&1_i16.to_be_bytes());
    rect_glyph.extend_from_slice(&0_i16.to_be_bytes());
    rect_glyph.extend_from_slice(&0_i16.to_be_bytes());
    rect_glyph.extend_from_slice(&800_i16.to_be_bytes());
    rect_glyph.extend_from_slice(&800_i16.to_be_bytes());
    rect_glyph.extend_from_slice(&3_u16.to_be_bytes());
    rect_glyph.extend_from_slice(&0_u16.to_be_bytes());
    rect_glyph.extend_from_slice(&[0x01, 0x01, 0x01, 0x01]);
    for dx in [0_i16, 800, 0, -800] {
        rect_glyph.extend_from_slice(&dx.to_be_bytes());
    }
    for dy in [0_i16, 0, 800, 0] {
        rect_glyph.extend_from_slice(&dy.to_be_bytes());
    }
    while !rect_glyph.len().is_multiple_of(4) {
        rect_glyph.push(0);
    }
    let mut glyf = Vec::with_capacity(usize::from(N_GLYPHS) * rect_glyph.len());
    let mut loca = Vec::with_capacity((usize::from(N_GLYPHS) + 1) * 4);
    for i in 0..=usize::from(N_GLYPHS) {
        loca.extend_from_slice(&((i * rect_glyph.len()) as u32).to_be_bytes());
        if i < usize::from(N_GLYPHS) {
            glyf.extend_from_slice(&rect_glyph);
        }
    }

    let mut cmap = Vec::new();
    cmap.extend_from_slice(&0_u16.to_be_bytes());
    cmap.extend_from_slice(&1_u16.to_be_bytes());
    cmap.extend_from_slice(&3_u16.to_be_bytes());
    cmap.extend_from_slice(&1_u16.to_be_bytes());
    cmap.extend_from_slice(&12_u32.to_be_bytes());
    for word in [
        4_u16,
        32,
        0,
        4,
        4,
        1,
        0,
        0x005A,
        0xFFFF,
        0,
        0x0041,
        0xFFFF,
        (-0x40_i16) as u16,
        1,
        0,
        0,
    ] {
        cmap.extend_from_slice(&word.to_be_bytes());
    }

    let fam_utf16: Vec<u8> = "Test".encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut name = Vec::new();
    name.extend_from_slice(&0_u16.to_be_bytes());
    name.extend_from_slice(&2_u16.to_be_bytes());
    name.extend_from_slice(&(6_u16 + 2 * 12).to_be_bytes());
    for name_id in [1_u16, 4_u16] {
        name.extend_from_slice(&3_u16.to_be_bytes());
        name.extend_from_slice(&1_u16.to_be_bytes());
        name.extend_from_slice(&0x0409_u16.to_be_bytes());
        name.extend_from_slice(&name_id.to_be_bytes());
        name.extend_from_slice(&(fam_utf16.len() as u16).to_be_bytes());
        name.extend_from_slice(&0_u16.to_be_bytes());
    }
    name.extend_from_slice(&fam_utf16);

    let mut os2 = vec![0u8; 78];
    os2[0..2].copy_from_slice(&1_u16.to_be_bytes());
    os2[4..6].copy_from_slice(&400_u16.to_be_bytes());
    os2[6..8].copy_from_slice(&5_u16.to_be_bytes());
    os2[62..64].copy_from_slice(&0x0040_u16.to_be_bytes());
    os2[68..70].copy_from_slice(&800_i16.to_be_bytes());
    os2[70..72].copy_from_slice(&(-200_i16).to_be_bytes());
    os2[74..76].copy_from_slice(&800_u16.to_be_bytes());
    os2[76..78].copy_from_slice(&200_u16.to_be_bytes());

    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0003_0000_u32.to_be_bytes());

    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"OS/2", os2),
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name),
        (b"post", post),
    ];
    tables.sort_by_key(|(tag, _)| *tag);
    let num = tables.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
    out.extend_from_slice(&num.to_be_bytes());
    out.extend_from_slice(&128_u16.to_be_bytes());
    out.extend_from_slice(&3_u16.to_be_bytes());
    out.extend_from_slice(&(num * 16 - 128).to_be_bytes());
    let mut offset = 12 + tables.len() * 16;
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&0_u32.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in tables {
        out.extend_from_slice(&data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    out
}

fn dense_text_ui(viewport: [i32; 2], sizes: &[u32]) -> Ui {
    let mut css = String::from("#Root { width: 100%; height: 100%; flow-children: down; }\n");
    let mut children = Vec::with_capacity(sizes.len());
    let sample = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    for (i, &px) in sizes.iter().enumerate() {
        css.push_str(&format!(
            "#L{i} {{ font-family: Test; font-size: {px}px; color: #ffffffff; }}\n"
        ));
        children.push(XmlPanel {
            kind: "Label".into(),
            id: Some(format!("L{i}")),
            attributes: vec![Attribute {
                name: "text".into(),
                value: sample.into(),
            }],
            ..XmlPanel::default()
        });
    }
    let layout = Layout {
        styles: vec![StyleInclude {
            path: "glyph_test.css".into(),
        }],
        root: Some(XmlPanel {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children,
            ..XmlPanel::default()
        }),
        ..Layout::default()
    };
    let sheet = heatel::panorama::parse_css(&css).expect("parse synthetic css");
    let vp = Viewport::new(viewport[0], viewport[1]).expect("viewport");
    let mut ui = Ui::from_styles(DocumentId::new(1).expect("doc id"), vp, layout, |_| {
        Ok(sheet.clone())
    })
    .expect("mount dense text UI");
    let mut fonts = Fonts::default();
    fonts
        .add_opentype(minimal_test_ttf().into())
        .expect("register minimal test TTF");
    ui.set_fonts(Arc::new(fonts));
    ui.flush();
    ui
}

#[test]
fn modal_composite_overflow_grows_once_without_per_frame_thrash() {
    // 12 distinct large font sizes overflow the 1024px 1080p base atlas (and require multi-step doubling).
    let sizes: Vec<u32> = (0..12).map(|i| 48 + i * 8).collect();
    let ui = dense_text_ui([1920, 1080], &sizes);

    let mut surface =
        UiSurface::from_draw_list(ui.draw_list(), Vec::new(), BTreeMap::new()).expect("surface");
    assert_eq!(surface.glyph_atlas_side(), 1024);

    // Frame 1 (modal composite path): overflows the base atlas and grows smoothly.
    surface
        .refresh_draw_list_with_offscreen(ui.draw_list(), OffscreenAvailability::default())
        .expect("frame 1 grows atlas on overflow");
    let side_1 = surface.glyph_atlas_side();
    let overflows_1 = surface.glyph_atlas_overflows();
    assert_eq!(side_1, 2048, "expected grown side 2048, got {side_1}");
    assert_eq!(
        overflows_1, 1,
        "expected exactly 1 overflow growth step (1024 -> 2048), got {overflows_1}"
    );
    assert!(
        surface.last_refresh_was_fresh_baseline(),
        "first growth frame must flag fresh baseline"
    );

    // Frame 2 (consecutive modal composite frame at same doc/font/viewport): MUST NOT reset or re-overflow!
    surface
        .refresh_draw_list_with_offscreen(ui.draw_list(), OffscreenAvailability::default())
        .expect("frame 2 reuses grown atlas cleanly");
    assert_eq!(
        surface.glyph_atlas_side(),
        side_1,
        "consecutive modal frame must preserve grown glyph atlas side"
    );
    assert_eq!(
        surface.glyph_atlas_overflows(),
        overflows_1,
        "consecutive modal frame must NOT re-overflow or thrash"
    );
    assert!(
        !surface.last_refresh_was_fresh_baseline(),
        "steady-state frame after growth must not emit a fresh baseline"
    );
}

#[test]
fn viewport_tier_resize_grows_to_2048_at_4k_and_shrinks_back_to_1024_at_720p() {
    let mut ui = dense_text_ui([1280, 720], &[18, 24]);
    let mut surface = UiSurface::new(&ui, Vec::new(), BTreeMap::new()).expect("surface");
    surface
        .refresh_with_offscreen(&ui, OffscreenAvailability::default())
        .expect("720p refresh");
    assert_eq!(surface.glyph_atlas_side(), 1024);

    ui.resize(Viewport::new(3840, 2160).expect("4k vp"));
    ui.flush();
    surface
        .refresh_with_offscreen(&ui, OffscreenAvailability::default())
        .expect("4K refresh");
    assert_eq!(surface.glyph_atlas_side(), 2048);
    assert_eq!(surface.glyph_atlas_overflows(), 0);

    ui.resize(Viewport::new(1280, 720).expect("720p vp"));
    ui.flush();
    surface
        .refresh_with_offscreen(&ui, OffscreenAvailability::default())
        .expect("return 720p refresh");
    assert_eq!(surface.glyph_atlas_side(), 1024);
    assert_eq!(surface.glyph_atlas_overflows(), 0);
}
