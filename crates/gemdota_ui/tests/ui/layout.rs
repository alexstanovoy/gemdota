use gemdota_ui::{DocumentId, LayoutUnit as U, Rect, Ui, Viewport, Work};
use heatel::panorama::{Layout, Panel, StyleInclude, parse_css};

fn node(id: &str, children: Vec<Panel>) -> Panel {
    Panel {
        kind: "Panel".into(),
        id: Some(id.into()),
        children,
        ..Panel::default()
    }
}

fn scene(root: Panel, css: &str) -> Ui {
    let layout = Layout {
        root: Some(root),
        styles: vec![StyleInclude {
            path: "test.css".into(),
        }],
        ..Layout::default()
    };
    Ui::from_styles(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        layout,
        |_| Ok(parse_css(css).unwrap()),
    )
    .unwrap()
}

fn rect(ui: &Ui, id: &str) -> Rect {
    ui.panel(ui.resolve(ui.root(), id).unwrap())
        .unwrap()
        .geometry
        .rect
}

#[test]
fn fill_shares_remaining_inner_width_and_a_collapsed_sibling_reflows_once() {
    let mut ui = scene(
        node(
            "Row",
            vec![node("A", vec![]), node("B", vec![]), node("C", vec![])],
        ),
        "#Row { width: 204px; padding: 0 1px; border: 1px solid black; flow-children:right; }
         #A { width: 47px; height: 20px; margin: 0 3px 0 0; }
         #B { width: fill-parent-flow(1); height: width-percentage(50%); }
         #C { width: fill-parent-flow(2); height: 15px; vertical-align:bottom; }",
    );
    assert_eq!(rect(&ui, "Row"), Rect::px(0, 0, 204, 27));
    assert_eq!(rect(&ui, "B"), Rect::px(52, 1, 50, 25));
    assert_eq!(rect(&ui, "C"), Rect::px(102, 11, 100, 15));
    let id = ui.resolve(ui.root(), "A").unwrap();
    ui.set_visible(id, false).unwrap();
    let changed = ui.flush();
    assert_eq!(changed.styled, 1);
    assert_eq!(rect(&ui, "B").origin[0], U::px(2));
    assert_eq!(
        rect(&ui, "C").origin[0] + rect(&ui, "C").size[0],
        U::px(202)
    );
    assert!(!ui.panel(id).unwrap().geometry.visible);
    for _ in 0..300 {
        ui.set_visible(id, false).unwrap();
        assert_eq!(ui.flush(), Work::default());
        assert!(ui.changed().is_empty());
    }
}

#[test]
fn wrapped_rows_fit_intrinsically_and_ignore_flow_overlays() {
    let ui = scene(
        node(
            "Rows",
            vec![
                node("A", vec![]),
                node("B", vec![]),
                node("Overlay", vec![]),
                node("C", vec![]),
            ],
        ),
        "#Rows { width: 100px; flow-children:right-wrap; }
         #Rows > Panel { width: 50%; height: 20px; }
         #Rows > #Overlay { ignore-parent-flow:true; width:6px; height:8px; align:right bottom; }",
    );
    assert_eq!(rect(&ui, "Rows"), Rect::px(0, 0, 100, 40));
    assert_eq!(rect(&ui, "C"), Rect::px(0, 20, 50, 20));
    assert_eq!(rect(&ui, "Overlay"), Rect::px(94, 32, 6, 8));
}

