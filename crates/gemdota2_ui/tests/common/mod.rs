use gemdota2_ui::{DocumentId, Fonts, LayoutIndex, Locale, Stock, Ui, UiTime, Viewport};
use heatel::{DirSource, Vpk, panorama::read_layout};
use std::sync::{Arc, OnceLock};

struct TestData {
    source: DirSource,
    vpk: Vpk,
    core: DirSource,
    shared: Vpk,
    index: LayoutIndex,
}

fn data() -> &'static TestData {
    static DATA: OnceLock<TestData> = OnceLock::new();
    DATA.get_or_init(|| {
        let root = std::path::PathBuf::from(
            std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"),
        );
        let source = DirSource::new(&root);
        let core = DirSource::new(root.join("../core"));
        let vpk = Vpk::open(&source, "pak01_dir.vpk").unwrap();
        let shared = Vpk::open(&core, "pak01_dir.vpk").unwrap();
        let mut index = LayoutIndex::default();
        for e in shared
            .entries()
            .filter(|e| e.ext() == "vxml_c" && e.dir().starts_with("panorama/layout"))
        {
            if vpk.get(&e.path()).is_some() {
                continue;
            }
            let layout = read_layout(&shared.read(&core, e).unwrap()).unwrap();
            index.observe(&e.path(), &layout).unwrap();
        }
        for e in vpk
            .entries()
            .filter(|e| e.ext() == "vxml_c" && e.dir().starts_with("panorama/layout"))
        {
            let layout = read_layout(&vpk.read(&source, e).unwrap()).unwrap();
            index.observe(&e.path(), &layout).unwrap();
        }
        index.register_aliases().unwrap();
        TestData {
            source,
            vpk,
            core,
            shared,
            index,
        }
    })
}

pub fn stock_with(
    path: &str,
    setup: impl FnOnce(&mut gemdota2_ui::Document, &DirSource, &Vpk),
) -> Ui {
    let d = data();
    let xml = read_layout(
        &d.vpk
            .read_file(&d.source, &format!("panorama/layout/{path}.vxml_c"))
            .unwrap(),
    )
    .unwrap();
    let mut xml = gemdota2_ui::Document::from(xml);
    setup(&mut xml, &d.source, &d.vpk);
    let mut stock = Stock::new(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
        &d.index,
        Arc::new(Fonts::default()),
        Arc::new(Locale::new("en")),
        |path| {
            if d.vpk.get(path).is_some() {
                d.vpk.read_file(&d.source, path).ok()
            } else {
                d.shared.read_file(&d.core, path).ok()
            }
        },
    );
    stock.register_reachable(&mut xml).unwrap();
    Ui::new(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        xml,
        |path| {
            if d.vpk.get(path).is_some() {
                d.vpk.read_file(&d.source, path).ok()
            } else {
                d.shared.read_file(&d.core, path).ok()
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
        let ability_list_tpl = read_layout(
            &vpk.read_file(source, "panorama/layout/hud/dota_hud_ability_list.vxml_c")
                .unwrap(),
        )
        .unwrap();
        list.register(ability_list_tpl).unwrap();
    })
}
