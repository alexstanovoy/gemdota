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
    Cue::Style(format!("\"{name}\"").into())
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

#[test]
fn a_control_with_a_sound_of_its_own_is_not_given_the_plain_one_as_well() {
    let mut ui = shop(
        r#"
        #Shop { sound: ""; }
        #Buy:active { sound: "ui_generic_button_click"; }
        "#,
    );
    let mut buy = |event| send(&mut ui, Pointer::Mouse, event);
    buy(PointerEvent::Move(at(BUY)));
    let down = buy(PointerEvent::Down(at(BUY)));
    assert_eq!(down, [style("ui_generic_button_click")]);
    assert_eq!(buy(PointerEvent::Up(at(BUY))), []);
}

#[test]
fn a_control_without_a_sound_is_heard_when_pointed_at_pressed_and_released() {
    let mut ui = shop("");
    let mut mouse = |event| send(&mut ui, Pointer::Mouse, event);
    assert_eq!(mouse(PointerEvent::Move(at(BUY))), [Cue::Hover]);
    assert_eq!(mouse(PointerEvent::Move(at(BUY + 1))), [], "the same one");
    assert_eq!(mouse(PointerEvent::Move(at(SELL))), [Cue::Hover]);
    assert_eq!(mouse(PointerEvent::Down(at(SELL))), [Cue::Press]);
    assert_eq!(mouse(PointerEvent::Up(at(SELL))), [Cue::Release]);
}

#[test]
fn a_picture_is_silent_and_a_press_dragged_away_never_releases() {
    let mut ui = shop("");
    let mut mouse = |event| send(&mut ui, Pointer::Mouse, event);
    assert_eq!(mouse(PointerEvent::Move(at(ART))), []);
    assert_eq!(mouse(PointerEvent::Down(at(ART))), []);
    assert_eq!(mouse(PointerEvent::Up(at(ART))), []);
    assert_eq!(mouse(PointerEvent::Down(at(BUY))), [Cue::Press]);
    assert_eq!(mouse(PointerEvent::Up(at(ART))), []);
}

#[test]
fn a_finger_presses_without_hovering_first() {
    let mut ui = shop("");
    let mut finger = |event| send(&mut ui, Pointer::Touch(1), event);
    assert_eq!(finger(PointerEvent::Move(at(BUY))), []);
    assert_eq!(finger(PointerEvent::Down(at(BUY))), [Cue::Press]);
    assert_eq!(finger(PointerEvent::Up(at(BUY))), [Cue::Release]);
}
