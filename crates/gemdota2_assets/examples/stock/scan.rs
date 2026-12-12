use gemdota2_assets::{
    Error, Kind, Result, Tier,
    cook::{Audit, Catalog, Cosmetics, Coverage, Install, Plan, texture},
    texture::{Class, Role},
};
use heatel::{Budget, Resource, panorama, particle, sound};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub fn collect(install: &Install, domain: &str) -> Result<Coverage> {
    let mut report = Coverage::default();
    match domain {
        "variants" => variants(install, &mut report)?,
        "documents" => documents(install, &mut report)?,
        "roster" => roster(install, &mut report)?,
        "map" => world(install, &mut report)?,
        "effects" => effects(install, &mut report)?,
        "images" => images(install, &mut report)?,
        "sound" => sounds(install, &mut report)?,
        _ => return Err(Error::Invalid("stock domain")),
    }
    Ok(report)
}

fn names(install: &Install, extensions: &[&str]) -> Vec<String> {
    let mut entries = install
        .entries()
        .chain(install.shared().into_iter().flat_map(|p| p.entries()))
        .filter(|e| extensions.contains(&e.ext()))
        .collect::<Vec<_>>();
    entries.sort_unstable_by_key(|e| (e.archive_index(), e.archive_offset()));
    let mut seen = BTreeSet::new();
    entries
        .into_iter()
        .map(|e| e.path())
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

fn dependencies(report: &mut Coverage, audit: &Audit) -> Result<()> {
    for (kind, path, issue) in audit.rows() {
        if path.is_empty() {
            continue;
        }
        let class = match kind {
            Kind::Material => "materials",
            Kind::Texture => "textures",
            Kind::Model => "models",
            Kind::ParticleSet => "effect roots",
            Kind::SourceParticle => "effect files",
            Kind::SourceSnapshot => "snapshots",
            Kind::SourceMap => "map files",
            Kind::SourceModel => "model files",
            _ => continue,
        };
        report.observe(class, path, issue.map(str::to_owned))?;
    }
    Ok(())
}

fn roster(install: &Install, report: &mut Coverage) -> Result<()> {
    let catalog = Catalog::read(install)?;
    let registry = Cosmetics::read(install)?;
    let mut plan = Plan::new(Tier::Bc, 0);
    let mut heroes = Vec::new();
    let mut models = Vec::new();
    for template in catalog.iter() {
        let Some(path) = &template.model else {
            continue;
        };
        if template.hero.is_none() {
            let class = template.base_class.as_deref().unwrap_or("");
            let category = if class.contains("creep_neutral") {
                "neutral templates"
            } else if class.contains("creep") {
                "creep templates"
            } else if ["building", "tower", "fort", "barracks", "filler", "healer"]
                .iter()
                .any(|name| class.ends_with(name))
            {
                "building templates"
            } else {
                "other unit templates"
            };
            models.push((
                category,
                template.name.clone(),
                plan.model(path, Class::World)?,
            ));
            continue;
        }
        models.push((
            "hero bodies",
            template.name.clone(),
            plan.model(path, Class::Hero)?,
        ));
        let appearance = registry.assemble(install, template, &[], &mut plan)?;
        for equipped in &appearance.equipment {
            if let Some(part) = &equipped.wearable {
                models.push((
                    "default wearables",
                    format!("{}/{}", template.name, equipped.selection.id()),
                    part.model,
                ));
            }
            for (i, part) in equipped.additional.iter().enumerate() {
                models.push((
                    "additional wearables",
                    format!("{}/{}/{i}", template.name, equipped.selection.id()),
                    part.model,
                ));
            }
        }
        heroes.push((&template.name, plan.appearance(appearance)?));
    }
    let audit = plan.audit(install);
    for (category, name, model) in models {
        report.observe(category, &name, audit.issue(model)?)?;
    }
    for (name, link) in heroes {
        report.observe("default hero closures", name, audit.issue(link)?)?;
    }
    dependencies(report, &audit)
}

fn world(install: &Install, report: &mut Coverage) -> Result<()> {
    let data = install.world("maps/dota/world.vwrld_c")?;
    let mut plan = Plan::new(Tier::Bc, 0);
    let world = plan.place(install, &data)?;
    let audit = plan.audit(install);
    for (i, (instance, raw)) in world
        .placements
        .iter()
        .zip(&data.geometry.placements)
        .enumerate()
    {
        let mut issue = audit.issue(instance.model)?;
        for slot in &instance.overrides {
            issue = issue.or(audit.issue(slot.material)?);
        }
        let label = match raw.source {
            heatel::world::PlacementSource::Aggregate { .. } => "aggregate draws",
            heatel::world::PlacementSource::Entity { .. } => "map entities",
            _ => "scene objects",
        };
        report.observe(label, &format!("{i}:{}", raw.model), issue)?;
    }
    for (i, grass) in world.grass.iter().enumerate() {
        let mut issue = audit.issue(grass.tiles)?;
        for slot in grass.materials.iter().flatten() {
            issue = issue.or(audit.issue(*slot)?);
        }
        report.observe("grass", &i.to_string(), issue)?;
    }
    for (kind, path, issue) in audit.rows() {
        if kind == Kind::Material && install.contains(path) {
            let terrain = install.resource(path, |r| {
                let material =
                    heatel::material::Source2Material::read(r, &mut Budget::new(16 << 20))?;
                Ok(heatel_dota::material::terrain_params(&material).is_some())
            })?;
            if terrain {
                report.observe("terrain materials", path, issue.map(str::to_owned))?;
            }
        }
    }
    dependencies(report, &audit)
}

fn effects(install: &Install, report: &mut Coverage) -> Result<()> {
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut failures = BTreeMap::new();
    let mut systems = Vec::new();
    let mut plan = Plan::new(Tier::Bc, 0);
    for path in names(install, &["vpcf_c", "vsnap_c"]) {
        let bytes = install.read(&path)?;
        let resource = Resource::parse(&bytes)?;
        if path.ends_with(".vsnap_c") {
            let issue = particle::Snapshot::read(&resource)
                .err()
                .map(|e| e.to_string());
            if let Some(reason) = &issue {
                failures.insert(path.clone(), reason.clone());
            }
            report.observe("snapshot decode", &path, issue)?;
            continue;
        }
        let issue = gemdota2_particles::bridge::Decoded::read(&resource)
            .err()
            .map(|e| e.to_string());
        if let Some(reason) = &issue {
            failures.insert(path.clone(), reason.clone());
        }
        report.observe("system decode", &path, issue)?;
        for reference in resource.external_refs()? {
            let name = reference.name;
            let full = format!("{}_c", name.trim_end_matches("_c").to_ascii_lowercase());
            match full.rsplit('.').next() {
                Some("vpcf_c" | "vsnap_c") => {
                    if !install.contains(&full) {
                        failures.insert(full.clone(), "absent".to_owned());
                    }
                }
                Some("vmat_c") => {
                    plan.material(&full, Class::World)?;
                }
                Some("vmdl_c") => {
                    plan.model(&full, Class::World)?;
                }
                Some("vtex_c") => {
                    plan.texture(&full, Class::World, Role::Colour)?;
                }
                _ => continue,
            }
            parents.entry(full).or_default().push(path.clone());
        }
        systems.push(path);
    }
    let audit = plan.audit(install);
    dependencies(report, &audit)?;
    for (_, path, issue) in audit.rows() {
        if let Some(reason) = issue {
            failures.insert(path.to_owned(), reason.to_owned());
        }
    }
    let mut queue: VecDeque<_> = failures.keys().cloned().collect();
    while let Some(child) = queue.pop_front() {
        for parent in parents.remove(&child).unwrap_or_default() {
            if !failures.contains_key(&parent) {
                failures.insert(parent.clone(), format!("dependency {child}"));
                queue.push_back(parent);
            }
        }
    }
    for path in systems {
        report.observe("complete particle inputs", &path, failures.remove(&path))?;
    }
    Ok(())
}

fn images(install: &Install, report: &mut Coverage) -> Result<()> {
    for path in names(install, &["vtex_c", "vsvg_c", "png", "vmat_c"]) {
        if !path.starts_with("panorama/images/") {
            continue;
        }
        let bytes = install.read(&path)?;
        let (class, result) = if path.ends_with(".vsvg_c") {
            (
                "vector images",
                panorama::source_from_resource(
                    &Resource::parse(&bytes)?,
                    panorama::SourceKind::Svg,
                    &mut Budget::new(64 << 20),
                )
                .map(|_| ())
                .map_err(Error::from),
            )
        } else if path.ends_with(".vmat_c") {
            (
                "image materials",
                heatel::material::Source2Material::read(
                    &Resource::parse(&bytes)?,
                    &mut Budget::new(16 << 20),
                )
                .map(|_| ())
                .map_err(Error::from),
            )
        } else {
            (
                "raster images",
                texture(&bytes, Tier::Bc, Class::Interface, Role::Colour, 0).map(|_| ()),
            )
        };
        report.observe(class, &path, result.err().map(|e| e.to_string()))?;
    }
    Ok(())
}

fn sounds(install: &Install, report: &mut Coverage) -> Result<()> {
    let mut wanted = BTreeSet::new();
    let addons =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").ok_or(Error::Invalid("DOTA_DIR"))?)
            .join("../dota_addons");
    let mut local = Plan::new(Tier::Bc, 0);
    let mut loose = BTreeSet::new();
    for path in names(install, &["vsnd_c", "vsndevts_c", "vsndstck_c"]) {
        let bytes = install.read(&path)?;
        let mut budget = Budget::new(256 << 20);
        let (class, result) = if path.ends_with(".vsnd_c") {
            (
                "original sounds",
                sound::Sound::parse(&bytes, &mut budget).map(|_| ()),
            )
        } else if path.ends_with(".vsndstck_c") {
            (
                "sound stacks",
                sound::read_sound_stacks(&Resource::parse(&bytes)?, &mut budget).map(|_| ()),
            )
        } else {
            ("event dictionaries", {
                let events = sound::read_sound_events(&Resource::parse(&bytes)?, &mut budget);
                if let Ok(events) = &events {
                    for name in events.iter().flat_map(|e| &e.files) {
                        if !install.contains_resource(name)
                            && local.addon_sound(&addons, &path, name)?.is_some()
                        {
                            loose.insert(name.clone());
                        }
                        wanted.insert(name.clone());
                    }
                }
                events.map(|_| ())
            })
        };
        report.observe(class, &path, result.err().map(|e| e.to_string()))?;
    }
    for name in wanted {
        let path = format!("{}_c", name.trim_end_matches("_c"));
        report.observe(
            "referenced sounds",
            &path,
            (!install.contains_resource(&path) && !loose.contains(&name)).then(|| "absent".into()),
        )?;
    }
    Ok(())
}

/// Include alternatives beyond the active map. These categories describe
/// archive directories and never choose a unit's runtime appearance.
fn variants(install: &Install, report: &mut Coverage) -> Result<()> {
    let mut plan = Plan::new(Tier::Bc, 0);
    let mut roots = Vec::new();
    for path in names(install, &["vmdl_c"]) {
        let class = if path.starts_with("models/creeps/lane_creeps/") {
            "lane creeps"
        } else if path.starts_with("models/creeps/neutral_creeps/") {
            "neutral creeps"
        } else if path.starts_with("models/creeps/") {
            "other creeps"
        } else if path.starts_with("models/props_structures/") {
            "structures"
        } else if path.starts_with("models/props_") {
            "other props"
        } else if path.starts_with("models/courier/") {
            "couriers"
        } else {
            continue;
        };
        let link = plan.model(&path, Class::World)?;
        roots.push((class, path, link));
    }
    let audit = plan.audit(install);
    for (class, path, link) in roots {
        report.observe(class, &path, audit.issue(link)?)?;
    }
    dependencies(report, &audit)
}

fn documents(install: &Install, report: &mut Coverage) -> Result<()> {
    let mut images = BTreeSet::new();
    for path in names(install, &["vxml_c", "vcss_c", "vtex_c"]) {
        if path.ends_with(".vxml_c") {
            let layout = panorama::read_layout(&install.read(&path)?);
            if let Ok(doc) = &layout {
                let mut panels = doc
                    .root
                    .iter()
                    .chain(doc.snippets.iter().map(|s| &s.panel))
                    .collect::<Vec<_>>();
                while let Some(panel) = panels.pop() {
                    if let Some(name) = panel.attr("src")
                        && name.starts_with("s2r://")
                    {
                        let name = name.trim_start_matches("s2r://").trim_end_matches("_c");
                        if name.ends_with(".vtex") || name.ends_with(".vsvg") {
                            images.insert(name.to_owned());
                        }
                    }
                    panels.extend(&panel.children);
                }
            }
            report.observe("layouts", &path, layout.err().map(|e| e.to_string()))?;
        } else if path.ends_with(".vcss_c") {
            let css = panorama::read_style(&install.read(&path)?);
            if let Ok(sheet) = &css {
                images.extend(sheet.images.iter().map(|img| {
                    img.path
                        .trim_start_matches("s2r://")
                        .trim_end_matches("_c")
                        .to_owned()
                }));
            }
            report.observe("stylesheets", &path, css.err().map(|e| e.to_string()))?;
        } else if path.starts_with("panorama/") && !path.starts_with("panorama/images/") {
            let issue = texture(
                &install.read(&path)?,
                Tier::Bc,
                Class::Interface,
                Role::Colour,
                0,
            )
            .err()
            .map(|e| e.to_string());
            report.observe("other UI textures", &path, issue)?;
        }
    }
    for name in images {
        report.observe(
            "document image references",
            &name,
            (!install.contains_resource(&name) && !install.contains(&name))
                .then(|| "absent".into()),
        )?;
    }
    Ok(())
}
