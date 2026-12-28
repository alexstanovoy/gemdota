//! Shared TSV table reader with `#` comment skipping and 1-based `file:line` error reporting.
use std::fmt;

/// A single non-empty, non-comment TSV row with its 1-based line number in the source table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    /// 1-based line number in the original text.
    pub line: usize,
    /// Unmodified source line (without trailing line terminator).
    pub raw: &'a str,
    /// Tab-delimited fields in authored order (trailing empty fields preserved).
    pub cols: Vec<&'a str>,
}

impl<'a> Row<'a> {
    /// Returns the field at `index`, if present.
    #[must_use]
    pub fn at(&self, index: usize) -> Option<&'a str> {
        self.cols.get(index).copied()
    }

    /// Returns the whitespace-trimmed field at `index`, if present.
    #[must_use]
    pub fn trimmed(&self, index: usize) -> Option<&'a str> {
        self.at(index).map(str::trim)
    }

    /// Returns all fields as a fixed-size array when the row has exactly `N` columns.
    #[must_use]
    pub fn exact<const N: usize>(&self) -> Option<[&'a str; N]> {
        self.cols.as_slice().try_into().ok()
    }
}

/// Structured parse error carrying the source file name and 1-based line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TsvError {
    pub file: &'static str,
    pub line: usize,
    pub detail: String,
}

impl TsvError {
    #[must_use]
    pub fn new(file: &'static str, line: usize, detail: impl Into<String>) -> Self {
        Self {
            file,
            line,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for TsvError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.detail)
    }
}

impl std::error::Error for TsvError {}

/// Iterates over every non-empty, non-`#`-comment line of `text`, yielding its 1-based line number
/// and tab-delimited columns.
pub fn rows(text: &str) -> impl Iterator<Item = Row<'_>> {
    rows_from(text, 1)
}

/// Like [`rows`], starting the 1-based line counter at `first_line` (for bodies after a header).
pub fn rows_from(text: &str, first_line: usize) -> impl Iterator<Item = Row<'_>> {
    text.lines().enumerate().filter_map(move |(offset, raw)| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return None;
        }
        Some(Row {
            line: first_line + offset,
            raw,
            cols: raw.split('\t').collect(),
        })
    })
}

/// Validates that the first line of `text` equals `expected_header` and returns an iterator over
/// the remaining non-empty, non-comment rows with exact 1-based line numbers starting at line 2.
pub fn rows_after_header<'a>(
    file: &'static str,
    text: &'a str,
    expected_header: &str,
) -> std::result::Result<impl Iterator<Item = Row<'a>>, TsvError> {
    let (header, rest) = match text.split_once('\n') {
        Some((head, tail)) => (head.strip_suffix('\r').unwrap_or(head), tail),
        None => (text.strip_suffix('\r').unwrap_or(text), ""),
    };
    if header != expected_header {
        return Err(TsvError::new(
            file,
            1,
            format!("expected header {expected_header:?}"),
        ));
    }
    Ok(rows_from(rest, 2))
}

/// Parses every non-empty, non-comment row in `text`, annotating any error with `file:line`.
pub fn parse_rows<'a, T, E: fmt::Display>(
    file: &'static str,
    text: &'a str,
    mut parse: impl FnMut(&Row<'a>) -> std::result::Result<T, E>,
) -> std::result::Result<Vec<T>, TsvError> {
    let mut out = Vec::new();
    for row in rows(text) {
        let parsed = parse(&row).map_err(|err| TsvError::new(file, row.line, err.to_string()))?;
        out.push(parsed);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_skip_comments_and_blanks_preserving_line_numbers_and_trailing_empty_cols() {
        let text = "# header comment\n\nalpha\t1\t\n  # indented comment\nbeta\t2\tok\n";
        let got: Vec<(usize, Vec<&str>)> = rows(text).map(|r| (r.line, r.cols)).collect();
        assert_eq!(
            got,
            vec![(3, vec!["alpha", "1", ""]), (5, vec!["beta", "2", "ok"]),]
        );
    }

    #[test]
    fn parse_rows_reports_filename_and_one_based_line_number_on_error() {
        let text = "# comment\nok\t1\nbad\tnot_a_num\n";
        let err = parse_rows("sample.tsv", text, |row| {
            let [name, n] = row.exact::<2>().ok_or("expected 2 columns")?;
            let val: u32 = n.parse().map_err(|_| "expected integer")?;
            Ok::<_, &'static str>((name, val))
        })
        .unwrap_err();
        assert_eq!(err.file, "sample.tsv");
        assert_eq!(err.line, 3);
        assert_eq!(err.to_string(), "sample.tsv:3: expected integer");
    }

    #[test]
    fn rows_after_header_checks_first_line_and_starts_body_at_line_two() {
        let text = "HDR\t1\n# note\na\tb\n";
        let body: Vec<(usize, Vec<&str>)> = rows_after_header("tbl.tsv", text, "HDR\t1")
            .unwrap()
            .map(|r| (r.line, r.cols))
            .collect();
        assert_eq!(body, vec![(3, vec!["a", "b"])]);

        let err = rows_after_header("tbl.tsv", "WRONG\na\tb\n", "HDR\t1")
            .err()
            .unwrap();
        assert_eq!(err.line, 1);
        assert!(err.to_string().starts_with("tbl.tsv:1:"), "{err}");
    }
}
