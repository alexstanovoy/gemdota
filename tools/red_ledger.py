#!/usr/bin/env python3
"""RED scenario ledger checker and stats reporter for `gemdota2`.

A RED test is one that is known to fail: `#[ignore = "red: why"]`, in any spelling that Rust takes, with `red:` in any case and after
any word. Its row names it in full, as libtest does (`scenarios::hud_match::chromium::title`), by its file and by the line that its
`ignore` begins on. So a row stands for one test, and never for another of the same name beside it.

Subcommands:
  check   Verify a 1-to-1 bijection between `status=OPEN` rows in `tools/red_ledger.tsv` and the RED tests across `crates/`,
          verify that `CLOSED` rows name tests that are RED no more, and reject duplicate IDs or `(path, test)` pairs, a RED `ignore`
          that belongs to no test of a target, and a row whose name another test of the crate has as well.
  sync    Write the ledger as the sources have it, so that nobody writes a row by hand: one row for each `#[ignore = "red: ID: why"]`, the
          line it is on now, and `CLOSED` for a row whose test has no such `ignore` any more.
  unignore --ids-file FILE
          Take that `ignore` off the tests of the OPEN rows with these ids, one on a line, and close the rows. All of them or none.
  stats   Print total, open, closed, and per-area counts from `tools/red_ledger.tsv`.
"""

from __future__ import annotations

import argparse
from collections import Counter
from collections.abc import Iterable, Mapping, Sequence
import csv
from dataclasses import asdict, dataclass, field, replace
import functools
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True

import rust_source  # noqa: E402
import scenario_index  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_LEDGER = ROOT / "tools" / "red_ledger.tsv"
LEDGER_COLUMNS = ["id", "status", "area", "path", "test", "line", "reason"]
VALID_STATUSES = frozenset({"OPEN", "CLOSED"})
# What an `ignore` of a RED test says: the id of its row, and why it fails.
_ID = r"[A-Z][A-Z0-9]*(?:-[A-Za-z0-9]+)+"
_MARK_RE = re.compile(rf"(?i:\bred:)\s*(?P<id>{_ID}):\s*(?P<reason>\S.*)", re.DOTALL)
_UNMARKED_RE = re.compile(rf"\s*(?:{_ID}:\s|GD-[A-Za-z0-9-]+(?:\s|:|$))")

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


def scan_tests(root: Path = ROOT, overrides: Mapping[str, str] | None = None) -> Scan:
    """Reads `crates/` target by target, as cargo does, and then each source that no target has, so that no RED test goes unseen."""
    scan = Scan()
    edited = overrides or {}
    read = functools.cache(lambda file: rust_source.parse(edited[file]) if file in edited else rust_source.read(root, file))
    seen: dict[str, rust_source.Source] = {}
    for crate in sorted(path.relative_to(root).as_posix() for path in root.glob("crates/*") if path.is_dir()):
        for entry in rust_source.target_roots(root, crate):
            for file, module, source in rust_source.files_of(root, entry, read):
                seen[file] = source
                for test in source.tests:
                    scan.add(file, test.path_in(module), test)
    for file, source in seen.items():
        scan.strays |= {(file, ignore.line, "is on no #[test] fn that libtest could name") for ignore in source.stray_ignores if ignore.is_red}
    scan.strays |= {(file, ignore.line, f"is meant here and not said: {ignore.reason!r} has an id and no `red:`")
                    for file, source in seen.items() for ignore in source.ignores if not ignore.is_red and _UNMARKED_RE.match(ignore.reason)}
    for file in sorted(path.relative_to(root).as_posix() for path in root.glob("crates/**/*.rs")):
        if file not in seen and (source := read(file)) is not None:
            scan.strays |= {(file, ignore.line, "is in a file that no target of its crate compiles")
                            for ignore in source.ignores if ignore.is_red or _UNMARKED_RE.match(ignore.reason)}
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
    if (mark := _MARK_RE.search(red.reason)) is not None and mark["id"] != entry.entry_id:
        errors.append(f"{row} ({entry.test}) disagrees with #[ignore] id {mark['id']} ({entry.path}:{red.line})")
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


def _ledger_of(root: Path, ledger_path: Path | None) -> Path:
    return ledger_path if ledger_path is not None else (root / "tools" / "red_ledger.tsv")


