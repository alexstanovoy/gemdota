#!/usr/bin/env python3
"""Reject tests whose result depends on how fast the machine runs them.

A busy machine stalls any thread for seconds, so a test may not sleep, compare elapsed time, or give something a short
while to happen. It waits for the event itself, or moves a clock of its own (`HostTime`). A wait that could hang is bounded by
`hang_guard()` (`gemdota2_scratch`), which only ends a deadlock.

Rust test code is a `tests/` directory, a `tests.rs` or `*_tests.rs` file, the test kit, and what `#[cfg(test)]` or
`#[test]` marks. Python test code is `test_*.py`. The rules:

  sleep           `thread::sleep` or `time.sleep`
  bounded-wait    `recv_timeout` and its like with a limit that is not the hang guard
  clock-read      `Instant::now()`, but for a deadline of one hang guard, and Python's clocks alike
  elapsed         `.elapsed()` compared with something
  short-timeout   a Python `timeout`, by name or by place, between 0 and 600 seconds: what it bounds may be a compiler on a busy
                  machine

A test that must break a rule is listed in `wall_clock_escapes.json` with the reason its result holds on any machine, and with
the `count` of the places in it that do, if there is more than one. The file's `cap` is the number of all these places and
never rises above the cap of the main branch.
"""

import argparse
import ast
from bisect import bisect_right
from collections import Counter
from dataclasses import dataclass
import json
import operator
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ESCAPES = Path("tools/wall_clock_escapes.json")
TEST_KIT = ("crates", "gemdota2_testkit")
SHORTEST_GUARD_SECONDS = 60
SHORTEST_PYTHON_GUARD_SECONDS = 600
MIN_REASON_LENGTH = 40

NOT_CODE = re.compile(
    r"//[^\n]*|/\*"
    r'|(?<![A-Za-z0-9_])[bc]?r(?P<hashes>#*)"'
    r'|(?:(?<![A-Za-z0-9_])[bc])?"(?:\\[\s\S]|[^"\\])*"'
    r"|(?:(?<![A-Za-z0-9_])b)?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\\n])'"
)
TEST_ATTRIBUTE = re.compile(r"#(?P<inner>!?)\s*\[\s*(?:cfg\s*\((?P<cfg>[^\]]*)\)|(?:\w+\s*::\s*)*test\b[^\]]*)\s*\]")
ATTRIBUTE = re.compile(r"(?:\s*#\[(?:[^\[\]]|\[[^\]]*\])*\])*\s*")
ITEM = re.compile(r"(?:pub|fn|mod|impl|struct|enum|union|trait|use|const|static|type|unsafe|async|extern|macro_rules)\b")
MARKS = re.compile(r"[;{(\[)}\]]")
MARKS_OF_A_PART = re.compile(r"[;,{(\[)}\]]")
TIMING = re.compile(r"sleep|timeout|Instant|SystemTime|elapsed")
FUNCTION = re.compile(r"\bfn\s+(?P<name>\w+)")
GUARD_CALL = re.compile(r"(?:\w+::)*hang_guard\(\)")
CONSTANT = re.compile(r"\bconst\s+(?P<name>\w+)\s*:\s*(?:\w+::)*Duration\s*=\s*(?P<value>[^;]+);")
THREAD_IMPORT = re.compile(r"\buse\s+std\s*::[^;]*;")
THREAD_NAME = re.compile(r"\b(?P<name>thread|sleep|sleep_until)\b(?!\s*::)(?:\s+as\s+(?P<alias>\w+))?")
# The clock of the host, and not the simulated one that the engine calls by the same name.
HOST_CLOCK = re.compile(r"\b(?:time\s*::\s*(?:\w+\s*::\s*)*|time\s*::\s*\{[^}]*)(?:Instant|SystemTime)\b")
CALL = re.compile(r"(?P<path>(?:\b\w+\s*::\s*)*|\.\s*)\b(?P<name>\w+)\s*\(")
BOUNDED_WAITS = {
    "recv_timeout", "wait_timeout", "wait_timeout_while", "wait_timeout_ms", "park_timeout", "connect_timeout",
    "set_read_timeout", "set_write_timeout",
}
PYTHON_CLOCKS = {"monotonic", "monotonic_ns", "perf_counter", "perf_counter_ns", "time", "time_ns"}
# Where the timeout is in calls that take it without its name.
PYTHON_WAITS = {"wait": 0, "join": 0, "result": 0, "settimeout": 0, "wait_for": 1, "communicate": 1, "acquire": 1, "select": 3}
PYTHON_OPERATORS = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul, ast.Div: operator.truediv}


