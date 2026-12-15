//! Compile event parameters separately from reusable ordered operator programs.
use crate::{ClipId, EventId, Routing};
#[cfg(feature = "cook")]
use crate::{mix::fixed, time::UNIT};
#[cfg(feature = "cook")]
use heatel::{
    Budget,
    kv3::Value,
    sound::{SoundEventGraph, SoundSelectionMode, SoundTrack},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) type Text = Arc<str>;
pub(crate) type Fields = BTreeMap<Text, Port>;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum Port {
    Vector([i64; 3]),
    Stereo([i64; 2]),
    Sample(ClipId, u16),
    Elapsed(i64),
    #[default]
    Empty,
    Number(i64),
    Text(Text),
    Link(Text, Text, usize),
    List(Arc<[Port]>),
}
impl Port {
    pub(super) fn number(&self) -> Option<i64> {
        if let Self::Number(n) | Self::Elapsed(n) = self {
            Some(*n)
        } else {
            None
        }
    }
    pub(super) fn text(&self) -> Option<&str> {
        if let Self::Text(s) = self {
            Some(s)
        } else {
            None
        }
    }
}

#[cfg(feature = "cook")]
fn port(value: &Value, depth: u8) -> Result<Port, crate::AudioError> {
    use crate::AudioError;
    if depth > 4 {
        return Err(AudioError::LimitExceeded("excessive operator array depth"));
    }
    if let Some(s) = value.as_str() {
        if s.len() > 4096 {
            return Err(AudioError::LimitExceeded("operator string too long"));
        }
        if let Some((op, field)) = s.strip_prefix('@').and_then(|s| s.split_once('.')) {
            return Ok(Port::Link(op.into(), field.into(), usize::MAX));
        }
        if let Some(vector) = s.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let parts = vector
                .trim_end_matches(',')
                .split(',')
                .map(|v| {
                    v.trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map(|v| Port::Number(fixed(v)))
                })
                .collect::<Option<Vec<_>>>();
            if let Some(parts) = parts {
                return Ok(Port::List(parts.into()));
            }
        }
        let n = match s {
            "true" => Some(UNIT),
            "false" => Some(0),
            _ => s
                .trim()
                .trim_end_matches('f')
                .parse::<f32>()
                .ok()
                .filter(|n| n.is_finite())
                .map(fixed),
        };
        return Ok(n.map_or_else(|| Port::Text(s.into()), Port::Number));
    }
    if let Some(n) = value.finite_f32() {
        return Ok(Port::Number(fixed(n)));
    }
    if let Some(flag) = value.as_bool() {
        return Ok(Port::Number(i64::from(flag) * UNIT));
    }
    let list = if let Some(a) = value.as_array() {
        a.iter().collect::<Vec<_>>()
    } else if let Some(o) = value.as_object() {
        o.iter().map(|(_, v)| v).collect()
    } else {
        return Ok(Port::Empty);
    };
    if list.len() > 4096 {
        return Err(AudioError::LimitExceeded("operator array too long"));
    }
    Ok(Port::List(
        list.into_iter()
            .map(|v| port(v, depth + 1))
            .collect::<Result<Vec<_>, _>>()?
            .into(),
    ))
}

#[derive(Debug, PartialEq)]
pub(crate) struct Operator {
    pub name: Text,
    pub class: Text,
    pub fields: Fields,
    pub args: Fields,
    pub referenced: bool,
}