#[test]
fn reverse_paint_order_respects_document_ties_nested_scroll_and_clipping() {
    let mut ui = scene(
        node(
            "Root",
            vec![
                node("Scroller", vec![node("Tall", vec![])]),
                node("Last", vec![]),
            ],
        ),
        "#Root { width:100px; height:100px; overflow:clip; }
         #Scroller { width:80px; height:50px; overflow:clip scroll; z-index:1; }
         #Tall { width:120px; height:200px; }
         #Last { width:120px; height:100px; }
         .Tied { z-index:1; }",
    );
    let top = ui.resolve(ui.root(), "Tall").unwrap();
    let back = ui.resolve(ui.root(), "Last").unwrap();
    let scroller = ui.resolve(ui.root(), "Scroller").unwrap();
    let point = |x, y| [x, y].map(U::px);
    ui.set_scroll(scroller, point(5, 180)).unwrap();
    ui.flush();
    assert_eq!(rect(&ui, "Tall"), Rect::px(0, -150, 120, 200));
    assert_eq!(ui.panel(top).unwrap().geometry.clip, Rect::px(0, 0, 80, 50));
    assert_eq!(ui.hit_test(point(79, 49)), Some(top));
    assert_eq!(ui.hit_test(point(80, 49)), Some(back));
    assert_eq!(ui.hit_test(point(105, 49)), None);
    ui.set_class(back, &ui.class("Tied").unwrap(), true)
        .unwrap();
    ui.flush();
    assert_eq!(ui.hit_test(point(79, 49)), Some(back));
    assert_eq!(ui.paint_order().last(), Some(&back));
}

#[test]
fn transformed_child_and_rounded_clip_share_the_inverse_hit_mapping() {
    let ui=scene(node("Root",vec![node("Circle",vec![node("Face",vec![])])]),
        "#Root { width:500px; height:300px; }
         #Circle {width:100px;height:100px;overflow:clip; border-radius:50%; transform:translateX(100px) scale3d(2,2,1);}
         #Face {width: 150px;height:150px;transform:rotateZ(90deg);transform-origin: 50% 50%;}");
    let child = ui.resolve(ui.root(), "Face").unwrap();
    let g = ui.panel(child).unwrap().geometry;
    assert_eq!(
        g.clip,
        Rect::px(50, -50, 200, 200).intersect(ui.viewport().bounds())
    );
    assert_eq!(g.transform.map([U::ZERO; 2]), [U::px(350), U::px(-50)]);
    assert_eq!(ui.hit_test([U::px(100), U::px(50)]), Some(child));
    assert_eq!(ui.hit_test([U::px(51), U::px(145)]), Some(ui.root()));
    assert_eq!(ui.hit_test([U::px(300), U::px(50)]), Some(ui.root()));
}

#[test]
fn click_during_slide_and_reversal_tracks_analytic_geometry_across_cadences() {
    let make = || {
        scene(
            node("Root", vec![node("Button", vec![])]),
            "#Root {width: 500px;height:100px;}
         #Button {width:40px;height:40px;transition-property: transform, opacity;
                  transition-duration: 200ms; transition-timing-function: linear;}
         #Button.Moving {transform: translateX(200px);opacity: 0.5;}",
        )
    };
    let at = gemdota_ui::UiTime::from_micros;
    let mut ui = make();
    let button = ui.resolve(ui.root(), "Button").unwrap();
    let moving = ui.class("Moving").unwrap();
    ui.set_class(button, &moving, true).unwrap();
    ui.present(at(5_000)).unwrap();
    assert!(ui.has_motion());
    let work = ui.present(at(105_000)).unwrap();
    assert_eq!((work.animated, work.measured, work.styled), (1, 0, 0));
    let g = ui.panel(button).unwrap().geometry;
    assert_eq!(g.bounds(), Rect::px(100, 0, 40, 40));
    assert_eq!(g.opacity.raw(), 49152);
    assert_eq!(ui.hit_test([U::px(120), U::px(20)]), Some(button));
    assert_eq!(ui.hit_test([U::px(20), U::px(20)]), Some(ui.root()));
    let mut stepped = make();
    stepped.set_class(button, &moving, true).unwrap();
    for t in [5_000, 5_100, 11_040, 98_750, 105_000] {
        stepped.present(at(t)).unwrap();
    }
    assert_eq!(stepped.panels(), ui.panels());
    ui.set_class(button, &moving, false).unwrap();
    ui.present(at(105_000)).unwrap();
    ui.present(at(205_000)).unwrap();
    assert_eq!(
        ui.panel(button).unwrap().geometry.bounds(),
        Rect::px(50, 0, 40, 40)
    );
    assert!(matches!(
        ui.present(at(205_000 - 1)),
        Err(gemdota_ui::Error::TimeRegression)
    ));
    ui.present(at(305_000)).unwrap();
    assert_eq!(
        ui.panel(button).unwrap().geometry.bounds(),
        Rect::px(0, 0, 40, 40)
    );
    assert!(!ui.has_motion());
    assert_eq!(ui.present(at(1_000_000)).unwrap(), Work::default());
}