@dataclass(frozen=True, order=True)
class Finding:
    file: str
    line: int
    symbol: str
    rule: str
    text: str
    column: int = 0  # tells two on one line apart

    def __str__(self) -> str:
        return f"{self.file}:{self.line}: [{self.rule}] in `{self.symbol}`: {self.text}"


def code_alone(text: str) -> str:
    """Rust with a space for every character of its comments, strings and character literals: each line stays where it is."""
    out, position = [], 0
    while found := NOT_CODE.search(text, position):
        start, end = found.span()
        if found.group() == "/*":
            depth = 1
            while depth and (mark := re.compile(r"/\*|\*/").search(text, end)):
                depth += 1 if mark.group() == "/*" else -1
                end = mark.end()
            end = len(text) if depth else end
        elif found["hashes"] is not None:
            closer = '"' + found["hashes"]
            closed = text.find(closer, end)
            end = len(text) if closed < 0 else closed + len(closer)
        out += [text[position:start], re.sub(r"[^\n]", " ", text[start:end])]
        position = end
    return "".join([*out, text[position:]])


def closing(text: str, start: int) -> int:
    """The offset just past the bracket that closes the one at `start`."""
    pairs = {"(": ")", "{": "}", "[": "]"}
    opener, closer, depth = text[start], pairs[text[start]], 0
    for mark in re.compile(re.escape(opener) + "|" + re.escape(closer)).finditer(text, start):
        depth += 1 if mark.group() == opener else -1
        if depth == 0:
            return mark.end()
    return len(text)


def end_of(text: str, position: int, marks: re.Pattern) -> int:
    """Where what starts at `position` ends: past the braces of its body, or at the first other mark outside of brackets."""
    while mark := marks.search(text, position):
        if mark.group() not in "({[":
            return mark.start() if mark.group() in ")}]" else mark.end()
        position = closing(text, mark.start())
        if mark.group() == "{":
            return position
    return len(text)


def scope_around(text: str, position: int) -> tuple[int, int]:
    """The innermost braces around `position`, or all of the file."""
    opened = []
    for mark in re.compile(r"[{}]").finditer(text, 0, position):
        if mark.group() == "{":
            opened.append(mark.start())
        elif opened:
            opened.pop()
    return (opened[-1], closing(text, opened[-1])) if opened else (0, len(text))


def item_end(text: str, start: int) -> int:
    """The end of what an attribute that ends at `start` marks: an item, or a part of one, which a comma ends too."""
    position = ATTRIBUTE.match(text, start).end()
    return end_of(text, position, MARKS if ITEM.match(text, position) else MARKS_OF_A_PART)


def is_test_file(relative: Path) -> bool:
    return "tests" in relative.parts[:-1] or relative.stem == "tests" or relative.stem.endswith("_tests") or relative.parts[:2] == TEST_KIT


class RustSource:
    """One Rust file: its code without comments and strings, its functions and which of it is test code."""

    def __init__(self, relative: Path, text: str):
        self.file = relative.as_posix()
        self.lines = text.splitlines()
        timed = bool(TIMING.search(text))
        self.code = code_alone(text) if timed or "Duration" in text else ""
        self.constants = {found["name"]: found["value"].strip() for found in CONSTANT.finditer(self.code)}
        self.spans = []
        if not timed:
            return
        self.newlines = [at for at, char in enumerate(self.code) if char == "\n"]
        self.functions = [(found.start(), end_of(self.code, found.end(), MARKS), found["name"]) for found in FUNCTION.finditer(self.code)]
        imported = [found for used in THREAD_IMPORT.finditer(self.code) for found in THREAD_NAME.finditer(used.group())]
        self.sleeps = {found["alias"] or found["name"] for found in imported if found["name"] != "thread"}
        self.threads = {"thread"} | {found["alias"] for found in imported if found["name"] == "thread" and found["alias"]}
        self.reads_host_clock = bool(HOST_CLOCK.search(self.code))
        self.spans = [(0, len(self.code))] if is_test_file(relative) else list(self.marked_spans())

    def marked_spans(self):
        for found in TEST_ATTRIBUTE.finditer(self.code):
            condition = found["cfg"]
            if condition is not None and (not re.search(r"\btest\b", condition) or re.search(r"\bnot\s*\(\s*test\b", condition)):
                continue
            yield scope_around(self.code, found.start()) if found["inner"] else (found.start(), item_end(self.code, found.end()))

    def line(self, offset: int) -> int:
        return bisect_right(self.newlines, offset - 1) + 1

    def enclosing(self, offset: int) -> tuple[int, int, str]:
        around = [function for function in self.functions if function[0] <= offset < function[1]]
        return max(around, default=(0, len(self.code), "(file)"))


