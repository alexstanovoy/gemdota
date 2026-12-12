use gemdota2_ui::{DocumentId, LayoutUnit as U, Rect, Ui, Viewport, Work};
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
