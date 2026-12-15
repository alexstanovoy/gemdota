//! Pre-cooked, versioned binary codec for compiled audio routing, catalog, and bindings.
//!
//! Cooked offline into asset packs so product boot never parses raw soundevent manifests,
//! soundstacks, soundmixers, or NPC scripts; `.vsnd_c` clips remain lazy-decoded on demand.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    Binding, Bindings, Catalog, ClipId, EventId, Evidence, Inventory, Origin, OutcomeId, Routing,
    Track, Trigger,
    mix::{
        GROUPS, Group, Layer, Mix, Trigger as MixTrigger,
        graph::{Dynamics, MixCommand, MixGraph, MixValue},
    },
    stack::{Event, Fields, Operator, Port, Text},
};

const MAGIC: &[u8; 8] = b"GD2SND\0\0";
/// Binary wire version for pre-cooked `SoundBank` blobs.
pub const SOUND_BANK_VERSION: u16 = 1;

const MAX_STR_LEN: usize = 64 * 1024;
const MAX_ITEMS: usize = 131_072;
const MAX_PORT_DEPTH: u8 = 8;

/// Pre-cooked audio runtime tables (`Routing` + `Catalog` + `Bindings` + bound ability IDs).
#[derive(Debug)]
pub struct SoundBank {
    pub catalog: Arc<Catalog>,
    pub bindings: Bindings,
    pub bound_abilities: Vec<u16>,
}

impl SoundBank {
    /// Encode into the canonical, deterministic versioned binary representation.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&SOUND_BANK_VERSION.to_le_bytes());

        write_routing(&mut out, self.catalog.routing())?;
        write_catalog(&mut out, &self.catalog)?;
        write_bindings(&mut out, &self.bindings, &self.catalog)?;

        write_len(&mut out, self.bound_abilities.len())?;
        for &ab in &self.bound_abilities {
            out.extend_from_slice(&ab.to_le_bytes());
        }
        Ok(out)
    }

    /// Decode and validate a pre-cooked `SoundBank` blob. Rejects any other version explicitly.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader::new(bytes);
        let magic = r.bytes(8)?;
        if magic != MAGIC {
            return Err("invalid sound bank magic".into());
        }
        let version = r.u16()?;
        if version != SOUND_BANK_VERSION {
            return Err(format!(
                "unsupported sound bank version {version} (expected {SOUND_BANK_VERSION})"
            ));
        }

        let routing = Arc::new(read_routing(&mut r)?);
        let catalog = Arc::new(read_catalog(&mut r, routing)?);
        let bindings = read_bindings(&mut r)?;

        let ab_len = r.len(MAX_ITEMS)?;
        let mut bound_abilities = Vec::with_capacity(ab_len);
        for _ in 0..ab_len {
            bound_abilities.push(r.u16()?);
        }
        r.end()?;
        Ok(Self {
            catalog,
            bindings,
            bound_abilities,
        })
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| "sound bank offset overflow".to_owned())?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| "unexpected end of sound bank".to_owned())?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.bytes(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("invalid sound bank bool {other}")),
        }
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(
            self.bytes(2)?.try_into().expect("2 bytes"),
        ))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(
            self.bytes(4)?.try_into().expect("4 bytes"),
        ))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(
            self.bytes(4)?.try_into().expect("4 bytes"),
        ))
    }

    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(
            self.bytes(8)?.try_into().expect("8 bytes"),
        ))
    }

    fn f32(&mut self) -> Result<f32, String> {
        let v = f32::from_bits(self.u32()?);
        if !v.is_finite() {
            return Err("non-finite float in sound bank".into());
        }
        Ok(v)
    }

    fn len(&mut self, max: usize) -> Result<usize, String> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(format!("sound bank count {n} exceeds limit {max}"));
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, String> {
        let n = self.len(MAX_STR_LEN)?;
        let raw = self.bytes(n)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| "invalid UTF-8 in sound bank".to_owned())
    }

    fn text(&mut self) -> Result<Text, String> {
        Ok(self.string()?.into())
    }

    fn opt<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        if self.bool()? {
            Ok(Some(read(self)?))
        } else {
            Ok(None)
        }
    }

    fn end(&self) -> Result<(), String> {
        if self.pos != self.data.len() {
            return Err(format!(
                "trailing bytes in sound bank ({} unread)",
                self.data.len() - self.pos
            ));
        }
        Ok(())
    }
}

