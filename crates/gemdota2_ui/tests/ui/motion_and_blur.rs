use gemdota2_ui::{
    DocumentId, LayoutUnit as U, Pointer, PointerEvent, Ratio, Ui, UiTime, Viewport,
    draw::{OffscreenSource, Source},
};
use heatel::panorama::{Attribute, Layout, Panel, StyleInclude, parse_css};

fn panel(kind: &str, id: &str, classes: &[&str], children: Vec<Panel>) -> Panel {
    Panel {
        kind: kind.into(),
        id: Some(id.into()),
        classes: classes.iter().map(|c| (*c).into()).collect(),
        children,
        ..Panel::default()
    }
}

fn mount(css: &str, root: Panel) -> Ui {
    let vp = Viewport::new(1920, 1080).expect("viewport");
    let layout = Layout {
        styles: vec![StyleInclude {
            path: "test.css".into(),
        }],
        root: Some(root),
        ..Layout::default()
    };
    let sheet = parse_css(css).expect("parse css");
    let mut ui = Ui::from_styles(DocumentId::new(401).unwrap(), vp, layout, |_| {
        Ok(sheet.clone())
    })
    .expect("mount ui");
    ui.flush();
    ui
}

#[test]
fn opacity_zero_dormancy_pauses_and_reawakens_children_cleanly() {
    let css = r#"
        #Root { width: 1920px; height: 1080px; }
        #Box {
            width: 100px; height: 100px;
            opacity: 1.0;
            background-color: #ff8000ff;
            transition-property: opacity;
            transition-duration: 0.2s;
            transition-timing-function: linear;
        }
        #Box.Hidden { opacity: 0.0; }
        #Child {
            width: 40px; height: 40px;
            background-color: #00ff00ff;
            animation: Spin 1.0s linear infinite;
        }
        @keyframes Spin {
            0% { background-color: #00ff00ff; }
            100% { background-color: #0000ffff; }
        }
    "#;
    let mut ui = mount(
        css,
        panel(
            "Panel",
            "Root",
            &[],
            vec![panel(
                "Panel",
                "Box",
                &[],
                vec![panel("Panel", "Child", &[], vec![])],
            )],
        ),
    );
    let bx = ui.resolve(ui.root(), "Box").unwrap();
    let child = ui.resolve(ui.root(), "Child").unwrap();
    ui.present(UiTime::from_micros(0)).unwrap();
    assert!(ui.has_motion());
    assert!(ui.draw_list().quads().len() >= 2);

    let hidden = ui.class("Hidden").unwrap();
    ui.set_class(bx, &hidden, true).unwrap();
    ui.present(UiTime::from_micros(100_000)).unwrap();
    assert!(ui.panel(bx).unwrap().style.opacity > Ratio::ZERO);
    // Settled at opacity 0 -> node & child become dormant, no motion ticks, no quads emitted.
    ui.present(UiTime::from_micros(300_000)).unwrap();
    assert_eq!(ui.panel(bx).unwrap().style.opacity, Ratio::ZERO);
    assert!(!ui.has_motion());
    assert!(ui.draw_list().quads().is_empty());

    // Re-awakening restores animation and visibility cleanly.
    ui.set_class(bx, &hidden, false).unwrap();
    ui.present(UiTime::from_micros(400_000)).unwrap();
    assert!(ui.has_motion());
    ui.present(UiTime::from_micros(450_000)).unwrap();
    assert!(ui.panel(bx).unwrap().style.opacity > Ratio::ZERO);
    assert!(ui.draw_list().quads().iter().any(|q| q.panel == child));
}

#[test]
fn trigger_class_and_restart_animation_replay_keyframes_from_zero() {
    let css = r#"
        @keyframes Flash {
            0% { background-color: #ff0000ff; }
            100% { background-color: #0000ffff; }
        }
        #Root { width: 1920px; height: 1080px; }
        #Row { width: 200px; height: 40px; background-color: #101010ff; }
        #Row.Enter { animation: Flash 1.0s linear 0.0s 1 normal forwards; }
    "#;
    let mut ui = mount(
        css,
        panel(
            "Panel",
            "Root",
            &[],
            vec![panel("Panel", "Row", &[], vec![])],
        ),
    );
    let row = ui.resolve(ui.root(), "Row").unwrap();
    ui.trigger_class(row, "Enter").unwrap();
    ui.present(UiTime::from_micros(0)).unwrap();
    assert_eq!(
        ui.panel(row).unwrap().style.background,
        Some([255, 0, 0, 255])
    );

    ui.present(UiTime::from_micros(1_000_000)).unwrap();
    assert_eq!(
        ui.panel(row).unwrap().style.background,
        Some([0, 0, 255, 255])
    );
    assert!(!ui.has_motion());

    // Re-triggering replays Flash from t=0 even though .Enter was already set.
    ui.trigger_class(row, "Enter").unwrap();
    ui.present(UiTime::from_micros(1_250_000)).unwrap();
    assert!(ui.has_motion());
    let bg = ui.panel(row).unwrap().style.background.unwrap();
    assert!(
        bg[0] > 200 && bg[2] < 60,
        "expected restarted near red, got {bg:?}"
    );

    ui.present(UiTime::from_micros(2_500_000)).unwrap();
    assert_eq!(
        ui.panel(row).unwrap().style.background,
        Some([0, 0, 255, 255])
    );
    ui.restart_animation(row).unwrap();
    ui.present(UiTime::from_micros(2_500_000)).unwrap();
    assert_eq!(
        ui.panel(row).unwrap().style.background,
        Some([255, 0, 0, 255])
    );
}

#[test]
fn active_pointer_skips_ancestor_restyle_unless_stylesheet_uses_ancestor_active() {
    let simple_css = r#"
        #Root { width: 1920px; height: 1080px; }
        #Wrap { width: 200px; height: 200px; }
        #Btn { width: 100px; height: 50px; background-color: #202020ff; }
        #Btn:active { background-color: #ffffffff; }
    "#;
    let mut ui = mount(
        simple_css,
        panel(
            "Panel",
            "Root",
            &[],
            vec![panel(
                "Panel",
                "Wrap",
                &[],
                vec![panel("Panel", "Btn", &[], vec![])],
            )],
        ),
    );
    let btn = ui.resolve(ui.root(), "Btn").unwrap();
    let pt = [U::px(20), U::px(20)];
    let _ = ui
        .pointer(
            UiTime::from_micros(0),
            Pointer::Mouse,
            PointerEvent::Move(pt),
        )
        .unwrap();
    ui.present(UiTime::from_micros(0)).unwrap();

    let down = ui
        .pointer(
            UiTime::from_micros(10_000),
            Pointer::Mouse,
            PointerEvent::Down(pt),
        )
        .unwrap();
    assert_eq!(
        ui.panel(btn).unwrap().style.background,
        Some([255, 255, 255, 255])
    );
    // Releasing :active when #Btn is already focused must only restyle #Btn (no ancestor chain walk).
    let up = ui
        .pointer(
            UiTime::from_micros(20_000),
            Pointer::Mouse,
            PointerEvent::Up(pt),
        )
        .unwrap();
    assert!(down.work.styled >= 1);
    assert_eq!(
        up.work.styled, 1,
        "only #Btn should restyle on pointer up without ancestor :active selectors"
    );

    // When a stylesheet DOES use an ancestor :active rule, the descendant MUST update.
    let ancestor_css = r#"
        #Root { width: 1920px; height: 1080px; }
        #Wrap { width: 200px; height: 200px; }
        #Btn { width: 100px; height: 50px; background-color: #202020ff; }
        #Wrap:active #Btn { background-color: #00ff00ff; }
    "#;
    let mut ui2 = mount(
        ancestor_css,
        panel(
            "Panel",
            "Root",
            &[],
            vec![panel(
                "Panel",
                "Wrap",
                &[],
                vec![panel("Panel", "Btn", &[], vec![])],
            )],
        ),
    );
    let btn2 = ui2.resolve(ui2.root(), "Btn").unwrap();
    let _ = ui2
        .pointer(
            UiTime::from_micros(0),
            Pointer::Mouse,
            PointerEvent::Down(pt),
        )
        .unwrap();
    ui2.present(UiTime::from_micros(0)).unwrap();
    assert_eq!(
        ui2.panel(btn2).unwrap().style.background,
        Some([0, 255, 0, 255])
    );
}

#[test]
fn per_panel_layer_blur_isolates_subtrees_and_skips_empty_panels() {
    let css = r#"
        #Root { width: 1920px; height: 1080px; }
        #Glow {
            x: 100px; y: 100px; width: 80px; height: 80px;
            opacity: 0.5;
            wash-color: #ffaa00ff;
            blur: gaussian(4, 2, 2);
        }
        #GlowChild {
            width: 60px; height: 60px;
            background-color: #ffffffff;
        }
        #EmptyBlur {
            x: 300px; y: 100px; width: 100px; height: 100px;
            blur: gaussian(6);
        }
        #SecondBlur {
            x: 500px; y: 100px; width: 40px; height: 40px;
            background-color: #00ccffff;
            blur: gaussian(3);
        }
    "#;
    let ui = mount(
        css,
        panel(
            "Panel",
            "Root",
            &[],
            vec![
                panel(
                    "Panel",
                    "Glow",
                    &[],
                    vec![panel("Panel", "GlowChild", &[], vec![])],
                ),
                panel("Panel", "EmptyBlur", &[], vec![]),
                panel("Panel", "SecondBlur", &[], vec![]),
            ],
        ),
    );
    let list = ui.draw_list();
    // EmptyBlur emits zero quads so it must NOT create a blur layer or bleed terrain.
    assert_eq!(list.blur_layers().len(), 2);
    let l0 = &list.blur_layers()[0];
    let l1 = &list.blur_layers()[1];
    // Both ways and both passes of the first one add up to 7.2 pixels, of which the game takes six.
    assert_eq!(l0.sigma_q6, 6 * 64);
    assert_eq!(l1.sigma_q6, 230);

    // Child quad inside l0 must be rendered at full opacity (root opacity 0.5 applies on composite quad).
    assert_eq!(l0.quads.len(), 1);
    assert_eq!(l0.quads[0].tint, [255, 255, 255, 255]);

    // Main draw list contains exactly two LayerBlur composite quads, with l0 carrying root opacity + wash.
    let layer_quads: Vec<_> = list
        .quads()
        .iter()
        .filter(|q| {
            matches!(
                q.source,
                Source::Offscreen(OffscreenSource::LayerBlur { .. })
            )
        })
        .collect();
    assert_eq!(layer_quads.len(), 2);
    // An opaque wash turns white into its own colour: the game paints white under `#616d7e` so.
    assert_eq!(layer_quads[0].tint, [255, 170, 0, 128]);
    assert_eq!(layer_quads[1].tint, [255, 255, 255, 255]);
    // Padded bounds for l0 must strictly enclose the 100..160 child quad by three deviations on X.
    assert!(l0.bounds_q6[0] <= (100 - 18) * 64);
    assert!(l0.bounds_q6[2] >= (160 + 18) * 64);
}

