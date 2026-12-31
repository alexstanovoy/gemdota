use gemdota_ui::{DocumentId, Fonts, LayoutIndex, Locale, Stock, UiTime, Viewport};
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
        for e in shared
            .entries()
            .filter(|e| e.ext() == "vxml_c" && e.dir().starts_with("panorama/layout"))
        {
            if dota.get(&e.path()).is_some() {
                continue;
            }
            let layout = read_layout(&shared.read(&core, e).unwrap()).unwrap();
            index.observe(&e.path(), &layout).unwrap();
        }
        for e in dota
            .entries()
            .filter(|e| e.ext() == "vxml_c" && e.dir().starts_with("panorama/layout"))
        {
            let layout = read_layout(&dota.read(&game, e).unwrap()).unwrap();
            index.observe(&e.path(), &layout).unwrap();
        }
        index.register_aliases().unwrap();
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
        let locale = locale(&dota, &game, "english");
        Install {
            game,
            dota,
            core,
            shared,
            index,
            fonts: Arc::new(fonts),
            locale,
        }
    })
}

/// All that the game says in one of its languages, and in English where that has no words for it.
fn locale(dota: &Vpk, game: &DirSource, language: &str) -> Arc<Locale> {
    let root = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let mut locale = Locale::new("en");
    let mut languages = vec!["english", language];
    languages.dedup();
    for language in languages {
        let ending = format!("_{language}");
        let tables = dota
            .entries()
            .filter(|e| e.dir() == "resource/localization" && e.name().ends_with(&ending))
            .map(|e| e.path());
        locale
            .load_tables(language, tables, |path| dota.read_file(game, path).ok())
            .unwrap();
        let shared = format!("../core/panorama/localization/panorama_{language}.txt");
        if let Ok(table) = std::fs::read(root.join(shared)) {
            locale.extend(&table).unwrap();
        }
    }
    Arc::new(locale)
}

impl Install {
    pub fn locale_of(&self, language: &str) -> Arc<Locale> {
        locale(&self.dota, &self.game, language)
    }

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

impl Install {
    /// Host-side catalog fixture. Preserve the declared #base order.
    pub fn heroes(&self) -> Vec<gemdota_ui::menu::Hero> {
        use gemdota_ui::{
            hud::HeroId,
            menu::{Attribute, Hero},
        };
        use heatel::keyvalues::{decode_text, parse_kv};
        let file = self.read("scripts/npc/npc_heroes.txt").unwrap();
        let source = decode_text(&file).unwrap();
        let mut roster = Vec::new();
        for include in source
            .lines()
            .filter_map(|s| s.trim().strip_prefix("#base "))
        {
            let path = include.trim().trim_matches('"');
            let file = self.read(&format!("scripts/npc/{path}")).unwrap();
            let kv = parse_kv(&decode_text(&file).unwrap()).unwrap();
            for (name, data) in kv.children_of("DOTAHeroes") {
                if !data.flag("Enabled") {
                    continue;
                }
                let id = HeroId::new(data.trimmed("HeroID").unwrap().parse().unwrap()).unwrap();
                let attribute = match data.trimmed("AttributePrimary").unwrap() {
                    "DOTA_ATTRIBUTE_STRENGTH" => Attribute::Strength,
                    "DOTA_ATTRIBUTE_AGILITY" => Attribute::Agility,
                    "DOTA_ATTRIBUTE_INTELLECT" => Attribute::Intelligence,
                    "DOTA_ATTRIBUTE_ALL" => Attribute::Universal,
                    value => panic!("unknown attribute {value}"),
                };
                let name = self.locale.token(name).unwrap();
                roster.push(Hero {
                    id,
                    attribute,
                    name,
                    portrait: None,
                    stats: None,
                });
            }
        }
        roster
    }
}

impl Install {
    pub fn shop(&self) -> (Vec<gemdota_ui::hud::Product>, Vec<gemdota_ui::hud::Offer>) {
        use gemdota_ui::{
            ActionId,
            hud::{ItemId, Offer, Product, ShopTab},
        };
        use heatel_dota::shops;
        let catalog = shops::catalog(
            &self.read("scripts/shops.txt").unwrap(),
            &self.read("scripts/npc/items.txt").unwrap(),
            &self.read("scripts/npc/neutral_items.txt").unwrap(),
        )
        .unwrap();
        let mut products = Vec::new();
        let mut offers = Vec::new();
        for column in &catalog.categories {
            let tab = match column.tab() {
                shops::ShopTab::Basic => ShopTab::Basics,
                shops::ShopTab::Upgrades => ShopTab::Upgrades,
                _ => continue,
            };
            let name = self
                .locale
                .token(&format!("DOTA_SUBSHOP_{}", column.name))
                .unwrap();
            for key in &column.items {
                let item = &catalog.items[key];
                // The test host assigns one opaque key per product in shop order.
                let id = ItemId::new(products.len() as u32 + 1).unwrap();
                products.push(
                    Product::from_key(&self.locale, id, key, name.clone(), tab, None).unwrap(),
                );
                offers.push(Offer {
                    item: id,
                    cost: item.cost.unwrap_or(0),
                    stock: None,
                    owned: false,
                    can_purchase: item.purchasable,
                    secret_shop: false,
                    at_other_shop: false,
                    action: ActionId::new(id.get(), 1),
                });
            }
        }
        (products, offers)
    }
}
