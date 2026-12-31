//! The rows of `data/aims.tsv`. They are read as this is compiled, so that no build has one
//! that says nothing, and none is read again for every frame of an aim.

const TEXT: &str = include_str!("../../../data/aims.tsv");

pub(super) static ROWS: [Row; row_count(TEXT)] = rows(TEXT);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Row {
    pub key: &'static str,
    pub cover: Cover,
}

/// The ground that a cast covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Cover {
    /// Around the cursor.
    Area { radius: Sum },
    /// Around the unit under the cursor.
    Target { radius: Sum },
    /// Towards the cursor, so wide to each side at its two ends.
    Line {
        length: Sum,
        /// Whether it ends at the cursor if that is nearer.
        to_cursor: bool,
        halves: [Half; 2],
    },
    /// The part of a circle around the caster that is so many degrees wide.
    Wedge { radius: Sum, degrees: Sum },
}

/// How far a line goes to each side of its middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Half {
    Units(Sum),
    /// As far as a fan of so many degrees does at that length.
    Fan(Sum),
}

/// One or two terms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sum(pub Term, pub Option<Term>);

/// One of so many equal parts of an amount.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Term {
    pub amount: Amount,
    pub parts: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Amount {
    /// How far the cast reaches.
    Range,
    /// How far the caster attacks.
    Attack,
    /// A value of the script of the ability.
    Value(&'static str),
    Whole(i32),
}

const fn row_count(text: &str) -> usize {
    let mut rest = Some(text);
    let mut count = 0;
    while let Some(text) = rest {
        let (line, after) = cut(text, b'\n');
        if is_row(line) {
            count += 1;
        }
        rest = after;
    }
    count
}

const fn rows<const COUNT: usize>(text: &'static str) -> [Row; COUNT] {
    let mut rows = [Row {
        key: "",
        cover: Cover::Area { radius: sum("0") },
    }; COUNT];
    let mut rest = Some(text);
    let mut count = 0;
    while let Some(text) = rest {
        let (line, after) = cut(text, b'\n');
        if is_row(line) {
            rows[count] = row(line);
            count += 1;
        }
        rest = after;
    }
    rows
}

const fn is_row(line: &str) -> bool {
    !line.is_empty() && line.as_bytes()[0] != b'#' && after(line, UNSHOWN).is_none()
}

/// What begins the lines that tell why nothing is shown for an ability.
const UNSHOWN: &str = "none\t";

/// The abilities that nothing is shown for, each with the reason.
#[cfg(test)]
pub(super) fn unshown() -> impl Iterator<Item = (&'static str, &'static str)> {
    let lines = TEXT.lines().filter_map(|line| line.strip_prefix(UNSHOWN));
    lines.map(|line| line.split_once('\t').expect(line))
}

/// Panics on a line that is no row, with that line.
pub(super) const fn row(line: &'static str) -> Row {
    let (kind, rest) = cut(line, b'\t');
    let (key, rest) = cell(line, rest);
    let (first, rest) = cell(line, rest);
    let (cover, rest) = if is(kind, "area") {
        (Cover::Area { radius: sum(first) }, rest)
    } else if is(kind, "target") {
        (Cover::Target { radius: sum(first) }, rest)
    } else if is(kind, "wedge") {
        let (degrees, rest) = cell(line, rest);
        let [radius, degrees] = [sum(first), sum(degrees)];
        (Cover::Wedge { radius, degrees }, rest)
    } else if is(kind, "line") {
        let (near, rest) = cell(line, rest);
        let (far, rest) = cell(line, rest);
        let nearer = after(first, "cursor:");
        let line = Cover::Line {
            length: sum(match nearer {
                Some(length) => length,
                None => first,
            }),
            to_cursor: nearer.is_some(),
            halves: [half(near), half(far)],
        };
        (line, rest)
    } else {
        panic!("{}", line)
    };
    if rest.is_some() || key.is_empty() {
        panic!("{}", line);
    }
    Row { key, cover }
}

/// The next cell of a `line` that has to have one, and what is left of it.
const fn cell(
    line: &'static str,
    rest: Option<&'static str>,
) -> (&'static str, Option<&'static str>) {
    match rest {
        Some(rest) => cut(rest, b'\t'),
        None => panic!("{}", line),
    }
}

const fn half(text: &'static str) -> Half {
    match after(text, "arc:") {
        Some(degrees) => Half::Fan(sum(degrees)),
        None => Half::Units(sum(text)),
    }
}

const fn sum(text: &'static str) -> Sum {
    let (first, second) = cut(text, b'+');
    let second = match second {
        Some(second) => Some(term(second)),
        None => None,
    };
    Sum(term(first), second)
}

const fn term(text: &'static str) -> Term {
    let (name, parts) = cut(text, b'/');
    let parts = match parts {
        Some(parts) => whole(parts),
        None => 1,
    };
    if parts < 1 {
        panic!("{}", text);
    }
    let amount = if is(name, "range") {
        Amount::Range
    } else if is(name, "attack") {
        Amount::Attack
    } else if let Some(key) = after(name, "$") {
        if key.is_empty() {
            panic!("{}", text);
        }
        Amount::Value(key)
    } else {
        Amount::Whole(whole(name))
    };
    Term { amount, parts }
}

const fn whole(text: &str) -> i32 {
    match i32::from_str_radix(text, 10) {
        Ok(number) => number,
        Err(_) => panic!("{}", text),
    }
}

/// What is before the first `mark`, and what is after it.
const fn cut(text: &str, mark: u8) -> (&str, Option<&str>) {
    let mut at = 0;
    while at < text.len() {
        if text.as_bytes()[at] == mark {
            return (text.split_at(at).0, Some(text.split_at(at + 1).1));
        }
        at += 1;
    }
    (text, None)
}

/// What follows `start`, if the text begins with it.
const fn after<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    if text.len() < start.len() || !text.is_char_boundary(start.len()) {
        return None;
    }
    let (first, rest) = text.split_at(start.len());
    if is(first, start) { Some(rest) } else { None }
}

