//! Compile VRR includes before their users. Names are resolved at cook time,
//! while speaker, concept, contexts and history belong to a projected occurrence.
use crate::{BookId, RuleId, Speech, Subject, Time, asset, mix::fixed, stack::frames};
use heatel::{
    Budget, Resource,
    face::Scene,
    kv3::Value,
    talker::{self, ResponseKind},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Speaker {
    Unit(Subject),
    Announcer,
}

#[derive(Clone, Copy, Debug)]
pub struct Query<'a> {
    pub book: BookId,
    pub speaker: Speaker,
    pub concept: &'a str,
    /// Only currently disclosed facts, including classname and any target context.
    pub facts: &'a [(&'a str, &'a str)],
    pub muted: bool,
    pub interrupt: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Choice {
    pub speech: Speech,
    pub score: i64,
    pub candidates: usize,
    pub draw: u64,
    pub delay: u64,
}

#[derive(Debug)]
struct Criterion {
    key: String,
    expression: String,
    weight: i64,
}
#[derive(Debug)]
pub(crate) struct Rule {
    name: String,
    requirements: Vec<String>,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug)]
pub(crate) struct Followup {
    pub target: String,
    pub concept: String,
    pub contexts: String,
    pub delay: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reply {
    pub at: Time,
    pub from: Speech,
    pub target: String,
    pub concept: String,
    pub contexts: String,
}

#[derive(Debug)]
pub(crate) struct Line {
    pub sounds: Vec<(String, u64)>,
    pub expression: Option<Scene>,
    pub scene_duration: u64,
    pub reference: Option<String>,
    pub once: bool,
    pub delay: u64,
    pub cooldown: u64,
    pub followup: Option<Followup>,
}

#[derive(Default, Debug)]
pub struct Book {
    pub sources: Vec<String>,
    pub scripts: Vec<String>,
    pub classname: Option<String>,
    criteria: BTreeMap<String, Criterion>,
    pub(crate) rules: Vec<Rule>,
    pub(crate) refs: BTreeMap<String, RuleId>,
}
impl Book {
    pub fn read<E: std::fmt::Display>(
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
        root: &str,
    ) -> Result<Self, crate::AudioError> {
        use crate::AudioError;
        let mut book = Self::default();
        let mut pending = vec![(asset(root)?, false)];
        let mut seen = BTreeSet::new();
        let mut files = BTreeMap::new();
        let mut budget = Budget::new(128 << 20);
        while let Some((path, install)) = pending.pop() {
            if install {
                let rules = files
                    .remove(&path)
                    .ok_or(AudioError::InvalidFormat("unresolved talker include"))?;
                book.append(read, rules, &mut budget)?;
                book.sources.push(path);
                continue;
            }
            if !seen.insert(path.clone()) {
                continue;
            }
            if seen.len() > 128 || !path.starts_with("scripts/talker/") || !path.ends_with(".vrr_c")
            {
                return Err(AudioError::InvalidValue(format!(
                    "invalid talker include {path}"
                )));
            }
            let bytes = read(&path).map_err(|e| AudioError::Scoped {
                path: path.clone(),
                detail: e.to_string(),
            })?;
            let resource =
                Resource::parse(&bytes).map_err(|e| AudioError::Resource(e.to_string()))?;
            let rules = talker::read_response_rules(&resource, &mut budget).map_err(|e| {
                AudioError::Scoped {
                    path: path.clone(),
                    detail: e.to_string(),
                }
            })?;
            pending.push((path.clone(), true));
            for name in rules.includes.iter().rev() {
                pending.push((asset(name)?, false));
            }
            files.insert(path, rules);
        }
        Ok(book)
    }

