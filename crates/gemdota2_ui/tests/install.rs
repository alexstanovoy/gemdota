use gemdota2_ui::{Align, Flow, LayoutUnit as U, Length, Visibility};
mod common;
use common::{ability_bar, stock_with};
use heatel::panorama::read_layout;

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
    let ui = ability_bar();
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

#[test]
fn installed_keyframes_start_with_their_class_and_collapsed_descendants_do_no_idle_work() {
    use gemdota2_ui::{Ratio, UiTime, Work};
    // dota_hud_ability_panel.vcss_c contains a four-iteration bounce of
    // 3 s each. At 3% the authored scale is 1.1 and brightness is 3.
    let mut ui = ability_bar();
    let slot = ui.resolve(ui.root(), "Ability0").unwrap();
    let class = ui.class("activate_to_use").unwrap();
    let at = UiTime::from_micros;
    assert!(!ui.has_motion());
    ui.set_class(slot, &class, true).unwrap();
    ui.present(at(50_000)).unwrap();
    assert!(ui.has_motion());
    ui.present(at(140_000)).unwrap();
    let style = &ui.panel(slot).unwrap().style;
    assert_eq!(style.brightness.raw(), 3 * 65536);
    assert_eq!(style.transform.scale[0].raw(), 72090);
    ui.present(at(12_050_000)).unwrap();
    assert_eq!(
        ui.panel(slot).unwrap().style.transform.scale,
        [Ratio::ONE; 2]
    );
    // The other looping glow is under the prompt and stops when the
    // class is removed and the ancestor collapses.
    ui.set_class(slot, &class, false).unwrap();
    ui.flush();
    assert!(!ui.has_motion());
    assert_eq!(ui.present(at(15_000_000)).unwrap(), Work::default());
}

#[test]
fn stock_hud_retains_boxes_and_clicks_at_double_resolution_and_stays_idle() {
    use gemdota2_ui::{ActionId, Pointer, PointerEvent, UiTime, Viewport, Work};
    let mut ui = ability_bar();
    let slot = ui.resolve(ui.root(), "Ability0").unwrap();
    let button = ui.resolve(slot, "AbilityButton").unwrap();
    let before = ui.viewport();
    let first: Vec<_> = ui
        .panels()
        .iter()
        .map(|p| before.physical(p.geometry.rect).map(|v| v.raw()))
        .collect();
    let high = Viewport::new(3840, 2160).unwrap();
    ui.resize(high);
    ui.flush();
    for (p, logical) in ui.panels().iter().zip(first) {
        assert_eq!(
            high.physical(p.geometry.rect).map(|v| v.raw()),
            logical.map(|v| v * 2)
        );
    }
    for n in 1..=300 {
        assert_eq!(
            ui.present(UiTime::from_micros(1_000_000 * n / 240))
                .unwrap(),
            Work::default()
        );
    }
    let action = ActionId::new(17, 1);
    ui.bind_action(button, Some(action)).unwrap();
    // Centre of the first ability image from the 6997 panel dump.
    let point = high.point(62, 246);
    ui.pointer(ui.time(), Pointer::Mouse, PointerEvent::Down(point))
        .unwrap();
    let event = ui
        .pointer(ui.time(), Pointer::Mouse, PointerEvent::Up(point))
        .unwrap();
    assert_eq!(event.activate.map(|t| t.action), Some(Some(action)));
}