/// The ground of the settings fades 600 pixels down, however long their list is.
#[test]
fn a_gradient_is_as_long_as_its_pixels_tell_whatever_the_size_of_the_panel() {
    let css = "
        Panel { width: 200px; background-color: gradient( radial, 0% 0%, 50% 30px, 100% 600px,
            from( #ffffff11 ), to( #ffffff00 ) ); }
        #Short { height: 300px; }
        #Long { height: 600px; }
    ";
    let mut shapes = Vec::new();
    for name in ["Short", "Long"] {
        let ui = mount(css, panel("Panel", name, &[], vec![]));
        let list = ui.draw_list();
        let gradient = list.quads()[0].gradient.expect("a gradient");
        shapes.push((gradient.points_q16, gradient.radii_q16));
    }
    let share = |percent: i32| (percent * 65536 + 50) / 100;
    assert_eq!(
        shapes[0],
        ([0, 0, share(50), share(10)], [share(100), share(200)])
    );
    assert_eq!(
        shapes[1],
        ([0, 0, share(50), share(5)], [share(100), share(100)])
    );
}

/// The game filters a panel with all that is in it as one: a card of the hero grid that is filtered
/// out is dark and grey although its picture is a panel of its own.
#[test]
fn filters_of_a_panel_hold_for_all_that_is_in_it() {
    let css = "
        #Card { width: 100px; height: 100px; }
        #Card.Filtered { brightness: 0.5; saturation: 0.25; wash-color: #00ff00ff; }
        #Picture { width: 50px; height: 50px; saturation: 0.5; }
        #Fill { width: 50px; height: 50px; background-color: #ffffff; }
    ";
    let mut picture = panel("Image", "Picture", &[], vec![]);
    picture.attributes.push(Attribute {
        name: "src".into(),
        value: "s2r://panorama/images/a_png.vtex".into(),
    });
    let children = vec![picture, panel("Panel", "Fill", &[], vec![])];
    let mut ui = mount(css, panel("Panel", "Card", &[], children));
    let filters = |ui: &Ui| {
        let list = ui.draw_list();
        let quads = list.quads().iter();
        let quads = quads.map(|quad| (quad.brightness, quad.saturation, quad.tint));
        quads.collect::<Vec<_>>()
    };
    let [none, quarter, half] = [1 << 16, 1 << 14, 1 << 15].map(Ratio::from_raw);
    let white = [255; 4];
    assert_eq!(filters(&ui), [(none, half, white), (none, none, white)]);

    let card = ui.root();
    let filtered = ui.class("Filtered").unwrap();
    ui.set_class(card, &filtered, true).unwrap();
    ui.flush();
    let eighth = quarter.raw() / 2;
    let green = [0, 255, 0, 255];
    // Half of the light of white is 188 of 255. A plain colour has its filters done already.
    assert_eq!(
        filters(&ui),
        [
            (half, Ratio::from_raw(eighth), green),
            (none, none, [0, 188, 0, 255]),
        ]
    );
}
