//! The lines of the game in the feed: words in the language of the player with places for names,
//! pictures and gold, in the order in which that language has them.

/// The classes of the row's own sheet that give each place for a picture its picture.
const PICTURES: [(&str, &str); 11] = [
    ("aegis_icon", "AegisIcon"),
    ("courier_icon", "CombatEventCourierIcon"),
    ("denied_icon", "DeniedIcon"),
    ("glyph_icon", "GlyphIcon"),
    ("killed_icon", "CombatEventKillIcon"),
    ("outpost_captured_icon", "OutpostCapturedIcon"),
    ("outpost_icon", "OutpostIcon"),
    ("outpost_lost_icon", "OutpostLostIcon"),
    ("radar_icon", "RadarIcon"),
    ("roshan_icon", "RoshanIcon"),
    ("shard_icon", "ShardIcon"),
];

/// The class of the picture that stands in the place of this name.
pub(super) fn picture_class(place: &str) -> Option<&'static str> {
    let picture = PICTURES.iter().find(|(name, _)| *name == place);
    picture.map(|&(_, class)| class)
}

pub(super) fn picture_classes() -> impl Iterator<Item = &'static str> {
    PICTURES.iter().map(|&(_, class)| class)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Piece<'a> {
    /// Words with the markup that is open where they stand.
    Words(String),
    /// Something else that the line has a place for, by its name.
    Place(&'a str),
}

/// A piece of a line, and whether a space parts it from the one before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Part<'a> {
    pub is_apart: bool,
    pub piece: Piece<'a>,
}

/// Takes a line apart. `{s:name}` and `{d:name}` are places.
pub(super) fn parts(line: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut open: Vec<&str> = Vec::new();
    let mut is_apart = false;
    let mut rest = line;
    while !rest.is_empty() {
        let (words, place, after) = next_place(rest);
        let opened = open.concat();
        follow_markup(words, &mut open);
        let bare = without_markup(words);
        is_apart |= bare.starts_with(char::is_whitespace);
        if !bare.trim().is_empty() {
            let words = format!("{opened}{}{}", words.trim(), closing(&open));
            parts.push(Part {
                is_apart,
                piece: Piece::Words(words),
            });
            is_apart = false;
        }
        is_apart |= bare.ends_with(char::is_whitespace);
        if let Some(name) = place {
            parts.push(Part {
                is_apart: is_apart && !parts.is_empty(),
                piece: Piece::Place(name),
            });
            is_apart = false;
        }
        rest = after;
    }
    parts
}

/// The words up to the first place, the name of that, and what comes after it.
fn next_place(line: &str) -> (&str, Option<&str>, &str) {
    let found = line.find('{').and_then(|start| {
        let end = start + line[start..].find('}')?;
        let (_, name) = line[start + 1..end].split_once(':')?;
        Some((&line[..start], Some(name), &line[end + 1..]))
    });
    found.unwrap_or((line, None, ""))
}

/// Keeps `open` to the tags that are open after `words`.
fn follow_markup<'a>(words: &'a str, open: &mut Vec<&'a str>) {
    for tag in tags(words) {
        if tag.starts_with("</") {
            open.pop();
        } else if !tag.ends_with("/>") {
            open.push(tag);
        }
    }
}

fn tags(words: &str) -> impl Iterator<Item = &str> {
    let starts = words.match_indices('<').map(|(start, _)| &words[start..]);
    starts.filter_map(|tag| Some(&tag[..=tag.find('>')?]))
}

fn without_markup(words: &str) -> String {
    let mut bare = words.to_owned();
    for tag in tags(words) {
        bare = bare.replacen(tag, "", 1);
    }
    bare
}

/// What closes all of these tags, the last first.
fn closing(open: &[&str]) -> String {
    let names = open.iter().rev().map(|tag| {
        let name = tag.trim_matches(['<', '>']);
        name.split_ascii_whitespace().next().unwrap_or_default()
    });
    names.map(|name| format!("</{name}>")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(line: &str) -> Vec<(bool, Piece<'_>)> {
        let parts = parts(line).into_iter();
        parts.map(|part| (part.is_apart, part.piece)).collect()
    }

    fn words(text: &str) -> Piece<'_> {
        Piece::Words(text.into())
    }

    #[test]
    fn a_line_is_told_in_its_own_order_with_the_spaces_it_has() {
        assert_eq!(
            told("{s:player_name} denied {s:aegis_icon} Aegis"),
            [
                (false, Piece::Place("player_name")),
                (true, words("denied")),
                (true, Piece::Place("aegis_icon")),
                (true, words("Aegis")),
            ]
        );
        assert_eq!(
            told("{s:glyph_icon}Radiant structures fortified"),
            [
                (false, Piece::Place("glyph_icon")),
                (false, words("Radiant structures fortified")),
            ]
        );
    }

    #[test]
    fn markup_goes_on_after_a_place_within_it() {
        assert_eq!(
            told(r#"You took <span class="Name">{s:icon}{s:name} of old</span>!"#),
            [
                (false, words(r#"You took <span class="Name"></span>"#)),
                (true, Piece::Place("icon")),
                (false, Piece::Place("name")),
                (true, words(r#"<span class="Name">of old</span>!"#)),
            ]
        );
    }

    #[test]
    fn words_alone_and_broken_places_are_told_as_they_are() {
        assert_eq!(told("Fortified"), [(false, words("Fortified"))]);
        assert_eq!(told("a {b"), [(false, words("a {b"))]);
        assert_eq!(told(""), []);
    }
}
