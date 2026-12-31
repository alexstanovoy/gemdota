//! Compile VRR includes before their users. Names are resolved at cook time,
//! while speaker, concept, contexts and history belong to a projected occurrence.
use crate::{
    BookId, RuleId, Sample, Speech, Stated, Subject, Time, asset, criteria, mix::fixed,
    stack::frames,
};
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

mod wire;

/// Every concept a client raises.
pub const CONCEPTS: [&str; 20] = [
    "TLK_DOTA_CUSTOM",
    "TLK_DOTA_MOVE",
    "TLK_DOTA_ATTACK",
    "TLK_DOTA_SPAWN",
    "TLK_DOTA_DEATH",
    "TLK_DOTA_KILL",
    "TLK_DOTA_CAST_EXECUTE",
    "TLK_DOTA_LAST_HIT",
    "TLK_DOTA_RESPAWN",
    "TLK_DOTA_LEVELUP",
    "TLK_DOTA_CAST_ORDER",
    "TLK_DOTA_COOLDOWN",
    "TLK_DOTA_NO_MANA",
    "TLK_DOTA_PURCHASE",
    "TLK_DOTA_DENY",
    "TLK_DOTA_PAIN",
    "TLK_DOTA_POWERUP",
    "TLK_DOTA_BOTTLING",
    "TLK_DOTA_VICTORY",
    "TLK_DOTA_DEFEAT",
];

/// What a client states with everything a hero says, as far as it was told.
const ALWAYS: [&str; 7] = [
    "classname",
    "randomnum",
    "gametime",
    "healthfrac",
    "targetclassname",
    "firstblood",
    UNEQUIPPED,
];

/// What it states besides, by what is asked of the hero. Two facts of the stock rules are left out,
/// `special_spawn` and `taunt_type`. Only animations state them, those of a hero in a preview and
/// of a taunt it wears, and no screen here plays either.
fn stated(concept: &str) -> &'static [&'static str] {
    match concept {
        "TLK_DOTA_CUSTOM" => &["announce_event"],
        "TLK_DOTA_DEATH" => &["abilityname", "reincarnating"],
        "TLK_DOTA_LEVELUP" => &["level"],
        "TLK_DOTA_KILL" => &["abilityname", "multiplekillcount"],
        "TLK_DOTA_CAST_ORDER" => &["abilityname", "isitem"],
        "TLK_DOTA_CAST_EXECUTE" => &[
            "abilityname",
            "isitem",
            "abilitylevel",
            "isally",
            "targetrelativeteam",
        ],
        "TLK_DOTA_COOLDOWN" | "TLK_DOTA_NO_MANA" => &["nagtime"],
        "TLK_DOTA_PURCHASE" => &["itemname"],
        "TLK_DOTA_POWERUP" | "TLK_DOTA_BOTTLING" => &["poweruptype"],
        _ => &[],
    }
}

/// The concept of a spell that is cast, which is told what the table has of that spell.
const CAST: &str = "TLK_DOTA_CAST_EXECUTE";

/// Whether the rules of every hero for `concept` are told `fact`.
fn states(concept: &str, fact: &str) -> bool {
    ALWAYS.contains(&fact) || stated(concept).contains(&fact)
}

/// Whether the rules of some hero for `concept` are ever told `fact`.
pub(crate) fn may_state(concept: &str, fact: &str) -> bool {
    let of_this = |row: &crate::Criterion| {
        row.fact == fact && (concept == CAST || matches!(row.stated, Stated::Bears(_)))
    };
    states(concept, fact) || criteria().iter().any(of_this)
}

/// The one thing that is announced to heroes as well: the horn.
pub(crate) const GAME_START: (&str, &str) = ("announce_event", "game_start");

/// What the rules of the announcer are told of its news, all of it under one concept.
const NEWS: [&str; 17] = [
    "randomnum",
    "announce_event",
    "announce_gamemode",
    "line",
    "game_start_time",
    "winning_team",
    "team_attacked",
    "player_team",
    "spectator",
    "victim_team",
    "streak",
    "multiplekillcount",
    "victim_kill_streak",
    "team_kill_streak",
    "firstblood",
    "lane",
    "deny",
];

/// Stock states this fact for a worn cosmetic that changes the voice. Its default rules test
/// that it is not some cosmetic's, so an actor wearing none states it empty.
pub(crate) const UNEQUIPPED: &str = "customresponse";

/// Who a cooked book speaks for, by the class its rules ask for, and about what.
#[derive(Clone, Copy, Debug)]
pub enum Cast<'a> {
    Announcer(&'a str),
    Hero {
        class: &'a str,
        /// Unit classes that can be the target of a line in this cook.
        targets: &'a BTreeSet<String>,
        /// Every ability, item and rune of the game by its stock name. Stock still has lines for
        /// some that are gone.
        things: &'a BTreeSet<String>,
    },
}

