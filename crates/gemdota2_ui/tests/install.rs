use gemdota2_ui::{Align, DocumentId, Flow, LayoutUnit as U, Length, Ui, Visibility};
use heatel::{DirSource, Vpk, panorama::read_layout};

fn install() -> (DirSource, Vpk) {
    let source = DirSource::new(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let vpk = Vpk::open(&source, "pak01_dir.vpk").unwrap();
    (source, vpk)
}

fn stock_with(path: &str, setup: impl FnOnce(&mut gemdota2_ui::Document, &DirSource, &Vpk)) -> Ui {
    let (source, vpk) = install();
    let xml = read_layout(
        &vpk.read_file(&source, &format!("panorama/layout/{path}.vxml_c"))
            .unwrap(),
    )
    .unwrap();
    let mut xml = gemdota2_ui::Document::from(xml);
    setup(&mut xml, &source, &vpk);
    let core = DirSource::new(
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap()).join("../core"),
    );
    let shared = Vpk::open(&core, "pak01_dir.vpk").unwrap();
    Ui::new(
        DocumentId::new(1).unwrap(),
        gemdota2_ui::Viewport::new(1920, 1080).unwrap(),
        xml,
        |path| {
            if vpk.get(path).is_some() {
                vpk.read_file(&source, path).ok()
            } else {
                shared.read_file(&core, path).ok()
            }
        },
    )
    .unwrap()
}

#[test]
fn ability_header_inherits_dotastyles_and_the_detail_sheet_overrides_label_defaults() {
    // Build 6997, panorama/styles/{dotastyles,ability_details}.vcss_c.
    let mut ui = stock_with("ability_details", |_, _, _| {});
    let header = ui.resolve(ui.root(), "AbilityHeader").unwrap();
    let name = ui.resolve(header, "AbilityName").unwrap();
    let level = ui.resolve(header, "AbilityLevel").unwrap();
    assert_eq!(ui.panel(header).unwrap().style.layout.flow, Flow::Right);
    let label = ui.panel(name).unwrap();
    assert_eq!(label.attr("text"), Some("#DOTA_AbilityTooltip_Name"));
    assert_eq!(label.style.text.color, [225, 225, 225, 255]);
    assert_eq!(label.style.text.size, U::px(18));
    assert_eq!(label.style.text.family.split(',').next(), Some("Reaver"));
    assert_eq!(label.style.text.spacing, U::from_raw(32));
    assert_eq!(label.style.layout.padding[3], Length::Px(U::px(4)));
    let value = ui.panel(level).unwrap();
    assert_eq!(value.attr("text"), Some("#DOTA_AbilityTooltip_Level"));
    assert_eq!(value.style.layout.align, [Align::End, Align::Center]);
    assert_eq!(value.style.text.size, U::px(15));
    let ability = ui.class("IsAbility").unwrap();
    let fake = ui.class("IsFakeItem").unwrap();
    ui.set_class(ui.root(), &ability, true).unwrap();
    ui.set_class(ui.root(), &fake, true).unwrap();
    ui.flush();
    assert_eq!(
        ui.panel(name).unwrap().style.layout.padding[3],
        Length::Px(U::px(8))
    );
    assert_eq!(
        ui.panel(level).unwrap().style.layout.visibility,
        Visibility::Collapse
    );
}

#[test]
fn four_ability_buttons_match_the_build_6997_hud_panel_dump() {
    use gemdota2_ui::Rect;
    use heatel::panorama::Panel;
    // The native widget creates four copies of the installed button layout
    // for the captured ability list. It contributes no sizes or positions.
    let ui = stock_with("hud/dota_hud_ability_list", |list, source, vpk| {
        let button = read_layout(
            &vpk.read_file(source, "panorama/layout/hud/dota_hud_ability_panel.vxml_c")
                .unwrap(),
        )
        .unwrap();
        let kind = button.root.as_ref().unwrap().kind.clone();
        list.register(button).unwrap();
        let mut slots = list.layout.root.take().unwrap();
        slots.id = Some("abilities".into());
        for index in 0..4 {
            let mut slot = Panel {
                kind: kind.clone(),
                ..Panel::default()
            };
            slot.id = Some(format!("Ability{index}"));
            slots.children.push(slot);
        }
        list.layout.root = Some(Panel {
            kind: "Panel".into(),
            classes: vec!["Reborn".into()],
            children: vec![slots],
            ..Panel::default()
        });
    });
    // Dota HUD with the first ability tooltip, 1920x1080. All coordinates
    // relative to DOTAAbilityList at (820, 850) in the client dump.
    let list = ui.resolve(ui.root(), "abilities").unwrap();
    assert_eq!(
        ui.panel(list).unwrap().geometry.rect,
        Rect::px(0, 0, 256, 180)
    );
    assert!(matches!(
        ui.resolve(list, "AbilityImage"),
        Err(gemdota2_ui::Error::AmbiguousPanel(_))
    ));
    for (n, x) in [-2, 63, 128, 193].into_iter().enumerate() {
        let slot = ui.resolve(list, &format!("Ability{n}")).unwrap();
        let rect = |id| ui.panel(id).unwrap().geometry.rect;
        assert_eq!(rect(slot), Rect::px(x, 0, 65, 180));
        assert_eq!(
            rect(ui.resolve(slot, "ButtonWell").unwrap()),
            Rect::px(x + 2, 91, 63, 64)
        );
        assert_eq!(
            rect(ui.resolve(slot, "AbilityImage").unwrap()),
            Rect::px(x + 9, 98, 49, 50)
        );
    }
}

