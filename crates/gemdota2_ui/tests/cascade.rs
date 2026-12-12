use gemdota2_ui::{DocumentId, LayoutUnit as U, Length, Ui};
use heatel::panorama::{Attribute, Layout, Panel, StyleInclude};

#[test]
fn child_match_can_skip_a_nearer_descendant_and_inline_wins_source_ties() {
    let mut tree = Panel {
        kind: "Label".into(),
        id: Some("Name".into()),
        attributes: vec![Attribute {
            name: "style".into(),
            value: "margin-left: -2px;".into(),
        }],
        ..Panel::default()
    };
    for class in ["B", "X", "B", "A"] {
        tree = Panel {
            kind: "Panel".into(),
            classes: vec![class.into()],
            children: vec![tree],
            ..Panel::default()
        };
    }
    let xml = Layout {
        root: Some(tree),
        styles: vec![StyleInclude {
            path: "example.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = "
        @define pink: #fab;
        .A > .B Label:not(.Disabled) { color: pink; }
        Label { color: #000; }
        #Name { margin: 1px 2px; width: 23px; width: 31px; }
    ";
    let mut ui = Ui::from_styles(
        DocumentId::new(8).unwrap(),
        gemdota2_ui::Viewport::new(1920, 1080).unwrap(),
        xml,
        |_| Ok(heatel::panorama::parse_css(css).unwrap()),
    )
    .unwrap();
    let name = ui.resolve(ui.root(), "Name").unwrap();
    let style = &ui.panel(name).unwrap().style;
    assert_eq!(style.text.color, [255, 170, 187, 255]);
    assert_eq!(
        style.layout.margin.map(|m| m.resolve(U::ZERO)),
        [1, 2, 1, -2].map(U::px)
    );
    assert_eq!(style.layout.size[0], Length::Px(U::px(31)));
    assert!(ui.class("NotDeclared").is_err());
    let disabled = ui.class("Disabled").unwrap();
    ui.set_class(name, &disabled, true).unwrap();
    ui.flush();
    assert_eq!(ui.panel(name).unwrap().style.text.color, [0, 0, 0, 255]);
}

#[test]
fn dialog_scope_shadows_parent_and_user_text_is_never_interpreted() {
    use gemdota2_ui::{PlayerText, UiText, Viewport};
    let label = Panel {
        kind: "Label".into(),
        attributes: vec![
            Attribute {
                name: "text".into(),
                value: "{s:user} ({d:points})".into(),
            },
            Attribute {
                name: "html".into(),
                value: "true".into(),
            },
        ],
        ..Panel::default()
    };
    let root = Panel {
        kind: "Panel".into(),
        children: vec![label.clone(), label],
        ..Panel::default()
    };
    let xml = Layout {
        root: Some(root),
        ..Layout::default()
    };
    let mut ui = Ui::new(
        DocumentId::new(4).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        xml,
        |_| None,
    )
    .unwrap();
    let scoreboard = ui.integer_var(ui.root(), "points").unwrap();
    let second = ui.integer_var(ui.panels()[2].id, "points").unwrap();
    let user = ui.text_var(ui.root(), "user").unwrap();
    ui.set_text(
        &user,
        UiText::Player(PlayerText::new("<b>{d:points}</b>").unwrap()),
    )
    .unwrap();
    ui.set_integer(&second, 7).unwrap();
    ui.set_integer(&scoreboard, -1).unwrap();
    ui.flush();
    assert_eq!(
        ui.panels()[1].text.as_deref(),
        Some("<b>{d:points}</b> (-1)")
    );
    assert_eq!(
        ui.panels()[2].text.as_deref(),
        Some("<b>{d:points}</b> (7)")
    );
}
