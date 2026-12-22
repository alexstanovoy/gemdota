//! Which lines each speaker carries. A stock hero has a few hundred, so a pack of every hero
//! takes the shortest line of every situation first and stops at a budget.
use super::{FULL_ROSTER, Studio, reader};
use crate::{
    Error, Result,
    install::{Install, compiled},
};
use gemdota2_audio::{ANNOUNCER, Book, Candidate, Cast, Catalog, Routing, RuleId, VoiceBank};
use heatel::{Budget, Resource, talker::read_response_rules};
use std::collections::{BTreeMap, BTreeSet};

const TALKERS: &str = "scripts/talker/response_rules.vrr_c";
/// The two voices of the announcer. The second has the streaks of kills.
const ANNOUNCERS: [&str; 2] = ["announcer", "announcer_killing_spree"];
/// Packed bytes the heroes of a large roster share. All they can say is about 450 MiB.
const HERO_VOICE_BUDGET: u64 = 14 << 20;

type Lines = BTreeSet<(RuleId, u16)>;

impl Studio<'_> {
    /// One bank for the announcer and one for each hero with a talker script.
    pub(super) fn voices(&mut self) -> Result<Vec<VoiceBank>> {
        if !self.install.contains(TALKERS) {
            return Ok(Vec::new());
        }
        let mut banks = vec![self.announcer()?];
        let talkers = talkers(self.install)?;
        let targets: BTreeSet<String> = self.input.models.keys().cloned().collect();
        let mut speakers = Vec::new();
        for hero in self.input.heroes {
            if let Some(path) = talkers.get(&hero.to_ascii_lowercase()) {
                speakers.push(self.speaker(hero, path, &targets)?);
            }
        }
        let budget = (speakers.len() > FULL_ROSTER).then_some(HERO_VOICE_BUDGET);
        let chosen = choose(self.install, &speakers, budget)?;
        for (speaker, lines) in speakers.into_iter().zip(chosen) {
            let book = speaker.book.retain(&lines);
            banks.push(self.bank(&speaker.name, vec![book])?);
        }
        Ok(banks)
    }

    fn announcer(&mut self) -> Result<VoiceBank> {
        let mut books = Vec::new();
        for voice in ANNOUNCERS {
            let mut read = reader(self.install);
            self.cooker
                .load(
                    &mut read,
                    &format!("soundevents/voscripts/game_sounds_vo_{voice}.vsndevts"),
                )
                .map_err(|_| Error::Invalid("announcer voice"))?;
            let path = format!("scripts/talker/response_rules_{voice}.vrr");
            let book = read_book(self.install, &path)?;
            let class = book.classname.clone().unwrap_or_default();
            let speaker = self.rank(voice, &class, &BTreeSet::new(), book)?;
            let lines = speaker.lines.iter().map(|line| line.id).collect();
            books.push(speaker.book.retain(&lines));
        }
        self.bank(ANNOUNCER, books)
    }

    fn bank(&self, speaker: &str, books: Vec<Book>) -> Result<VoiceBank> {
        VoiceBank::compile(&self.cooker.graph, speaker, books)
            .map_err(|_| Error::Invalid("voice bank"))
    }

    fn speaker(&self, hero: &str, path: &str, targets: &BTreeSet<String>) -> Result<Speaker> {
        self.rank(hero, hero, targets, read_book(self.install, path)?)
    }

    /// Order what `class` can say here from the most to the least worth carrying.
    fn rank(
        &self,
        name: &str,
        class: &str,
        targets: &BTreeSet<String>,
        book: Book,
    ) -> Result<Speaker> {
        let graph = &self.cooker.graph;
        let mut candidates = book.candidates(Cast {
            classname: class,
            targets,
        });
        candidates.retain(|c| c.events.iter().all(|e| graph.event_definition(e).is_some()));
        let events: BTreeSet<&str> = candidates
            .iter()
            .flat_map(|c| &c.events)
            .map(String::as_str)
            .collect();
        let catalog = Catalog::compile(graph, Routing::default(), events)
            .map_err(|_| Error::Invalid("voice catalog"))?;
        let mut lines: Vec<Line> = candidates
            .iter()
            .map(|candidate| Line::new(candidate, &catalog))
            .filter(|line| line.clips.iter().all(|clip| self.install.contains(clip)))
            .collect();
        order(&mut lines);
        Ok(Speaker {
            name: name.to_owned(),
            book,
            lines,
        })
    }
}

struct Speaker {
    name: String,
    book: Book,
    lines: Vec<Line>,
}

struct Line {
    id: (RuleId, u16),
    concept: usize,
    /// How special the occasion is, most ordinary first.
    rarity: (bool, usize),
    micros: i64,
    clips: BTreeSet<String>,
}