/// One line that some disclosed occurrence can reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub rule: RuleId,
    pub response: u16,
    /// Its concept's place in [`CONCEPTS`].
    pub concept: usize,
    pub events: Vec<String>,
}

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

#[derive(Debug, PartialEq)]
struct Criterion {
    key: String,
    expression: String,
    weight: i64,
}
#[derive(Debug, PartialEq)]
pub(crate) struct Rule {
    name: String,
    requirements: Vec<String>,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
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

#[derive(Debug, PartialEq)]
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

#[derive(Default, Debug, PartialEq)]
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
                    // A few stock scripts name no scene. Such a line says nothing.
                    ResponseKind::Scene if !name.is_empty() => {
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
    /// Every line a client can call for in a match of `cast`. A rule that asks for a fact nobody
    /// states, such as a worn cosmetic, drops out here.
    pub fn candidates(&self, cast: Cast<'_>) -> Vec<Candidate> {
        let mut out = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            let Some(concept) = self.reach(rule, cast) else {
                continue;
            };
            for (response, line) in rule.lines.iter().enumerate() {
                let events: Vec<String> = match &line.reference {
                    None => line.sounds.iter().map(|s| s.0.clone()).collect(),
                    Some(name) => self.refs.get(name).map_or_else(Vec::new, |id| {
                        let lines = &self.rules[id.index()].lines;
                        lines
                            .iter()
                            .flat_map(|line| &line.sounds)
                            .map(|s| s.0.clone())
                            .collect()
                    }),
                };
                if !events.is_empty() {
                    out.push(Candidate {
                        rule: RuleId(index as u32),
                        response: response as u16,
                        concept,
                        events,
                    });
                }
            }
        }
        out
    }

    /// The concept `rule` answers, unless it asks for something a client never states.
    fn reach(&self, rule: &Rule, cast: Cast<'_>) -> Option<usize> {
        let tests = rule.requirements.iter().map(|name| self.criteria.get(name));
        let tests: Vec<&Criterion> = tests.collect::<Option<_>>()?;
        let asked = tests.iter().rfind(|test| test.key == "concept")?;
        let concept = CONCEPTS
            .iter()
            .position(|v| matches(&asked.expression, v))?;
        let known = tests.iter().all(|test| {
            let is = |value: &str| matches(&test.expression, value);
            let among = |names: &BTreeSet<String>| {
                names.contains(&test.expression) || names.iter().any(|name| is(name))
            };
            // What the table has of this hero, and of a thing that it may cast.
            let tabled = |class: &str, things: &BTreeSet<String>| {
                let rows = criteria().iter().filter(|row| row.fact == test.key);
                let mut rows = rows
                    .filter(|row| row.of.eq_ignore_ascii_case(class) || things.contains(row.of));
                rows.any(|row| match row.stated {
                    Stated::Is(value) => CONCEPTS[concept] == CAST && is(value),
                    Stated::Bears(_) => is("0") || is("1"),
                })
            };
            match (test.key.as_str(), cast) {
                ("concept", _) => is(CONCEPTS[concept]),
                ("classname", Cast::Announcer(class) | Cast::Hero { class, .. }) => is(class),
                (UNEQUIPPED, _) => is(""),
                (fact, Cast::Announcer(_)) => NEWS.contains(&fact),
                (_, Cast::Hero { class, things, .. }) if tabled(class, things) => true,
                (fact, Cast::Hero { .. }) if !states(CONCEPTS[concept], fact) => false,
                ("targetclassname", Cast::Hero { targets, .. }) => among(targets),
                ("abilityname" | "itemname" | "poweruptype", Cast::Hero { things, .. }) => {
                    among(things)
                }
                (fact, _) if fact == GAME_START.0 => is(GAME_START.1),
                _ => true,
            }
        });
        // The horn is all the news a hero is told. The rule for it outdoes one for just any news.
        let news = CONCEPTS[concept] == "TLK_DOTA_CUSTOM" && matches!(cast, Cast::Hero { .. });
        let outdone = news && tests.iter().all(|test| test.key != GAME_START.0);
        (known && !outdone).then_some(concept)
    }

