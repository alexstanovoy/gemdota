//! Manifest expansion is ordered. The host resolves paths using its mount order, including
//! the shared core package. Only explicitly selected NPCs and overrides are added afterward.
use crate::{AudioError, asset};
use heatel::{Budget, Resource, keyvalues, kv3::Value, sound::SoundEventGraph};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

#[derive(Default)]
pub struct Cooker {
    pub graph: SoundEventGraph,
    loaded: BTreeSet<String>,
    /// The soundevents of each loaded file, in lower case.
    files: BTreeMap<String, BTreeSet<String>>,
    /// Those of the files that belong to a unit.
    units: BTreeSet<String>,
    /// Manifest references missing from the selected mounts. Explicit roots are mandatory.
    pub unavailable: Vec<(String, String)>,
}

#[derive(Debug, Default)]
pub struct Npc {
    pub set: Option<String>,
    pub base_class: Option<String>,
    pub ability_sounds: BTreeMap<String, String>,
    pub sounds: BTreeMap<String, String>,
}

impl Cooker {
    pub fn load<E: fmt::Display>(
        &mut self,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
        path: &str,
    ) -> Result<(), AudioError> {
        let root = asset(path)?;
        let mut pending = vec![root.clone()];
        let mut budget = Budget::new(512 << 20);
        while let Some(path) = pending.pop() {
            if self.loaded.contains(&path) {
                continue;
            }
            if self.loaded.len() >= 4096 {
                return Err(AudioError::LimitExceeded(
                    "sound manifest exceeds 4096 entries",
                ));
            }
            let bytes = match read(&path) {
                Ok(bytes) => bytes,
                Err(e) if path != root => {
                    self.unavailable.push((path, e.to_string()));
                    continue;
                }
                Err(e) => {
                    return Err(AudioError::Scoped {
                        path,
                        detail: e.to_string(),
                    });
                }
            };
            let resource = Resource::parse(&bytes).map_err(|e| AudioError::Scoped {
                path: path.clone(),
                detail: e.to_string(),
            })?;
            if path.ends_with(".vrman_c") {
                let root = resource
                    .data_in(&mut budget)
                    .ok_or(AudioError::InvalidFormat("manifest has no DATA"))?
                    .map_err(|e| AudioError::Scoped {
                        path: path.clone(),
                        detail: e.to_string(),
                    })?;
                let groups = root
                    .get("resourceManifest")
                    .and_then(Value::as_array)
                    .ok_or(AudioError::InvalidFormat("missing resourceManifest"))?;
                for group in groups.iter().rev() {
                    for entry in group
                        .as_array()
                        .unwrap_or(std::slice::from_ref(group))
                        .iter()
                        .rev()
                    {
                        let raw = entry
                            .as_str()
                            .ok_or(AudioError::InvalidFormat("invalid manifest entry"))?;
                        let name = asset(raw)?;
                        if [".vsndstck_c", ".vsndevts_c", ".vrman_c"]
                            .iter()
                            .any(|ext| name.ends_with(ext))
                        {
                            if pending.len() >= 4096 {
                                return Err(AudioError::LimitExceeded(
                                    "too many pending sound resources",
                                ));
                            }
                            pending.push(name);
                        }
                    }
                }
            } else if path.ends_with(".vsndstck_c") {
                self.graph
                    .read_stacks(&resource, &mut budget)
                    .map_err(|e| AudioError::Scoped {
                        path: path.clone(),
                        detail: e.to_string(),
                    })?;
            } else if path.ends_with(".vsndevts_c") {
                let names = self.read_events(&resource, &mut budget);
                let names = names.map_err(|e| AudioError::Scoped {
                    path: path.clone(),
                    detail: e.to_string(),
                })?;
                self.files.insert(path.clone(), names);
            } else {
                return Err(AudioError::InvalidValue(format!(
                    "unexpected sound resource {path}"
                )));
            }
            self.loaded.insert(path);
        }
        Ok(())
    }

    /// Add the soundevents of one file, and tell their names in lower case.
    fn read_events(
        &mut self,
        resource: &Resource,
        budget: &mut Budget,
    ) -> heatel::Result<BTreeSet<String>> {
        let Some(data) = resource.data_in(budget).transpose()? else {
            return self
                .graph
                .read_events(resource, budget)
                .map(|()| BTreeSet::new());
        };
        if let Some(rows) = data.get("m_SoundEvents").and_then(Value::as_array) {
            // Older builds have rows instead, which the graph turns into definitions itself.
            let names = rows
                .iter()
                .filter_map(|row| row.get("m_SoundName")?.as_str());
            let names = names.map(str::to_ascii_lowercase).collect();
            self.graph.read_events(resource, budget)?;
            return Ok(names);
        }
        let events = data
            .as_object()
            .into_iter()
            .flat_map(|events| events.iter());
        let events = events.filter(|(_, event)| event.as_object().is_some());
        let names = events.map(|(name, _)| name.to_ascii_lowercase()).collect();
        self.graph.add_events(data, budget)?;
        Ok(names)
    }

    /// Load the soundevents of one unit and remember that they are its own.
    pub fn load_unit<E: fmt::Display>(
        &mut self,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
        path: &str,
    ) -> Result<(), AudioError> {
        self.load(read, path)?;
        self.units.insert(asset(path)?);
        Ok(())
    }

    /// Whether `event`, in lower case, is a sound of some loaded unit and not of the one with the
    /// file `owner`.
    pub(crate) fn is_foreign(&self, owner: Option<&str>, event: &str) -> bool {
        let owner = owner.and_then(|path| asset(path).ok());
        let has = |path: &String| {
            let names = self.files.get(path);
            names.is_some_and(|names| names.contains(event))
        };
        !owner.is_some_and(|path| has(&path)) && self.units.iter().any(has)
    }

    /// Read authored bindings without deciding which gameplay occurrence owns a cue.
    pub fn npc<E: fmt::Display>(
        &mut self,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
        path: &str,
        name: &str,
    ) -> Result<Npc, AudioError> {
        let bytes = read(path).map_err(|e| AudioError::Scoped {
            path: path.to_owned(),
            detail: e.to_string(),
        })?;
        let text = keyvalues::text(&bytes).map_err(|e| AudioError::Resource(e.to_string()))?;
        let script = keyvalues::parse_kv(text).map_err(|e| AudioError::Resource(e.to_string()))?;
        let unit = script
            .children()
            .iter()
            .find_map(|(_, table)| table.get(name))
            .ok_or_else(|| AudioError::Scoped {
                path: path.to_owned(),
                detail: format!("missing NPC {name}"),
            })?;
        let file = |key: &str| unit.nonempty(key).filter(|path| *path != "0");
        if let Some(path) = file("GameSoundsFile") {
            self.load_unit(read, path)?;
        }
        if let Some(path) = file("VoiceFile") {
            self.load(read, path)?;
        }
        Ok(Npc {
            set: unit.nonempty("SoundSet").map(str::to_owned),
            base_class: unit.nonempty("BaseClass").map(str::to_owned),
            ability_sounds: unit
                .children_of("AbilityDefinitions")
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), v.nonempty("AbilitySound")?.to_owned())))
                .collect(),
            sounds: unit
                .children()
                .iter()
                .filter(|(key, _)| key.contains("Sound"))
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect(),
        })
    }
}