#[test]
fn delayed_size_transition_reflows_its_sibling_but_reuses_its_measurement() {
    let mut ui = scene(
        node("Row", vec![node("A", vec![]), node("B", vec![])]),
        "#Row { width:200px;height:30px;flow-children:right; }
         #Row > Panel {width:20px;height:10px; transition: width 1s linear 0.1s;}
         #Row > #A.Wide {width:120px;}",
    );
    let a = ui.resolve(ui.root(), "A").unwrap();
    ui.set_class(a, &ui.class("Wide").unwrap(), true).unwrap();
    ui.flush();
    let at = gemdota_ui::UiTime::from_micros;
    ui.present(at(100_000)).unwrap();
    assert_eq!(rect(&ui, "B").origin[0], U::px(20));
    let work = ui.present(at(600_000)).unwrap();
    assert_eq!(work.measured, 2);
    assert_eq!(rect(&ui, "B").origin[0], U::px(70));
    ui.present(at(1_100_000)).unwrap();
    assert_eq!(rect(&ui, "B").origin[0], U::px(120));
}

#[test]
fn stationary_pointer_follows_the_visible_target_and_rebinding_cancels_press() {
    use gemdota_ui::{ActionId, Pointer, PointerEvent, UiTime};
    let mut ui = scene(
        node("Root", vec![node("A", vec![]), node("B", vec![])]),
        "#Root{width:200px;height:60px;} #Root > Panel{width:50px;height:50px;}
        #B{transition:transform 100ms linear;} #B.Moved{transform:translateX(100px);}
        #A:hover{background-color:#abcdef;} #A:active{wash-color:red;}
        #Root:descendantfocus{background-color:blue;} #A:disabled{opacity:0.25;}",
    );
    let a = ui.resolve(ui.root(), "A").unwrap();
    let b = ui.resolve(ui.root(), "B").unwrap();
    let point = [U::px(25); 2];
    let at = UiTime::from_micros;
    ui.pointer(at(0), Pointer::Mouse, PointerEvent::Move(point))
        .unwrap();
    assert_eq!(ui.hovered(), Some(b));
    ui.set_class(b, &ui.class("Moved").unwrap(), true).unwrap();
    ui.present(at(100)).unwrap();
    ui.present(at(50_100)).unwrap();
    assert_eq!(ui.hovered(), Some(a));
    assert_eq!(
        ui.panel(a).unwrap().style.background,
        Some([171, 205, 239, 255])
    );
    let old = ActionId::new(9, 1);
    ui.bind_action(a, Some(old)).unwrap();
    ui.pointer(at(51_000), Pointer::Mouse, PointerEvent::Down(point))
        .unwrap();
    assert_eq!(ui.captured(), Some(a));
    assert_eq!(ui.panel(a).unwrap().style.wash, Some([255, 0, 0, 255]));
    assert_eq!(ui.panels()[0].style.background, Some([0, 0, 255, 255]));
    ui.bind_action(a, Some(ActionId::new(12, 2))).unwrap();
    ui.bind_action(a, Some(ActionId::new(9, 3))).unwrap();
    let up = ui
        .pointer(at(53_000), Pointer::Mouse, PointerEvent::Up(point))
        .unwrap();
    assert_eq!(up.activate, None);
    assert_eq!(ui.captured(), None);
    ui.set_enabled(a, false).unwrap();
    ui.flush();
    assert_eq!(ui.focused(), None);
    assert!(!ui.panel(a).unwrap().geometry.hittable);
    assert_eq!(ui.panel(a).unwrap().style.opacity.raw(), 16384);
}