#[test]
fn changing_the_selected_ability_changes_only_its_localized_dialog_fields() {
    use gemdota2_ui::{Locale, UiText, Work};
    use std::sync::Arc;
    let mut english = Locale::new("en");
    let mut ui = stock_with("ability_details", |_, source, vpk| {
        for stem in ["dota", "abilities"] {
            english
                .extend(
                    &vpk.read_file(source, &format!("resource/localization/{stem}_english.txt"))
                        .unwrap(),
                )
                .unwrap();
        }
    });
    ui.set_locale(Arc::new(english));
    let root = ui.root();
    let name = ui.resolve(root, "AbilityName").unwrap();
    let level = ui.resolve(root, "AbilityLevel").unwrap();
    let title = ui.text_var(root, "name").unwrap();
    let rank = ui.text_var(root, "level").unwrap();
    assert!(ui.integer_var(root, "name").is_err());
    ui.set_text(&rank, UiText::Number(0)).unwrap();
    // abilities_english.txt, the XML name/level patterns in dota_english.txt
    // and text-transform from ability_details.vcss. The last pair also appears
    // in the 6997 tooltip dump.
    for (ability, expected) in [
        ("pudge_meat_hook", "MEAT HOOK"),
        ("faceless_void_chronosphere", "CHRONOSPHERE"),
        ("phoenix_supernova", "SUPERNOVA"),
        ("legion_commander_duel", "DUEL"),
        ("axe_berserkers_call", "BERSERKER'S CALL"),
    ] {
        let key = ui
            .token(&format!("#DOTA_Tooltip_ability_{ability}"))
            .unwrap();
        ui.set_text(&title, UiText::Token(key.clone())).unwrap();
        assert_eq!(ui.flush().styled, 0);
        assert_eq!(ui.panel(name).unwrap().text.as_deref(), Some(expected));
        assert_eq!(ui.panel(level).unwrap().text.as_deref(), Some("Level 0"));
        ui.set_text(&title, UiText::Token(key)).unwrap();
        assert_eq!(ui.flush(), Work::default());
    }
}

#[test]
fn stock_tooltip_mounts_the_installed_ability_details_template_by_its_root_tag() {
    let mut ui = stock_with("tooltips/tooltip_ability", |doc, source, vpk| {
        let details = read_layout(
            &vpk.read_file(source, "panorama/layout/ability_details.vxml_c")
                .unwrap(),
        )
        .unwrap();
        doc.register(details).unwrap();
    });
    let widget = ui.resolve(ui.root(), "AbilityDetails").unwrap();
    let name = ui.resolve(widget, "AbilityName").unwrap();
    assert_eq!(
        ui.panel(name).unwrap().attr("text"),
        Some("#DOTA_AbilityTooltip_Name")
    );
    assert_eq!(ui.panel(name).unwrap().style.text.size, U::px(18));
    ui.set_class(widget, &ui.class("NoAbilityData").unwrap(), true)
        .unwrap();
    ui.flush();
    assert_eq!(
        ui.panel(widget).unwrap().style.layout.visibility,
        Visibility::Collapse
    );
    assert!(!ui.panel(name).unwrap().geometry.visible);
    ui.set_class(widget, &ui.class("NoAbilityData").unwrap(), false)
        .unwrap();
    ui.flush();
    assert!(ui.panel(name).unwrap().geometry.visible);
}