#[derive(Debug, PartialEq)]
pub struct Track {
    pub files: Vec<(ClipId, u32)>,
    pub selection: Option<Text>,
    pub index: usize,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Event {
    pub name: Text,
    pub stack: Text,
    pub params: Fields,
    pub tracks: BTreeMap<Text, Track>,
}

#[derive(Debug, PartialEq)]
pub struct Catalog {
    pub(crate) events: Vec<Event>,
    pub(crate) names: BTreeMap<String, EventId>,
    pub(crate) stacks: BTreeMap<Text, Vec<Operator>>,
    pub(crate) paths: Vec<String>,
    pub(crate) routing: Arc<Routing>,
}

impl Catalog {
    /// Compile just the selected roots and reachable child events. Lookups are case
    /// insensitive, playback IDs index this immutable catalogue for the entire epoch.
    #[cfg(feature = "cook")]
    pub fn compile<'a>(
        graph: &SoundEventGraph,
        routing: Routing,
        roots: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, crate::AudioError> {
        use crate::AudioError;
        let mut bank = Self {
            events: Vec::new(),
            names: BTreeMap::new(),
            stacks: BTreeMap::new(),
            paths: Vec::new(),
            routing: Arc::new(routing),
        };
        let names: BTreeMap<_, _> = graph
            .event_names()
            .map(|n| (n.to_ascii_lowercase(), n))
            .collect();
        let mut pending = BTreeSet::new();
        for root in roots {
            pending.insert(
                *names
                    .get(&root.to_ascii_lowercase())
                    .ok_or_else(|| AudioError::Validation(format!("unknown soundevent {root}")))?,
            );
        }
        let mut clips = BTreeMap::new();
        while let Some(name) = pending.pop_first() {
            if bank.event(name).is_some() {
                continue;
            }
            if bank.events.len() >= 131072 {
                return Err(AudioError::LimitExceeded("event catalogue limit"));
            }
            let event = graph
                .resolve(name)
                .map_err(|e| AudioError::Resource(e.to_string()))?
                .ok_or(AudioError::InvalidFormat("missing event"))?;
            let stack = event
                .kind()
                .ok_or_else(|| AudioError::Validation(format!("{name}: missing type")))?;
            let mut params = Fields::new();
            for source in std::iter::once(name).chain(event.base_chain()) {
                let def = graph
                    .event_definition(source)
                    .and_then(Value::as_object)
                    .ok_or(AudioError::InvalidFormat("missing event base"))?;
                for (k, v) in def.iter() {
                    if !matches!(k, "base" | "type") && !params.contains_key(k) {
                        params.insert(k.into(), port(v, 0)?);
                    }
                }
            }
            let mut tracks = BTreeMap::new();
            for track in event.tracks() {
                let key = match track.track {
                    SoundTrack::Main => "vsnd_files",
                    SoundTrack::Track01 => "vsnd_files_track_01",
                    SoundTrack::Track02 => "vsnd_files_track_02",
                };
                let mut files = Vec::new();
                for file in track.files() {
                    if files.len() >= 4096 {
                        return Err(AudioError::Validation(format!("{name}: too many variants")));
                    }
                    let Some(path) = file.compiled_path() else {
                        continue;
                    };
                    let path = crate::asset(&path.replace('\\', "/"))?;
                    let id = *clips.entry(path.clone()).or_insert_with(|| {
                        let id = ClipId(bank.paths.len() as u32);
                        bank.paths.push(path);
                        id
                    });
                    files.push((
                        id,
                        fixed(file.weight.unwrap_or(1.)).clamp(0, i64::from(u32::MAX)) as u32,
                    ));
                }
                let selection = track.selection_mode().map(|mode| {
                    Text::from(match mode {
                        SoundSelectionMode::Index => "index",
                        SoundSelectionMode::Forward => "forward",
                        SoundSelectionMode::Backward => "backward",
                        SoundSelectionMode::Random => "random",
                        SoundSelectionMode::RandomExclusive => "random_exclusive",
                        SoundSelectionMode::RandomWeighted => "random_weighted",
                        SoundSelectionMode::Other(mode) => mode,
                        _ => "unsupported",
                    })
                });
                tracks.insert(
                    Text::from(key),
                    Track {
                        files,
                        selection,
                        index: track.selection_index.unwrap_or(0.) as usize,
                    },
                );
            }
            bank.program(graph, stack, &mut Vec::new())?;
            for child in bank.targets(stack, &params)? {
                if let Some(name) = names.get(&child.to_ascii_lowercase()) {
                    pending.insert(*name);
                }
            }
            bank.names
                .insert(name.to_ascii_lowercase(), EventId(bank.events.len() as u32));
            bank.events.push(Event {
                name: name.into(),
                stack: stack.into(),
                params,
                tracks,
            });
        }
        Ok(bank)
    }
    pub fn routing(&self) -> &Arc<Routing> {
        &self.routing
    }
    pub fn event(&self, name: &str) -> Option<EventId> {
        self.names.get(&name.to_ascii_lowercase()).copied()
    }
    pub fn name(&self, id: EventId) -> &str {
        &self.events[id.index()].name
    }
    pub fn path(&self, id: ClipId) -> &str {
        &self.paths[id.index()]
    }
    pub fn clips(&self) -> impl ExactSizeIterator<Item = ClipId> {
        (0..self.paths.len() as u32).map(ClipId)
    }
    pub fn files(&self, id: EventId) -> impl Iterator<Item = ClipId> + '_ {
        self.events[id.index()]
            .tracks
            .values()
            .flat_map(|t| t.files.iter().map(|v| v.0))
    }
    pub fn track(&self, id: EventId) -> Option<&Track> {
        self.events[id.index()].tracks.get("vsnd_files")
    }
    pub fn duration_micros(&self, id: EventId) -> Option<i64> {
        self.events[id.index()]
            .params
            .get("vsnd_duration")
            .and_then(Port::number)
    }
    pub fn silent(&self, id: EventId) -> bool {
        self.stacks[&self.events[id.index()].stack].is_empty()
    }
    pub fn event_count(&self) -> usize {
        self.events.len()
    }
    pub fn stack_count(&self) -> usize {
        self.stacks.len()
    }
    pub fn operator_count(&self) -> usize {
        self.stacks.values().map(Vec::len).sum()
    }

