//! What the search of the shop finds, and in which order. The client of build 7029 decides that, and
//! no file of it says how. These rules give the results that were filmed for 27 searches.
use super::Product;
use crate::Locale;

/// What an item is found by.
#[derive(Clone, Debug)]
pub(super) struct Entry {
    /// The name first, and then what players call it.
    names: Vec<String>,
    /// Of a neutral item, which stands behind those that are sold.
    tier: Option<u8>,
}

/// How well an item answers a search. The least comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// How many letters are wrong.
    wrong: usize,
    /// Whether the best place in it is not where a name begins, or begins with another letter.
    is_aside: bool,
    tier: Option<u8>,
    cost: u32,
}

impl Entry {
    pub fn new(locale: &Locale, product: &Product) -> Self {
        let text = |key| locale.get(key).unwrap_or_default().to_lowercase();
        let aliases = product.alias.as_ref().map(text).unwrap_or_default();
        let names = std::iter::once(text(&product.name))
            .chain(aliases.split(';').map(|alias| alias.trim().to_owned()))
            .filter(|name| !name.is_empty())
            .collect();
        Self {
            names,
            tier: product.neutral.map(|shelf| shelf.tier),
        }
    }

    fn rank(&self, query: &str, cost: u32) -> Option<Rank> {
        let ranks = self.names.iter().filter_map(|name| rank_of(name, query));
        let (wrong, is_aside) = ranks.min()?;
        Some(Rank {
            wrong,
            is_aside,
            tier: self.tier,
            cost,
        })
    }
}

/// How many letters may be wrong in a search of so many.
const fn slips(letters: usize) -> usize {
    match letters {
        0 | 1 => 0,
        2 | 3 => 1,
        _ => 2,
    }
}

/// What is wrong with a name for this search: the letters, and whether it is another place than the
/// beginning. Without an exact match, the first word of the search is held to the beginning of each
/// word of the name.
fn rank_of(name: &str, query: &str) -> Option<(usize, bool)> {
    if let Some(at) = name.find(query) {
        return Some((0, at > 0));
    }
    let wanted: Vec<char> = query.split_whitespace().next()?.chars().collect();
    let words = name.split(|letter: char| letter.is_whitespace() || letter == '-');
    let ranks = words.filter_map(|word| {
        let start: Vec<char> = word.chars().take(wanted.len()).collect();
        let wrong = distance(&start, &wanted);
        // A search of the right letters that go on otherwise is still not the name.
        let wrong = wrong.max(1);
        (!start.is_empty() && wrong <= slips(wanted.len()))
            .then_some((wrong, start[0] != wanted[0]))
    });
    ranks.min()
}

/// How many letters to change, to add or to take away to make one word of another.
fn distance(one: &[char], other: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=other.len()).collect();
    for (i, a) in one.iter().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], i + 1);
        for (j, b) in other.iter().enumerate() {
            let changed = diagonal + usize::from(a != b);
            diagonal = row[j + 1];
            row[j + 1] = changed.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[other.len()]
}

