//! What may sound soon. A host fetches those clips ahead of their first cue, because a short
//! sound that arrives late is not heard at all. Music and ambience are long and can wait, but for
//! the track a screen opens with.
use super::{Soundtrack, scene::name};
use alloc::{collections::BTreeSet, vec::Vec};
use dotaoss_proto::{AbilityId, HeroId, ItemId, WorldView};
use gemdota_audio::{ClipId, HookId, Trigger};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Subject {
    Interface,
    /// A named piece of the score.
    Track(&'static str),
    Match,
    Unit(&'static str),
    Ability(AbilityId),
    Item(ItemId),
}

impl Subject {
    /// Whether it sounds whoever plays.
    fn is_of_the_screen(&self) -> bool {
        matches!(self, Self::Interface | Self::Track(_) | Self::Match)
    }
}

#[derive(Default)]
pub(super) struct Forecast {
    subjects: BTreeSet<Subject>,
    clips: BTreeSet<ClipId>,
    /// Grows with every change, so a host can tell one without comparing the clips.
    revision: u64,
}

impl Forecast {
    /// Expect only what outlives an epoch.
    pub fn forget(&mut self) {
        self.subjects.clear();
        self.clips.clear();
        self.revision += 1;
    }
}

impl Soundtrack {
    /// Every clip a cue may ask for soon.
    pub fn expected_clips(&self) -> impl Iterator<Item = ClipId> + '_ {
        self.forecast.clips.iter().copied()
    }

    /// A number that changes whenever [`Self::expected_clips`] does.
    #[must_use]
    pub fn expected_revision(&self) -> u64 {
        self.forecast.revision
    }

    /// What can sound at any time: the interface, and the menu that every match ends in. A voice
    /// brings its own clips.
    pub(super) fn expect_always(&mut self) {
        self.expect(Subject::Interface);
        self.expect_track("menu");
    }

    pub(super) fn expect_match(&mut self) {
        self.expect(Subject::Match);
    }

    pub(super) fn expect_track(&mut self, name: &'static str) {
        self.expect(Subject::Track(name));
    }

    /// What the units in sight and the things they carry can start.
    pub(super) fn expect_view(&mut self, view: &WorldView) {
        for unit in &view.units {
            if let Some(name) = name(unit) {
                self.expect(Subject::Unit(name));
            }
            for item in unit.items.iter().flatten() {
                self.expect(Subject::Item(item.id));
            }
            // Only the sounds nobody else starts come with a hero, and none with a creep.
            for ability in &unit.abilities {
                self.expect(Subject::Ability(ability.id));
            }
        }
    }

    /// What the heroes of a draft and their spells can start, and nothing of any hero that has left it.
    /// The match they are picked for has not begun yet, and its first cast is as good as any other.
    pub(super) fn expect_cast(&mut self, heroes: &BTreeSet<HeroId>) {
        let mut subjects = core::mem::take(&mut self.forecast.subjects);
        subjects.retain(|subject| subject.is_of_the_screen());
        for def in heroes
            .iter()
            .filter_map(|&hero| dotaoss_core::hero_def(hero))
        {
            subjects.insert(Subject::Unit(def.key));
            let abilities = def.abilities.iter().chain(&def.innate);
            subjects.extend(abilities.map(|&ability| Subject::Ability(ability)));
        }
        self.forecast.forget();
        for subject in subjects {
            self.expect(subject);
        }
    }

    fn expect(&mut self, subject: Subject) {
        let Some(desk) = &self.desk else {
            return;
        };
        if !self.forecast.subjects.insert(subject) {
            return;
        }
        let results = desk.hooks.results();
        let hooks: Vec<HookId> = match subject {
            Subject::Interface => [Trigger::Interface, Trigger::Panorama]
                .into_iter()
                .flat_map(|role| desk.hooks.role(role))
                .collect(),
            Subject::Track(name) => {
                let track = desk.hooks.lookup(Trigger::Music, name);
                track.into_iter().collect()
            }
            Subject::Match => Trigger::MATCH
                .into_iter()
                .flat_map(|role| desk.hooks.role(role))
                .collect(),
            Subject::Unit(name) => Trigger::UNIT
                .into_iter()
                .filter_map(|role| desk.hooks.lookup(role, name))
                .collect(),
            Subject::Ability(id) => {
                let roles = Trigger::ABILITY.into_iter().chain(results);
                roles.filter_map(|role| desk.ability(id, role)).collect()
            }
            Subject::Item(id) => {
                let roles = Trigger::ITEM.into_iter().chain(results);
                roles.filter_map(|role| desk.item(id, role)).collect()
            }
        };
        let before = self.forecast.clips.len();
        for event in hooks.into_iter().flat_map(|hook| desk.hooks.events(hook)) {
            self.catalog
                .reachable_clips(event, &mut self.forecast.clips);
        }
        self.forecast.revision += u64::from(self.forecast.clips.len() != before);
    }
}