fn write_len(out: &mut Vec<u8>, n: usize) -> Result<(), String> {
    let raw = u32::try_from(n).map_err(|_| "sound bank length overflow".to_owned())?;
    out.extend_from_slice(&raw.to_le_bytes());
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
    if s.len() > MAX_STR_LEN {
        return Err("sound bank string exceeds limit".into());
    }
    write_len(out, s.len())?;
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn write_f32(out: &mut Vec<u8>, v: f32) -> Result<(), String> {
    if !v.is_finite() {
        return Err("non-finite float while encoding sound bank".into());
    }
    let bits = if v == 0.0 {
        0.0_f32.to_bits()
    } else {
        v.to_bits()
    };
    out.extend_from_slice(&bits.to_le_bytes());
    Ok(())
}

fn write_opt<T>(
    out: &mut Vec<u8>,
    opt: Option<T>,
    write: impl FnOnce(&mut Vec<u8>, T) -> Result<(), String>,
) -> Result<(), String> {
    match opt {
        Some(v) => {
            out.push(1);
            write(out, v)
        }
        None => {
            out.push(0);
            Ok(())
        }
    }
}

fn write_routing(out: &mut Vec<u8>, r: &Routing) -> Result<(), String> {
    write_len(out, r.groups.len())?;
    for g in &r.groups {
        write_str(out, &g.name)?;
        write_str(out, &g.path)?;
        write_str(out, &g.class)?;
        write_opt(out, g.minimum, |o, v| {
            o.extend_from_slice(&v.to_le_bytes());
            Ok(())
        })?;
        out.extend_from_slice(&g.priority.to_le_bytes());
        write_opt(out, g.duck_gain, write_f32)?;
        write_opt(out, g.threshold, write_f32)?;
    }

    write_len(out, r.mixes.len())?;
    for m in &r.mixes {
        write_str(out, &m.name)?;
        for &v in &m.gain {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for &v in &m.level {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }

    write_len(out, r.layers.len())?;
    for l in &r.layers {
        write_len(out, l.levels.len())?;
        for &(group, gain) in &l.levels {
            write_len(out, group)?;
            write_f32(out, gain)?;
        }
        write_len(out, l.triggers.len())?;
        for t in &l.triggers {
            write_len(out, t.group)?;
            write_f32(out, t.threshold)?;
            write_f32(out, t.amount)?;
            out.extend_from_slice(&t.attack.to_le_bytes());
            out.extend_from_slice(&t.release.to_le_bytes());
        }
    }

    write_len(out, r.dynamics.len())?;
    for d in &r.dynamics {
        write_f32(out, d.threshold)?;
        write_f32(out, d.ratio)?;
        write_f32(out, d.knee)?;
        write_f32(out, d.attack)?;
        write_f32(out, d.release)?;
        write_f32(out, d.rms)?;
        write_f32(out, d.gain)?;
        write_f32(out, d.limiter)?;
        write_f32(out, d.limiter_ratio)?;
    }

    write_opt(out, r.graph.as_ref(), |o, g| {
        write_len(o, g.submixes.len())?;
        for &mask in &g.submixes {
            o.extend_from_slice(&mask.to_le_bytes());
        }
        write_len(o, g.commands.len())?;
        for &cmd in &g.commands {
            write_mix_command(o, cmd)?;
        }
        write_len(o, g.heap.len())?;
        for &v in &g.heap {
            write_f32(o, v)?;
        }
        Ok(())
    })
}

fn read_routing(r: &mut Reader<'_>) -> Result<Routing, String> {
    let g_len = r.len(GROUPS)?;
    if g_len == 0 {
        return Err("sound bank routing has zero groups".into());
    }
    let mut groups = Vec::with_capacity(g_len);
    for _ in 0..g_len {
        groups.push(Group {
            name: r.string()?,
            path: r.string()?,
            class: r.string()?,
            minimum: r.opt(Reader::i64)?,
            priority: r.i32()?,
            duck_gain: r.opt(Reader::f32)?,
            threshold: r.opt(Reader::f32)?,
        });
    }

    let m_len = r.len(256)?;
    if m_len == 0 {
        return Err("sound bank routing has zero mixes".into());
    }
    let mut mixes = Vec::with_capacity(m_len);
    for _ in 0..m_len {
        let name = r.string()?;
        let mut gain = [0i64; GROUPS];
        let mut level = [0i64; GROUPS];
        for slot in &mut gain {
            *slot = r.i64()?;
        }
        for slot in &mut level {
            *slot = r.i64()?;
        }
        mixes.push(Mix { name, gain, level });
    }

    let l_len = r.len(1024)?;
    let mut layers = Vec::with_capacity(l_len);
    for _ in 0..l_len {
        let lv_len = r.len(GROUPS)?;
        let mut levels = Vec::with_capacity(lv_len);
        for _ in 0..lv_len {
            let group = r.len(g_len - 1)?;
            let gain = r.f32()?;
            levels.push((group, gain));
        }
        let tr_len = r.len(256)?;
        let mut triggers = Vec::with_capacity(tr_len);
        for _ in 0..tr_len {
            triggers.push(MixTrigger {
                group: r.len(g_len - 1)?,
                threshold: r.f32()?,
                amount: r.f32()?,
                attack: r.u32()?,
                release: r.u32()?,
            });
        }
        layers.push(Layer { levels, triggers });
    }

    let d_len = r.len(32)?;
    let mut dynamics = Vec::with_capacity(d_len);
    for _ in 0..d_len {
        dynamics.push(Dynamics {
            threshold: r.f32()?,
            ratio: r.f32()?,
            knee: r.f32()?,
            attack: r.f32()?,
            release: r.f32()?,
            rms: r.f32()?,
            gain: r.f32()?,
            limiter: r.f32()?,
            limiter_ratio: r.f32()?,
        });
    }

    let graph = r.opt(|r| {
        let sub_len = r.len(32)?;
        let mut submixes = Vec::with_capacity(sub_len);
        for _ in 0..sub_len {
            submixes.push(r.u32()?);
        }
        let cmd_len = r.len(4096)?;
        let mut commands = Vec::with_capacity(cmd_len);
        for _ in 0..cmd_len {
            commands.push(read_mix_command(r, sub_len, d_len)?);
        }
        let heap_len = r.len(256)?;
        let mut heap = Vec::with_capacity(heap_len);
        for _ in 0..heap_len {
            heap.push(r.f32()?);
        }
        Ok(MixGraph {
            submixes,
            commands,
            heap,
        })
    })?;

    Ok(Routing {
        groups,
        mixes,
        layers,
        dynamics,
        graph,
    })
}

fn write_mix_value(out: &mut Vec<u8>, v: MixValue) -> Result<(), String> {
    match v {
        MixValue::Constant(c) => {
            out.push(0);
            write_f32(out, c)
        }
        MixValue::Heap(i) => {
            out.push(1);
            out.push(i);
            Ok(())
        }
    }
}

fn read_mix_value(r: &mut Reader<'_>) -> Result<MixValue, String> {
    match r.u8()? {
        0 => Ok(MixValue::Constant(r.f32()?)),
        1 => Ok(MixValue::Heap(r.u8()?)),
        other => Err(format!("invalid mix value tag {other}")),
    }
}

fn write_mix_command(out: &mut Vec<u8>, cmd: MixCommand) -> Result<(), String> {
    match cmd {
        MixCommand::Copy {
            source,
            target,
            gain,
        } => {
            out.push(0);
            out.push(source);
            out.push(target);
            write_mix_value(out, gain)
        }
        MixCommand::Accumulate {
            source,
            target,
            gain,
        } => {
            out.push(1);
            out.push(source);
            out.push(target);
            write_mix_value(out, gain)
        }
        MixCommand::ControlCopy {
            source,
            target,
            only_negative,
        } => {
            out.push(2);
            write_mix_value(out, source)?;
            out.push(target);
            out.push(u8::from(only_negative));
            Ok(())
        }
        MixCommand::Sidechain { source, processor } => {
            out.push(3);
            out.push(source);
            out.push(processor);
            Ok(())
        }
        MixCommand::Process {
            source,
            target,
            processor,
        } => {
            out.push(4);
            out.push(source);
            out.push(target);
            out.push(processor);
            Ok(())
        }
        MixCommand::Output {
            source,
            other,
            gain,
            other_gain,
        } => {
            out.push(5);
            out.push(source);
            out.push(other);
            write_mix_value(out, gain)?;
            write_mix_value(out, other_gain)
        }
    }
}

fn read_mix_command(
    r: &mut Reader<'_>,
    submixes: usize,
    dynamics: usize,
) -> Result<MixCommand, String> {
    let check_sub = |v: u8| {
        if usize::from(v) < submixes {
            Ok(v)
        } else {
            Err("VMIX submix index out of range".to_owned())
        }
    };
    let check_proc = |v: u8| {
        if usize::from(v) < dynamics {
            Ok(v)
        } else {
            Err("VMIX processor index out of range".to_owned())
        }
    };
    match r.u8()? {
        0 => Ok(MixCommand::Copy {
            source: check_sub(r.u8()?)?,
            target: check_sub(r.u8()?)?,
            gain: read_mix_value(r)?,
        }),
        1 => Ok(MixCommand::Accumulate {
            source: check_sub(r.u8()?)?,
            target: check_sub(r.u8()?)?,
            gain: read_mix_value(r)?,
        }),
        2 => Ok(MixCommand::ControlCopy {
            source: read_mix_value(r)?,
            target: r.u8()?,
            only_negative: r.bool()?,
        }),
        3 => Ok(MixCommand::Sidechain {
            source: check_sub(r.u8()?)?,
            processor: check_proc(r.u8()?)?,
        }),
        4 => Ok(MixCommand::Process {
            source: check_sub(r.u8()?)?,
            target: check_sub(r.u8()?)?,
            processor: check_proc(r.u8()?)?,
        }),
        5 => Ok(MixCommand::Output {
            source: check_sub(r.u8()?)?,
            other: check_sub(r.u8()?)?,
            gain: read_mix_value(r)?,
            other_gain: read_mix_value(r)?,
        }),
        other => Err(format!("invalid mix command tag {other}")),
    }
}

fn write_port(out: &mut Vec<u8>, port: &Port, depth: u8) -> Result<(), String> {
    if depth > MAX_PORT_DEPTH {
        return Err("port nesting exceeds limit".into());
    }
    match port {
        Port::Empty => out.push(0),
        Port::Number(v) => {
            out.push(1);
            out.extend_from_slice(&v.to_le_bytes());
        }
        Port::Elapsed(v) => {
            out.push(2);
            out.extend_from_slice(&v.to_le_bytes());
        }
        Port::Vector(v) => {
            out.push(3);
            for &c in v {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        Port::Stereo(v) => {
            out.push(4);
            for &c in v {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        Port::Sample(clip, flags) => {
            out.push(5);
            out.extend_from_slice(&clip.0.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
        }
        Port::Text(s) => {
            out.push(6);
            write_str(out, s)?;
        }
        Port::Link(op, field, idx) => {
            out.push(7);
            write_str(out, op)?;
            write_str(out, field)?;
            let raw = if *idx == usize::MAX {
                u32::MAX
            } else {
                u32::try_from(*idx).map_err(|_| "operator link index overflow".to_owned())?
            };
            out.extend_from_slice(&raw.to_le_bytes());
        }
        Port::List(items) => {
            out.push(8);
            write_len(out, items.len())?;
            for item in items.iter() {
                write_port(out, item, depth + 1)?;
            }
        }
    }
    Ok(())
}

fn read_port(r: &mut Reader<'_>, clip_count: usize, depth: u8) -> Result<Port, String> {
    if depth > MAX_PORT_DEPTH {
        return Err("port nesting exceeds limit".into());
    }
    match r.u8()? {
        0 => Ok(Port::Empty),
        1 => Ok(Port::Number(r.i64()?)),
        2 => Ok(Port::Elapsed(r.i64()?)),
        3 => Ok(Port::Vector([r.i64()?, r.i64()?, r.i64()?])),
        4 => Ok(Port::Stereo([r.i64()?, r.i64()?])),
        5 => {
            let clip = ClipId(r.u32()?);
            if clip.index() >= clip_count {
                return Err("port clip ID out of range".into());
            }
            let flags = r.u16()?;
            Ok(Port::Sample(clip, flags))
        }
        6 => Ok(Port::Text(r.text()?)),
        7 => {
            let op = r.text()?;
            let field = r.text()?;
            let raw = r.u32()?;
            let idx = if raw == u32::MAX {
                usize::MAX
            } else {
                raw as usize
            };
            Ok(Port::Link(op, field, idx))
        }
        8 => {
            let len = r.len(4096)?;
            let mut items = Vec::with_capacity(len);
            for _ in 0..len {
                items.push(read_port(r, clip_count, depth + 1)?);
            }
            Ok(Port::List(items.into()))
        }
        other => Err(format!("invalid port tag {other}")),
    }
}

fn write_fields(out: &mut Vec<u8>, fields: &Fields) -> Result<(), String> {
    write_len(out, fields.len())?;
    for (k, v) in fields {
        write_str(out, k)?;
        write_port(out, v, 0)?;
    }
    Ok(())
}

fn read_fields(r: &mut Reader<'_>, clip_count: usize) -> Result<Fields, String> {
    let len = r.len(4096)?;
    let mut fields = BTreeMap::new();
    for _ in 0..len {
        let k = r.text()?;
        let v = read_port(r, clip_count, 0)?;
        fields.insert(k, v);
    }
    Ok(fields)
}

fn write_catalog(out: &mut Vec<u8>, c: &Catalog) -> Result<(), String> {
    write_len(out, c.paths.len())?;
    for path in &c.paths {
        write_str(out, path)?;
    }

    write_len(out, c.stacks.len())?;
    for (name, ops) in &c.stacks {
        write_str(out, name)?;
        write_len(out, ops.len())?;
        for op in ops {
            write_str(out, &op.name)?;
            write_str(out, &op.class)?;
            write_fields(out, &op.fields)?;
            write_fields(out, &op.args)?;
            out.push(u8::from(op.referenced));
        }
    }

    write_len(out, c.events.len())?;
    for ev in &c.events {
        write_str(out, &ev.name)?;
        write_str(out, &ev.stack)?;
        write_fields(out, &ev.params)?;
        write_len(out, ev.tracks.len())?;
        for (tname, track) in &ev.tracks {
            write_str(out, tname)?;
            write_len(out, track.files.len())?;
            for &(clip, weight) in &track.files {
                out.extend_from_slice(&clip.0.to_le_bytes());
                out.extend_from_slice(&weight.to_le_bytes());
            }
            write_opt(out, track.selection.as_deref(), write_str)?;
            write_len(out, track.index)?;
        }
    }
    Ok(())
}

fn read_catalog(r: &mut Reader<'_>, routing: Arc<Routing>) -> Result<Catalog, String> {
    let path_len = r.len(MAX_ITEMS)?;
    let mut paths = Vec::with_capacity(path_len);
    for _ in 0..path_len {
        paths.push(r.string()?);
    }

    let stack_len = r.len(MAX_ITEMS)?;
    let mut stacks = BTreeMap::new();
    for _ in 0..stack_len {
        let name = r.text()?;
        let op_len = r.len(4096)?;
        let mut ops = Vec::with_capacity(op_len);
        for _ in 0..op_len {
            let op_name = r.text()?;
            let class = r.text()?;
            let fields = read_fields(r, path_len)?;
            let args = read_fields(r, path_len)?;
            let referenced = r.bool()?;
            ops.push(Operator {
                name: op_name,
                class,
                fields,
                args,
                referenced,
            });
        }
        for op in &ops {
            for port in op.fields.values().chain(op.args.values()) {
                if let Port::Link(_, _, idx) = port
                    && *idx != usize::MAX
                    && *idx >= ops.len()
                {
                    return Err("operator link slot out of range".into());
                }
            }
        }
        stacks.insert(name, ops);
    }

    let ev_len = r.len(MAX_ITEMS)?;
    let mut events = Vec::with_capacity(ev_len);
    let mut names = BTreeMap::new();
    for idx in 0..ev_len {
        let name = r.text()?;
        let stack = r.text()?;
        if !stacks.contains_key(&stack) {
            return Err(format!("event references unknown stack {stack}"));
        }
        let params = read_fields(r, path_len)?;
        let t_len = r.len(256)?;
        let mut tracks = BTreeMap::new();
        for _ in 0..t_len {
            let tname = r.text()?;
            let f_len = r.len(4096)?;
            let mut files = Vec::with_capacity(f_len);
            for _ in 0..f_len {
                let clip = ClipId(r.u32()?);
                if clip.index() >= path_len {
                    return Err("track clip ID out of range".into());
                }
                let weight = r.u32()?;
                files.push((clip, weight));
            }
            let selection = r.opt(Reader::text)?;
            let index = r.len(4096)?;
            tracks.insert(
                tname,
                Track {
                    files,
                    selection,
                    index,
                },
            );
        }
        names.insert(name.to_ascii_lowercase(), EventId(idx as u32));
        events.push(Event {
            name,
            stack,
            params,
            tracks,
        });
    }

    Ok(Catalog {
        events,
        names,
        stacks,
        paths,
        routing,
    })
}

fn write_trigger(out: &mut Vec<u8>, trigger: Trigger) {
    match trigger {
        Trigger::Result(OutcomeId(id)) => {
            out.push(0);
            out.extend_from_slice(&id.to_le_bytes());
        }
        Trigger::TreePlanted => out.push(1),
        Trigger::Spawned => out.push(2),
        Trigger::ZoneStart => out.push(3),
        Trigger::EffectStart => out.push(4),
        Trigger::Detonated => out.push(5),
        Trigger::AbilityCast => out.push(6),
        Trigger::AbilityKill => out.push(7),
        Trigger::AbilityNoKill => out.push(8),
        Trigger::CastStart => out.push(9),
        Trigger::Damaged => out.push(10),
        Trigger::Healed => out.push(11),
        Trigger::Pulse => out.push(12),
        Trigger::ChainStart => out.push(13),
        Trigger::ChainJump => out.push(14),
        Trigger::PointStrike => out.push(15),
        Trigger::Strike => out.push(16),
        Trigger::ItemConsumed => out.push(17),
        Trigger::TreeCut => out.push(18),
        Trigger::TreeGrew => out.push(19),
        Trigger::Victory => out.push(20),
        Trigger::Destroyed => out.push(21),
        Trigger::Rebirth => out.push(22),
        Trigger::ModifierApplied => out.push(23),
        Trigger::ModifierRemoved => out.push(24),
        Trigger::BossRoared => out.push(25),
        Trigger::Contact => out.push(26),
        Trigger::Return => out.push(27),
        Trigger::Release => out.push(28),
        Trigger::ItemUsed => out.push(29),
        Trigger::ItemOutcome => out.push(30),
        Trigger::ItemAlly => out.push(31),
        Trigger::ItemEnemy => out.push(32),
        Trigger::ItemPulse => out.push(33),
        Trigger::ItemProc => out.push(34),
        Trigger::AbilityProc => out.push(35),
        Trigger::ChannelOrigin => out.push(36),
        Trigger::ChannelDestination => out.push(37),
        Trigger::ChannelStart => out.push(38),
        Trigger::ItemPickup => out.push(39),
        Trigger::ItemDrop => out.push(40),
        Trigger::WorldDrop => out.push(41),
        Trigger::PreAttack => out.push(42),
        Trigger::AttackLaunched => out.push(43),
        Trigger::ProjectileImpact => out.push(44),
        Trigger::Death => out.push(45),
        Trigger::Idle => out.push(46),
        Trigger::Pick => out.push(47),
        Trigger::Ban => out.push(48),
        Trigger::HeroSelected => out.push(49),
        Trigger::GoldAward => out.push(50),
        Trigger::Deny => out.push(51),
        Trigger::LevelUp => out.push(52),
        Trigger::MeleePlayerImpact => out.push(53),
        Trigger::RangedPlayerImpact => out.push(54),
        Trigger::RuneActivated => out.push(55),
        Trigger::Interface => out.push(56),
        Trigger::Panorama => out.push(57),
        Trigger::HeardPing => out.push(58),
        Trigger::Day => out.push(59),
        Trigger::Night => out.push(60),
        Trigger::Marker => out.push(61),
    }
}

fn read_trigger(r: &mut Reader<'_>) -> Result<Trigger, String> {
    Ok(match r.u8()? {
        0 => Trigger::Result(OutcomeId(r.u16()?)),
        1 => Trigger::TreePlanted,
        2 => Trigger::Spawned,
        3 => Trigger::ZoneStart,
        4 => Trigger::EffectStart,
        5 => Trigger::Detonated,
        6 => Trigger::AbilityCast,
        7 => Trigger::AbilityKill,
        8 => Trigger::AbilityNoKill,
        9 => Trigger::CastStart,
        10 => Trigger::Damaged,
        11 => Trigger::Healed,
        12 => Trigger::Pulse,
        13 => Trigger::ChainStart,
        14 => Trigger::ChainJump,
        15 => Trigger::PointStrike,
        16 => Trigger::Strike,
        17 => Trigger::ItemConsumed,
        18 => Trigger::TreeCut,
        19 => Trigger::TreeGrew,
        20 => Trigger::Victory,
        21 => Trigger::Destroyed,
        22 => Trigger::Rebirth,
        23 => Trigger::ModifierApplied,
        24 => Trigger::ModifierRemoved,
        25 => Trigger::BossRoared,
        26 => Trigger::Contact,
        27 => Trigger::Return,
        28 => Trigger::Release,
        29 => Trigger::ItemUsed,
        30 => Trigger::ItemOutcome,
        31 => Trigger::ItemAlly,
        32 => Trigger::ItemEnemy,
        33 => Trigger::ItemPulse,
        34 => Trigger::ItemProc,
        35 => Trigger::AbilityProc,
        36 => Trigger::ChannelOrigin,
        37 => Trigger::ChannelDestination,
        38 => Trigger::ChannelStart,
        39 => Trigger::ItemPickup,
        40 => Trigger::ItemDrop,
        41 => Trigger::WorldDrop,
        42 => Trigger::PreAttack,
        43 => Trigger::AttackLaunched,
        44 => Trigger::ProjectileImpact,
        45 => Trigger::Death,
        46 => Trigger::Idle,
        47 => Trigger::Pick,
        48 => Trigger::Ban,
        49 => Trigger::HeroSelected,
        50 => Trigger::GoldAward,
        51 => Trigger::Deny,
        52 => Trigger::LevelUp,
        53 => Trigger::MeleePlayerImpact,
        54 => Trigger::RangedPlayerImpact,
        55 => Trigger::RuneActivated,
        56 => Trigger::Interface,
        57 => Trigger::Panorama,
        58 => Trigger::HeardPing,
        59 => Trigger::Day,
        60 => Trigger::Night,
        61 => Trigger::Marker,
        other => return Err(format!("invalid trigger tag {other}")),
    })
}

fn write_origin(out: &mut Vec<u8>, origin: Origin) {
    out.push(match origin {
        Origin::Supplied => 0,
        Origin::Caster => 1,
        Origin::Target => 2,
        Origin::Point => 3,
    });
}

fn read_origin(r: &mut Reader<'_>) -> Result<Origin, String> {
    match r.u8()? {
        0 => Ok(Origin::Supplied),
        1 => Ok(Origin::Caster),
        2 => Ok(Origin::Target),
        3 => Ok(Origin::Point),
        other => Err(format!("invalid origin tag {other}")),
    }
}

fn write_evidence(out: &mut Vec<u8>, evidence: Evidence) {
    out.push(match evidence {
        Evidence::Script => 0,
        Evidence::SoundSet => 1,
        Evidence::Installed => 2,
        Evidence::Marker => 3,
        Evidence::Observed => 4,
        Evidence::Replay => 5,
        Evidence::Interface => 6,
    });
}

fn read_evidence(r: &mut Reader<'_>) -> Result<Evidence, String> {
    match r.u8()? {
        0 => Ok(Evidence::Script),
        1 => Ok(Evidence::SoundSet),
        2 => Ok(Evidence::Installed),
        3 => Ok(Evidence::Marker),
        4 => Ok(Evidence::Observed),
        5 => Ok(Evidence::Replay),
        6 => Ok(Evidence::Interface),
        other => Err(format!("invalid evidence tag {other}")),
    }
}

fn write_bindings(out: &mut Vec<u8>, b: &Bindings, catalog: &Catalog) -> Result<(), String> {
    write_len(out, b.inventory.heroes)?;
    write_len(out, b.inventory.units)?;
    write_len(out, b.inventory.hero_abilities)?;
    write_len(out, b.inventory.shared_abilities)?;
    write_len(out, b.inventory.items)?;
    write_len(out, b.inventory.authored_abilities)?;
    write_len(out, b.inventory.authored_items)?;

    write_len(out, b.outcomes.len())?;
    for (name, OutcomeId(id)) in &b.outcomes {
        write_str(out, name)?;
        out.extend_from_slice(&id.to_le_bytes());
    }

    // Retain every binding row whose events are compiled in `catalog`, pruning unused rows.
    let mut retained = Vec::new();
    for (&trigger, table) in &b.rows {
        let mut entries = Vec::new();
        for (subject, rows) in table {
            if !rows.is_empty() && rows.iter().all(|row| catalog.event(&row.event).is_some()) {
                entries.push((subject.as_str(), rows.as_slice()));
            }
        }
        if !entries.is_empty() {
            retained.push((trigger, entries));
        }
    }
    write_len(out, retained.len())?;
    for (trigger, entries) in retained {
        write_trigger(out, trigger);
        write_len(out, entries.len())?;
        for (subject, rows) in entries {
            write_str(out, subject)?;
            write_len(out, rows.len())?;
            for row in rows {
                write_origin(out, row.origin);
                write_str(out, &row.event)?;
                write_evidence(out, row.evidence);
            }
        }
    }
    Ok(())
}

fn read_bindings(r: &mut Reader<'_>) -> Result<Bindings, String> {
    let inventory = Inventory {
        heroes: r.len(MAX_ITEMS)?,
        units: r.len(MAX_ITEMS)?,
        hero_abilities: r.len(MAX_ITEMS)?,
        shared_abilities: r.len(MAX_ITEMS)?,
        items: r.len(MAX_ITEMS)?,
        authored_abilities: r.len(MAX_ITEMS)?,
        authored_items: r.len(MAX_ITEMS)?,
    };

    let outcome_len = r.len(4096)?;
    let mut outcomes = BTreeMap::new();
    for _ in 0..outcome_len {
        let name = r.string()?;
        let id = OutcomeId(r.u16()?);
        outcomes.insert(name, id);
    }

    let trig_len = r.len(4096)?;
    let mut rows: BTreeMap<Trigger, BTreeMap<String, Vec<Binding>>> = BTreeMap::new();
    for _ in 0..trig_len {
        let trigger = read_trigger(r)?;
        let subj_len = r.len(MAX_ITEMS)?;
        let mut table = BTreeMap::new();
        for _ in 0..subj_len {
            let subject = r.string()?;
            let bind_len = r.len(256)?;
            let mut list = Vec::with_capacity(bind_len);
            for _ in 0..bind_len {
                let origin = read_origin(r)?;
                let event = r.string()?;
                let evidence = read_evidence(r)?;
                list.push(Binding {
                    origin,
                    event,
                    evidence,
                });
            }
            table.insert(subject, list);
        }
        rows.insert(trigger, table);
    }

    Ok(Bindings {
        inventory,
        outcomes,
        behavior: BTreeMap::new(),
        definitions: BTreeMap::new(),
        files: BTreeSet::new(),
        voices: BTreeMap::new(),
        rows,
        missing: Vec::new(),
        ambiguous: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::UNIT;

    fn sample_bank() -> SoundBank {
        let routing = Routing {
            groups: vec![Group {
                name: "All".into(),
                path: String::new(),
                class: "Default".into(),
                minimum: Some(UNIT),
                priority: 10,
                duck_gain: Some(0.5),
                threshold: Some(0.25),
            }],
            mixes: vec![Mix {
                name: "base".into(),
                gain: [UNIT; GROUPS],
                level: [UNIT; GROUPS],
            }],
            layers: vec![Layer {
                levels: vec![(0, 0.75)],
                triggers: vec![MixTrigger {
                    group: 0,
                    threshold: 0.2,
                    amount: 0.5,
                    attack: 480,
                    release: 960,
                }],
            }],
            dynamics: vec![Dynamics {
                threshold: -6.0,
                ratio: 4.0,
                knee: 3.0,
                attack: 0.01,
                release: 0.1,
                rms: 0.02,
                gain: 1.5,
                limiter: -0.5,
                limiter_ratio: 10.0,
            }],
            graph: Some(MixGraph {
                submixes: vec![1],
                commands: vec![
                    MixCommand::Process {
                        source: 0,
                        target: 0,
                        processor: 0,
                    },
                    MixCommand::Output {
                        source: 0,
                        other: 0,
                        gain: MixValue::Constant(1.0),
                        other_gain: MixValue::Heap(0),
                    },
                ],
                heap: vec![0.0],
            }),
        };

        let mut stacks = BTreeMap::new();
        stacks.insert(
            Arc::from("test_stack"),
            vec![Operator {
                name: Arc::from("public"),
                class: Arc::from("public"),
                fields: BTreeMap::from([(Arc::from("volume"), Port::Number(UNIT))]),
                args: BTreeMap::from([(Arc::from("clip"), Port::Sample(ClipId(0), 1))]),
                referenced: true,
            }],
        );
        let mut tracks = BTreeMap::new();
        tracks.insert(
            Arc::from("main"),
            Track {
                files: vec![(ClipId(0), 100)],
                selection: Some(Arc::from("random")),
                index: 0,
            },
        );
        let events = vec![Event {
            name: Arc::from("Hero.Cast"),
            stack: Arc::from("test_stack"),
            params: BTreeMap::from([(
                Arc::from("list"),
                Port::List(Arc::from([
                    Port::Text(Arc::from("ok")),
                    Port::Vector([1, 2, 3]),
                ])),
            )]),
            tracks,
        }];
        let mut names = BTreeMap::new();
        names.insert("hero.cast".into(), EventId(0));
        let catalog = Arc::new(Catalog {
            events,
            names,
            stacks,
            paths: vec!["sounds/test_clip.vsnd_c".into()],
            routing: Arc::new(routing),
        });

        let mut bindings = Bindings::default();
        bindings.outcomes.insert("crit".into(), OutcomeId(0));
        bindings
            .rows
            .entry(Trigger::AbilityCast)
            .or_default()
            .insert(
                "test_ability".into(),
                vec![Binding {
                    origin: Origin::Caster,
                    event: "Hero.Cast".into(),
                    evidence: Evidence::Script,
                }],
            );
        SoundBank {
            catalog,
            bindings,
            bound_abilities: vec![7, 42],
        }
    }

    #[test]
    fn sound_bank_roundtrips_and_rejects_other_versions() {
        let original = sample_bank();
        let encoded = original.encode().expect("encode sound bank");
        let decoded = SoundBank::decode(&encoded).expect("decode sound bank");
        assert_eq!(*decoded.catalog, *original.catalog);
        assert_eq!(decoded.bindings, original.bindings);
        assert_eq!(decoded.bound_abilities, original.bound_abilities);

        let mut future = encoded.clone();
        future[8..10].copy_from_slice(&(SOUND_BANK_VERSION + 1).to_le_bytes());
        let err = SoundBank::decode(&future).expect_err("reject future version");
        assert!(
            err.contains("unsupported sound bank version"),
            "unexpected error: {err}"
        );

        let mut bad_magic = encoded;
        bad_magic[0] = b'X';
        let err = SoundBank::decode(&bad_magic).expect_err("reject bad magic");
        assert!(err.contains("magic"), "unexpected error: {err}");
    }
}