    #[cfg(feature = "cook")]
    fn program(
        &mut self,
        g: &SoundEventGraph,
        stack: &str,
        chain: &mut Vec<Text>,
    ) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        if chain.len() >= 16 || chain.iter().any(|s| &**s == stack) {
            return Err(AudioError::Validation(format!(
                "recursive stack import {stack}"
            )));
        }
        if self.stacks.contains_key(stack) {
            return Ok(());
        }
        let ops = g
            .stack_operators(stack, &mut Budget::new(8 << 20))
            .map_err(|e| AudioError::Resource(e.to_string()))?
            .ok_or_else(|| AudioError::Validation(format!("missing sound stack {stack}")))?;
        chain.push(stack.into());
        let mut program = Vec::new();
        for op in ops {
            let mut fields = Fields::new();
            let mut args = Fields::new();
            for (key, v) in op
                .fields
                .as_object()
                .ok_or(AudioError::InvalidFormat("missing operator definition"))?
                .iter()
            {
                match key {
                    "name" | "operator" => (),
                    "operator_variables" => {
                        if let Some(vars) = v.as_object() {
                            if let Some(base) =
                                vars.get("import_public_opvars").and_then(Value::as_str)
                            {
                                self.program(g, base, chain)?;
                                if let Some(public) =
                                    self.stacks[base].iter().find(|o| &*o.name == "public")
                                {
                                    args = public.args.clone();
                                }
                            }
                            for (k, v) in vars.iter() {
                                if let Some(value) = v.get("value") {
                                    args.insert(k.into(), port(value, 0)?);
                                }
                            }
                        }
                    }
                    _ => {
                        fields.insert(key.into(), port(v, 0)?);
                    }
                }
            }
            for key in ["import_stack", "input_stack_name"] {
                if let Some(child) = fields
                    .get(key)
                    .and_then(Port::text)
                    .filter(|s| !s.is_empty())
                {
                    self.program(g, child, chain)?;
                }
            }
            program.push(Operator {
                name: op.name.into(),
                class: op.kind.into(),
                fields,
                args,
                referenced: false,
            });
        }
        // Compile links once. Forward references (including loop counters) are
        // legal. A missing output retains the operator's own default.
        let slots: BTreeMap<_, _> = program
            .iter()
            .enumerate()
            .map(|(index, op)| (op.name.clone(), index))
            .collect();
        let mut used = vec![false; program.len()];
        for op in &mut program {
            for value in op.fields.values_mut().chain(op.args.values_mut()) {
                if let Port::Link(owner, _, index) = value
                    && let Some(&slot) = slots.get(owner)
                {
                    *index = slot;
                    used[slot] = true;
                }
            }
        }
        for (op, used) in program.iter_mut().zip(used) {
            op.referenced = used;
        }
        chain.pop();
        self.stacks.insert(stack.into(), program);
        Ok(())
    }

    fn targets<'a>(
        &'a self,
        stack: &'a str,
        params: &'a Fields,
    ) -> Result<Vec<&'a str>, crate::AudioError> {
        let mut names = Vec::new();
        let mut pending = vec![stack];
        let mut visited = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if !visited.insert(name) {
                continue;
            }
            let ops = &self.stacks[name];
            let public = ops.iter().find(|o| &*o.name == "public");
            for op in ops {
                if let Some(import) = op.fields.get("import_stack").and_then(Port::text) {
                    pending.push(import);
                    // Imported operators can take event names as public arguments.
                    names.extend(op.args.values().filter_map(Port::text));
                }
                if &*op.class != "soundevent_start" {
                    continue;
                }
                let target = match op.fields.get("soundevent_name") {
                    Some(Port::Link(owner, key, _)) if &**owner == "public" => params
                        .get(key)
                        .or_else(|| public?.args.get(key))
                        .and_then(Port::text),
                    Some(v) => v.text(),
                    None => None,
                };
                if let Some(child) = target {
                    names.push(child);
                }
            }
        }
        Ok(names)
    }

    /// Collect every `ClipId` referenced by `root` and any statically reachable child events.
    pub fn reachable_clips(&self, root: EventId, out: &mut BTreeSet<ClipId>) {
        fn collect_port_clips(port: &Port, out: &mut BTreeSet<ClipId>) {
            match port {
                Port::Sample(id, _) => {
                    out.insert(*id);
                }
                Port::List(items) => {
                    for item in items.iter() {
                        collect_port_clips(item, out);
                    }
                }
                _ => {}
            }
        }

        let mut stack = vec![root];
        let mut visited = BTreeSet::new();
        while let Some(id) = stack.pop() {
            if !visited.insert(id) || visited.len() > 256 {
                continue;
            }
            let Some(ev) = self.events.get(id.index()) else {
                continue;
            };
            for track in ev.tracks.values() {
                for &(clip, _) in &track.files {
                    out.insert(clip);
                }
            }
            for value in ev.params.values() {
                collect_port_clips(value, out);
            }
            if let Ok(children) = self.targets(&ev.stack, &ev.params) {
                for child_name in children {
                    if let Some(child_id) = self.event(child_name) {
                        stack.push(child_id);
                    }
                }
            }
        }
    }
}

mod math;
mod run;
pub use run::Control;
pub(crate) use run::{
    Block, Context, Evaluation, Limit, Queue, Selection, State, Variables, Voice, frames,
};