/// The items that answer a search in small letters, by the places in the catalogue that they come
/// with, from the best one.
pub(super) fn find<'a>(
    entries: impl Iterator<Item = (usize, &'a Entry, u32)>,
    query: &str,
) -> Vec<usize> {
    let mut ranked: Vec<_> = entries
        .filter_map(|(index, entry, cost)| Some((entry.rank(query, cost)?, index)))
        .collect();
    ranked.sort_unstable();
    ranked.into_iter().map(|(_, index)| index).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Items of build 7029 with their aliases, their costs or else their tiers.
    const ITEMS: [(&str, Option<u32>, u8); 40] = [
        ("tango", Some(90), 0),
        ("sentry ward", Some(50), 0),
        ("observer ward", Some(0), 0),
        ("blood grenade", Some(50), 0),
        ("gauntlets of strength", Some(140), 0),
        ("magic wand", Some(460), 0),
        ("robe of the magi", Some(450), 0),
        ("gem of true sight", Some(900), 0),
        ("tranquil boots", Some(900), 0),
        ("boots of speed", Some(500), 0),
        ("bottle", Some(675), 0),
        ("energy booster", Some(800), 0),
        ("broadsword", Some(1000), 0),
        ("demon edge", Some(2200), 0),
        ("reaver", Some(2800), 0),
        ("power treads", Some(1400), 0),
        ("phase boots", Some(1450), 0),
        ("arcane boots;mana;mb", Some(1500), 0),
        ("boots of travel;bot;boots of travel;tp", Some(2500), 0),
        ("eul's scepter of divinity", Some(2600), 0),
        ("null talisman", Some(505), 0),
        ("talisman of evasion", Some(1300), 0),
        ("black king bar;bkb;black king bar", Some(4050), 0),
        ("monkey king bar;mkb;monkey king bar", Some(5000), 0),
        ("guardian greaves", Some(4350), 0),
        ("hydra's breath", Some(5900), 0),
        ("headdress", Some(425), 0),
        ("mekansm;mek", Some(1775), 0),
        ("meteor hammer;mh;meteor hammer", Some(2750), 0),
        ("starforge;mh2;meteor hammer 2;starforge", Some(6000), 0),
        ("butterfly", Some(5000), 0),
        ("blink dagger;blink dagger", Some(2250), 0),
        ("swift blink;blink dagger", Some(6800), 0),
        ("daedalus", Some(5200), 0),
        ("red ledger", None, 1),
        ("safety bubble", None, 2),
        ("metamorphic mandible", None, 2),
        ("mind breaker", None, 4),
        ("book of the dead", None, 4),
        ("dandelion amulet", None, 3),
    ];

    fn found(query: &str) -> Vec<&'static str> {
        let entries = ITEMS.map(|(names, cost, tier)| {
            let names = names.split(';').map(str::to_owned).collect();
            let tier = cost.is_none().then_some(tier);
            (Entry { names, tier }, cost.unwrap_or(0))
        });
        let entries = entries.iter().enumerate();
        let found = find(
            entries.map(|(index, (entry, cost))| (index, entry, *cost)),
            query,
        );
        let name = |index: usize| ITEMS[index].0.split(';').next().unwrap();
        found.into_iter().map(name).collect()
    }

    #[test]
    fn a_word_finds_what_begins_two_letters_apart_from_it() {
        let wanted = [
            "power treads",
            "broadsword",
            "guardian greaves",
            "hydra's breath",
            "red ledger",
            "mind breaker",
            "book of the dead",
        ];
        assert_eq!(found("tread"), wanted);
        assert_eq!(found("treadz"), ["power treads"]);
        assert_eq!(found("greaves"), ["guardian greaves", "reaver"]);
    }

    #[test]
    fn three_letters_may_have_one_that_is_wrong() {
        let wanted = ["black king bar", "monkey king bar", "safety bubble"];
        let mut seen = found("bkb");
        assert_eq!(seen[0], wanted[0]);
        seen.sort_unstable();
        assert_eq!(seen, wanted);
        assert_eq!(found("gem"), ["gem of true sight", "demon edge"]);
        let mek = [
            "mekansm",
            "meteor hammer",
            "starforge",
            "metamorphic mandible",
        ];
        assert_eq!(found("mek"), mek);
    }

    #[test]
    fn names_that_begin_with_the_search_come_before_those_that_have_it_elsewhere() {
        let wanted = [
            "boots of speed",
            "boots of travel",
            "tranquil boots",
            "phase boots",
            "arcane boots",
            "bottle",
            "energy booster",
            "book of the dead",
        ];
        assert_eq!(found("boots"), wanted);
    }

    #[test]
    fn a_letter_that_is_missing_or_another_does_not_hide_a_long_name() {
        assert_eq!(found("butterfly"), ["butterfly"]);
        assert_eq!(found("buterfli"), ["butterfly"]);
        assert_eq!(found("daedalis"), ["daedalus"]);
        assert_eq!(found("sentry"), ["sentry ward"]);
        let other = found("nul talisman");
        assert_eq!(other, ["null talisman", "eul's scepter of divinity"]);
        assert!(found("zzz").is_empty());
    }

    #[test]
    fn players_names_find_an_item_too() {
        assert_eq!(found("dagger"), ["blink dagger", "swift blink"]);
        assert_eq!(found("mana")[0], "arcane boots");
    }
}
