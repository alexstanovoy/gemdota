use gemdota2_ui::{DocumentId, Ui};
use heatel::{DirSource, Vpk, panorama::read_layout};

fn install() -> (DirSource, Vpk) {
    let source = DirSource::new(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let vpk = Vpk::open(&source, "pak01_dir.vpk").unwrap();
    (source, vpk)
}

pub fn stock_with(
    path: &str,
    setup: impl FnOnce(&mut gemdota2_ui::Document, &DirSource, &Vpk),
) -> Ui {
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

pub fn ability_bar() -> Ui {
    use heatel::panorama::Panel;
    // The native widget creates four copies of the installed button layout
    // for the captured ability list. It contributes no sizes or positions.
    stock_with("hud/dota_hud_ability_list", |list, source, vpk| {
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
    })
}