class RustTests:
    """The test code of every crate, scanned together: a constant may live in another file of its crate."""

    def __init__(self, sources: dict[Path, str]):
        self.sources = {path: RustSource(path, text) for path, text in sources.items()}

    def is_guard(self, path: Path, expression: str) -> bool:
        seen = set()
        while True:
            expression = re.sub(r"\s+", "", expression)
            wrapped = re.fullmatch(r"Some\((.*)\)", expression)
            expression = wrapped[1] if wrapped else expression
            if expression == "None" or GUARD_CALL.fullmatch(expression):
                return True
            name = expression.rsplit("::", 1)[-1]
            if not re.fullmatch(r"[A-Z][A-Z0-9_]*", name) or name in seen:
                return False
            seen.add(name)
            values = self.definitions(path, name)
            if len(values) != 1:
                return False
            expression = values.pop()

    def definitions(self, path: Path, name: str) -> set[str]:
        own = self.sources[path].constants
        if name in own:
            return {own[name]}
        crate = path.parts[:2]
        return {source.constants[name] for other, source in self.sources.items() if other.parts[:2] == crate and name in source.constants}

    def findings(self) -> list[Finding]:
        found = set()
        for path, source in self.sources.items():
            for start, end in source.spans:
                found.update(self.calls(path, source, start, end))
        return sorted(found)

    def calls(self, path: Path, source: RustSource, start: int, end: int):
        for call in CALL.finditer(source.code, start, end):
            if re.search(r"\bfn\s+$", source.code[max(0, call.start() - 8):call.start("name")]):
                continue
            opening = call.end() - 1
            after = closing(source.code, opening)
            rule = self.broken_rule(path, source, call, source.code[opening + 1:after - 1], after)
            if rule:
                line = source.line(call.start("name"))
                symbol = source.enclosing(call.start("name"))[2]
                yield Finding(source.file, line, symbol, rule, source.lines[line - 1].strip(), call.start("name"))

    def broken_rule(self, path: Path, source: RustSource, call: re.Match, arguments: str, after: int) -> str | None:
        name, qualifier = call["name"], re.sub(r"\s+", "", call["path"])
        at = call.start("name")
        method = qualifier.endswith(".") or source.code[:at].rstrip().endswith(".")
        module = qualifier.removesuffix("::").rsplit("::", 1)[-1]
        if not method and (name in source.sleeps if not qualifier else name in ("sleep", "sleep_until") and module in source.threads):
            return "sleep"
        if name in BOUNDED_WAITS:
            return None if any(self.is_guard(path, limit) for limit in split_arguments(arguments)) else "bounded-wait"
        if name == "now" and qualifier.endswith(("Instant::", "SystemTime::")):
            reads = source.reads_host_clock or HOST_CLOCK.search(qualifier)
            return "clock-read" if reads and not self.is_guard_deadline(path, source, at, after) else None
        if name == "elapsed" and method:
            compared = re.match(r"\s*(?:[<>]=?|\.(?:cmp|partial_cmp|lt|le|gt|ge)\b)", source.code[after:after + 40])
            return "elapsed" if compared and source.reads_host_clock else None
        return None

    def is_guard_deadline(self, path: Path, source: RustSource, at: int, after: int) -> bool:
        """`Instant::now() + GUARD`, or a comparison of `Instant::now()` with a deadline that is one."""
        rest = source.code[after:after + 200]
        added = re.match(r"\s*\+\s*([\w:]+(?:\(\))?)", rest)
        if added:
            return self.is_guard(path, added[1])
        compared = re.match(r"\s*[<>]=?\s*(\w+)\b", rest)
        if not compared:
            return False
        start, end, _ = source.enclosing(at)
        deadline = re.compile(rf"\blet\s+{compared[1]}\s*=\s*(?:\w+::)*Instant::now\(\)\s*\+\s*([\w:]+(?:\(\))?)\s*;")
        set_to = deadline.search(source.code, start, end)
        return bool(set_to) and self.is_guard(path, set_to[1])


