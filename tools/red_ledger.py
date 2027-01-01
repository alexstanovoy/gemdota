#!/usr/bin/env python3
"""RED scenario ledger checker and stats reporter for `gemdota2`.

A RED test is one that is known to fail: `#[ignore = "red: why"]`, in any spelling that Rust takes, with `red:` in any case and after
any word. Its row names it in full, as libtest does (`scenarios::hud_match::chromium::title`), by its file and by the line that its
`ignore` begins on. So a row stands for one test, and never for another of the same name beside it.

Subcommands:
  check   Verify a 1-to-1 bijection between `status=OPEN` rows in `tools/red_ledger.tsv` and the RED tests across `crates/`,
          verify that `CLOSED` rows name tests that are RED no more, and reject duplicate IDs or `(path, test)` pairs, a RED `ignore`
          that belongs to no test of a target, and a row whose name another test of the crate has as well.
  stats   Print total, open, closed, and per-area counts from `tools/red_ledger.tsv`.
"""

from __future__ import annotations

import argparse
from collections import Counter
from collections.abc import Sequence
import csv
from dataclasses import dataclass, field
import functools
from pathlib import Path
import sys

sys.dont_write_bytecode = True

import rust_source  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_LEDGER = ROOT / "tools" / "red_ledger.tsv"
LEDGER_COLUMNS = ["id", "status", "area", "path", "test", "line", "reason"]
VALID_STATUSES = frozenset({"OPEN", "CLOSED"})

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
    def crate(self) -> str:
        return crate_of(self.path)


def crate_of(path: str) -> str:
    parts = Path(path).parts
    return parts[1] if len(parts) >= 2 and parts[0] == "crates" else ""


@dataclass
class Scan:
    """Every test of the crates, by its file and by its name in libtest, and the RED ones that no row could name."""

    tests: dict[tuple[str, str], rust_source.Test] = field(default_factory=dict)
    files: dict[tuple[str, str], set[str]] = field(default_factory=dict)  # by the crate and the name in libtest, where such a test is
    strays: set[tuple[str, int, str]] = field(default_factory=set)  # file, line, and what is wrong there

    def add(self, file: str, name: str, test: rust_source.Test) -> None:
        self.files.setdefault((crate_of(file), name), set()).add(file)
        twin = self.tests.setdefault((file, name), test)
        if twin is not test:  # a `cfg` takes one of them, and a row could stand for the other
            self.strays |= {(file, each.ignore.line, f"is on one of two tests named {name}") for each in (twin, test) if each.ignore is not None and each.ignore.is_red}

    def red(self) -> dict[tuple[str, str], rust_source.Ignore]:
        return {key: test.ignore for key, test in self.tests.items() if test.ignore is not None and test.ignore.is_red}


def scan_tests(root: Path = ROOT) -> Scan:
    """Reads `crates/` target by target, as cargo does, and then each source that no target has, so that no RED test goes unseen."""
    scan = Scan()
    read = functools.cache(functools.partial(rust_source.read, root))
    seen: dict[str, rust_source.Source] = {}
    for crate in sorted(path.relative_to(root).as_posix() for path in root.glob("crates/*") if path.is_dir()):
        for entry in rust_source.target_roots(root, crate):
            for file, module, source in rust_source.files_of(root, entry, read):
                seen[file] = source
                for test in source.tests:
                    scan.add(file, test.path_in(module), test)
    for file, source in seen.items():
        scan.strays |= {(file, ignore.line, "is on no #[test] fn that libtest could name") for ignore in source.stray_ignores if ignore.is_red}
    for file in sorted(path.relative_to(root).as_posix() for path in root.glob("crates/**/*.rs")):
        if file not in seen and (source := read(file)) is not None:
            scan.strays |= {(file, ignore.line, "is in a file that no target of its crate compiles") for ignore in source.ignores if ignore.is_red}
    return scan


def load_ledger(path: Path = DEFAULT_LEDGER) -> list[dict[str, str]]:
    if not path.is_file():
        raise FileNotFoundError(f"missing red ledger: {path}")
    with path.open("r", encoding="utf-8", newline="") as handle:
        reader = csv.DictReader(handle, delimiter="\t", quoting=csv.QUOTE_NONE)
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