const fn is(one: &str, other: &str) -> bool {
    let [one, other] = [one.as_bytes(), other.as_bytes()];
    let mut at = 0;
    while at < one.len() && at < other.len() && one[at] == other[at] {
        at += 1;
    }
    at == one.len() && at == other.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn value(key: &'static str) -> Term {
        Term {
            amount: Amount::Value(key),
            parts: 1,
        }
    }

    #[test]
    fn a_row_says_what_is_covered_in_terms_of_the_cast_and_its_script() {
        let line = row("line\tx_lance\tcursor:range+$end\t$width/2\tarc:$angle");
        let range = Term {
            amount: Amount::Range,
            parts: 1,
        };
        let near = Term {
            parts: 2,
            ..value("width")
        };
        let cover = Cover::Line {
            length: Sum(range, Some(value("end"))),
            to_cursor: true,
            halves: [
                Half::Units(Sum(near, None)),
                Half::Fan(Sum(value("angle"), None)),
            ],
        };
        assert_eq!(
            line,
            Row {
                key: "x_lance",
                cover
            }
        );
    }

    #[test]
    #[should_panic(expected = "line\tx_lance\t$length\t$width")]
    fn a_row_that_lacks_a_cell_is_refused_by_its_text() {
        row("line\tx_lance\t$length\t$width");
    }

    #[test]
    #[should_panic(expected = "area\tx_blast\t$radius\t9")]
    fn a_row_with_a_cell_too_many_is_refused_by_its_text() {
        row("area\tx_blast\t$radius\t9");
    }

    #[test]
    #[should_panic(expected = "ring\tx_blast\t$radius")]
    fn a_row_of_an_unknown_kind_is_refused_by_its_text() {
        row("ring\tx_blast\t$radius");
    }

    #[test]
    #[should_panic(expected = "radius")]
    fn an_amount_that_is_neither_a_number_nor_a_name_is_refused() {
        row("area\tx_blast\tradius");
    }
}