    /// Keep only `lines`, with the groups they defer to and the criteria they test.
    #[must_use]
    pub fn retain(mut self, lines: &BTreeSet<(RuleId, u16)>) -> Self {
        let mut kept: Vec<BTreeSet<u16>> = vec![BTreeSet::new(); self.rules.len()];
        for &(rule, response) in lines {
            let Some(line) = self
                .rules
                .get(rule.index())
                .and_then(|r| r.lines.get(usize::from(response)))
            else {
                continue;
            };
            kept[rule.index()].insert(response);
            if let Some(target) = line.reference.as_ref().and_then(|name| self.refs.get(name)) {
                let whole = 0..self.rules[target.index()].lines.len() as u16;
                kept[target.index()].extend(whole);
            }
        }
        let mut moved = BTreeMap::new();
        let mut rules = Vec::new();
        for (index, (mut rule, kept)) in self.rules.into_iter().zip(kept).enumerate() {
            if kept.is_empty() {
                continue;
            }
            let mut response = 0..;
            rule.lines
                .retain(|_| response.next().is_some_and(|n| kept.contains(&n)));
            moved.insert(RuleId(index as u32), RuleId(rules.len() as u32));
            rules.push(rule);
        }
        let named: BTreeSet<String> = rules
            .iter()
            .flat_map(|rule| &rule.lines)
            .filter_map(|line| line.reference.clone())
            .collect();
        self.refs.retain(|name, id| {
            let target = moved.get(id).copied().filter(|_| named.contains(name));
            *id = target.unwrap_or(*id);
            target.is_some()
        });
        let tested: BTreeSet<&String> = rules.iter().flat_map(|r| &r.requirements).collect();
        self.criteria.retain(|name, _| tested.contains(name));
        self.rules = rules;
        self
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
        Self::lookup_in(include_str!("../data/talker.tsv"), concept).expect("valid talker.tsv")
    }

    fn lookup_in(text: &'static str, concept: &str) -> Result<Self, gemdota_wire::tsv::TsvError> {
        use gemdota_wire::tsv::TsvError;
        let mut matched = None;
        for row in gemdota_wire::tsv::rows(text) {
            let [name, delay, cooldown, restart, interrupt, exempt, shared] = row
                .exact::<7>()
                .ok_or_else(|| TsvError::new("talker.tsv", row.line, "expected 7 columns"))?;
            let parse_ms = |raw: &str, field: &str| {
                raw.parse::<u64>()
                    .map(|ms| ms * 48)
                    .map_err(|_| TsvError::new("talker.tsv", row.line, format!("invalid {field}")))
            };
            let parse_flag = |raw: &str, field: &str| match raw {
                "0" => Ok(false),
                "1" => Ok(true),
                _ => Err(TsvError::new(
                    "talker.tsv",
                    row.line,
                    format!("invalid {field} flag {raw:?}"),
                )),
            };
            let policy = Self {
                delay: parse_ms(delay, "delay")?,
                cooldown: parse_ms(cooldown, "cooldown")?,
                restart: parse_flag(restart, "restart")?,
                interrupt: parse_flag(interrupt, "interrupt")?,
                exempt: parse_flag(exempt, "exempt")?,
                shared: (shared != "-").then_some(shared),
            };
            if matched.is_none() && name.eq_ignore_ascii_case(concept) {
                matched = Some(policy);
            }
        }
        Ok(matched.unwrap_or_default())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Memory {
    pub books: Vec<Arc<Book>>,
    pub speakers: BTreeMap<(BookId, Speaker), History>,
    /// When a full set of speakers was last searched for any that can be forgotten.
    pub swept: Option<Sample>,
    pub replies: Vec<Reply>,
}
#[derive(Clone, Default)]
pub(crate) struct History {
    pub once: BTreeSet<(RuleId, u16)>,
    pub cooldown: BTreeMap<RuleId, Time>,
    pub mute: Option<Time>,
    pub concepts: BTreeMap<String, Time>,
    /// When it was last asked for what it could not do.
    pub nagged: Option<Sample>,
}
impl History {
    /// Whether this still changes what its speaker says, given which pauses are not over yet.
    pub fn matters(&self, future: impl Fn(Time) -> bool) -> bool {
        let pauses = self.cooldown.values().chain(self.concepts.values());
        let mut pauses = pauses.chain(&self.mute).copied();
        !self.once.is_empty() || self.nagged.is_some() || pauses.any(future)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn talker_policy_errors_with_file_and_line_on_short_or_invalid_rows() {
        let err = Policy::lookup_in("# comment\nTLK_DOTA_ATTACK\t0\t3000\n", "TLK_DOTA_ATTACK")
            .err()
            .expect("short talker row must error");
        assert_eq!(err.file, "talker.tsv");
        assert_eq!(err.line, 2);
        assert!(err.to_string().contains("talker.tsv:2:"), "{err}");

        let bad_flag = Policy::lookup_in(
            "TLK_DOTA_ATTACK\t0\t3000\tmaybe\t0\t0\t-\n",
            "TLK_DOTA_ATTACK",
        )
        .err()
        .expect("invalid flag must error");
        assert_eq!(bad_flag.line, 1);
    }
}
