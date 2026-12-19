//! Offline replay-based memory and delivery probe. Roots are fixture inputs,
//! not client activation rules. No assets are served from the repository.
use gemdota2_assets::{
    Kind, Tier,
    texture::Class,
    web::{Budget, Manifest},
};
use gemdota2_cooker::{Catalog, Cosmetics, Install, Plan};
use heatel::{
    keyvalues::{parse_ordered, text},
    sound::read_sound_events,
};
use std::{collections::BTreeSet, env, path::PathBuf};
#[cfg(target_os = "linux")]
#[path = "measure.rs"]
mod measure;
#[path = "trace.rs"]
mod trace;
use trace::Trace;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Inputs {
    game: Install,
    catalog: Catalog,
    registry: Cosmetics,
    sounds: BTreeSet<String>,
    effects: BTreeSet<String>,
    hud: Vec<String>,
    images: Vec<String>,
    trace: Trace,
}

impl Inputs {
    fn read(game: Install, trace: Trace) -> Result<Self> {
        let catalog = Catalog::read(&game)?;
        let registry = Cosmetics::read(&game)?;
        let mut inputs = Self {
            game,
            catalog,
            registry,
            sounds: BTreeSet::new(),
            effects: BTreeSet::new(),
            hud: vec![],
            images: vec![],
            trace,
        };
        inputs.resolve()?;
        Ok(inputs)
    }

    fn resolve(&mut self) -> Result<()> {
        let mut names = BTreeSet::new();
        for hero in &self.trace.heroes {
            let file = self.game.read(&format!("scripts/npc/heroes/{hero}.txt"))?;
            let tree = parse_ordered(text(&file)?)?;
            let block = tree
                .get("DOTAHeroes")
                .and_then(|v| v.get(hero))
                .ok_or("missing hero definition")?;
            for key in ["GameSoundsFile", "VoiceFile"] {
                if let Some(path) = block.nonempty(key) {
                    names.insert(format!("{}_c", path.trim_end_matches("_c")));
                }
            }
            block.walk_blocks(|key, rows| {
                if key == "precache" {
                    for (field, value) in rows.children() {
                        if field == "particle"
                            && let Some(path) = value.as_str()
                        {
                            self.effects.insert(path.to_owned());
                        }
                    }
                }
                Ok(())
            })?;
        }
        let mut audio = self.trace.sounds.clone();
        let mut fx = self.trace.particles.clone();
        let mut inspected = BTreeSet::new();
        for entry in self
            .game
            .entries()
            .chain(self.game.shared().into_iter().flat_map(|v| v.entries()))
        {
            match entry.ext() {
                "vsndevts_c" => {
                    let path = entry.path();
                    if !inspected.insert(path.clone()) {
                        continue;
                    }
                    let events = self.game.resource(&path, |r| {
                        Ok(read_sound_events(r, &mut heatel::Budget::new(128 << 20))?)
                    })?;
                    let bank = names.contains(&path);
                    for event in events {
                        let hash = dotadem::soundevent_hash(&event.name);
                        if let Some(uses) = self.trace.sounds.get(&hash) {
                            for clip in &event.files {
                                if !self.game.contains_resource(clip) {
                                    println!(
                                        "unavailable event candidate {hash:08x} {uses} starts {clip}"
                                    );
                                }
                            }
                        }
                        if bank || self.trace.sounds.contains_key(&hash) {
                            audio.remove(&hash);
                            self.sounds.insert(path.clone());
                            self.sounds.extend(event.files);
                        }
                    }
                }
                "vsndstck_c" | "vmix_c" => {
                    self.sounds.insert(entry.path());
                }
                "vpcf_c" => {
                    let path = entry.path();
                    let key = dotadem::resource_id(path.trim_end_matches("_c"));
                    if fx.remove(&key).is_some() {
                        self.effects.insert(path);
                    }
                }
                "vxml_c" if entry.dir().starts_with("panorama/layout/hud") => {
                    self.hud.push(entry.path())
                }
                "vtex_c" | "vsvg_c" | "png" if entry.dir().starts_with("panorama/images/") => {
                    let category = entry.dir().split('/').nth(2);
                    if matches!(
                        category,
                        Some("heroes" | "items" | "hud" | "spellicons" | "control_icons")
                    ) {
                        self.images.push(entry.path());
                    }
                }
                _ => (),
            }
        }
        println!(
            "unresolved sounds {} / {} events {} / {} starts {audio:x?}",
            audio.len(),
            self.trace.sounds.len(),
            audio.values().sum::<usize>(),
            self.trace.sounds.values().sum::<usize>()
        );
        println!(
            "unresolved effects {} / {} roots {} / {} creates",
            fx.len(),
            self.trace.particles.len(),
            fx.values().sum::<usize>(),
            self.trace.particles.values().sum::<usize>()
        );
        for (hash, uses) in fx {
            println!("unknown effect {hash:016x} {uses}");
        }
        println!(
            "inputs {} effects {} sounds {} layouts {} images",
            self.effects.len(),
            self.sounds.len(),
            self.hud.len(),
            self.images.len()
        );
        Ok(())
    }