def _row_errors(row: dict[str, str], line_num: int) -> list[str]:
    """What is wrong with a row whatever the sources say."""
    errors = [f"empty {name}" for name in LEDGER_COLUMNS if not (row.get(name) or "").strip()]
    if None in row:
        errors.append("more columns than the header")
    status = (row.get("status") or "").strip()
    if status and status not in VALID_STATUSES:
        errors.append(f"invalid status {status!r} (expected OPEN or CLOSED)")
    if line_num < 1:
        errors.append(f"invalid line number {(row.get('line') or '').strip()!r}")
    return errors


def _source_errors(entry: RedEntry, scan: Scan) -> list[str]:
    """Where a row and the sources disagree."""
    row = f"{entry.status} row {entry.entry_id}"
    test = scan.tests.get((entry.path, entry.test))
    if test is None:
        name = entry.test.rpartition("::")[2]
        near = sorted(other for file, other in scan.tests if file == entry.path and other.rpartition("::")[2] == name)
        meant = f" (its tests of that name: {', '.join(near)})" if near else ""
        return [f"{row} points to a missing test: {entry.path} has no {entry.test}{meant}"]
    red = test.ignore if test.ignore is not None and test.ignore.is_red else None
    if entry.status == "CLOSED":
        return [f"{row} still has #[ignore = \"red: ...\"] on {entry.test} ({entry.path}:{red.line})"] if red else []
    if red is None:
        return [f"{row} ({entry.test}) has no #[ignore = \"red: ...\"] in {entry.path}:{test.line}"]
    errors = []
    if entry.line > 0 and red.line != entry.line:
        errors.append(f"{row} ({entry.test}) records line {entry.line}, but #[ignore = \"red: ...\"] is on line {red.line}")
    # The runners know a test by its crate and name alone, and would leave out its namesake in another target as well.
    errors += (f"{row} ({entry.test}) also names a test of {file}, which would not run either: rename one"
               for file in sorted(scan.files[entry.crate, entry.test] - {entry.path}))
    return errors


def check_ledger(root: Path = ROOT, ledger_path: Path | None = None) -> list[str]:
    """Validates `tools/red_ledger.tsv` against `crates/**/*.rs` and returns all error messages."""
    path = ledger_path if ledger_path is not None else (root / "tools" / "red_ledger.tsv")
    try:
        rows, entries = load_ledger(path), parse_entries(path)
    except (FileNotFoundError, ValueError) as error:
        return [str(error)]

    errors: list[str] = []
    scan = scan_tests(root)
    ids: dict[str, int] = {}
    tests: dict[tuple[str, str], int] = {}
    for line_no, (row, entry) in enumerate(zip(rows, entries, strict=True), start=2):
        found = _row_errors(row, entry.line)
        if (first := ids.setdefault(entry.entry_id, line_no)) != line_no and entry.entry_id:
            found.append(f"duplicate id {entry.entry_id!r} (first on line {first})")
        if (first := tests.setdefault((entry.path, entry.test), line_no)) != line_no:
            found.append(f"duplicate (path, test) ({entry.path}, {entry.test}) (first on line {first})")
        elif entry.path and entry.test and entry.status in VALID_STATUSES:
            found += _source_errors(entry, scan)
        errors += (f"{path}:{line_no}: {error}" for error in found)

    logged = {(entry.path, entry.test) for entry in entries if entry.status == "OPEN"}
    closed = {(entry.path, entry.test) for entry in entries if entry.status == "CLOSED"}  # told above
    errors += (f"{file}:{ignore.line}: unlogged #[ignore = \"red: ...\"] test {test} (add an OPEN row to {path.name})"
               for (file, test), ignore in sorted(scan.red().items(), key=lambda item: item[0]) if (file, test) not in logged | closed)
    errors += (f"{file}:{line}: #[ignore = \"red: ...\"] {wrong}" for file, line, wrong in sorted(scan.strays))
    return errors


def open_red_matches_test(test_name: str, crate: str, entries: Sequence[RedEntry]) -> bool:
    """Whether an `OPEN` row names this very test: its crate, and its whole path in libtest."""
    return any(entry.test == test_name and entry.crate == crate for entry in entries)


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