    fn append<E: std::fmt::Display>(
        &mut self,
        read: &mut impl FnMut(&str) -> Result<Vec<u8>, E>,
        rules: talker::ResponseRules,
        budget: &mut Budget,
    ) -> Result<(), crate::AudioError> {
        self.scripts.extend(rules.sound_event_scripts);
        for item in rules.criteria {
            let row = Criterion {
                key: item
                    .match_key
                    .unwrap_or_else(|| "concept".into())
                    .to_ascii_lowercase(),
                expression: item.match_expr.unwrap_or_else(|| item.name.clone()),
                weight: fixed(item.weight.unwrap_or(1.)),
            };
            if row.key == "classname" && !row.expression.starts_with(['!', '<', '>']) {
                self.classname = Some(row.expression.clone());
            }
            self.criteria.insert(item.name.to_ascii_lowercase(), row);
        }
        for group in rules.groups {
            let index = self.rules.len();
            let id = *self
                .refs
                .entry(group.name.to_ascii_lowercase())
                .or_insert(RuleId(index as u32));
            let mut lines = Vec::new();
            for response in group.responses {
                let mut line = Line {
                    sounds: Vec::new(),
                    expression: None,
                    scene_duration: 0,
                    reference: None,
                    once: response.speak_once,
                    delay: frames(fixed(response.pre_delay.unwrap_or(0.))),
                    cooldown: frames(fixed(response.respeak_delay.unwrap_or(0.))),
                    followup: response.followup.map(|f| Followup {
                        target: f.target,
                        concept: f.concept,
                        contexts: f.contexts,
                        delay: frames(fixed(f.delay)),
                    }),
                };
                let name = response.value.unwrap_or_default();
                match response.kind {
                    ResponseKind::Speak if !name.is_empty() => line.sounds.push((name, 0)),
                    ResponseKind::Scene => {
                        let scene_path = asset(&name)?;
                        let scene_bytes =
                            read(&scene_path).map_err(|e| crate::AudioError::Scoped {
                                path: scene_path,
                                detail: e.to_string(),
                            })?;
                        line.scene(&scene_bytes, budget)?;
                    }
                    ResponseKind::Response => line.reference = Some(name.to_ascii_lowercase()),
                    _ => (),
                }
                lines.push(line);
            }
            let row = Rule {
                name: group.rule,
                requirements: group
                    .requirements
                    .into_iter()
                    .map(|s| s.to_ascii_lowercase())
                    .collect(),
                lines,
            };
            if id.index() == index {
                self.rules.push(row);
            } else {
                self.rules[id.index()] = row;
            }
        }
        Ok(())
    }
    pub fn rule(&self, id: RuleId) -> &str {
        &self.rules[id.index()].name
    }
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }
    pub fn events(&self) -> impl Iterator<Item = &str> {
        self.rules
            .iter()
            .flat_map(|r| &r.lines)
            .flat_map(|l| &l.sounds)
            .map(|s| s.0.as_str())
    }
    pub(crate) fn line(&self, speech: Speech) -> &Line {
        &self.rules[speech.rule.index()].lines[speech.response as usize]
    }
    pub(crate) fn score(&self, rule: &Rule, query: Query<'_>, draw: &str) -> Option<i64> {
        if rule.requirements.is_empty() {
            return None;
        }
        // VRR groups list named requirements. All must resolve, even a negated comparison.
        rule.requirements.iter().try_fold(0_i64, |score, name| {
            let c = self.criteria.get(name)?;
            let fact = query
                .facts
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(&c.key))
                .map(|f| f.1);
            let value = match c.key.as_str() {
                "concept" => query.concept,
                "randomnum" => fact.unwrap_or(draw),
                _ => fact?,
            };
            matches(&c.expression, value).then(|| score.saturating_add(c.weight))
        })
    }
}

