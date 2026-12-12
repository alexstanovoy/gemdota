use gemdota2_ui::{Align, DocumentId, Flow, LayoutUnit as U, Length, Ui, Visibility};
use heatel::{DirSource, Vpk, panorama::read_layout};

fn install() -> (DirSource, Vpk) {
    let source = DirSource::new(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let vpk = Vpk::open(&source, "pak01_dir.vpk").unwrap();
    (source, vpk)
}

fn stock(path: &str) -> Ui {
    let (source, vpk) = install();
    let xml = read_layout(
        &vpk.read_file(&source, &format!("panorama/layout/{path}.vxml_c"))
            .unwrap(),
    )
    .unwrap();
    let core = DirSource::new(
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").unwrap()).join("../core"),
    );
    let shared = Vpk::open(&core, "pak01_dir.vpk").unwrap();
    Ui::new(DocumentId::new(1).unwrap(), xml, |path| {
        if vpk.get(path).is_some() {
            vpk.read_file(&source, path).ok()
        } else {
            shared.read_file(&core, path).ok()
        }
    })
    .unwrap()
}

#[test]
fn ability_header_inherits_dotastyles_and_the_detail_sheet_overrides_label_defaults() {
    // Build 6997, panorama/styles/{dotastyles,ability_details}.vcss_c.
    let mut ui = stock("ability_details");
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
