//! The native host resolves the same VPK stock layout as the UI lane.
//! Only cooked paint records cross to the browser measurement.
use super::*;
mod paint;
use gemdota2_gpu_types::overlay::PaintRegion;
use gemdota2_ui::{
    self as ui, DocumentId, Fonts, LayoutIndex, Locale, Stock, TextureId, UiTime, Viewport,
    draw::{DrawList, OverlayCut, Panorama, Source},
    hud::{
        AbilityId, AbilitySlot, Cooldown, HeroId, HeroStats, Hud, HudFacts, Minimap,
        Resource as Meter, TopBar,
    },
};
use std::sync::Arc;

fn mount(install: &Install) -> Hud {
    let root = PathBuf::from(env::var_os("DOTA_DIR").unwrap());
    let mut index = LayoutIndex::default();
    for e in install
        .entries()
        .filter(|e| e.ext() == "vxml_c" && e.dir().starts_with("panorama/layout"))
    {
        let path = e.path();
        index
            .observe(
                &path,
                &heatel::panorama::read_layout(&install.read(&path).unwrap()).unwrap(),
            )
            .unwrap();
    }
    let mut fonts = Fonts::default();
    let mut files = std::fs::read_dir(root.join("panorama/fonts"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| matches!(p.extension().and_then(|s| s.to_str()), Some("ttf" | "otf")))
        .collect::<Vec<_>>();
    files.sort_by_key(|p| (p.file_name().unwrap() != "radiance-regular.otf", p.clone()));
    for file in files {
        fonts
            .add_opentype(std::fs::read(file).unwrap().into())
            .unwrap();
    }
    let core = heatel::DirSource::new(root.join("../core"));
    let shared = heatel::Vpk::open(&core, "pak01_dir.vpk").unwrap();
    let mut fallback = shared
        .entries()
        .filter(|e| e.ext() == "ttf" && e.dir() == "vgui/fonts")
        .map(|e| e.path())
        .collect::<Vec<_>>();
    fallback.sort();
    for path in fallback {
        fonts
            .add_opentype(install.read(&path).unwrap().into())
            .unwrap();
    }
    let mut locale = Locale::new("en");
    let tables = install
        .entries()
        .filter(|e| e.dir() == "resource/localization" && e.name().ends_with("_english"))
        .map(|e| e.path());
    locale
        .load_tables("english", tables, |p| install.read(p).ok())
        .unwrap();
    let stock = Stock::new(
        DocumentId::new(1).unwrap(),
        Viewport::new(SIZE[0] as i32, SIZE[1] as i32).unwrap(),
        UiTime::ZERO,
        &index,
        Arc::new(fonts),
        Arc::new(locale),
        |p| install.read(p).ok(),
    );
    Hud::mount(stock, 6).unwrap()
}

pub struct Display {
    hud: Hud,
    paths: Vec<String>,
    facts: HudFacts<'static>,
    abilities: Vec<AbilitySlot>,
    list: DrawList,
}

impl Display {
    pub fn new(install: &Install) -> Self {
        let mut hud = mount(install);
        let mut paths = Vec::new();
        let mut image = |path: String| {
            let bytes = install
                .read(&path)
                .unwrap_or_else(|_| panic!("missing {path}"));
            let meta = heatel::texture::TextureMeta::read(&bytes).unwrap();
            let display = meta.display_rect.unwrap_or([meta.width, meta.height]);
            paths.push(path);
            ui::Image::loaded(
                TextureId::new(paths.len() as u32).unwrap(),
                display.map(|x| u16::try_from(x).unwrap()),
            )
            .unwrap()
        };
        let mut top = TopBar {
            game_seconds: Some(720),
            radiant_score: 8,
            dire_score: 7,
            ..Default::default()
        };
        for ((name, _), player) in HEROES
            .iter()
            .zip(top.radiant.iter_mut().chain(&mut top.dire))
        {
            let key = format!("npc_dota_hero_{name}");
            let bytes = install
                .read(&format!("scripts/npc/heroes/{key}.txt"))
                .unwrap();
            let source =
                heatel::keyvalues::parse_ordered(heatel::keyvalues::text(&bytes).unwrap()).unwrap();
            let data = source.get("DOTAHeroes").unwrap().get(&key).unwrap();
            player.hero = HeroId::new(data.nonempty("HeroID").unwrap().parse().unwrap());
            player.portrait = Some(image(format!("panorama/images/heroes/{key}_png.vtex_c")));
        }
        let mut abilities = Vec::new();
        for (i, name) in [
            "axe_berserkers_call",
            "axe_battle_hunger",
            "axe_counter_helix",
            "axe_culling_blade",
        ]
        .into_iter()
        .enumerate()
        {
            abilities.push(AbilitySlot {
                content: AbilityId::new(i as u32 + 1),
                learned: true,
                enabled: true,
                passive: i == 2,
                icon: Some(image(format!(
                    "panorama/images/spellicons/{name}_png.vtex_c"
                ))),
                ..Default::default()
            });
        }
        abilities[0].cooldown = Some(Cooldown {
            remaining_micros: 8_500_000,
            duration_micros: 12_000_000,
        });
        let vmat = install
            .read("materials/overviews/dota_minimal.vmat_c")
            .unwrap();
        let mat = heatel::material::Source2Material::read(
            &Resource::parse(&vmat).unwrap(),
            &mut heatel::Budget::new(1 << 20),
        )
        .unwrap();
        let terrain = image(format!(
            "{}_c",
            mat.texture("g_tColor").unwrap().trim_end_matches("_c")
        ));
        let facts = HudFacts {
            hero: Some(HeroStats {
                hero: top.radiant[0].hero.unwrap(),
                level: 9,
                dead: false,
                health: Some(Meter {
                    current: 932,
                    maximum: 1350,
                    regen_tenths: 60,
                }),
                mana: Some(Meter {
                    current: 284,
                    maximum: 395,
                    regen_tenths: 18,
                }),
                barriers: Default::default(),
                experience: None,
                lifetime: None,
                stats: Default::default(),
            }),
            top,
            gold: 1105,
            map: Some(Arc::new(Minimap {
                terrain,
                sight: None,
                fog: None,
                bare_ground: None,
                markers: vec![],
                pings: vec![],
                frustum: None,
                frustum_image: None,
            })),
            ..Default::default()
        };
        hud.bind(
            UiTime::ZERO,
            &HudFacts {
                abilities: &abilities,
                ..facts.clone()
            },
        )
        .unwrap();
        let list = hud.ui.draw_list();
        Self {
            hud,
            paths,
            facts,
            abilities,
            list,
        }
    }

    fn advance(&mut self, step: u64) {
        let us = 1_000_000 * step / 240;
        self.abilities[0]
            .cooldown
            .as_mut()
            .unwrap()
            .remaining_micros = 8_500_000 - us as u32;
        self.hud
            .bind(
                UiTime::from_micros(us),
                &HudFacts {
                    abilities: &self.abilities,
                    ..self.facts.clone()
                },
            )
            .unwrap();
        self.list.refresh(&self.hud.ui);
    }
}

#[derive(Default)]
pub struct Icons {
    textures: BTreeMap<String, Link<a::Texture>>,
    vectors: BTreeMap<String, Link<a::SourcePanorama>>,
}

fn resource(path: &str) -> String {
    let path = path
        .strip_prefix("s2r://")
        .or_else(|| path.strip_prefix("file://"))
        .unwrap_or(path);
    let path =
        path.replacen("{images}/", "panorama/images/", 1)
            .replacen("{resources}/", "panorama/", 1);
    let stem = path.trim_end_matches("_c");
    match stem.rsplit_once('.') {
        Some((base, ext @ ("png" | "psd" | "tga" | "jpg"))) => format!("{base}_{ext}.vtex_c"),
        _ => format!("{stem}_c"),
    }
}

impl Display {
    pub fn schedule(&self, install: &Install, plan: &mut Plan) -> Icons {
        let stock = self.list.quads().iter().filter_map(|q| match &q.source {
            Source::Image(ui::ImageSource::Stock(path)) => Some(resource(path)),
            _ => None,
        });
        let mut icons = Icons::default();
        for p in self
            .paths
            .iter()
            .cloned()
            .chain(stock)
            .filter(|p| install.contains(p))
        {
            if p.ends_with(".vtex_c") {
                icons.textures.insert(
                    p.clone(),
                    plan.texture(&p, Class::Interface, Role::Colour).unwrap(),
                );
            } else if p.ends_with(".vsvg_c") {
                icons
                    .vectors
                    .insert(p.clone(), plan.source_panorama(&p).unwrap());
            }
        }
        icons
    }

    pub fn record(
        mut self,
        icons: &Icons,
        pack: &a::Pack,
        assets: &a::Assets,
    ) -> (Vec<panorama::Publication>, Vec<Texture>) {
        // Isolated overlay pages: slot 0 is the pinned mutable R8 glyph atlas.
        let mut overlay_surfaces = material::Surfaces::new(pack, assets);
        let mut images = icons
            .textures
            .iter()
            .map(|(path, &link)| {
                let (image, packing) = overlay_surfaces.image(link).unwrap();
                let ycocg = match packing {
                    a::texture::Packing::Plain => false,
                    a::texture::Packing::YCoCg => true,
                    _ => panic!("unsupported HUD packing {packing:?} for {path}"),
                };
                (
                    path.clone(),
                    PaintRegion::full(1 + image.page.get(), image.layer, ycocg),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let size = [ATLAS; 2];
        let mut pages = vec![Texture {
            size,
            display: size,
            mips: 1,
            layers: 1,
            format: PageFormat::R8Unorm,
            bytes: vec![0; (ATLAS * ATLAS) as usize],
        }];
        pages.extend(overlay_surfaces.pages().map(|p| Texture {
            format: p.format,
            size: p.size,
            display: p.display,
            mips: p.mips,
            layers: p.layers,
            bytes: p.data.to_vec(),
        }));
        let mut add = |key: &str, image: Option<Texture>| {
            if let Some(texture) = image {
                let page = pages.len() as u32;
                pages.push(texture);
                images.insert(key.to_owned(), PaintRegion::full(page, 0, false));
            }
        };
        for (path, &link) in &icons.vectors {
            let a::AssetState::Ready(source) = assets.get(pack.key(link).unwrap()) else {
                continue;
            };
            add(path, paint::svg(&source.bytes));
        }
        let gradients = self
            .list
            .quads()
            .iter()
            .filter_map(|q| match &q.source {
                Source::Gradient(expr) => Some(expr.as_ref()),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>();
        for expr in gradients {
            add(expr, paint::gradient(expr));
        }
        let mut adapter = Panorama::new(&self.list, ATLAS).unwrap();
        let mut raw = OverlayCut::default();
        let mut cuts = Vec::with_capacity(240);
        let mut updated = 0;
        for step in 0..240 {
            if step > 0 {
                self.advance(step);
            }
            if step == 0 || step == 120 || step == 239 {
                let full = self.hud.ui.draw_list();
                assert_eq!(self.list.quads(), full.quads());
                assert_eq!(self.list.text(), full.text());
                assert_eq!(self.list.ops(), full.ops());
                assert_eq!(self.list.clips(), full.clips());
            }
            adapter
                .refresh(&mut raw, &self.list, |source| match source {
                    Source::Gradient(expr) => images.get(expr.as_ref()).copied(),
                    Source::Image(ui::ImageSource::Texture(id)) => images
                        .get(self.paths[id.get() as usize - 1].as_str())
                        .copied(),
                    Source::Image(ui::ImageSource::Stock(path)) => {
                        images.get(resource(path).as_str()).copied()
                    }
                    _ => None,
                })
                .unwrap();
            let mut cut = panorama::Publication::default();
            cut.update(raw.summary(), raw.masks(), raw.ranges());
            if step == 0 {
                println!(
                    "HUD images={} glyphs={} ops={} text={} clips={} complex={} quads={} unresolved={}",
                    images.len(),
                    self.list
                        .quads()
                        .iter()
                        .filter(|q| matches!(q.source, Source::Glyph { .. }))
                        .count(),
                    self.list.ops().len(),
                    self.list.text().len(),
                    self.list.clips().len(),
                    cut.complex_clips,
                    cut.length,
                    cut.missing.len()
                );
                for i in &cut.missing {
                    println!(
                        "unresolved paint {:?}",
                        self.list.quads()[i.get() as usize].source
                    );
                }
            } else {
                updated += cut.updated_quads();
            }
            cuts.push(cut);
        }
        println!("HUD dirty quads over 239 refreshes {updated}");
        assert!(updated > 0);
        (cuts, pages)
    }
}

pub const ATLAS: u32 = 512;
