use gemdota2_ui::{DocumentId, Fonts, LayoutIndex, Locale, Stock, UiTime, Viewport};
use heatel::{DirSource, Vpk, panorama::read_layout};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

pub struct Install {
    game: DirSource,
    dota: Vpk,
    core: DirSource,
    shared: Vpk,
    pub index: LayoutIndex,
    pub fonts: Arc<Fonts>,
    pub locale: Arc<Locale>,
}

pub fn install() -> &'static Install {
    static DATA: OnceLock<Install> = OnceLock::new();
    DATA.get_or_init(|| {
        let root = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
        let game = DirSource::new(&root);
        let core = DirSource::new(root.join("../core"));
        let dota = Vpk::open(&game, "pak01_dir.vpk").unwrap();
        let shared = Vpk::open(&core, "pak01_dir.vpk").unwrap();
        let mut index = LayoutIndex::default();
        for e in dota
            .entries()
            .filter(|e| e.ext() == "vxml_c" && e.dir().starts_with("panorama/layout"))
        {
            let layout = read_layout(&dota.read(&game, e).unwrap()).unwrap();
            index.observe(&e.path(), &layout).unwrap();
        }
        let mut fonts = Fonts::default();
        let mut names: Vec<_> = std::fs::read_dir(root.join("panorama/fonts"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("otf" | "ttf")))
            .collect();
        names.sort_by_key(|p| (p.file_name().unwrap() != "radiance-regular.otf", p.clone()));
        for file in names {
            fonts
                .add_opentype(std::fs::read(file).unwrap().into())
                .unwrap();
        }
        let mut fallback: Vec<_> = shared
            .entries()
            .filter(|e| e.ext() == "ttf" && e.dir() == "vgui/fonts")
            .map(|e| e.path())
            .collect();
        fallback.sort();
        for path in fallback {
            fonts
                .add_opentype(shared.read_file(&core, &path).unwrap().into())
                .unwrap();
        }
        let mut locale = Locale::new("en");
        let tables = dota
            .entries()
            .filter(|e| e.dir() == "resource/localization" && e.name().ends_with("_english"))
            .map(|e| e.path());
        locale
            .load_tables("english", tables, |path| dota.read_file(&game, path).ok())
            .unwrap();
        Install {
            game,
            dota,
            core,
            shared,
            index,
            fonts: Arc::new(fonts),
            locale: Arc::new(locale),
        }
    })
}

impl Install {
    pub fn languages(&self) -> Vec<String> {
        let mut languages = self
            .dota
            .entries()
            .filter(|e| e.dir() == "resource/localization" && e.ext() == "txt")
            .filter_map(|e| e.name().strip_prefix("dota_").map(str::to_owned))
            .collect::<Vec<_>>();
        languages.sort();
        languages
    }
    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        if self.dota.get(path).is_some() {
            self.dota.read_file(&self.game, path).ok()
        } else {
            self.shared.read_file(&self.core, path).ok()
        }
    }
    pub fn mount(&self, id: DocumentId, viewport: Viewport, at: UiTime) -> Stock<'_> {
        Stock::new(
            id,
            viewport,
            at,
            &self.index,
            self.fonts.clone(),
            self.locale.clone(),
            |path| self.read(path),
        )
    }
}
