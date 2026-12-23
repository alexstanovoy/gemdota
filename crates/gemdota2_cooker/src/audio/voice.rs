//! What each speaker carries: every line that something a client is told of can call for.
use super::{Studio, reader};
use crate::{
    Error, Result,
    install::{Install, compiled},
    parallel::in_order,
};
use dotaoss_proto::{AbilityId, ItemId, RuneKind};
use gemdota2_audio::{ANNOUNCER, Book, Cast, Catalog, Routing, VoiceBank};
use heatel::{Budget, Resource, talker::read_response_rules};
use std::collections::{BTreeMap, BTreeSet};

const TALKERS: &str = "scripts/talker/response_rules.vrr_c";
/// The two voices of the announcer. The second has the streaks of kills.
const ANNOUNCERS: [&str; 2] = ["announcer", "announcer_killing_spree"];

impl Studio<'_> {
    /// One bank for the announcer and one for each hero with a talker script.
    pub(super) fn voices(&mut self) -> Result<Vec<VoiceBank>> {
        if !self.install.contains(TALKERS) {
            return Ok(Vec::new());
        }
        let mut banks = vec![self.announcer()?];
        let talkers = talkers(self.install)?;
        let targets: BTreeSet<String> = self.input.models.keys().cloned().collect();
        let things = things();
        // Two heroes may share a clip, which then ships with the first by name.
        let heroes: BTreeSet<&String> = self.input.heroes.iter().collect();
        let with_lines = heroes.into_iter().filter_map(|hero| {
            let path = talkers.get(&hero.to_ascii_lowercase())?;
            Some((hero, path))
        });
        let with_lines: Vec<(&String, &String)> = with_lines.collect();
        let studio = &*self;
        banks.extend(in_order(with_lines, |(hero, path)| {
            let cast = Cast::Hero {
                class: hero,
                targets: &targets,
                things: &things,
            };
            let book = studio.lines(read_book(studio.install, path)?, cast)?;
            studio.bank(hero, vec![book])
        })?);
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
            books.push(self.lines(book, Cast::Announcer(&class))?);
        }
        self.bank(ANNOUNCER, books)
    }

    fn bank(&self, speaker: &str, books: Vec<Book>) -> Result<VoiceBank> {
        VoiceBank::compile(&self.cooker.graph, speaker, books)
            .map_err(|_| Error::Invalid("voice bank"))
    }

    /// The part of `book` that can be called for in a match of `cast`. A line is left out if the
    /// install lacks a sound of it.
    fn lines(&self, book: Book, cast: Cast<'_>) -> Result<Book> {
        let graph = &self.cooker.graph;
        let mut candidates = book.candidates(cast);
        candidates.retain(|c| c.events.iter().all(|e| graph.event_definition(e).is_some()));
        let events: BTreeSet<&str> = candidates
            .iter()
            .flat_map(|c| &c.events)
            .map(String::as_str)
            .collect();
        let catalog = Catalog::compile(graph, Routing::default(), events)
            .map_err(|_| Error::Invalid("voice catalog"))?;
        let held = |event: &String| {
            let event = catalog.event(event).into_iter();
            let mut clips = event.flat_map(|event| catalog.files(event));
            clips.all(|clip| self.install.contains(&compiled(catalog.path(clip))))
        };
        let whole = candidates.iter().filter(|c| c.events.iter().all(held));
        Ok(book.retain(&whole.map(|c| (c.rule, c.response)).collect()))
    }
}

/// Every ability, item and rune that a match can bring up, by its stock name.
fn things() -> BTreeSet<String> {
    let abilities = AbilityId::all().filter(|id| !id.is_retired());
    let items = ItemId::all().filter(|id| !id.is_retired());
    let runes = RuneKind::ALL.into_iter().map(RuneKind::dota_constant);
    let names = abilities.filter_map(AbilityId::key);
    let names = names.chain(items.filter_map(ItemId::key)).chain(runes);
    names.map(str::to_owned).collect()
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

#[cfg(test)]
mod tests {
    use super::{super::Input, *};
    use gemdota2_assets::NamedPath;
    use std::path::PathBuf;

    /// The voices of the listed heroes, in a match that any hero may be in.
    fn voices(install: &Install, heroes: &[&str]) -> BTreeMap<String, VoiceBank> {
        let heroes: Vec<String> = heroes.iter().map(|hero| (*hero).to_owned()).collect();
        let script = |hero: &String| NamedPath {
            name: hero.clone(),
            path: format!("scripts/npc/heroes/{hero}.txt"),
        };
        let everyone = dotaoss_core::HEROES.iter();
        let input = Input {
            hero_scripts: &heroes.iter().map(script).collect::<Vec<_>>(),
            heroes: &heroes,
            hero_abilities: &BTreeMap::new(),
            abilities: &BTreeSet::new(),
            models: &everyone
                .map(|h| (h.key.to_owned(), String::new()))
                .collect(),
            maps: &[],
            panorama: None,
        };
        let mut studio = Studio::open(install, input).unwrap();
        let banks = studio.voices().unwrap().into_iter();
        banks.map(|bank| (bank.speaker.clone(), bank)).collect()
    }

    #[test]
    #[ignore = "requires original build 7029 archives"]
    fn a_hero_says_as_much_in_a_large_roster_as_in_a_small_one_however_it_is_listed() {
        let dota = PathBuf::from(std::env::var_os("DOTA_DIR").expect("DOTA_DIR"));
        let core = dota.join("../core");
        let install = Install::open(dota).unwrap().with_core(core).unwrap();
        let everyone = dotaoss_core::HEROES.iter().map(|hero| hero.key);
        let mut roster: Vec<&str> = everyone.take(24).collect();
        let large = voices(&install, &roster);
        assert_eq!(large.len(), 25, "{:?}", large.keys());
        roster.reverse();
        assert!(voices(&install, &roster) == large, "the order of the list");
        for (speaker, voice) in voices(&install, &roster[..2]) {
            let [alone, among_many] = [&voice, &large[&speaker]].map(|v| v.clips().len());
            assert_eq!(among_many, alone, "{speaker}");
            assert!(large[&speaker] == voice, "{speaker}");
        }
    }
}
