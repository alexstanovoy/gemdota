use super::{
    Catalog, Fields, Operator, Port, Text,
    math::{eval, flag},
};
use crate::{
    ClipId, Emitter, EventId, Gain, GroupId, Key, Listener, MixId, Rate, SAMPLE_RATE, Seed, Source,
    draw::{extend, select},
    space::vector,
    time::UNIT,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Control {
    stack: Text,
    operator: Text,
    field: Text,
}
impl Control {
    pub fn id(&self) -> crate::ControlId {
        let mut hash = 0xcbf29ce484222325;
        for text in [&self.stack, &self.operator, &self.field] {
            hash = extend(extend(hash, text.as_bytes()), &[0]);
        }
        crate::ControlId(hash)
    }
}
pub(crate) type Variables = BTreeMap<Control, i64>;
pub(crate) type Selection = BTreeMap<(EventId, u64), Vec<u16>>;

impl Catalog {
    /// Look up a declared stack variable once at binding time.
    pub fn control(&self, stack: &str, operator: &str, field: &str) -> Option<Control> {
        let node = self
            .stacks
            .get(stack)?
            .iter()
            .find(|op| &*op.name == operator)?;
        node.args.get(field)?.number()?;
        Some(Control {
            stack: stack.into(),
            operator: operator.into(),
            field: field.into(),
        })
    }
    fn default_value(&self, address: &Control) -> Option<i64> {
        self.stacks
            .get(&address.stack)?
            .iter()
            .find(|op| op.name == address.operator)?
            .args
            .get(&address.field)?
            .number()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    frames: Vec<(u64, Vec<Node>)>,
    pub(super) scalars: BTreeMap<u64, i64>,
    pub(super) last: i64,
    latched: BTreeSet<u64>,
    pub finished: BTreeSet<u64>,
    diagnosed: BTreeSet<Text>,
}
pub(crate) struct Context<'a> {
    pub emitter: &'a Emitter,
    pub view: &'a crate::View,
    pub members: &'a [crate::Follow],
    pub listener: Listener,
    pub source: Source,
    pub key: Key,
    pub seed: Seed,
    pub path: u64,
    pub cycle: u64,
    pub mix: MixId,
    pub history: &'a Selection,
    pub variables: &'a Variables,
    pub elapsed: i64,
    pub stopped: bool,
    pub finished: bool,
    pub args: &'a Fields,
}

#[derive(Clone, Debug)]
pub(crate) struct Voice {
    pub clip: ClipId,
    pub variant: u16,
    pub pitch: Rate,
    pub group: GroupId,
    pub delay: u64,
    pub start: i64,
    pub restart: i64,
    pub fade_in: u32,
    pub fade_out: u32,
    pub gain: Gain,
    pub looping: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Limit {
    pub this: bool,
    pub name: Text,
    pub substring: bool,
    pub entity: bool,
    pub kind: Option<i64>,
    pub max: usize,
    pub oldest: bool,
    pub minimum: i64,
}
impl Limit {
    pub(crate) fn matches(&self, name: &str, current: &str) -> bool {
        if self.this {
            return name.eq_ignore_ascii_case(current);
        }
        if self.name.is_empty() {
            return true;
        }
        if self.substring {
            name.as_bytes()
                .windows(self.name.len())
                .any(|s| s.eq_ignore_ascii_case(self.name.as_bytes()))
        } else {
            name.eq_ignore_ascii_case(&self.name)
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Block {
    pub matcher: Limit,
    pub distance: i64,
    pub duration: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct Queue {
    pub name: Text,
    pub priority: i64,
    pub block_equal: bool,
    pub override_priority: bool,
    pub sync: Text,
    pub sync_points: Vec<u64>,
    pub lead: u64,
    pub end: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Evaluation {
    pub voice: Option<Voice>,
    pub children: Vec<(u64, EventId, Fields, bool)>,
    pub queue: Option<Queue>,
    pub stops: Vec<Text>,
    pub limits: Vec<Limit>,
    pub blocks: Vec<Block>,
    pub test_block: bool,
    pub writes: Variables,
    pub choices: Vec<(u64, u16)>,
    pub dependent: bool,
    pub deadline: Option<i64>,
    pub kind: i64,
    pub duration: i64,
    pub exit: bool,
    pub unsupported: Vec<Text>,
}
impl Evaluation {
    pub(super) fn deadline(&mut self, now: i64, at: i64) {
        if at > now {
            self.deadline = Some(self.deadline.map_or(at, |old| at.min(old)));
        }
    }
}

// A slot is re-used on every evaluation. The common one-output math case
// needs no per-node map allocations, including on the first evaluation.
#[derive(Clone, Debug, Default)]
struct Node {
    output: Port,
    extra: Fields,
    enabled: bool,
    once: bool,
}
impl Node {
    fn get(&self, key: &str) -> Option<&Port> {
        if !self.enabled {
            return None;
        }
        if key == "output" {
            Some(&self.output)
        } else {
            self.extra.get(key)
        }
    }
    fn set(&mut self, key: &str, value: Port) {
        if key == "output" {
            self.output = value;
        } else if let Some(slot) = self.extra.get_mut(key) {
            *slot = value;
        } else {
            self.extra.insert(key.into(), value);
        }
    }
}
pub(super) struct Inputs<'a> {
    fields: &'a Fields,
    outputs: &'a [Node],
    program: &'a [Operator],
}
impl<'a> Inputs<'a> {
    fn resolve(&self, mut port: &'a Port) -> Option<&'a Port> {
        for _ in 0..16 {
            match port {
                Port::Link(_, key, index) => port = self.outputs.get(*index)?.get(key)?,
                _ => return Some(port),
            }
        }
        None
    }
    pub(super) fn get(&self, k: &str) -> Option<&'a Port> {
        self.resolve(self.fields.get(k)?)
    }
    pub(super) fn field(&self, address: &str) -> Option<&'a Port> {
        let (op, key) = address.split_once('.')?;
        self.resolve(self.node(op)?.get(key)?)
    }
    fn node(&self, op: &str) -> Option<&'a Node> {
        self.outputs
            .get(self.program.iter().position(|o| &*o.name == op)?)
    }
    pub(super) fn or(&self, k: &str, default: i64) -> i64 {
        self.get(k).and_then(Port::number).unwrap_or(default)
    }
    pub(super) fn num(&self, k: &str) -> i64 {
        self.or(k, 0)
    }
    pub(super) fn yes(&self, k: &str) -> bool {
        self.num(k) != 0
    }
    pub(super) fn text(&self, k: &str) -> &'a str {
        self.get(k).and_then(Port::text).unwrap_or("")
    }
    pub(super) fn vector(&self, k: &str) -> [i64; 3] {
        match self.get(k) {
            Some(Port::Vector(v)) => *v,
            Some(Port::List(v)) => {
                std::array::from_fn(|i| v.get(i).and_then(Port::number).unwrap_or(0))
            }
            _ => [0; 3],
        }
    }
    pub(super) fn stereo(&self, k: &str) -> Option<[i64; 2]> {
        match self.get(k)? {
            Port::Stereo(s) => Some(*s),
            Port::Number(n) => Some([*n; 2]),
            _ => None,
        }
    }
    fn args(&self, op: &Operator) -> Fields {
        op.args
            .iter()
            .filter_map(|(key, v)| Some((key.clone(), self.resolve(v)?.clone())))
            .collect()
    }
    fn matcher(&self) -> Limit {
        let kind = self.or("match_event_type", -UNIT);
        Limit {
            this: self.yes("match_this_event"),
            name: self.text("match_event_name").into(),
            entity: self.yes("match_entity") || self.or("input_entity_index", -UNIT) >= 0,
            kind: (kind >= 0).then_some(kind),
            max: (self.num("input_max_events").max(0) / UNIT) as usize,
            substring: self.yes("match_substring"),
            oldest: self.or("stop_oldest", UNIT) != 0,
            minimum: self.or("match_event_duration", -UNIT),
        }
    }
    fn address(&self) -> Control {
        Control {
            stack: self.text("input_stack_name").into(),
            operator: self.text("input_operator_name").into(),
            field: self.text("input_field_name").into(),
        }
    }
}

pub(crate) fn frames(micros: i64) -> u64 {
    (i128::from(micros.max(0)) * i128::from(SAMPLE_RATE) / i128::from(UNIT)) as u64
}

struct Run<'a> {
    catalog: &'a Catalog,
    event: EventId,
    input: Context<'a>,
    state: &'a mut State,
    out: Evaluation,
    group: Option<GroupId>,
    trigger: Option<i64>,
    pan: Option<i64>,
    send: i64,
    graph: Option<Text>,
    speakers: [i64; 2],
    budget: usize,
}

impl Catalog {
    pub(crate) fn evaluate(
        &self,
        event: EventId,
        input: Context<'_>,
        state: &mut State,
    ) -> Result<Evaluation, &'static str> {
        let definition = &self.events[event.index()];
        let mut run = Run {
            catalog: self,
            event,
            input,
            state,
            out: Evaluation::default(),
            group: None,
            trigger: None,
            pan: None,
            send: UNIT,
            graph: None,
            speakers: [0; 2],
            budget: 4096,
        };
        run.stack(&definition.stack, None, run.input.path, 0)?;
        run.out.duration = self.duration_micros(event).unwrap_or(0);
        run.state.last = run.input.elapsed;
        Ok(run.out)
    }
}

impl Run<'_> {
    fn stack(
        &mut self,
        stack: &str,
        import: Option<(&Operator, &Inputs<'_>)>,
        path: u64,
        depth: u8,
    ) -> Result<Fields, &'static str> {
        if depth >= 16 {
            return Err("stack import depth");
        }
        let program = self.catalog.stacks.get(stack).ok_or("missing stack")?;
        let cache = &mut self.state.frames;
        let mut nodes = if let Some(slot) = cache.iter().position(|(key, _)| *key == path) {
            cache.swap_remove(slot).1
        } else {
            vec![Node::default(); program.len()]
        };
        let mut count = 0;
        let mut pc = 0;
        for (op, node) in program.iter().zip(&mut nodes) {
            if &*op.class == "sos_goto" {
                node.enabled = false;
            }
        }
        while let Some(op) = program.get(pc) {
            self.budget = self.budget.checked_sub(1).ok_or("operator work bound")?;
            let index = pc;
            pc += 1;
            if nodes[index].once {
                continue;
            }
            let address = extend(path, &(pc as u64).to_le_bytes());
            let mut node = std::mem::take(&mut nodes[index]);
            let i = Inputs {
                fields: &op.fields,
                outputs: &nodes,
                program,
            };
            if i.or("input_execute", UNIT) == 0 {
                self.state.latched.remove(&address);
                node.enabled = &*op.class == "calc_audibility";
                if node.enabled {
                    node.output = Port::Number(UNIT);
                }
                nodes[index] = node;
                continue;
            }
            node.once = i.yes("execute_once");
            match &*op.class {
                "util_null" => {
                    if !node.enabled {
                        node.extra = i.args(op);
                        if &*op.name == "public" && import.is_none() {
                            node.extra
                                .extend(self.catalog.events[self.event.index()].params.clone());
                            node.extra.extend(self.input.args.clone());
                        }
                    }
                    if &*op.name == "public" {
                        if let Some((parent, inputs)) = import {
                            for (key, port) in &parent.args {
                                if let Some(v) = inputs.resolve(port) {
                                    node.set(key, v.clone());
                                }
                            }
                        } else {
                            node.set("position", Port::Vector(vector(self.input.emitter.point)));
                            if node.extra.contains_key("num_entities") {
                                node.set(
                                    "num_entities",
                                    Port::Number(self.input.members.len().max(1) as i64 * UNIT),
                                );
                            }
                            self.out.kind = node
                                .extra
                                .get("event_type")
                                .and_then(Port::number)
                                .unwrap_or(0);
                        }
                    }
                }
                "sos_import_stack" => {
                    node.extra =
                        self.stack(i.text("import_stack"), Some((op, &i)), address, depth + 1)?;
                    if self.out.exit {
                        break;
                    }
                }
                "sos_goto" => {
                    if i.yes("input_goto_end") {
                        self.out.exit = true;
                        break;
                    }
                    if count + 1 < (i.num("input_max_loop_count") / UNIT).clamp(0, 64) {
                        pc = program
                            .iter()
                            .position(|op| &*op.name == i.text("input_goto_operator"))
                            .ok_or("unknown jump target")?;
                        count += 1;
                        node.set("output_goto_count", Port::Number(count * UNIT));
                    }
                }
                "opvar_set_float" => {
                    let key = i.address();
                    let value = i.num("input");
                    if key.stack.is_empty() {
                        if let Some(slot) = program.iter().position(|o| o.name == key.operator) {
                            nodes[slot].set(&key.field, Port::Number(value));
                        }
                    } else {
                        self.out.writes.insert(key, value);
                    }
                }
                _ => self.operator(op, &i, &mut node, address)?,
            }
            node.enabled = true;
            nodes[index] = node;
        }
        let exported = if import.is_some_and(|(op, _)| op.referenced) {
            program
                .iter()
                .position(|op| &*op.name == "public")
                .map(|i| nodes[i].extra.clone())
                .unwrap_or_default()
        } else {
            Fields::new()
        };
        self.state.frames.push((path, nodes));
        Ok(exported)
    }

    fn operator(
        &mut self,
        op: &Operator,
        i: &Inputs<'_>,
        out: &mut Node,
        id: u64,
    ) -> Result<(), &'static str> {
        use Port::{Number as N, Vector};
        let ctx = &self.input;
        let emitter = ctx.emitter;
        let draw = if matches!(
            &*op.class,
            "opvar_get_vsnd" | "math_random_float" | "math_randomize_float"
        ) {
            ctx.seed.draw(ctx.key, id, ctx.cycle.wrapping_add(1))
        } else {
            0
        };
        let mut set = |name: &str, value: Port| out.set(name, value);
        match &*op.class {
            "get_system_globals" => {
                for k in [
                    "output_snd_gain_convar",
                    "output_snd_gamesound_convar",
                    "output_snd_gamevoice_convar",
                    "output_snd_musicvolume_convar",
                ] {
                    set(k, N(UNIT));
                }
                set(
                    "output_listener_position",
                    Vector(vector(ctx.listener.position)),
                );
                let left = ctx.listener.left();
                set("output_listener_left", Vector(left));
                set("output_listener_forward", Vector([left[1], -left[0], 0]));
                set("output_listener_up", Vector([0, 0, UNIT]));
            }
            "game_get_source_info" => {
                set(
                    "output_entity_index",
                    N(if let Source::Follow(handle) = ctx.source {
                        (handle.subject.name.min(i32::MAX as u64) as i64) * UNIT
                    } else {
                        -UNIT
                    }),
                );
                set("output_entity_classname", Port::Text(emitter.class.clone()));
            }
            "game_entity_info" => {
                let emitter = if ctx.members.is_empty() {
                    emitter
                } else {
                    let index = (i.num("input_entity_index").max(0) / UNIT) as usize;
                    ctx.members
                        .get(index)
                        .and_then(|id| ctx.view.emitters.get(id))
                        .ok_or("undisclosed grouped source")?
                };
                set("output_success", N(UNIT));
                set("output_position", Vector(vector(emitter.point)));
                set("output_velocity", N(i64::from(emitter.speed_milli) * 1000));
                set(
                    "output_entity_is_actual_player_entity",
                    N(flag(emitter.local)),
                );
                set(
                    "output_entity_is_player",
                    N(flag(emitter.local || emitter.player)),
                );
                set(
                    "output_is_selected_by_local_player",
                    N(flag(emitter.selected)),
                );
                set("output_ent_dormant", N(0));
            }
            "soundevent_get_info" => {
                set("output_elapsed_time", Port::Elapsed(ctx.elapsed));
                set("output_unstopped", N(flag(!ctx.stopped)));
                set("output_stopped", N(flag(ctx.stopped)));
                set(
                    "output_stop_elapsed_time",
                    N(if ctx.stopped { 1 } else { 0 }),
                );
            }
            "opvar_get_float"
                if i.text("array_selection_type") == "index"
                    && i.text("input_field_name") == "entities" =>
            {
                set("output", N(i.num("input_index")));
            }
            "opvar_get_float" => {
                let key = i.address();
                let value = if key.stack.is_empty() {
                    i.node(&key.operator)
                        .and_then(|o| o.get(&key.field))
                        .and_then(Port::number)
                } else {
                    self.out
                        .writes
                        .get(&key)
                        .or_else(|| ctx.variables.get(&key))
                        .copied()
                        .or_else(|| self.catalog.default_value(&key))
                };
                set("output", N(value.unwrap_or(0)));
                set("output_opvar_exists", N(flag(value.is_some())));
            }
            "opvar_get_vsnd" => {
                if let Some((clip, variant)) = self.pick(i, id, draw)? {
                    set("output", Port::Sample(clip, variant));
                    self.out.choices.push((id, variant));
                }
            }
            "soundmixer_get_mixgroup" => {
                let path = match i.get("input_vsnd") {
                    Some(Port::Sample(clip, _)) => self.catalog.path(*clip),
                    _ => "",
                };
                let group = self
                    .catalog
                    .routing
                    .route(
                        i.text("mixgroup"),
                        path,
                        i.text("input_class_name"),
                        i.num("input_soundlevel"),
                    )
                    .ok_or("unroutable mix group")?;
                set("output_mixgroups", N(i64::from(group.0) * UNIT));
                set("output_volume", N(UNIT));
                set(
                    "output_level",
                    N(self.catalog.routing.level(ctx.mix, group)),
                );
                set("output_dsp", N(UNIT));
                self.group = Some(group);
            }
            "soundmixer_set_vmix" => {
                let index = i.num("input_mixgroups") / UNIT;
                if index >= 0 && (index as usize) < self.catalog.routing.group_count() {
                    self.group = Some(GroupId(index as u8));
                }
            }
            "soundmixer_set_trigger" => self.trigger = Some(i.num("input_trigger")),
            "soundevent_start" => {
                let enabled = i.or("input_start", UNIT) != 0;
                if !enabled {
                    self.state.latched.remove(&id);
                } else if self.state.latched.insert(id) {
                    if let Some(event) = self.catalog.event(i.text("soundevent_name")) {
                        let args = i
                            .args(op)
                            .into_iter()
                            .map(|(k, v)| (Text::from(k.strip_prefix("public.").unwrap_or(&k)), v))
                            .collect();
                        self.out
                            .children
                            .push((id, event, args, i.yes("input_spawn_oneshots")));
                    } else if !i.text("soundevent_name").is_empty() {
                        self.out.unsupported.push(i.text("soundevent_name").into());
                    }
                }
                set(
                    "output_event_finished",
                    N(flag(self.state.finished.contains(&id))),
                );
            }
            "soundevent_control" => {
                self.out.dependent |=
                    i.yes("input_add_dependent") && !i.yes("input_clear_dependencies")
            }
            "soundevent_block_test" => self.out.test_block = true,
            "soundevent_block" => self.out.blocks.push(Block {
                matcher: i.matcher(),
                distance: i.or("input_distance", -UNIT),
                duration: frames(i.num("input_duration")),
            }),
            "soundevent_limiter" => self.out.limits.push(i.matcher()),
            "track_queue" => {
                let sync_points = match i
                    .field(i.text("input_sync_field_name"))
                    .or_else(|| i.field("public.syncpoints"))
                {
                    Some(Port::List(values)) => {
                        values.iter().filter_map(Port::number).map(frames).collect()
                    }
                    _ => Vec::new(),
                };
                self.out.queue = Some(Queue {
                    name: i.text("input_track_name").into(),
                    priority: i.num("input_priority"),
                    block_equal: i.yes("block_equal_priority"),
                    override_priority: i.yes("priority_override"),
                    sync: i.text("input_sync_track_name").into(),
                    sync_points,
                    lead: frames(
                        i.field("public.start_point")
                            .and_then(Port::number)
                            .unwrap_or(0),
                    ),
                    end: frames(
                        i.field("public.end_point")
                            .and_then(Port::number)
                            .unwrap_or(0),
                    ),
                });
            }
            "track_stop" => self.out.stops.push(i.text("input_track_name").into()),
            "vmix_voice_start" => {
                if !ctx.finished && i.or("input_start", UNIT) != 0 {
                    self.out.voice = self.voice(i);
                }
                set("output_voice_playing", N(flag(self.out.voice.is_some())));
                set("output_voice_finished", N(flag(ctx.finished)));
            }
            "calc_spatialize_speakers" => {
                let gain = i.or("input_master_volume", UNIT);
                let speakers = if ctx.source == Source::Listener {
                    [gain; 2]
                } else {
                    ctx.listener.stereo(
                        i.vector("input_source_position"),
                        i.num("input_radius"),
                        gain,
                    )
                };
                set("output", Port::Stereo(speakers));
            }
            "calc_audibility" => set("output", N(flag(!emitter.fogged))),
            "accumulate_indexed_speakers" => {
                if i.num("input_index") == 0 {
                    self.speakers = [0; 2];
                }
                let gains = i.stereo("input").unwrap_or([0; 2]);
                for (total, n) in self.speakers.iter_mut().zip(gains) {
                    *total = total.saturating_add(n);
                }
                set("output", Port::Stereo(self.speakers));
            }
            "sos_builtins" | "sos_set_builtins" => {
                let field = if &*op.class == "sos_builtins" {
                    "_voicegraph"
                } else {
                    "input_voicegraph"
                };
                if let Some(Port::Text(name)) = i
                    .get(field)
                    .filter(|p| p.text().is_some_and(|s| !s.is_empty()))
                {
                    self.graph = Some(name.clone());
                }
            }
            "vmix_voicegraph_input" => match i.text("input_name") {
                "pan_amount" => self.pan = Some(i.num("input").clamp(-UNIT, UNIT)),
                "hrtf_on" | "HRTF Mix" if !i.yes("input") || self.graph.is_none() => (),
                name => {
                    if self.state.diagnosed.insert(name.into()) {
                        self.out.unsupported.push(name.into());
                    }
                }
            },
            "calc_spatialize_speakers_hrtf" => {
                if i.num("input_hrtf_on") == UNIT && self.state.diagnosed.insert(op.class.clone()) {
                    self.out.unsupported.push(op.class.clone());
                }
                // The two non-HRTF tracks pass the stereo input to the voice graph.
                set("output", Port::Stereo([UNIT; 2]));
            }
            "vmix_mixgraph_send" if i.text("send_type") == "named" => {
                self.group = Some(
                    self.catalog
                        .routing
                        .group(i.text("submix_name"))
                        .ok_or("unmapped named VMIX send")?,
                );
                self.send = i.num("input");
            }
            "dota_ground_under_water" => set("output", N(flag(emitter.underwater))),
            "util_elements_float3" => {
                for (k, n) in ["output_0", "output_1", "output_2"]
                    .into_iter()
                    .zip(i.vector("input"))
                {
                    set(k, N(n));
                }
            }
            "convar_get" => set("output", N(0)),
            "util_print_float" | "util_print_string" => (),
            kind => {
                if let Some(value) = eval(kind, i, self.state, id, draw, ctx.elapsed, &mut self.out)
                {
                    set("output", value);
                } else if self.state.diagnosed.insert(op.class.clone()) {
                    self.out.unsupported.push(op.class.clone());
                }
            }
        }
        Ok(())
    }

    fn voice(&self, i: &Inputs<'_>) -> Option<Voice> {
        let (clip, variant) = match i.get("input_vsnd1")? {
            &Port::Sample(id, n) => (id, n),
            Port::List(_) | Port::Text(_) => (self.catalog.track(self.event)?.files.first()?.0, 0),
            _ => return None,
        };
        let pan = if self.graph.is_some() && i.text("input_track1") == "stereo" {
            self.pan.unwrap_or(0)
        } else {
            0
        };
        let balance = [UNIT - pan.max(0), UNIT + pan.min(0)];
        let gains = i.stereo("input_speaker_volumes").unwrap_or([UNIT; 2]);
        let stereo: [i32; 2] = std::array::from_fn(|ch| {
            crate::space::mul(crate::space::mul(gains[ch], balance[ch]), self.send)
                .clamp(i32::MIN.into(), i32::MAX.into()) as i32
        });
        let trigger = self
            .trigger
            .unwrap_or_else(|| i64::from(stereo[0].unsigned_abs().max(stereo[1].unsigned_abs())));
        let public = |k| i.field(k).and_then(Port::number).unwrap_or(0);
        let fade = public("public.volume_fade_in").max(public("public.fade_in"));
        Some(Voice {
            clip,
            variant,
            pitch: Rate::from_millionths(i.or("input_pitch", UNIT).clamp(0, u32::MAX.into()) as u32),
            group: self.group.unwrap_or_default(),
            delay: frames(i.num("input_delay")),
            start: self.catalog.events[self.event.index()]
                .params
                .get("start_point")
                .and_then(Port::number)
                .unwrap_or(0),
            restart: i.num("input_restart_time"),
            fade_in: frames(fade).min(u32::MAX.into()) as u32,
            fade_out: frames(i.num("input_fade_out")).min(u32::MAX.into()) as u32,
            gain: Gain {
                stereo,
                trigger: trigger.clamp(0, u32::MAX.into()) as u32,
            },
            looping: public("public.looping") != 0 || public("public.loop") != 0,
        })
    }

    fn pick(
        &self,
        i: &Inputs<'_>,
        slot: u64,
        draw: u64,
    ) -> Result<Option<(ClipId, u16)>, &'static str> {
        let Some(track) = self.catalog.events[self.event.index()]
            .tracks
            .get(i.text("input_field_name"))
        else {
            return Ok(None);
        };
        let n = track.files.len();
        if n == 0 {
            return Ok(None);
        }
        let previous = self
            .input
            .history
            .get(&(self.event, slot))
            .map_or(&[][..], Vec::as_slice);
        let mode = track
            .selection
            .as_deref()
            .unwrap_or_else(|| i.text("array_selection_type"));
        let idx = match mode {
            "index" => track.index,
            "forward" => previous.last().map_or(0, |i| (*i as usize + 1) % n),
            "backward" => previous.last().map_or(n - 1, |i| (*i as usize + n - 1) % n),
            "random_exclusive" if previous.len() < n => {
                let chosen = select(draw, (n - previous.len()) as u64);
                (0..n)
                    .filter(|i| !previous.contains(&(*i as u16)))
                    .nth(chosen as usize)
                    .ok_or("invalid exclusive history")?
            }
            "random" | "random_exclusive" => select(draw, n as u64) as usize,
            "random_weighted" => {
                let total: u64 = track.files.iter().map(|&(_, w)| u64::from(w)).sum();
                let mut pick = select(draw, total);
                track
                    .files
                    .iter()
                    .position(|&(_, w)| {
                        if pick < u64::from(w) {
                            true
                        } else {
                            pick -= u64::from(w);
                            false
                        }
                    })
                    .ok_or("empty weighted selection")?
            }
            "" => 0,
            _ => return Err("unrecognized file selector"),
        };
        let file = track
            .files
            .get(idx)
            .ok_or("selection index exceeds file count")?;
        Ok(Some((file.0, idx as u16)))
    }
}
