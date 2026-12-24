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

#[test]
fn native_widget_styles_apply_only_inside_their_instance_and_share_imports() {
    use gemdota2_ui::{Document, Viewport};
    let label = Panel {
        kind: "Label".into(),
        id: Some("Name".into()),
        ..Panel::default()
    };
    let widget = Panel {
        kind: "Widget".into(),
        id: Some("Child".into()),
        ..Panel::default()
    };
    let host = Panel {
        kind: "Panel".into(),
        children: vec![label.clone(), widget.clone()],
        ..Panel::default()
    };
    let wrap = |root: Panel, path: &str| Layout {
        root: Some(root),
        styles: vec![StyleInclude { path: path.into() }],
        ..Layout::default()
    };
    let mut doc = Document::from(wrap(host, "base.css"));
    doc.register(wrap(
        Panel {
            children: vec![label],
            ..widget
        },
        "child.css",
    ))
    .unwrap();
    let mut loads = vec![];
    let ui = Ui::from_styles(
        DocumentId::new(5).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        doc,
        |path| {
            loads.push(path.to_owned());
            let sheet = match path {
                "base.vcss_c" => "Label{color:blue;}",
                "child.vcss_c" => "@import url(\"base.css\"); Label{color:red;}",
                _ => panic!("unexpected path {path}"),
            };
            Ok(heatel::panorama::parse_css(sheet).unwrap())
        },
    )
    .unwrap();
    assert_eq!(loads, ["base.vcss_c", "child.vcss_c"]);
    assert_eq!(ui.panels()[1].style.text.color, [0, 0, 255, 255]);
    let child = ui.resolve(ui.root(), "Child").unwrap();
    let name = ui.resolve(child, "Name").unwrap();
    assert_eq!(ui.panel(name).unwrap().style.text.color, [255, 0, 0, 255]);
}

#[test]
fn stale_handles_and_invalid_pack_paths_are_rejected_before_mutation() {
    use gemdota2_ui::{Error, UiTime, Viewport};
    let viewport = Viewport::new(1920, 1080).unwrap();
    let xml = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            ..Panel::default()
        }),
        ..Layout::default()
    };
    let old = Ui::new(DocumentId::new(1).unwrap(), viewport, xml.clone(), |_| None).unwrap();
    let mut ui = Ui::new(DocumentId::new(2).unwrap(), viewport, xml.clone(), |_| None).unwrap();
    assert!(matches!(
        ui.set_visible(old.root(), false),
        Err(Error::StaleHandle)
    ));
    assert_eq!(
        ui.present(UiTime::ZERO).unwrap(),
        gemdota2_ui::Work::default()
    );
    let invalid = Layout {
        styles: vec![StyleInclude {
            path: "../outside.css".into(),
        }],
        ..xml
    };
    let result = Ui::new(DocumentId::new(3).unwrap(), viewport, invalid, |_| {
        panic!("invalid path sent to reader")
    });
    assert!(matches!(result,Err(Error::InvalidPath(path)) if path=="../outside.css"));
}

/// `Hide Names` on the card of spells is such a label: the card is closed at first, and once it is
/// open another label stands in its place.
#[test]
fn a_text_that_comes_to_be_seen_later_has_its_capitals() {
    let label = Panel {
        kind: "Label".into(),
        id: Some("Late".into()),
        attributes: vec![Attribute {
            name: "text".into(),
            value: "Hide Names".into(),
        }],
        ..Panel::default()
    };
    let xml = Layout {
        root: Some(Panel {
            kind: "Panel".into(),
            children: vec![Panel {
                kind: "Panel".into(),
                id: Some("Card".into()),
                classes: vec!["Closed".into(), "Short".into()],
                children: vec![label],
                ..Panel::default()
            }],
            ..Panel::default()
        }),
        styles: vec![StyleInclude {
            path: "example.vcss".into(),
        }],
        ..Layout::default()
    };
    let css = "
        Label { text-transform: uppercase; }
        .Closed, .Short Label { visibility: collapse; }
    ";
    let mut ui = Ui::from_styles(
        DocumentId::new(9).unwrap(),
        gemdota2_ui::Viewport::new(1920, 1080).unwrap(),
        xml,
        |_| Ok(heatel::panorama::parse_css(css).unwrap()),
    )
    .unwrap();
    ui.flush();
    let card = ui.resolve(ui.root(), "Card").unwrap();
    for class in ["Closed", "Short"] {
        let class = ui.class(class).unwrap();
        ui.set_class(card, &class, false).unwrap();
        ui.flush();
    }
    let late = ui.resolve(ui.root(), "Late").unwrap();
    assert_eq!(ui.panel(late).unwrap().text.as_deref(), Some("HIDE NAMES"));
}