impl Line {
    fn new(candidate: &Candidate, catalog: &Catalog) -> Self {
        let events = candidate.events.iter().filter_map(|e| catalog.event(e));
        let (mut micros, mut clips) = (0, BTreeSet::new());
        for event in events {
            micros += catalog.duration_micros(event).unwrap_or(0);
            clips.extend(catalog.files(event).map(|id| compiled(catalog.path(id))));
        }
        Self {
            id: (candidate.rule, candidate.response),
            concept: candidate.concept,
            rarity: (candidate.chance, candidate.specifics),
            micros,
            clips,
        }
    }
}

/// The shortest line of each rule comes before any second one, and each concept gets its first
/// line before any gets another.
fn order(lines: &mut [Line]) {
    lines.sort_by_key(|line| (line.id.0, line.micros, line.id.1));
    let mut seen: BTreeMap<RuleId, usize> = BTreeMap::new();
    let mut keyed: BTreeMap<(RuleId, u16), usize> = BTreeMap::new();
    for line in lines.iter() {
        let turn = seen.entry(line.id.0).or_default();
        keyed.insert(line.id, *turn);
        *turn += 1;
    }
    lines.sort_by_key(|line| {
        (
            line.concept,
            keyed[&line.id],
            line.rarity,
            line.micros,
            line.id,
        )
    });
    let mut turn: BTreeMap<usize, usize> = BTreeMap::new();
    for line in lines.iter() {
        let next = turn.entry(line.concept).or_default();
        keyed.insert(line.id, *next);
        *next += 1;
    }
    lines.sort_by_key(|line| (keyed[&line.id], line.concept));
}

/// Every line, or under a budget the same number of turns for every speaker.
fn choose(install: &Install, speakers: &[Speaker], budget: Option<u64>) -> Result<Vec<Lines>> {
    let all = |speaker: &Speaker| speaker.lines.iter().map(|line| line.id).collect();
    let Some(mut left) = budget else {
        return Ok(speakers.iter().map(all).collect());
    };
    let mut chosen = vec![Lines::new(); speakers.len()];
    let mut carried: BTreeSet<&str> = BTreeSet::new();
    let turns = speakers.iter().map(|s| s.lines.len()).max().unwrap_or(0);
    for turn in 0..turns {
        for (speaker, lines) in speakers.iter().zip(&mut chosen) {
            let Some(line) = speaker.lines.get(turn) else {
                continue;
            };
            let mut cost = 0;
            for clip in line.clips.iter().filter(|c| !carried.contains(c.as_str())) {
                cost += packed_len(install, clip)?;
            }
            // Stopping at the first line that does not fit keeps the turns equal.
            let Some(rest) = left.checked_sub(cost) else {
                return Ok(chosen);
            };
            left = rest;
            lines.insert(line.id);
            carried.extend(line.clips.iter().map(String::as_str));
        }
    }
    Ok(chosen)
}

/// What the plan will store for a clip.
fn packed_len(install: &Install, clip: &str) -> Result<u64> {
    let source = install.read(clip)?;
    let cooked = gemdota2_audio::qoa::transcode_vsnd_wav(&source);
    let bytes = cooked.ok().flatten().unwrap_or(source);
    Ok(bytes.len() as u64)
}

fn read_book(install: &Install, path: &str) -> Result<Book> {
    Book::read(&mut reader(install), path).map_err(|_| Error::Invalid("response rules"))
}

/// The response rules of every hero that has a script of its own, by its lower-case class.
fn talkers(install: &Install) -> Result<BTreeMap<String, String>> {
    let heroes: BTreeSet<String> = dotaoss_core::HEROES
        .iter()
        .map(|hero| hero.key.to_ascii_lowercase())
        .collect();
    let mut budget = Budget::new(512 << 20);
    let mut rules = |path: &str| -> Result<_> {
        let bytes = install.read(path)?;
        Ok(read_response_rules(&Resource::parse(&bytes)?, &mut budget)?)
    };
    let mut talkers = BTreeMap::new();
    for include in rules(TALKERS)?.includes {
        let path = compiled(&include);
        if !install.contains(&path) {
            continue;
        }
        let classes: BTreeSet<String> = rules(&path)?
            .criteria
            .into_iter()
            .filter(|c| {
                let key = c.match_key.as_deref();
                key.is_some_and(|key| key.eq_ignore_ascii_case("classname"))
            })
            .filter_map(|c| Some(c.match_expr?.to_ascii_lowercase()))
            // A script may also test for a creep. Shared by several heroes, it belongs to none.
            .filter(|class| heroes.contains(class))
            .collect();
        if classes.len() == 1 {
            talkers.extend(classes.into_iter().map(|class| (class, include.clone())));
        }
    }
    Ok(talkers)
}
