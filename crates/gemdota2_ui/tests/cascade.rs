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
