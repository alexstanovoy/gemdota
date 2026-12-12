//! Manifest expansion is ordered. The host resolves paths using its mount order, including
//! the shared core package. Only explicitly selected NPCs and overrides are added afterward.
use heatel::{Budget, Resource, keyvalues, kv3::Value, sound::SoundEventGraph};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Cooker {
    pub graph: SoundEventGraph,
    loaded: BTreeSet<String>,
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

pub(crate) fn asset(path: &str) -> Result<String, String> {
    if path.is_empty()
        || path.len() > 1024
        || path.contains(['\\', ':', '\0'])
        || path.split('/').any(|v| matches!(v, "" | "." | ".."))
    {
        return Err(format!("invalid asset name {path:?}"));
    }
    Ok(if path.ends_with("_c") {
        path.to_owned()
    } else {
        format!("{path}_c")
    })
}

impl Cooker {
    pub fn load(
        &mut self,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
        path: &str,
    ) -> Result<(), String> {
        let root = asset(path)?;
        let mut pending = vec![root.clone()];
        let mut budget = Budget::new(512 << 20);
        while let Some(path) = pending.pop() {
            if self.loaded.contains(&path) {
                continue;
            }
            if self.loaded.len() >= 4096 {
                return Err("sound manifest exceeds 4096 entries".into());
            }
            let bytes = match read(&path) {
                Ok(bytes) => bytes,
                Err(e) if path != root => {
                    self.unavailable.push((path, e));
                    continue;
                }
                Err(e) => return Err(e),
            };
            let resource = Resource::parse(&bytes).map_err(|e| format!("{path}: {e}"))?;
            if path.ends_with(".vrman_c") {
                let root = resource
                    .data_in(&mut budget)
                    .ok_or("manifest has no DATA")?
                    .map_err(|e| format!("{path}: {e}"))?;
                let groups = root
                    .get("resourceManifest")
                    .and_then(Value::as_array)
                    .ok_or("missing resourceManifest")?;
                for group in groups.iter().rev() {
                    for entry in group
                        .as_array()
                        .unwrap_or(std::slice::from_ref(group))
                        .iter()
                        .rev()
                    {
                        let raw = entry.as_str().ok_or("invalid manifest entry")?;
                        let name = asset(raw)?;
                        if [".vsndstck_c", ".vsndevts_c", ".vrman_c"]
                            .iter()
                            .any(|ext| name.ends_with(ext))
                        {
                            if pending.len() >= 4096 {
                                return Err("too many pending sound resources".into());
                            }
                            pending.push(name);
                        }
                    }
                }
            } else if path.ends_with(".vsndstck_c") {
                self.graph
                    .read_stacks(&resource, &mut budget)
                    .map_err(|e| format!("{path}: {e}"))?;
            } else if path.ends_with(".vsndevts_c") {
                self.graph
                    .read_events(&resource, &mut budget)
                    .map_err(|e| format!("{path}: {e}"))?;
            } else {
                return Err(format!("unexpected sound resource {path}"));
            }
            self.loaded.insert(path);
        }
        Ok(())
    }

    /// Read authored bindings without deciding which gameplay occurrence owns a cue.
    pub fn npc(
        &mut self,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
        path: &str,
        name: &str,
    ) -> Result<Npc, String> {
        let bytes = read(path)?;
        let script = keyvalues::parse_kv(keyvalues::text(&bytes).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let unit = script
            .children()
            .iter()
            .find_map(|(_, table)| table.get(name))
            .ok_or_else(|| format!("{path}: missing NPC {name}"))?;
        for key in ["GameSoundsFile", "VoiceFile"] {
            if let Some(path) = unit.nonempty(key).filter(|p| *p != "0") {
                self.load(read, path)?;
            }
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