impl Line {
    fn scene(&mut self, bytes: &[u8], budget: &mut Budget) -> Result<(), crate::AudioError> {
        use crate::AudioError;
        let root = Resource::parse(bytes)
            .map_err(|e| AudioError::Resource(e.to_string()))?
            .data_in(budget)
            .ok_or(AudioError::InvalidFormat("missing scene DATA"))?
            .map_err(|e| AudioError::Resource(e.to_string()))?;
        self.expression =
            Some(Scene::read(&root).map_err(|e| AudioError::Resource(e.to_string()))?);
        let time = |v: &Value, k: &str| v.get(k).and_then(Value::finite_f32).map_or(0, fixed);
        self.scene_duration = frames(time(&root, "_scene_stop_time_"));
        let active = |v: &&Value| v.get("active").and_then(Value::as_bool) != Some(false);
        fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
            v.get(k).and_then(Value::as_array).unwrap_or_default()
        }
        let channels = list(&root, "actors")
            .iter()
            .filter(active)
            .flat_map(|a| list(a, "channels"))
            .filter(active);
        for event in list(&root, "events")
            .iter()
            .chain(channels.flat_map(|c| list(c, "events")))
            .filter(active)
        {
            if event.get("type").and_then(Value::as_str) != Some("speak") {
                continue;
            }
            let name = event
                .get("param")
                .and_then(Value::as_str)
                .ok_or(AudioError::InvalidFormat("VCD speech without event"))?;
            let start = time(event, "start_time").saturating_add(time(event, "startdelay"));
            self.scene_duration = self.scene_duration.max(frames(time(event, "end_time")));
            self.sounds.push((name.into(), frames(start)));
            if self.sounds.len() > 256 {
                return Err(crate::AudioError::LimitExceeded("too many scene voices"));
            }
        }
        Ok(())
    }
}

fn decimal(value: &str) -> Option<i128> {
    let signed = value.trim();
    let body = signed.strip_prefix(['-', '+']).unwrap_or(signed);
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    if whole.is_empty() && fraction.is_empty()
        || fraction.len() > 9
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = if whole.is_empty() {
        0
    } else {
        whole.parse::<i64>().ok()?
    };
    let minor = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i64>().ok()?
    };
    let n = i128::from(major) * 1_000_000_000
        + i128::from(minor) * 10_i128.pow(9 - fraction.len() as u32);
    Some(if signed.starts_with('-') { -n } else { n })
}
fn matches(expression: &str, value: &str) -> bool {
    expression.split(',').all(|part| {
        let part = part.trim();
        let op = [">=", "<=", "!=", ">", "<", "="]
            .into_iter()
            .find(|p| part.starts_with(p))
            .unwrap_or("");
        let right = part[op.len()..].trim();
        if let (Some(a), Some(b)) = (decimal(value), decimal(right)) {
            match op {
                ">=" => a >= b,
                "<=" => a <= b,
                "<" => a < b,
                ">" => a > b,
                "!=" => a != b,
                _ => a == b,
            }
        } else {
            match op {
                "" | "=" => value.eq_ignore_ascii_case(right),
                "!=" => !value.eq_ignore_ascii_case(right),
                _ => false,
            }
        }
    })
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Policy {
    pub delay: u64,
    pub cooldown: u64,
    pub restart: bool,
    pub interrupt: bool,
    pub exempt: bool,
    pub shared: Option<&'static str>,
}

impl Policy {
    pub fn lookup(concept: &str) -> Self {
        for row in include_str!("../data/talker.tsv")
            .lines()
            .filter(|s| !s.starts_with('#'))
        {
            let mut cols = row.split('\t');
            if !cols
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(concept))
            {
                continue;
            }
            let mut frames = || {
                cols.next()
                    .expect("timing column")
                    .parse::<u64>()
                    .expect("milliseconds")
                    * 48
            };
            return Self {
                delay: frames(),
                cooldown: frames(),
                restart: cols.next() == Some("1"),
                interrupt: cols.next() == Some("1"),
                exempt: cols.next() == Some("1"),
                shared: cols.next().filter(|v| *v != "-"),
            };
        }
        Self::default()
    }
}

#[derive(Clone, Default)]
pub(crate) struct Memory {
    pub books: Vec<Arc<Book>>,
    pub speakers: BTreeMap<(BookId, Speaker), History>,
    pub replies: Vec<Reply>,
}
#[derive(Clone, Default)]
pub(crate) struct History {
    pub once: BTreeSet<(RuleId, u16)>,
    pub cooldown: BTreeMap<RuleId, Time>,
    pub mute: Option<Time>,
    pub concepts: BTreeMap<String, Time>,
}
