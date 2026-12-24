use gemdota2_ui::{Cue, DocumentId, LayoutUnit as U, Pointer, PointerEvent, Ui, UiTime, Viewport};
use heatel::panorama::{Attribute, Layout, Panel, StyleInclude, parse_css};

const LAYOUT: &str = "
    #Shop { width: 400px; height: 400px; flow-children: right; }
    #Buy, #Sell, #Art { width: 100px; height: 100px; }
";
const BUY: i32 = 10;
const SELL: i32 = 110;
const ART: i32 = 210;

/// A shop with two buttons and a picture that does nothing.
fn shop(rules: &str) -> Ui {
    let panel = |kind: &str, id: &str, activates: bool| Panel {
        kind: kind.into(),
        id: Some(id.into()),
        attributes: activates
            .then(|| Attribute {
                name: "onactivate".into(),
                value: "Trade()".into(),
            })
            .into_iter()
            .collect(),
        ..Panel::default()
    };
    let xml = Layout {
        root: Some(Panel {
            children: vec![
                panel("Button", "Buy", true),
                panel("Button", "Sell", true),
                panel("Panel", "Art", false),
            ],
            ..panel("Panel", "Shop", false)
        }),
        styles: vec![StyleInclude {
            path: "example.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = format!("{LAYOUT}{rules}");
    let id = DocumentId::new(9).unwrap();
    let viewport = Viewport::new(1920, 1080).unwrap();
    Ui::from_styles(id, viewport, xml, |_| Ok(parse_css(&css).unwrap())).unwrap()
}

fn style(name: &str) -> Cue {
    Cue(format!("\"{name}\"").into())
}

fn send(ui: &mut Ui, pointer: Pointer, event: PointerEvent) -> Vec<Cue> {
    ui.pointer(UiTime::default(), pointer, event).unwrap();
    ui.drain_cues().collect()
}

fn at(x: i32) -> [U; 2] {
    [U::px(x), U::px(10)]
}

#[test]
fn a_rule_sounds_once_when_it_starts_and_once_when_it_stops_applying() {
    let mut ui = shop(
        r#"
        #Shop.Open { sound: "Shop.PanelUp"; sound-out: "Shop.PanelDown"; }
        #Shop.Wide { width: 800px; }
        "#,
    );
    let root = ui.root();
    let [open, wide] = ["Open", "Wide"].map(|name| ui.class(name).unwrap());
    let mut step = |class, on| {
        ui.set_class(root, class, on).unwrap();
        ui.flush();
        ui.drain_cues().collect::<Vec<_>>()
    };
    assert_eq!(step(&open, true), [style("Shop.PanelUp")]);
    assert_eq!(step(&wide, true), [], "an unrelated change");
    assert_eq!(step(&open, false), [style("Shop.PanelDown")]);
}

#[test]
fn a_document_opens_silently_whatever_its_rules_name() {
    let mut ui = shop(r#"#Shop { sound: "ui_topmenu_activate"; }"#);
    assert_eq!(ui.drain_cues().count(), 0);
}

/// What a control is heard to do as the pointer comes to it, presses it, lets it go and leaves.
fn visit(ui: &mut Ui, pointer: Pointer, x: i32) -> [Vec<Cue>; 4] {
    let there = at(x);
    [
        PointerEvent::Move(there),
        PointerEvent::Down(there),
        PointerEvent::Up(there),
        PointerEvent::Move(at(ART)),
    ]
    .map(|event| send(ui, pointer, event))
}

const SILENT: [Vec<Cue>; 4] = [vec![], vec![], vec![], vec![]];

#[test]
fn a_control_whose_rules_name_no_sound_is_silent_whatever_the_pointer_does() {
    let mut ui = shop("#Buy:hover { width: 101px; } #Buy:active { height: 99px; }");
    for x in [BUY, SELL, ART] {
        assert_eq!(visit(&mut ui, Pointer::Mouse, x), SILENT, "{x}");
        assert_eq!(visit(&mut ui, Pointer::Touch(1), x), SILENT, "{x}");
    }
}

#[test]
fn a_button_is_heard_once_when_it_is_pressed_and_never_when_it_is_let_go() {
    let mut ui = shop(r#"#Buy:active { sound: "ui_generic_button_click"; }"#);
    let heard = [
        vec![],
        vec![style("ui_generic_button_click")],
        vec![],
        vec![],
    ];
    assert_eq!(visit(&mut ui, Pointer::Mouse, BUY), heard);
    assert_eq!(visit(&mut ui, Pointer::Mouse, BUY), heard, "each time");
}

#[test]
fn a_card_is_heard_once_when_the_pointer_comes_to_it_and_not_again_when_it_is_let_go() {
    let mut ui = shop(r#"#Buy:hover { sound: "UI.HeroCard.Hover"; }"#);
    let heard = [vec![style("UI.HeroCard.Hover")], vec![], vec![], vec![]];
    assert_eq!(visit(&mut ui, Pointer::Mouse, BUY), heard);
    // Pressed or not, it is under the pointer all the same.
    let mut ui = shop(r#"#Buy:hover, #Buy:active { sound: "UI.HeroCard.Hover"; }"#);
    assert_eq!(visit(&mut ui, Pointer::Mouse, BUY), heard);
}

#[test]
fn a_rule_that_takes_over_sounds_and_so_does_the_one_it_gives_way_to() {
    let mut ui = shop(
        r#"
        #Buy:hover { sound: "ui_select_arrow"; }
        #Buy:active { sound: "ui_select_blue"; }
        #Sell:hover { sound: "ui_select_arrow"; }
        #Sell:active { sound: ""; }
        "#,
    );
    let [arrow, blue] = ["ui_select_arrow", "ui_select_blue"].map(style);
    let heard = [vec![arrow.clone()], vec![blue], vec![arrow.clone()], vec![]];
    assert_eq!(visit(&mut ui, Pointer::Mouse, BUY), heard);
    let heard = [vec![arrow.clone()], vec![], vec![arrow], vec![]];
    assert_eq!(visit(&mut ui, Pointer::Mouse, SELL), heard, "by silence");
}

#[test]
fn a_parting_sound_waits_until_no_rule_names_one() {
    let mut ui = shop(
        r#"
        #Buy:hover, #Sell:hover { sound-out: "ui.click_forward"; }
        #Buy:active { sound-out: "ui_select_md"; }
        #Sell:active { sound-out: ""; }
        "#,
    );
    let heard = [vec![], vec![], vec![], vec![style("ui.click_forward")]];
    for (x, by) in [(BUY, "another"), (SELL, "an empty one")] {
        assert_eq!(visit(&mut ui, Pointer::Mouse, x), heard, "replaced by {by}");
    }
}

#[test]
fn a_button_held_while_the_pointer_wanders_off_and_back_sounds_its_press_once() {
    let mut ui = shop(r#"#Buy:active { sound: "ui_generic_button_click"; }"#);
    let mut mouse = |event| send(&mut ui, Pointer::Mouse, event);
    assert_eq!(mouse(PointerEvent::Move(at(BUY))), []);
    let down = mouse(PointerEvent::Down(at(BUY)));
    assert_eq!(down, [style("ui_generic_button_click")]);
    assert_eq!(mouse(PointerEvent::Move(at(ART))), [], "off");
    assert_eq!(mouse(PointerEvent::Move(at(BUY))), [], "and back");
    assert_eq!(mouse(PointerEvent::Move(at(ART))), [], "and off again");
    assert_eq!(mouse(PointerEvent::Up(at(ART))), [], "let go outside");
}

#[test]
fn a_finger_is_heard_to_press_as_a_mouse_is() {
    let mut ui = shop(r#"#Buy:active { sound: "ui_generic_button_click"; }"#);
    let mut finger = |event| send(&mut ui, Pointer::Touch(1), event);
    let down = finger(PointerEvent::Down(at(BUY)));
    assert_eq!(down, [style("ui_generic_button_click")]);
    assert_eq!(finger(PointerEvent::Up(at(BUY))), []);
}