def split_arguments(text: str) -> list[str]:
    parts, depth, last = [], 0, 0
    for at, char in enumerate(text):
        depth += (char in "([{") - (char in ")]}")
        if char == "," and depth == 0:
            parts.append(text[last:at])
            last = at + 1
    return [part for part in (*parts, text[last:]) if part.strip()]


class PythonTests(ast.NodeVisitor):
    """The timing calls of one Python test file."""

    def __init__(self, relative: Path, text: str):
        self.file = relative.as_posix()
        self.lines = text.splitlines()
        self.scope: list[str] = []
        self.found: set[Finding] = set()
        self.guards: set[int] = set()
        tree = ast.parse(text)
        self.constants: dict[str, float | None] = {}
        for node in tree.body:
            if isinstance(node, ast.Assign):
                self.constants |= {target.id: self.number(node.value) for target in node.targets if isinstance(target, ast.Name)}
        imports = [node for node in ast.walk(tree) if isinstance(node, (ast.Import, ast.ImportFrom))]
        self.time_modules = {alias.asname or "time" for node in imports if isinstance(node, ast.Import) for alias in node.names if alias.name == "time"}
        # What a name that was imported alone is called at home.
        self.imported = {
            alias.asname or alias.name: (node.module, alias.name) for node in imports if isinstance(node, ast.ImportFrom) for alias in node.names
        }
        self.visit(tree)

    def visit_scope(self, node):
        self.scope.append(node.name)
        self.generic_visit(node)
        self.scope.pop()

    visit_FunctionDef = visit_AsyncFunctionDef = visit_ClassDef = visit_scope

    def number(self, node: ast.expr) -> float | None:
        if isinstance(node, ast.BinOp) and type(node.op) in PYTHON_OPERATORS:
            left, right = self.number(node.left), self.number(node.right)
            divides_by_zero = isinstance(node.op, ast.Div) and right == 0
            return None if left is None or right is None or divides_by_zero else PYTHON_OPERATORS[type(node.op)](left, right)
        value = self.constants.get(node.id) if isinstance(node, ast.Name) else getattr(node, "value", None)
        return value if isinstance(value, (int, float)) and not isinstance(value, bool) else None

    def visit_BinOp(self, node: ast.BinOp):
        limit = self.number(node.right)
        if isinstance(node.op, ast.Add) and limit is not None and limit >= SHORTEST_PYTHON_GUARD_SECONDS:
            self.guards.add(id(node.left))
        self.generic_visit(node)

    def visit_Compare(self, node: ast.Compare):
        # What a clock is compared with is a deadline, which is judged where it is set.
        if all(isinstance(side, (ast.Name, ast.Call)) for side in (node.left, *node.comparators)):
            self.guards.update(id(side) for side in (node.left, *node.comparators))
        self.generic_visit(node)

    def visit_Call(self, node: ast.Call):
        function = node.func
        if isinstance(function, ast.Attribute):
            name, module = function.attr, getattr(function.value, "id", None)
            timed = module in self.time_modules
        else:
            module, name = self.imported.get(getattr(function, "id", ""), (None, ""))
            timed = module == "time"
        if timed and name == "sleep":
            self.report(node, "sleep")
        elif timed and name in PYTHON_CLOCKS and id(node) not in self.guards:
            self.report(node, "clock-read")
        limits = [keyword.value for keyword in node.keywords if keyword.arg and re.search(r"(?:^|_)timeout$", keyword.arg)]
        if name in PYTHON_WAITS and not any(isinstance(argument, ast.Starred) for argument in node.args):
            limits += node.args[PYTHON_WAITS[name]:][:1]
        for given in limits:
            limit = self.number(given)
            if limit is not None and 0 < limit < SHORTEST_PYTHON_GUARD_SECONDS:
                self.report(given, "short-timeout")
        self.generic_visit(node)

    def report(self, node: ast.expr, rule: str):
        symbol = self.scope[-1] if self.scope else "(file)"
        self.found.add(Finding(self.file, node.lineno, symbol, rule, self.lines[node.lineno - 1].strip(), node.col_offset))