def _write(path: Path, entries: Iterable[RedEntry]) -> None:
    rows = ({"id": row.pop("entry_id"), **row} for row in map(asdict, sorted(entries, key=lambda entry: entry.entry_id)))
    with path.open("w", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, LEDGER_COLUMNS, delimiter="\t", quoting=csv.QUOTE_NONE, quotechar=None, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def _area_of(file: str, test: str) -> str | None:
    """The first area of the module of an end-to-end scenario, and the name of its crate for any other test."""
    if (crate := crate_of(file)) != "gemdota_e2e":
        return crate.removeprefix("gemdota_")
    parts = test.split("::")
    return next(iter(scenario_index.MODULE_AREAS.get(parts[1], ())), None) if len(parts) >= 2 else None


def _synced_rows(root: Path, path: Path, overrides: Mapping[str, str] | None = None) -> list[RedEntry]:
    """Computes and validates the synced ledger rows against the candidate tree without writing any file."""
    scan = scan_tests(root, overrides)
    rows: dict[str, RedEntry] = {}
    wrong: list[str] = [f"{file}:{line}: #[ignore = \"red: ...\"] {detail}" for file, line, detail in sorted(scan.strays)]
    for (file, test), ignore in sorted(scan.red().items()):
        place, area = f"{file}:{ignore.line}: {test}", _area_of(file, test)
        if (mark := _MARK_RE.search(ignore.reason)) is None:
            wrong.append(f"{place} has no id: write #[ignore = \"red: ID: why\"]")
        elif twin := rows.get(mark["id"]):
            wrong.append(f"{place} has the id {mark['id']} of {twin.test}")
        elif area is None:
            wrong.append(f"{place} is in a module without areas: add it to MODULE_AREAS in tools/scenario_index.py")
        else:
            rows[mark["id"]] = RedEntry(mark["id"], "OPEN", area, file, test, ignore.line, " ".join(mark["reason"].split()))
    marked = {(entry.path, entry.test): entry.entry_id for entry in rows.values()}
    for entry in parse_entries(path):
        if entry.entry_id in rows:
            continue
        if (test := scan.tests.get((entry.path, entry.test))) is None:
            wrong.append(f"{path.name}: {entry.entry_id} names a test that is gone: {entry.path} has no {entry.test}")
        elif renamed := marked.get((entry.path, entry.test)):
            wrong.append(f"{path.name}: {entry.entry_id} names {entry.test}, which has the id {renamed} now")
        else:
            rows[entry.entry_id] = replace(entry, status="CLOSED", line=test.line)
    if wrong:
        raise ValueError("\n".join(wrong))
    return sorted(rows.values(), key=lambda entry: entry.entry_id)


def sync_ledger(root: Path = ROOT, ledger_path: Path | None = None) -> list[RedEntry]:
    """Writes the ledger as the sources have it and returns its rows, or refuses and leaves it alone where they do not say enough."""
    path = _ledger_of(root, ledger_path)
    rows = _synced_rows(root, path)
    _write(path, rows)
    return rows


def unignore(ids: Sequence[str], root: Path = ROOT, ledger_path: Path | None = None) -> list[RedEntry]:
    """Takes the RED `ignore` off the tests of these OPEN rows and closes the rows. Changes nothing if one of them cannot be closed."""
    path = _ledger_of(root, ledger_path)
    opened = {entry.entry_id: entry for entry in parse_entries(path) if entry.status == "OPEN"}
    wrong = [f"{entry_id} is told {count} times" for entry_id, count in Counter(ids).items() if count > 1]
    wrong += [f"{entry_id} is no OPEN row" for entry_id in ids if entry_id not in opened]
    scan, files = scan_tests(root).red(), {}
    due = [(entry, scan.get((entry.path, entry.test))) for entry in map(opened.get, ids) if entry is not None]
    for entry, ignore in due:
        if ignore is None:
            wrong.append(f"{entry.entry_id}: {entry.test} has no RED `ignore`: run `sync` first")
        elif (mark := _MARK_RE.search(ignore.reason)) is not None and mark["id"] != entry.entry_id:
            wrong.append(f"{entry.entry_id}: {entry.test} has #[ignore] id {mark['id']}: run `sync` first")
    for entry, ignore in sorted((each for each in due if each[1] is not None), key=lambda each: each[1].line, reverse=True):  # from below, so that no line moves
        text = files[entry.path] if entry.path in files else (root / entry.path).read_text(encoding="utf-8")
        if (kept := rust_source.without_ignore(text, ignore.line)) is None:
            wrong.append(f"{entry.entry_id}: take the `ignore` at {entry.path}:{ignore.line} off by hand, for its attribute says more")
        else:
            files[entry.path] = kept
    if wrong:
        raise ValueError("\n".join(wrong))
    rows = _synced_rows(root, path, overrides=files)
    for file, text in files.items():
        (root / file).write_text(text, encoding="utf-8")
    _write(path, rows)
    return rows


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
    sub.add_parser("sync", help="write the ledger as the sources have it")
    take_off = sub.add_parser("unignore", help="take the RED `ignore` off the tests of these OPEN rows and close them, all or none")
    take_off.add_argument("--ids-file", type=Path, required=True, metavar="FILE", help="an id on each line")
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
    if options.command in ("sync", "unignore"):
        try:
            if options.command == "unignore":
                rows = unignore(options.ids_file.read_text(encoding="utf-8").split(), root, ledger)
            else:
                rows = sync_ledger(root, ledger)
        except (OSError, ValueError) as error:
            print("\n".join(f"red-ledger: {line}" for line in str(error).splitlines()), file=sys.stderr)
            return 1
        print(format_stats(rows))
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