/// Rows in a window that scrolls, under a panel that comes and goes and one that is turned.
fn moving_panels() -> Ui {
    let rows = (0..6).map(|n| node(&format!("Row{n}"), vec![]));
    scene(
        node(
            "Root",
            vec![
                node("Window", vec![node("Rows", rows.collect())]),
                node("Turned", vec![node("Inside", vec![])]),
                node("Cover", vec![]),
            ],
        ),
        "#Root{width:400px;height:400px;}
         #Window{width:200px;height:120px;border-radius:30px;overflow:squish scroll;}
         #Window.Wide{overflow:noclip;border-radius:0px;} #Window.Low{margin-top:60px;}
         #Rows{flow-children:down;width:100%;} #Rows > Panel{width:100%;height:50px;}
         #Rows > Panel.High{height:90px;} #Rows > Panel.Lit{background-color:#abcdef;opacity:0.5;}
         #Turned{width:120px;height:60px;overflow:clip;position:60px 30px 0px;z-index:-1;}
         #Turned.Over{z-index:3;} #Turned.Round{transform:rotateZ(90deg);}
         #Inside{width:300px;height:300px;}
         #Cover{width:90px;height:90px;visibility:collapse;} #Cover.Shown{visibility:visible;}",
    )
}

#[test]
fn whatever_moves_the_panel_that_is_hovered_is_the_one_under_the_pointer() {
    use gemdota_ui::{Pointer, PointerEvent, UiTime};
    let changes = [
        ("Window", "Low"),
        ("Row1", "High"),
        ("Turned", "Over"),
        ("Cover", "Shown"),
        ("Window", "Wide"),
        ("Turned", "Round"),
        ("Row2", "Lit"),
        ("Row0", "High"),
    ];
    let mut seen = std::collections::BTreeSet::new();
    for (x, y) in [(20, 20), (4, 4), (100, 100), (150, 45), (190, 175)] {
        let mut ui = moving_panels();
        let point = [U::px(x), U::px(y)];
        ui.pointer(UiTime::ZERO, Pointer::Mouse, PointerEvent::Move(point))
            .unwrap();
        let window = ui.resolve(ui.root(), "Window").unwrap();
        // Every order in which the changes come and go.
        for step in 0..changes.len() * changes.len() * 2 {
            let (id, class) = changes[(step * 3 + step / changes.len()) % changes.len()];
            let panel = ui.resolve(ui.root(), id).unwrap();
            let is_on = ui.panel(panel).unwrap().classes.iter().any(|c| c == class);
            let class = ui.class(class).unwrap();
            ui.set_class(panel, &class, !is_on).unwrap();
            if step % 5 == 0 {
                let down = i32::try_from(step % 7).unwrap() * 25;
                ui.set_scroll(window, [U::ZERO, U::px(down)]).unwrap();
            }
            ui.flush();
            assert_eq!(ui.hovered(), ui.hit_test(point), "{x} {y}, step {step}");
            seen.insert(ui.hovered());
        }
    }
    assert!(
        seen.len() >= 8,
        "the pointer was over {} panels",
        seen.len()
    );
}

#[test]
fn a_pointer_that_rests_is_not_looked_under_until_something_moves_there() {
    use gemdota_ui::{Pointer, PointerEvent, UiTime};
    let mut ui = moving_panels();
    let point = [U::px(20), U::px(20)];
    ui.pointer(UiTime::ZERO, Pointer::Mouse, PointerEvent::Move(point))
        .unwrap();
    let hit_tested = |ui: &mut Ui, id: &str, class: &str| {
        let panel = ui.resolve(ui.root(), id).unwrap();
        let class = ui.class(class).unwrap();
        ui.set_class(panel, &class, true).unwrap();
        let work = ui.flush();
        assert!(work.changed > 0);
        work.hit_tested
    };
    assert_eq!(
        hit_tested(&mut ui, "Row0", "Lit"),
        0,
        "only its looks change"
    );
    assert_eq!(
        hit_tested(&mut ui, "Row2", "High"),
        0,
        "far from the pointer"
    );
    assert_eq!(hit_tested(&mut ui, "Cover", "Shown"), 1);
    assert_eq!(ui.hovered(), Some(ui.resolve(ui.root(), "Cover").unwrap()));
}