def tracked(root: Path) -> list[Path]:
    """The files git knows or would add: never a build directory's."""
    listed = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "*.rs", "*.py"],
                            cwd=root, check=True, capture_output=True, text=True).stdout
    return sorted({Path(name) for name in listed.split("\0") if name and (root / name).is_file()})


def scan(root: Path, files: list[Path]) -> list[Finding]:
    found = RustTests({path: (root / path).read_text() for path in files if path.suffix == ".rs"}).findings()
    for path in files:
        if path.name.startswith("test_") and path.suffix == ".py":
            found.extend(PythonTests(path, (root / path).read_text()).found)
    return sorted(found)


def main_branch_cap(root: Path) -> int | None:
    """The cap where this branch left the main one, or none before the file came."""
    for branch in ("origin/main", "main"):
        base = subprocess.run(["git", "merge-base", "HEAD", branch], cwd=root, capture_output=True, text=True)
        if base.returncode == 0:
            shown = subprocess.run(["git", "show", f"{base.stdout.strip()}:{ESCAPES}"], cwd=root, capture_output=True, text=True)
            return json.loads(shown.stdout)["cap"] if shown.returncode == 0 else None
    return None


def judge(findings: list[Finding], ledger: dict, earlier_cap: int | None) -> list[str]:
    """What is wrong: findings no escape covers, escapes that are vague, stale, doubled or for fewer places than there are, and a
    cap that is not theirs."""
    problems, covered = [], {}
    found = Counter((finding.file, finding.symbol, finding.rule) for finding in findings)
    for escape in ledger["escapes"]:
        key = (escape["file"], escape["symbol"], escape["rule"])
        if key in covered:
            problems.append(f"{ESCAPES}: {key} is listed twice")
        if len(escape["reason"].strip()) < MIN_REASON_LENGTH:
            problems.append(f"{ESCAPES}: {key} does not say why its result holds on any machine")
        covered[key] = escape.get("count", 1)
    problems += [str(finding) for finding in findings if found[key := (finding.file, finding.symbol, finding.rule)] > covered.get(key, 0)]
    for key, count in covered.items():
        if not found[key]:
            problems.append(f"{ESCAPES}: {key} matches nothing: remove it and lower the cap")
        elif found[key] < count:
            problems.append(f"{ESCAPES}: {key} matches {found[key]} and not {count}: lower its count and the cap")
        elif found[key] > count:
            problems.append(f"{ESCAPES}: {key} excuses {count} of the {found[key]} places above")
    places = sum(covered.values())
    if ledger["cap"] != places:
        problems.append(f"{ESCAPES}: the cap is {ledger['cap']} for {places} places: they must be equal")
    if earlier_cap is not None and ledger["cap"] > earlier_cap:
        problems.append(f"{ESCAPES}: the cap rose from {earlier_cap} to {ledger['cap']}: it may only fall")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Reject tests whose result depends on the wall clock.")
    parser.add_argument("--root", type=Path, default=ROOT)
    root = parser.parse_args(argv).root
    findings = scan(root, tracked(root))
    problems = judge(findings, json.loads((root / ESCAPES).read_text()), main_branch_cap(root))
    if problems:
        print("\n".join(problems), file=sys.stderr)
        print(f"no_wall_clock_tests: {len(problems)} problems. Wait for the event, move a clock of the test's own, or bound a wait with "
              "hang_guard() (see tools/no_wall_clock_tests.py)", file=sys.stderr)
        return 1
    print(f"no_wall_clock_tests: ok ({len(findings)} escaped)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
