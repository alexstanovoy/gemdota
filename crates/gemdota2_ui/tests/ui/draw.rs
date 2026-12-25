use gemdota2_gpu_types::overlay::ShadowMode;
use gemdota2_ui::{
    DocumentId, Fonts, LayoutUnit as U, Ui, Viewport,
    draw::{DrawList, FORMAT_VERSION, Op, Quad, Source},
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
        .expect("CSS color: gradient(...) must populate TextStyle::color_gradient")
        .shares;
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

#[test]
fn complex_clip_limit_falls_back_to_rect_clip_instead_of_blanking() {
    use gemdota2_ui::draw::Panorama;

    let mut children = Vec::with_capacity(280);
    for i in 0..280 {
        let col = i % 20;
        let row = i / 20;
        let x = col * 60;
        let y = row * 40;
        children.push(Panel {
            kind: "Panel".into(),
            id: Some(format!("Card{i}")),
            classes: vec!["Card".into()],
            attributes: vec![Attribute {
                name: "style".into(),
                value: format!("x: {x}px; y: {y}px;"),
            }],
            children: vec![Panel {
                kind: "Panel".into(),
                id: Some(format!("Fill{i}")),
                classes: vec!["Fill".into()],
                ..Panel::default()
            }],
        });
    }
    let root = Panel {
        kind: "Panel".into(),
        id: Some("Root".into()),
        children,
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(root),
        styles: vec![StyleInclude {
            path: "many_clips.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = r#"
        #Root { width: 1920px; height: 1080px; }
        .Card { width: 50px; height: 30px; border-radius: 6px; background-color: #203040ff; }
        .Fill { width: 40px; height: 20px; background-color: #4080c0ff; }
    "#;
    let mut ui = Ui::from_styles(
        DocumentId::new(104).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(parse_css(css).unwrap()),
    )
    .unwrap();
    ui.flush();

    let list = ui.draw_list();
    let mut adapter = Panorama::new(&list, 64).unwrap();
    let cut = adapter
        .prepare(&list, |_| None)
        .expect("exceeding 256 rounded clips must fall back to rect clip instead of Err(Limit)");
    assert_eq!(cut.clips().len(), 256);
    assert_eq!(cut.complex_clips, 256);
    assert_eq!(cut.complex_clip_fallbacks(), 24);
    assert_eq!(
        cut.length, 560,
        "all 280 cards + 280 fills must still render"
    );
    let quads: Vec<_> = cut.ranges().flat_map(|r| r.items.iter().copied()).collect();
    assert_eq!(quads.len(), 560);
    // The 257th card's fill quad fell back to rectangular clip (clip_node == 0) with intact scissor.
    let overflow_fill = quads[256 * 2 + 1];
    assert_eq!(overflow_fill.clip_node, 0);
    assert!(overflow_fill.clip[2] > overflow_fill.clip[0]);
    assert!(overflow_fill.clip[3] > overflow_fill.clip[1]);
}

fn styled(id: &str, style: &str, children: Vec<Panel>) -> Panel {
    Panel {
        kind: "Panel".into(),
        id: Some(id.into()),
        attributes: vec![Attribute {
            name: "style".into(),
            value: style.into(),
        }],
        children,
        ..Panel::default()
    }
}

fn mount_at(height: i32, css: &str, children: Vec<Panel>) -> Ui {
    let layout = Layout {
        root: Some(styled("Root", "width: 100%; height: 100%;", children)),
        styles: vec![StyleInclude {
            path: "test.vcss".into(),
        }],
        ..Layout::default()
    };
    let viewport = Viewport::new(height * 16 / 9, height).unwrap();
    let mut ui = Ui::from_styles(DocumentId::new(105).unwrap(), viewport, layout, |_| {
        Ok(parse_css(css).unwrap())
    })
    .unwrap();
    ui.flush();
    ui
}

/// First device pixel whose centre lies at or after a Q26.6 edge.
fn first_pixel(edge: i32) -> i32 {
    (edge + 31).div_euclid(64)
}

/// The quad seen at one device pixel. Follows the GPU: half-open quads, hollow borders inside.
fn topmost(list: &DrawList, pixel: [i32; 2]) -> &Quad {
    let centre = pixel.map(|v| v * 64 + 32);
    list.quads()
        .iter()
        .rev()
        .find(|q| {
            let [min, _, max, _] = q.corners;
            let [top, right, bottom, left] = q.border;
            let covered = (0..2).all(|a| min[a] <= centre[a] && centre[a] < max[a]);
            let hollow = q.border != [0; 4]
                && min[0] + left < centre[0]
                && centre[0] < max[0] - right
                && min[1] + top < centre[1]
                && centre[1] < max[1] - bottom;
            covered && !hollow
        })
        .expect("a quad covers the pixel")
}

const SUB_1080P_HEIGHTS: [i32; 7] = [600, 720, 768, 800, 900, 1024, 1080];

#[test]
fn one_pixel_borders_stay_visible_around_a_filling_child_at_every_sub_1080p_scale() {
    let css =
        "#Card { width: 61px; height: 23px; border: 1px solid #5b6a73; background-color: #14191f; }
               #Fill { width: 100%; height: 100%; background-color: #eff2fa; }";
    for height in SUB_1080P_HEIGHTS {
        for step in 0..16 {
            let at = 10.0 + f64::from(step) / 16.0;
            let fill = styled("Fill", "", vec![]);
            let card = styled("Card", &format!("x: {at}px; y: {at}px;"), vec![fill]);
            let ui = mount_at(height, css, vec![card]);
            let card = ui.resolve(ui.root(), "Card").unwrap();
            let list = ui.draw_list();
            let bounds = list.quads().iter().find(|q| q.panel == card).unwrap();
            let [left, top] = bounds.corners[0].map(first_pixel);
            let [right, bottom] = bounds.corners[2].map(|edge| first_pixel(edge) - 1);
            let [x, y] = [(left + right) / 2, (top + bottom) / 2];
            for (side, edge, inner) in [
                ("left", [left, y], [left + 1, y]),
                ("right", [right, y], [right - 1, y]),
                ("top", [x, top], [x, top + 1]),
                ("bottom", [x, bottom], [x, bottom - 1]),
            ] {
                let shown = topmost(&list, edge);
                assert!(
                    shown.panel == card && shown.border != [0; 4],
                    "{side} border is covered at {height}p, offset {at}px"
                );
                assert_eq!(
                    topmost(&list, inner).border,
                    [0; 4],
                    "{side} border is wider than one device pixel at {height}p, offset {at}px"
                );
            }
        }
    }
}

#[test]
fn one_pixel_rules_cover_exactly_one_device_pixel_at_every_sub_1080p_scale() {
    let css = "#Solid { width: 90px; height: 1px; background-color: #4e5155; }
               #Faded { width: 90px; height: 1px; background-color: gradient(linear, 0% 0%, 100% 0%, from(#fff), to(#fff0)); }
               #Hairline { width: 90px; height: 0.5px; background-color: #7e8996; }
               #Upright { width: 1px; height: 90px; background-color: #4e5155; }
               #Residue { width: 0.02px; height: 90px; background-color: #ff0000; }";
    let extent = |ui: &Ui, list: &DrawList, id: &str, axis: usize| {
        let panel = ui.resolve(ui.root(), id).unwrap();
        let [min, _, max, _] = list
            .quads()
            .iter()
            .find(|q| q.panel == panel)
            .unwrap()
            .corners;
        [min[axis], max[axis]]
    };
    for height in SUB_1080P_HEIGHTS {
        for step in 0..16 {
            let at = 10.0 + f64::from(step) / 16.0;
            let rules = ["Solid", "Faded", "Hairline", "Upright", "Residue"]
                .map(|id| styled(id, &format!("x: {at}px; y: {at}px;"), vec![]));
            let ui = mount_at(height, css, rules.into());
            let list = ui.draw_list();
            for (id, axis) in [("Solid", 1), ("Faded", 1), ("Hairline", 1), ("Upright", 0)] {
                let [start, end] = extent(&ui, &list, id, axis);
                assert_eq!(
                    first_pixel(end) - first_pixel(start),
                    1,
                    "#{id} must cover one device pixel at {height}p, offset {at}px"
                );
            }
            // Rounding residue, such as the empty end of a full progress bar, must not turn into a line.
            let [start, end] = extent(&ui, &list, "Residue", 0);
            assert!(
                end - start < 64,
                "residue grew to {} at {height}p",
                end - start
            );
        }
    }
}

#[test]
fn resizing_remeasures_children_of_one_pixel_borders() {
    let css = "#Card { width: 60px; height: 24px; border: 1px solid black; }
               #Fill { width: 100%; height: 100%; }";
    let card = || styled("Card", "", vec![styled("Fill", "", vec![])]);
    let fill = |ui: &Ui| {
        ui.panel(ui.resolve(ui.root(), "Fill").unwrap())
            .unwrap()
            .geometry
            .rect
    };
    // Both viewports lay out in the same 1920x1080 design box, so only the pixel size changes.
    let mut resized = mount_at(1080, css, vec![card()]);
    let full_size = fill(&resized);
    resized.resize(Viewport::new(1280, 720).unwrap());
    resized.flush();
    let fresh = mount_at(720, css, vec![card()]);
    assert_eq!(fill(&resized), fill(&fresh));
    assert_ne!(fill(&resized), full_size);
    resized.resize(Viewport::new(1920, 1080).unwrap());
    resized.flush();
    assert_eq!(fill(&resized), full_size);
}

/// The fade of a scrolling text lies over its box: each letter is under its own part of it.
#[test]
fn a_mask_lies_over_a_text_as_a_whole_and_not_over_each_letter() {
    let label = |id: &str, text: &str| Panel {
        kind: "Label".into(),
        id: Some(id.into()),
        attributes: vec![Attribute {
            name: "text".into(),
            value: text.into(),
        }],
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children: vec![label("Text", "aa aa")],
            ..Panel::default()
        }),
        styles: vec![StyleInclude {
            path: "test.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = "#Root{width:100px;height:80px;
            opacity-mask:url(\"s2r://panorama/images/masks/softedge_box_png.vtex\") 1.0;}
        #Text{font-size:20px;line-height:40px;width:30px;color:white;}";
    let document = DocumentId::new(102).unwrap();
    let viewport = Viewport::new(1920, 1080).unwrap();
    let mut ui =
        Ui::from_styles(document, viewport, layout, |_| Ok(parse_css(css).unwrap())).unwrap();
    let mut fonts = Fonts::default();
    let game = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let font = std::fs::read(game.join("panorama/fonts/radiancem-regular.otf")).unwrap();
    fonts.add_opentype(font.into()).unwrap();
    ui.set_fonts(Arc::new(fonts));
    ui.flush();

    let list = ui.draw_list();
    let letters: Vec<&Quad> = list
        .quads()
        .iter()
        .filter(|quad| matches!(quad.source, Source::Glyph { .. }))
        .collect();
    assert_eq!(letters.len(), 4);
    for letter in letters {
        let part = letter
            .opacity_mask
            .as_ref()
            .expect("a letter under the mask")
            .uv_q16;
        let [left, top, right, bottom] = [
            letter.corners[0][0] * 65536 / (100 * 64),
            letter.corners[0][1] * 65536 / (80 * 64),
            letter.corners[2][0] * 65536 / (100 * 64),
            letter.corners[2][1] * 65536 / (80 * 64),
        ]
        .map(i64::from);
        for (part, edge) in part.iter().zip([left, top, right, bottom]) {
            assert!(i64::from(*part).abs_diff(edge) <= 1, "{part} is not {edge}");
        }
    }
}

/// The bars of a role are nine pixels high in a row of 24. The game (build 7029) draws them eight
/// pixels down, where all four of their edges show, and leaves the layout at seven and a half.
#[test]
fn a_box_of_whole_pixels_is_drawn_on_whole_pixels() {
    let bar = Panel {
        kind: "Panel".into(),
        id: Some("Bar".into()),
        ..Panel::default()
    };
    let layout = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            id: Some("Row".into()),
            children: vec![bar],
            ..Panel::default()
        }),
        styles: vec![StyleInclude {
            path: "test.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = "#Row{width:190px;height:24px;}
        #Bar{width:30px;height:9px;vertical-align:middle;background-color:white;}";
    let document = DocumentId::new(103).unwrap();
    let viewport = Viewport::new(1920, 1080).unwrap();
    let mut ui =
        Ui::from_styles(document, viewport, layout, |_| Ok(parse_css(css).unwrap())).unwrap();
    ui.flush();
    let bar = ui.panel(ui.resolve(ui.root(), "Bar").unwrap()).unwrap();
    assert_eq!(bar.geometry.rect.origin[1], U::from_raw(7 * 64 + 32));
    let drawn = [[0, 8], [30, 8], [30, 17], [0, 17]].map(|p| p.map(|v| v * 64));
    assert_eq!(ui.draw_list().quads()[0].corners, drawn);
}

/// The list of stock lobbies has `inset #000000 -3px 2px 4px 3px`. The game leaves nothing dark on the
/// left of it, 5 pixels at the top, 6 on the right and 1 at the bottom, before it starts to fade.
#[test]
fn an_inner_shadow_lies_over_the_children_and_leaves_a_hole_moved_by_its_offset() {
    let css = "#List{position:100px 50px 0;width:200px;height:100px;background-color:white;
            box-shadow:inset #000000 -3px 2px 4px 3px;border:1px solid #ff0000;}
        #Row{width:100%;height:100%;background-color:#00ff00;}";
    let row = styled("Row", "", Vec::new());
    let mut ui = mount_at(1080, css, vec![styled("List", "", vec![row])]);
    let list = ui.draw_list();
    let shadow = list
        .quads()
        .iter()
        .position(|quad| quad.shadow_mode == ShadowMode::Inset);
    let shadow = shadow.expect("the shadow is drawn");
    let quad = &list.quads()[shadow];
    assert_eq!(quad.border, [5, 6, 1, 0].map(|v| v * 64));
    assert_eq!(quad.shadow_blur, 4 * 64);
    let colours = list.quads().iter().map(|quad| [quad.tint[0], quad.tint[1]]);
    let below = colours.clone().position(|colour| colour == [0, 255]);
    let edge = colours.clone().position(|colour| colour == [255, 0]);
    assert!(below < Some(shadow), "the row is under the shadow");
    assert!(edge > Some(shadow), "and the border over it");

    // A change of the panel finds its shadow again, behind everything that its children draw.
    let panel = ui.resolve(ui.root(), "List").unwrap();
    ui.set_visible(panel, false).unwrap();
    ui.flush();
    ui.set_visible(panel, true).unwrap();
    ui.flush();
    let mut patched = list;
    patched.refresh(&ui);
    assert_eq!(patched.quads(), ui.draw_list().quads());
}

/// The arrow of a stock list is 32 pixels wide and `right 38px`: the game has it 6 from the edge.
#[test]
fn a_picture_placed_from_the_right_starts_so_far_from_there() {
    let css = "#List{position:100px 50px 0;width:200px;height:40px;
        background-image:url(\"s2r://panorama/images/arrow_png.vtex\");background-repeat:no-repeat;
        background-position:right 38px 50%;background-size:32px 32px;}";
    let ui = mount_at(1080, css, vec![styled("List", "", Vec::new())]);
    let drawn = ui.draw_list();
    let arrow = drawn
        .quads()
        .iter()
        .find(|quad| matches!(quad.source, Source::Image(_)));
    let [from, _, to, _] = arrow.expect("the arrow is drawn").corners;
    assert_eq!(
        [from, to],
        [[262, 54], [294, 86]].map(|p| p.map(|v| v * 64))
    );
}

/// `CONFIRM` before anything is selected: a fifth of the whole button is seen, letters and all. Drawn
/// one after the other, the ground would shine through the letters.
#[test]
fn a_button_that_is_seen_through_is_drawn_as_one_picture() {
    let layers = |css: &str| {
        let word = Panel {
            kind: "Label".into(),
            attributes: vec![Attribute {
                name: "text".into(),
                value: "CONFIRM".into(),
            }],
            ..Panel::default()
        };
        let mut button = styled("Button", "", Vec::new());
        button.children.push(word);
        let mut ui = mount_at(1080, css, vec![button]);
        let mut fonts = Fonts::default();
        let game = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
        let font = std::fs::read(game.join("panorama/fonts/radiancem-regular.otf")).unwrap();
        fonts.add_opentype(font.into()).unwrap();
        ui.set_fonts(Arc::new(fonts));
        ui.flush();
        ui.draw_list().blur_layers().len()
    };
    let ground = "width:200px;height:40px;background-color:white;";
    let seen = [
        format!("#Button{{{ground}opacity:0.2;}}"),
        format!("#Button{{{ground}}}"),
        "#Button{width:200px;height:40px;opacity:0.2;}".to_owned(),
    ];
    assert_eq!(seen.map(|css| layers(&css)), [1, 0, 0]);
}

/// The gear of the stock menu is 27 pixels wide in a button of 32 by 57, and in build 7029 it shows no
/// more than the middle of the brush.
#[test]
fn a_brush_is_spread_over_the_whole_panel_however_small_its_picture_is() {
    let brush = |gradient: &str| {
        let css = format!(
            "#Gear{{width:32px;height:57px;background-repeat:no-repeat;
            background-image:url(\"s2r://panorama/images/gear_png.vtex\");
            background-position:50% 50%;background-size:27px;
            opacity-brush:gradient({gradient},from(#697078),to(#383c40));}}"
        );
        let ui = mount_at(1080, &css, vec![styled("Gear", "", Vec::new())]);
        let drawn = ui.draw_list();
        let mut quads = drawn.quads().iter();
        let picture = quads.find(|quad| matches!(quad.source, Source::Image(_)));
        let brush = picture.expect("the gear is drawn").opacity_brush;
        brush.expect("under its brush")
    };
    // In pixels down from the top of the picture, which is 15 below that of the button.
    let pixels = |share: i32| (f64::from(share) / 65536.0 * 27.0).round();
    let [_, begins, _, ends] = brush("linear,0% 0%,0% 100%").points_q16.map(pixels);
    assert_eq!([begins, ends], [-15.0, 42.0]);
    let radial = brush("radial,50% 50%,0% 0%,50% 100%");
    let middle = radial.points_q16.map(|share| f64::from(share) / 65536.0);
    assert!((middle[1] - 0.5).abs() < 0.001, "{middle:?}");
    assert_eq!(middle[2..], [0.0, 0.0]);
    assert_eq!(radial.radii_q16.map(pixels), [16.0, 57.0]);
}

/// Stock blurs pictures that a brush lets fade out, and the blur reaches past the edges of the panel.
#[test]
fn a_blurred_panel_has_its_brush_where_the_panel_is() {
    let css = "#Glow{width:200px;height:40px;margin-left:100px;background-color:white;
        blur:gaussian(4px);opacity-brush:gradient(linear,0% 0%,100% 0%,from(#fff),to(#fff0));}";
    let ui = mount_at(1080, css, vec![styled("Glow", "", Vec::new())]);
    let drawn = ui.draw_list();
    let mut quads = drawn.quads().iter();
    let glow = quads.find(|quad| matches!(quad.source, Source::Offscreen(_)));
    let glow = glow.expect("the blurred panel is drawn");
    let brush = glow.opacity_brush.expect("under its brush");
    let [[left, _], [right, _], ..] = glow
        .corners
        .map(|corner| corner.map(|v| f64::from(v) / 64.0));
    assert!(left < 100.0 && right > 300.0, "{left} {right}");
    let pixels = |share: i32| (left + f64::from(share) / 65536.0 * (right - left)).round();
    let [begins, _, ends, _] = brush.points_q16.map(pixels);
    assert_eq!([begins, ends], [100.0, 300.0]);
}

/// The renderer spreads the brush of a text over all of its letters, so each has that of the panel.
#[test]
fn the_letters_of_a_text_share_the_brush_of_their_panel() {
    let word = Panel {
        kind: "Label".into(),
        id: Some("Word".into()),
        attributes: vec![Attribute {
            name: "text".into(),
            value: "VIDEO".into(),
        }],
        ..Panel::default()
    };
    let css = "#Word{width:240px;height:40px;font-size:28px;
        opacity-brush:gradient(linear,0% 0%,100% 0%,from(#fff),to(#fff0));}";
    let mut ui = mount_at(1080, css, vec![word]);
    let mut fonts = Fonts::default();
    let game = std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap());
    let font = std::fs::read(game.join("panorama/fonts/radiancem-regular.otf")).unwrap();
    fonts.add_opentype(font.into()).unwrap();
    ui.set_fonts(Arc::new(fonts));
    ui.flush();
    let drawn = ui.draw_list();
    let letters = drawn.quads().iter();
    let letters = letters.filter(|quad| matches!(quad.source, Source::Glyph { .. }));
    let brushes: Vec<_> = letters
        .map(|letter| letter.opacity_brush.expect("a brush").points_q16)
        .collect();
    assert_eq!(brushes, [[0, 0, 65536, 0]; 5]);
}
