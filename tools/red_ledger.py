#!/usr/bin/env python3
"""RED scenario ledger checker and stats reporter for `gemdota2`.

Subcommands:
  check   Verify a 1-to-1 bijection between `status=OPEN` rows in `tools/red_ledger.tsv`
          and `#[ignore = "red: ..."]` tests across `crates/`, verify `CLOSED` rows are
          no longer RED-ignored, and reject duplicate IDs or `(path, test)` pairs.
  stats   Print total, open, closed, and per-area counts from `tools/red_ledger.tsv`.
"""

from __future__ import annotations

import argparse
from collections import Counter
from collections.abc import Sequence
import csv
from dataclasses import dataclass
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_LEDGER = ROOT / "tools" / "red_ledger.tsv"
LEDGER_COLUMNS = ["id", "status", "area", "path", "test", "line", "reason"]
VALID_STATUSES = frozenset({"OPEN", "CLOSED"})

# Matches `#[ignore = "red: ..."]` (with optional whitespace inside the attribute).
_RED_IGNORE_LINE_RE = re.compile(r'^\s*#\[\s*ignore\s*=\s*"red:\s*([^"]*)"\s*\]\s*$')
_RED_IGNORE_ATTR_RE = re.compile(r'#\[\s*ignore\s*=\s*"red:\s*([^"]*)"\s*\]')
_TEST_ATTR_RE = re.compile(r"#\[\s*(?:\w+::)*test\b")
_FN_LINE_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(")
_COMMENT_OR_STRING_RE = re.compile(
    r"""
    (?P<line_comment>//[^\n]*)
  | (?P<block_comment>/\*(?:[^*]|\*(?!/))*\*/)
  | (?P<raw_str>\bb?r(?P<hashes>\#*)".*?"(?P=hashes))
  | (?P<str>"(?:\\.|[^"\\])*")
    """,
    re.VERBOSE | re.DOTALL,
)


@dataclass(frozen=True)
class RedEntry:
    entry_id: str
    status: str
    area: str
    path: str
    test: str
    line: int
    reason: str

    @property
    def fn_name(self) -> str:
        return self.test.rsplit("::", 1)[-1]

    @property
    def crate(self) -> str:
        parts = Path(self.path).parts
        return parts[1] if len(parts) >= 2 and parts[0] == "crates" else ""


@dataclass(frozen=True)
class ScannedRedTest:
    path: str
    fn_name: str
    ignore_line: int
    fn_line: int
    reason: str


def _mask_comments_only(text: str) -> str:
    """Replaces Rust comments with spaces while keeping strings and line numbers exact."""

    def replace(match: re.Match[str]) -> str:
        if match.group("line_comment") or match.group("block_comment"):
            return re.sub(r"[^\n]", " ", match.group(0))
        return match.group(0)

    return _COMMENT_OR_STRING_RE.sub(replace, text)


def _mask_comments_and_strings(text: str) -> str:
    """Replaces Rust comments and string literals with spaces while keeping line numbers exact."""

    def replace(match: re.Match[str]) -> str:
        return re.sub(r"[^\n]", " ", match.group(0))

    return _COMMENT_OR_STRING_RE.sub(replace, text)


def load_ledger(path: Path = DEFAULT_LEDGER) -> list[dict[str, str]]:
    if not path.is_file():
        raise FileNotFoundError(f"missing red ledger: {path}")
    with path.open("r", encoding="utf-8", newline="") as handle:
        reader = csv.DictReader(handle, delimiter="\t")
        if reader.fieldnames != LEDGER_COLUMNS:
            raise ValueError(f"{path}: unexpected header {reader.fieldnames!r}, expected {LEDGER_COLUMNS!r}")
        return [dict(row) for row in reader]


def parse_entries(path: Path = DEFAULT_LEDGER) -> list[RedEntry]:
    entries: list[RedEntry] = []
    for row in load_ledger(path):
        line_raw = (row.get("line") or "").strip()
        line_num = int(line_raw) if line_raw.isdigit() else -1
        entries.append(
            RedEntry(
                entry_id=(row.get("id") or "").strip(),
                status=(row.get("status") or "").strip(),
                area=(row.get("area") or "").strip(),
                path=(row.get("path") or "").strip(),
                test=(row.get("test") or "").strip(),
                line=line_num,
                reason=(row.get("reason") or "").strip(),
            )
        )
    return entries


def open_entries(root: Path = ROOT, ledger_path: Path | None = None) -> list[RedEntry]:
    """Returns all `OPEN` rows from `tools/red_ledger.tsv` (empty list if ledger file is absent)."""
    path = ledger_path if ledger_path is not None else (root / "tools" / "red_ledger.tsv")
    if not path.is_file():
        return []
    return [entry for entry in parse_entries(path) if entry.status == "OPEN"]


def _attr_block_for_fn(lines: list[str], fn_idx: int) -> tuple[str, int | None]:
    """Collects outer attributes immediately preceding `lines[fn_idx]` and any RED ignore line."""
    attr_lines: list[str] = []
    red_line: int | None = None
    k = fn_idx - 1
    in_multiline = False
    while k >= 0:
        raw = lines[k]
        stripped = raw.strip()
        if in_multiline:
            attr_lines.append(raw)
            if "#[" in stripped:
                in_multiline = False
            k -= 1
            continue
        if not stripped:
            k -= 1
            continue
        if stripped.startswith("#["):
            attr_lines.append(raw)
            if _RED_IGNORE_LINE_RE.match(raw):
                red_line = k + 1
            k -= 1
            continue
        if stripped.endswith("]") and not stripped.startswith(("}", ";", "fn ", "let ", "return ")):
            attr_lines.append(raw)
            if "#[" not in stripped:
                in_multiline = True
            k -= 1
            continue
        break
    return "\n".join(reversed(attr_lines)), red_line


def scan_red_ignored_tests(root: Path = ROOT) -> dict[tuple[str, str], ScannedRedTest]:
    """Scans `crates/**/*.rs` for `#[ignore = "red: ..."]` tests, ignoring comments and string literals."""
    crates_dir = root / "crates"
    found: dict[tuple[str, str], ScannedRedTest] = {}
    if not crates_dir.is_dir():
        return found

    for rs_path in sorted(crates_dir.rglob("*.rs")):
        raw_text = rs_path.read_text(encoding="utf-8", errors="replace")
        if "red:" not in raw_text:
            continue
        rel = rs_path.relative_to(root).as_posix()
        no_comments = _mask_comments_only(raw_text)
        no_strings = _mask_comments_and_strings(raw_text)
        raw_lines = no_comments.splitlines()
        code_lines = no_strings.splitlines()

        for idx, code_line in enumerate(code_lines):
            fn_match = _FN_LINE_RE.match(code_line)
            if not fn_match:
                continue
            attrs, red_line = _attr_block_for_fn(raw_lines, idx)
            if red_line is None:
                continue
            reason_match = _RED_IGNORE_ATTR_RE.search(attrs)
            if reason_match is None:
                continue
            fn_name = fn_match.group(1)
            found[(rel, fn_name)] = ScannedRedTest(
                path=rel,
                fn_name=fn_name,
                ignore_line=red_line,
                fn_line=idx + 1,
                reason=reason_match.group(1).strip(),
            )
    return found


def _find_test_fn(root: Path, rel_path: str, fn_name: str) -> tuple[bool, bool, bool]:
    """Checks whether `rel_path` defines `fn <fn_name>`, returning `(exists, has_test_attr, has_red_ignore)`."""
    full_path = root / rel_path
    if not full_path.is_file():
        return False, False, False
    raw_text = full_path.read_text(encoding="utf-8", errors="replace")
    raw_lines = _mask_comments_only(raw_text).splitlines()
    code_lines = _mask_comments_and_strings(raw_text).splitlines()
    pat = re.compile(rf"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+{re.escape(fn_name)}\s*\(")
    for idx, code_line in enumerate(code_lines):
        if pat.match(code_line):
            attrs, red_line = _attr_block_for_fn(raw_lines, idx)
            return True, bool(_TEST_ATTR_RE.search(attrs)), red_line is not None
    return False, False, False


def check_ledger(root: Path = ROOT, ledger_path: Path | None = None) -> list[str]:
    """Validates `tools/red_ledger.tsv` against `crates/**/*.rs` and returns all error messages."""
    path = ledger_path if ledger_path is not None else (root / "tools" / "red_ledger.tsv")
    try:
        rows = load_ledger(path)
    except (FileNotFoundError, ValueError) as error:
        return [str(error)]

    errors: list[str] = []
    seen_ids: dict[str, int] = {}
    seen_pairs: dict[tuple[str, str], int] = {}
    open_by_key: dict[tuple[str, str], tuple[int, str, int, str]] = {}

    for line_no, row in enumerate(rows, start=2):
        entry_id = (row.get("id") or "").strip()
        status = (row.get("status") or "").strip()
        area = (row.get("area") or "").strip()
        rel_path = (row.get("path") or "").strip()
        test_name = (row.get("test") or "").strip()
        line_raw = (row.get("line") or "").strip()
        reason = (row.get("reason") or "").strip()

        for field_name, value in (
            ("id", entry_id),
            ("status", status),
            ("area", area),
            ("path", rel_path),
            ("test", test_name),
            ("line", line_raw),
            ("reason", reason),
        ):
            if not value:
                errors.append(f"{path}:{line_no}: empty {field_name}")

        if status and status not in VALID_STATUSES:
            errors.append(f"{path}:{line_no}: invalid status {status!r} (expected OPEN or CLOSED)")

        if not line_raw.isdigit() or int(line_raw) < 1:
            errors.append(f"{path}:{line_no}: invalid line number {line_raw!r}")
            line_num = -1
        else:
            line_num = int(line_raw)

        if entry_id:
            if entry_id in seen_ids:
                errors.append(f"{path}:{line_no}: duplicate id {entry_id!r} (first on line {seen_ids[entry_id]})")
            else:
                seen_ids[entry_id] = line_no

        fn_name = test_name.rsplit("::", 1)[-1]
        pair_key = (rel_path, fn_name)
        if rel_path and fn_name:
            if pair_key in seen_pairs:
                errors.append(
                    f"{path}:{line_no}: duplicate (path, test) ({rel_path}, {fn_name}) (first on line {seen_pairs[pair_key]})"
                )
            else:
                seen_pairs[pair_key] = line_no

        if status == "OPEN" and rel_path and fn_name:
            open_by_key[pair_key] = (line_no, entry_id, line_num, test_name)
        elif status == "CLOSED" and rel_path and fn_name:
            exists, has_test, has_red = _find_test_fn(root, rel_path, fn_name)
            if not exists:
                errors.append(f"{path}:{line_no}: CLOSED row {entry_id} points to missing fn {fn_name} in {rel_path}")
            elif has_red:
                errors.append(f"{path}:{line_no}: CLOSED row {entry_id} still has #[ignore = \"red: ...\"] in {rel_path}")
            elif not has_test:
                errors.append(f"{path}:{line_no}: CLOSED row {entry_id} fn {fn_name} in {rel_path} is not marked #[test]")

    scanned = scan_red_ignored_tests(root)

    for key, (row_line, entry_id, expected_line, _raw_test) in sorted(open_by_key.items()):
        rel_path, fn_name = key
        match = scanned.get(key)
        if match is None:
            errors.append(
                f"{path}:{row_line}: OPEN row {entry_id} ({rel_path}::{fn_name}) has no #[ignore = \"red: ...\"] in source"
            )
        elif expected_line > 0 and match.ignore_line != expected_line:
            errors.append(
                f"{path}:{row_line}: OPEN row {entry_id} ({rel_path}::{fn_name}) records line {expected_line}, "
                f"but #[ignore = \"red: ...\"] is on line {match.ignore_line}"
            )

    for key, info in sorted(scanned.items()):
        if key not in open_by_key:
            errors.append(
                f"{info.path}:{info.ignore_line}: unlogged #[ignore = \"red: ...\"] test {info.fn_name} "
                f"(add an OPEN row to {path.name})"
            )

    return errors


def open_red_matches_test(test_name: str, crate: str, entries: Sequence[RedEntry]) -> bool:
    """Whether a libtest `test_name` in `crate` matches any `OPEN` RED ledger entry."""
    if not entries:
        return False
    tail = test_name.rsplit("::", 1)[-1]
    for entry in entries:
        if entry.crate and crate and entry.crate != crate:
            continue
        if "::" in entry.test:
            if test_name == entry.test:
                return True
        elif tail == entry.fn_name:
            # Verify path stem aligns with a module segment when possible to avoid cross-file collisions.
            stem = Path(entry.path).stem
            if stem in ("lib", "main", "mod", "scenarios") or f"::{stem}::" in f"::{test_name}" or test_name == tail:
                return True
    return False


def format_stats(entries: Sequence[RedEntry]) -> str:
    total = len(entries)
    open_rows = [e for e in entries if e.status == "OPEN"]
    closed_rows = [e for e in entries if e.status == "CLOSED"]
    by_area = Counter(e.area for e in entries)
    open_by_area = Counter(e.area for e in open_rows)
    lines = [f"red-ledger: total={total} open={len(open_rows)} closed={len(closed_rows)}"]
    if by_area:
        parts = [f"{area}={by_area[area]} (open={open_by_area[area]})" for area in sorted(by_area)]
        lines.append("areas: " + ", ".join(parts))
    else:
        lines.append("areas: (none)")
    return "\n".join(lines)


def parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="tools/red_ledger.py", description="RED scenario ledger validator and stats.")
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root (default: workspace root)")
    parser.add_argument("--ledger", type=Path, default=None, help="path to red_ledger.tsv")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("check", help="verify bijection between OPEN ledger rows and #[ignore = \"red: ...\"] tests")
    sub.add_parser("stats", help="print summary counts by status and area")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    options = parse_args(sys.argv[1:] if argv is None else argv)
    root = options.root.resolve()
    ledger = options.ledger.resolve() if options.ledger is not None else (root / "tools" / "red_ledger.tsv")
    if options.command == "check":
        errors = check_ledger(root=root, ledger_path=ledger)
        if errors:
            for err in errors:
                print(f"red-ledger: {err}", file=sys.stderr)
            return 1
        entries = parse_entries(ledger)
        open_count = sum(1 for e in entries if e.status == "OPEN")
        closed_count = sum(1 for e in entries if e.status == "CLOSED")
        print(f"red-ledger: ok ({len(entries)} rows: {open_count} open, {closed_count} closed)")
        return 0
    if options.command == "stats":
        try:
            entries = parse_entries(ledger)
        except (FileNotFoundError, ValueError) as error:
            print(f"red-ledger: {error}", file=sys.stderr)
            return 1
        print(format_stats(entries))
        return 0
    return 2


if __name__ == "__main__":
    sys.exit(main())