#[test]
fn lost_touch_clears_active_state_and_only_a_fresh_click_can_invoke_the_parent() {
    use gemdota_ui::{ActionId, Pointer, PointerEvent, UiTime};
    let mut ui = scene(
        node("Host", vec![node("Image", vec![])]),
        "Panel {width:80px;height:80px;}",
    );
    let action = ActionId::new(7, 42);
    ui.bind_action(ui.root(), Some(action)).unwrap();
    let point = [U::px(1); 2];
    let mut send = |event| ui.pointer(UiTime::ZERO, Pointer::Touch(5), event).unwrap();
    send(PointerEvent::Down(point));
    assert_eq!(send(PointerEvent::Lost).activate, None);
    assert_eq!(send(PointerEvent::Up(point)).activate, None);
    send(PointerEvent::Down(point));
    let target = send(PointerEvent::Up(point)).activate.unwrap();
    assert_eq!(target.panel, ui.root());
    assert_eq!(target.action, Some(action));
    assert!(ui.is_current(target));
    assert!(ui.hovered().is_none());
    ui.bind_action(ui.root(), None).unwrap();
    assert!(!ui.is_current(target));
}

#[test]
fn a_class_change_publishes_only_its_affected_rows_and_propagates_inheritance() {
    let mut ui = scene(
        node(
            "Row",
            vec![node("A", vec![node("Child", vec![])]), node("B", vec![])],
        ),
        "Panel{width:20px;height:20px;} .Selected #A { color:#fedcba; }",
    );
    let class = ui.class("Selected").unwrap();
    ui.set_class(ui.root(), &class, true).unwrap();
    let work = ui.flush();
    let id = |name| ui.resolve(ui.root(), name).unwrap();
    assert_eq!(work.styled, 3);
    assert_eq!(ui.changed(), [ui.root(), id("A"), id("Child")]);
    assert_eq!(
        ui.panel(id("Child")).unwrap().style.text.color,
        [254, 220, 186, 255]
    );
    assert_eq!(ui.panel(id("B")).unwrap().style.text.color, [255; 4]);
}

#[test]
fn installed_image_metadata_sizes_a_row_and_same_extent_asset_swaps_skip_layout() {
    use gemdota_ui::{Image, TextureId};
    use heatel::panorama::{Attribute, ImageRef};
    let mut image = node("Icon", vec![]);
    image.kind = "Image".into();
    image.attributes.push(Attribute {
        name: "src".into(),
        value: "panorama/images/icon_png.vtex".into(),
    });
    let xml = Layout {
        root: Some(node("Root", vec![image, node("Next", vec![])])),
        styles: vec![StyleInclude {
            path: "ui.css".into(),
        }],
        ..Layout::default()
    };
    let mut ui = Ui::from_styles(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        xml,
        |_| {
            let mut style = parse_css(
                "#Root{flow-children:right;} #Icon{height:30px;} #Next{width:3px;height:4px;}",
            )
            .unwrap();
            style.images.push(ImageRef {
                path: "panorama/images/icon_png.vtex".into(),
                width: 100,
                height: 50,
                crc32: 0,
            });
            Ok(style)
        },
    )
    .unwrap();
    let icon = ui.resolve(ui.root(), "Icon").unwrap();
    assert_eq!(rect(&ui, "Next").origin[0], U::px(60));
    ui.bind_image(
        icon,
        Some(Image::loaded(TextureId::new(7).unwrap(), [40, 40]).unwrap()),
    )
    .unwrap();
    ui.flush();
    assert_eq!(rect(&ui, "Next").origin[0], U::px(30));
    ui.bind_image(
        icon,
        Some(Image::loaded(TextureId::new(9).unwrap(), [40, 40]).unwrap()),
    )
    .unwrap();
    let work = ui.flush();
    assert_eq!((work.measured, work.arranged, work.changed), (0, 0, 1));
    ui.bind_image(icon, None).unwrap();
    ui.flush();
    assert_eq!(rect(&ui, "Next").origin[0], U::px(60));
}