    fn plan(&self, tier: Tier) -> Result<Plan> {
        let mut plan = Plan::new(tier, 0);
        plan.world("maps/dota/world.vwrld_c")?;
        for template in self.catalog.iter().filter(|v| v.hero.is_none()) {
            if let Some(path) = &template.model {
                plan.model(path, Class::World)?;
            }
        }
        for name in &self.trace.heroes {
            let template = self
                .catalog
                .named(name)
                .ok_or_else(|| format!("no template {name}"))?;
            let manifest = self
                .registry
                .assemble(&self.game, template, &[], &mut plan)?;
            plan.appearance(manifest)?;
        }
        for sound in &self.sounds {
            plan.source_sound(sound)?;
        }
        for path in &self.effects {
            plan.particle(path, Class::Hero)?;
        }
        plan.layouts(&self.game, self.hud.iter().map(String::as_str), |_| true)?;
        for image in &self.images {
            plan.image(image)?;
        }
        plan.panorama_file("resource/radiance_regular.otf")?;
        Ok(plan)
    }
}

fn boot(game: &Install, tier: Tier) -> Result<Plan> {
    let mut plan = Plan::new(tier, 0);
    // Include the default loading document and its own imagery before the
    // first paint. Shared styles ship now; unrelated images load with the HUD.
    plan.layouts(
        game,
        ["panorama/layout/loading_screen_default.vxml_c"],
        |style| style == "panorama/styles/loading_screen_default.vcss_c",
    )?;
    plan.panorama_file("resource/radiance_regular.otf")?;
    Ok(plan)
}

fn inspect(inputs: &Inputs) -> Result<()> {
    let cooked = boot(&inputs.game, Tier::Bc)?.cook(&inputs.game, [0; 32])?;
    let manifest = cooked.bytes.write_web(cooked.identity, std::io::sink())?;
    println!(
        "boot {} bytes, {} shards, missing {:?}",
        manifest.byte_len(),
        cooked.bytes.shards.len(),
        cooked.missing
    );
    Manifest::decode(&manifest.encode(), cooked.identity, Budget::FIRST_FRAME)?;
    let audit = inputs.plan(Tier::Bc)?.audit(&inputs.game);
    let mut misses = 0;
    let mut roots = 0;
    let mut media = std::collections::BTreeMap::new();
    for (kind, path, issue) in audit.rows() {
        if matches!(
            kind,
            Kind::SourceSound
                | Kind::SourceModel
                | Kind::SourceMap
                | Kind::SourcePanorama
                | Kind::SourceParticle
                | Kind::SourceSnapshot
        ) && let Some(size) = inputs.game.byte_len(path)
        {
            let channel = if kind == Kind::SourceSound && !path.ends_with(".vsnd_c") {
                "sound programs".to_string()
            } else {
                format!("{kind:?}")
            };
            let (count, total, peak) = media.entry(channel).or_insert((0usize, 0u64, 0u64));
            *count += 1;
            *total += size;
            *peak = (*peak).max(size);
        }
        if kind == Kind::Texture {
            roots += 1;
        }
        if let Some(reason) = issue {
            misses += 1;
            println!("unavailable {kind:?} {path} {reason}");
        }
    }
    println!("original media (files, bytes, largest) {media:?}");
    println!("match texture count {roots} missing records {misses}");
    Ok(())
}

pub fn run() -> Result<()> {
    let root = PathBuf::from(env::var_os("DOTA_DIR").ok_or("set DOTA_DIR")?);
    let game = Install::open(&root)?
        .with_core(root.join("../core"))?
        .overlay("maps/dota.vpk")?;
    let path = env::args_os().nth(1).ok_or("supply .dem.zst path")?;
    let trace = Trace::read(path.as_ref())?;
    let inputs = Inputs::read(game, trace)?;
    #[cfg(target_os = "linux")]
    if let Some(dir) = env::args_os().nth(2) {
        return measure::run(&inputs, &root, dir.as_ref());
    }
    inspect(&inputs)
}
