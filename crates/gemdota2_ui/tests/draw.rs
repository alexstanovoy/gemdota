use gemdota2_ui::{
    DocumentId, Fonts, LayoutUnit as U, Ui, Viewport,
    draw::{FORMAT_VERSION, Op, Source},
};
use heatel::panorama::{Attribute, Layout, Panel, StyleInclude, parse_css};
use std::sync::Arc;

fn scene() -> Ui {
    let panel = |kind: &str, id: &str, text: Option<&str>| Panel {
        kind: kind.into(),
        id: Some(id.into()),
        attributes: text
            .map(|value| Attribute {
                name: "text".into(),
                value: value.into(),
            })
            .into_iter()
            .collect(),
        ..Panel::default()
    };
    let mut root = panel("Panel", "Root", None);
    root.children
        .push(panel("Label", "Digits", Some("{d:digits}")));
    root.children.push(panel("Panel", "Front", None));
    let layout = Layout {
        root: Some(root),
        styles: vec![StyleInclude {
            path: "test.vcss".into(),
        }],
        ..Layout::default()
    };
    let mut ui=Ui::from_styles(DocumentId::new(101).unwrap(),Viewport::new(3840,2160).unwrap(),layout,|_|Ok(parse_css(
        "#Root{position:10px 20px 0; width:120px;height:90px;overflow:clip;border-radius:8px;background-color:#abcdef;}
         #Digits{font-size:20px;color:#ffcc00; position:6px 4px 0; width:100px;height:28px;}
         #Front{position:100px 50px 0;width:60px;height:60px;overflow:noclip;z-index:1;background-color:white;}
         #Front.Back{z-index:-1;}").unwrap())).unwrap();
    let mut fonts = Fonts::default();
    let game = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    fonts
        .add_opentype(
            std::fs::read(game.join("panorama/fonts/radiancem-regular.otf"))
                .unwrap()
                .into(),
        )
        .unwrap();
    ui.set_fonts(Arc::new(fonts));
    let digits = ui.integer_var(ui.root(), "digits").unwrap();
    ui.set_integer(&digits, 10).unwrap();
    ui.flush();
    ui
}

#[test]
fn ordered_draws_have_one_4k_coordinate_convention_and_rasterizable_runs() {
    let ui = scene();
    let list = ui.draw_list();
    assert_eq!(FORMAT_VERSION, 1);
    assert_eq!(
        list.ops(),
        [
            Op::Quad(0),
            Op::PushClip(0),
            Op::Text(0),
            Op::Quad(3),
            Op::PopClip
        ]
    );
    let bg = &list.quads()[0];
    assert_eq!(
        bg.corners,
        [[20, 40], [260, 40], [260, 220], [20, 220]].map(|p| p.map(|v| v * 64))
    );
    assert_eq!(bg.tint, [171, 205, 239, 255]);
    assert_eq!(list.clips()[0].radius, 16 * 64);
    assert_eq!(list.quads()[3].clip, [20, 40, 260, 220].map(|v| v * 64));
    let text = &list.text()[0];
    assert_eq!(text.quads, 1..3);
    for (i, quad) in list.quads()[1..3].iter().enumerate() {
        let Source::Glyph { key, cluster } = quad.source else {
            panic!("missing mask")
        };
        assert_eq!(cluster, i as u32);
        let mask = list.fonts().rasterize(key).unwrap();
        assert_eq!(
            quad.corners[1][0] - quad.corners[0][0],
            mask.size[0] as i32 * 64
        );
        assert_eq!(
            quad.corners[2][1] - quad.corners[1][1],
            mask.size[1] as i32 * 64
        );
        assert_eq!(quad.tint, [255, 204, 0, 255]);
    }
}

#[test]
fn incremental_glyph_patch_and_reordered_or_skipped_frames_match_a_fresh_extraction() {
    let mut ui = scene();
    let mut list = ui.draw_list();
    list.refresh(&ui);
    assert!(list.updates().is_empty());
    let digits = ui.integer_var(ui.root(), "digits").unwrap();
    ui.set_integer(&digits, 11).unwrap();
    ui.flush();
    list.refresh(&ui);
    assert_eq!(list.updates().len(), 1);
    assert_eq!(list.updates()[0], 1..3);
    assert_eq!(list.quads(), ui.draw_list().quads());
    ui.set_integer(&digits, 100).unwrap();
    ui.flush();
    ui.flush();
    list.refresh(&ui);
    assert_eq!(list.quads(), ui.draw_list().quads());
    let top = ui.resolve(ui.root(), "Front").unwrap();
    ui.set_class(top, &ui.class("Back").unwrap(), true).unwrap();
    ui.flush();
    list.refresh(&ui);
    assert_eq!(list.quads()[1].panel, top);
    assert_eq!(list.ops(), ui.draw_list().ops());
    assert_eq!(list.quads(), ui.draw_list().quads());
    assert_eq!(ui.hit_test([U::px(129), U::px(82)]), Some(top));
}

#[test]
fn blur_layer_limit_error_falls_back_to_sharp_rendering_and_bumps_counter() {
    use gemdota2_gpu_types::overlay::PaintSource;
    use gemdota2_ui::draw::Panorama;

    let label = Panel {
        kind: "Label".into(),
        id: Some("BigText".into()),
        attributes: vec![Attribute {
            name: "text".into(),
            value: "HELLO".into(),
        }],
        ..Panel::default()
    };
    let card = Panel {
        kind: "Panel".into(),
        id: Some("BlurCard".into()),
        children: vec![label],
        ..Panel::default()
    };
    let root = Panel {
        kind: "Panel".into(),
        id: Some("Root".into()),
        children: vec![card],
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(root),
        styles: vec![StyleInclude {
            path: "blur_limit.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = r#"
        #Root { width: 400px; height: 200px; }
        #BlurCard {
            width: 240px; height: 100px;
            background-color: #112233ff;
            blur: gaussian(4);
        }
        #BigText { font-size: 36px; color: #ffffffff; width: 200px; height: 60px; }
    "#;
    let mut ui = Ui::from_styles(
        DocumentId::new(102).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(parse_css(css).unwrap()),
    )
    .unwrap();
    let mut fonts = Fonts::default();
    let game = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    fonts
        .add_opentype(
            std::fs::read(game.join("panorama/fonts/radiancem-regular.otf"))
                .unwrap()
                .into(),
        )
        .unwrap();
    ui.set_fonts(Arc::new(fonts));
    ui.flush();

    let list = ui.draw_list();
    assert_eq!(list.blur_layers().len(), 1);
    // Atlas side 16px cannot fit 36px glyphs, triggering PanoramaError::Limit inside compile_blur_layer.
    let mut adapter = Panorama::new(&list, 16).unwrap();
    let cut = adapter
        .prepare(&list, |_| None)
        .expect("blur layer Limit error must fall back to sharp instead of failing");
    assert_eq!(cut.blur_fallbacks(), 1);
    assert!(cut.blur_layers()[0].quads.is_empty());
    let quads: Vec<_> = cut.ranges().flat_map(|r| r.items.iter().copied()).collect();
    assert!(
        quads
            .iter()
            .any(|q| matches!(q.source, PaintSource::Solid) && q.srgb == [0x11, 0x22, 0x33, 0xff]),
        "sharp fallback must still emit the blurred subtree's solid background quad"
    );
}

#[test]
fn text_color_gradient_parses_and_emits_gradient_glyph_quads() {
    let label = Panel {
        kind: "Label".into(),
        id: Some("Heading".into()),
        attributes: vec![Attribute {
            name: "text".into(),
            value: "VIDEO".into(),
        }],
        ..Panel::default()
    };
    let root = Panel {
        kind: "Panel".into(),
        id: Some("Root".into()),
        children: vec![label],
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(root),
        styles: vec![StyleInclude {
            path: "grad_text.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = r#"
        #Root { width: 400px; height: 120px; }
        #Heading {
            font-size: 28px;
            width: 240px;
            height: 40px;
            color: gradient( linear, 0% 0%, 0% 100%, from( #ffffff ), to( #4f94cd ) );
        }
    "#;
    let mut ui = Ui::from_styles(
        DocumentId::new(103).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(parse_css(css).unwrap()),
    )
    .unwrap();
    let mut fonts = Fonts::default();
    let game = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    fonts
        .add_opentype(
            std::fs::read(game.join("panorama/fonts/radiancem-regular.otf"))
                .unwrap()
                .into(),
        )
        .unwrap();
    ui.set_fonts(Arc::new(fonts));
    ui.flush();

    let heading = ui.resolve(ui.root(), "Heading").unwrap();
    let grad = ui
        .panel(heading)
        .unwrap()
        .style
        .text
        .color_gradient
        .expect("CSS color: gradient(...) must populate TextStyle::color_gradient");
    assert!(!grad.radial);
    assert_eq!(grad.stop_count, 2);
    assert_eq!(grad.stops[0].srgb, [255, 255, 255, 255]);
    assert_eq!(grad.stops[1].srgb, [0x4f, 0x94, 0xcd, 255]);

    let list = ui.draw_list();
    let glyph_quads: Vec<_> = list
        .quads()
        .iter()
        .filter(|q| q.panel == heading && matches!(q.source, Source::Glyph { .. }))
        .collect();
    assert_eq!(glyph_quads.len(), 5, "expected 5 glyph quads for VIDEO");
    for q in &glyph_quads {
        assert_eq!(q.opacity_brush, Some(grad));
        assert_eq!(q.tint, [255, 255, 255, 255]);
    }
}