#[test]
fn a_document_mounted_late_starts_its_animations_at_mount_time() {
    use gemdota_ui::{Document, UiTime};
    let at = UiTime::from_micros;
    let layout = Layout {
        root: Some(node("Badge", vec![])),
        styles: vec![StyleInclude {
            path: "badge.css".into(),
        }],
        ..Layout::default()
    };
    let doc = Document::from(layout).at(at(8_000_000));
    let mut ui=Ui::from_styles(DocumentId::new(1).unwrap(),Viewport::new(1920,1080).unwrap(),doc,|_|{
        Ok(parse_css("@keyframes 'Fade'{from { opacity:0; } to { opacity:1; }}
            #Badge{width:20px; height:20px; animation-name: Fade; animation-duration:1s;
                animation-timing-function:linear; animation-iteration-count:2; animation-direction:alternate;
                animation-fill-mode:forwards;}").unwrap())
    }).unwrap();
    assert_eq!(ui.time(), at(8_000_000));
    assert_eq!(ui.panels()[0].geometry.opacity.raw(), 0);
    ui.present(at(8_250_000)).unwrap();
    assert_eq!(ui.panels()[0].geometry.opacity.raw(), 16384);
    ui.present(at(9_250_000)).unwrap();
    assert_eq!(ui.panels()[0].geometry.opacity.raw(), 49152);
    ui.present(at(10_000_000)).unwrap();
    assert_eq!(ui.panels()[0].geometry.opacity.raw(), 0);
    assert!(!ui.has_motion());
}

#[test]
fn a_percentage_only_wrapper_takes_the_available_axis_but_still_fits_intrinsic_siblings() {
    let ui = scene(
        node(
            "Root",
            vec![
                node("Center", vec![node("Core", vec![])]),
                node("Card", vec![node("Overlay", vec![]), node("Body", vec![])]),
            ],
        ),
        "#Root{width:600px;height:300px;}#Center{width:100%;vertical-align:middle;}
        #Core,#Overlay{width:100%;height:100%;}#Body{width:50px;height:40px;}",
    );
    assert_eq!(rect(&ui, "Center"), Rect::px(0, 0, 600, 300));
    assert_eq!(rect(&ui, "Core"), Rect::px(0, 0, 600, 300));
    assert_eq!(rect(&ui, "Card"), Rect::px(0, 0, 50, 40));
    assert_eq!(rect(&ui, "Overlay"), Rect::px(0, 0, 50, 40));
}

/// The options in the window of an upgrade: each fits its text and has a ground over all of it. In
/// the game all of them are as high as the highest.
#[test]
fn options_with_a_ground_are_all_as_high_as_the_highest_in_their_row() {
    let option = |name: &str| {
        let ground = node(&format!("{name}Ground"), vec![]);
        node(name, vec![ground, node(&format!("{name}Text"), vec![])])
    };
    let plain = node("Plain", vec![node("PlainText", vec![])]);
    let ui = scene(
        node("Row", vec![option("Low"), option("High"), plain]),
        "#Row { flow-children: right; }
         #LowGround, #HighGround { width: 100%; height: 100%; }
         #LowText, #PlainText { width: 60px; height: 30px; }
         #HighText { width: 60px; height: 90px; }",
    );
    let heights = ["Low", "LowGround", "High", "Plain"].map(|name| rect(&ui, name).size[1]);
    assert_eq!(heights, [90, 90, 90, 30].map(U::px));
}
