"""What Rust sources declare: the files a target is compiled from, and the tests in them as libtest names them.

The one reader of Rust for tools/scenario_index.py, tools/red_ledger.py and tools/gate_targets.py. It reads text: it expands no macro
and evaluates no `cfg`, so tools/run_scenarios.py compares what it finds with what the compiled scenarios list. An `ignore` that it can
give to no test is kept apart in `Source.stray_ignores`, for a caller that must not miss one.
"""

from __future__ import annotations

from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
import posixpath
import re

# What may hold any of the words below and declares nothing. A block comment is only opened here, for they nest.
_OPAQUE_RE = re.compile(
    r"""
    (?P<comment>//[^\n]*|/\*)
  | \b[bc]?r(?P<hashes>\#*)".*?"(?P=hashes) | "(?:\\.|[^"\\])*" | '(?:\\u\{\w+\}|\\x..|\\.|[^'\\])'
    """,
    re.VERBOSE | re.DOTALL,
)
_COMMENT_MARK_RE = re.compile(r"/\*|\*/")
_NOT_A_LINE_END_RE = re.compile(r"[^\n]")
_DECLARED_RE = re.compile(
    r"""
    \#\s*(?P<inner>!?)\s*(?P<attribute>\[)
  | \bmod\s+(?P<module>\w+)\s*(?P<opens>[;{])
  | \bfn\s+(?P<function>\w+)
  | \b(?:const|static)\s+(?:mut\s+)?(?P<constant>[A-Z][A-Z0-9_]*)\b
  | (?P<mark>[{};])
    """,
    re.VERBOSE,
)
_CLOSES_RE = {"{": re.compile(r"[{}]"), "[": re.compile(r"[\[\]]"), "(": re.compile(r"[()]")}
# What may stand between the last item and a constant. Elsewhere `const` and `static` belong to a parameter, a pointer or a lifetime.
_BEFORE_CONSTANT_RE = re.compile(r"\s*(?:pub\s*(?:\([^)]*\)\s*)?)?(?:(?:default|safe|unsafe)\s+)?")
_END_OR_BRACKET_RE = re.compile(r"[;{}()\[\]]")
_COMMA_OR_OPEN_RE = re.compile(r"[,{(\[]")
_CFG_ATTR_RE = re.compile(r"\s*cfg_attr\s*(?=\()")
_TEST_RE = re.compile(r"\s*(?:\w+\s*::\s*)*test\s*(?:\(|$)")
_IGNORE_RE = re.compile(r"\s*ignore\s*(?:=|\(|$)")
_PATH_RE = re.compile(r"\s*path\s*=")
_LITERAL_RE = re.compile(r'\s*(?:r(?P<hashes>#*)"(?P<raw>.*)"(?P=hashes)|"(?P<plain>.*)")[\s)]*', re.DOTALL)
_RED_RE = re.compile(r"\bred:", re.IGNORECASE)


@dataclass(frozen=True)
class Ignore:
    """An `ignore` attribute, or one that a `cfg_attr` adds under whatever condition."""

    line: int  # where its attribute begins
    reason: str

    @property
    def is_red(self) -> bool:
        """Whether it marks a test that is known to fail: `red: why`, in any case, after any word."""
        return _RED_RE.search(self.reason) is not None


@dataclass(frozen=True)
class Test:
    name: str
    within: tuple[str, ...]  # the inline modules around it
    line: int
    ignore: Ignore | None
    body: str  # from its name on, without comments

    def path_in(self, module: str) -> str:
        """How libtest names it, in a file that is this module."""
        return "::".join(filter(None, (module, *self.within, self.name)))


@dataclass(frozen=True)
class Item:
    """A function that is no test, or a constant."""

    name: str
    body: str


@dataclass(frozen=True)
class Child:
    """A module that lies in another file."""

    name: str
    within: tuple[str, ...]
    path: str  # of its `#[path]`


@dataclass
class Source:
    """What one file declares."""

    tests: list[Test] = field(default_factory=list)
    items: list[Item] = field(default_factory=list)
    children: list[Child] = field(default_factory=list)
    stray_ignores: list[Ignore] = field(default_factory=list)

    @property
    def ignores(self) -> list[Ignore]:
        return [*(test.ignore for test in self.tests if test.ignore), *self.stray_ignores]


def _comment_end(text: str, position: int) -> int:
    depth = 1
    for mark in _COMMENT_MARK_RE.finditer(text, position):
        depth += 1 if mark[0] == "/*" else -1
        if depth == 0:
            return mark.end()
    return len(text)


def mask(text: str) -> tuple[str, str]:
    """The text without its comments, and the same without its strings and characters. Both keep every offset and line."""
    spoken: list[str] = []
    code: list[str] = []
    position = 0
    while found := _OPAQUE_RE.search(text, position):
        start, end = found.span()
        if found[0] == "/*":
            end = _comment_end(text, end)
        between, token = text[position:start], text[start:end]
        blank = _NOT_A_LINE_END_RE.sub(" ", token)
        spoken += (between, blank if found["comment"] else token)
        code += (between, blank)
        position = end
    return "".join((*spoken, text[position:])), "".join((*code, text[position:]))


def _closing(code: str, start: int) -> int:
    """Where the bracket closes that opens at `start`; the end of the text if it never does."""
    depth = 0
    for found in _CLOSES_RE[code[start]].finditer(code, start):
        depth += 1 if found[0] == code[start] else -1
        if depth == 0:
            return found.start()
    return len(code)


def _item_end(code: str, position: int, *, is_function: bool) -> int:
    """The end of a function's body, or of the `;` of an item without one. Neither lies in brackets: `[T; N]` ends nothing. And no item
    goes on after the bracket that it lies in."""
    while found := _END_OR_BRACKET_RE.search(code, position):
        if found[0] == ";":
            return found.end()
        if found[0] in "})]":
            return found.start()
        position = _closing(code, found.start()) + 1
        if is_function and found[0] == "{":
            return min(position, len(code))
    return len(code)


def _arguments(code: str, start: int) -> Iterator[slice]:
    """Where each argument of a list lies whose bracket opens at `start`."""
    end = _closing(code, start)
    begins = position = start + 1
    while (found := _COMMA_OR_OPEN_RE.search(code, position, end)) is not None:
        if found[0] == ",":
            yield slice(begins, found.start())
            begins = position = found.end()
        else:
            position = _closing(code, found.start()) + 1
    yield slice(begins, end)


@dataclass(frozen=True)
class _Attribute:
    line: int
    spoken: str  # what is in its brackets
    code: str  # the same without what its strings say

    def added(self) -> Iterator[_Attribute]:
        """Itself, or all that a `cfg_attr` adds if its condition holds."""
        left = [self]
        while left:
            attribute = left.pop()
            if (conditional := _CFG_ATTR_RE.match(attribute.code)) is None:
                yield attribute
                continue
            _condition, *rest = _arguments(attribute.code, conditional.end())
            left += (_Attribute(self.line, attribute.spoken[place], attribute.code[place]) for place in rest)

    def literal(self, after: re.Match[str]) -> str:
        """What the string says that follows, or else all that does. No escape is told but those of quotes and backslashes."""
        rest = self.spoken[after.end():]
        if (found := _LITERAL_RE.fullmatch(rest)) is None:
            return rest.strip()
        if found["raw"] is not None:
            return found["raw"]
        return re.sub(r"\\(.)", lambda escape: escape[1] if escape[1] in "\"'\\" else " ", found["plain"], flags=re.DOTALL)


def _ignores_of(attributes: list[_Attribute]) -> list[Ignore]:
    return [Ignore(each.line, each.literal(found)) for attribute in attributes for each in attribute.added() if (found := _IGNORE_RE.match(each.code))]


def parse(text: str) -> Source:
    """What a source declares at its top and in its inline modules."""
    spoken, code = mask(text)
    source = Source()
    inline: list[tuple[str, int]] = []  # the modules that are open, each with the depth it opened at
    pending: list[_Attribute] = []  # the attributes of what comes next
    depth = position = 0
    begins = 0  # where the next item does, with its attributes
    line, counted = 1, 0
    while found := _DECLARED_RE.search(code, position):
        line, counted = line + code.count("\n", counted, found.start()), found.start()
        position = found.end()
        within = tuple(name for name, _ in inline)
        if found["attribute"]:
            end = _closing(code, position - 1)
            if not found["inner"]:
                pending.append(_Attribute(line, spoken[position:end], code[position:end]))
            if not code[begins:found.start()].strip():
                begins = end + 1
            position = end
            continue
        if found["constant"] and not _BEFORE_CONSTANT_RE.fullmatch(code, begins, found.start()):
            continue
        if name := found["function"]:
            begins = position = _item_end(code, position, is_function=True)
            ignores, body = _ignores_of(pending), spoken[found.end():position]
            if any(_TEST_RE.match(each.code) for attribute in pending for each in attribute.added()):
                # Of several reasons the red one counts: each holds under a condition that is not known here.
                source.tests.append(Test(name, within, line, next((each for each in ignores if each.is_red), ignores[0] if ignores else None), body))
            else:
                source.stray_ignores += ignores
                source.items.append(Item(name, body))
            pending.clear()
            continue
        source.stray_ignores += _ignores_of(pending)
        if name := found["module"]:
            if found["opens"] == "{":
                inline.append((name, depth))
                depth += 1
            else:
                paths = [each.literal(named) for attribute in pending for each in attribute.added() if (named := _PATH_RE.match(each.code))]
                source.children.append(Child(name, within, paths[0] if paths else ""))
        elif name := found["constant"]:
            position = _item_end(code, position, is_function=False)
            source.items.append(Item(name, spoken[found.end():position]))
        elif found["mark"] == "{":
            depth += 1
        elif found["mark"] == "}":
            depth = max(0, depth - 1)
            if inline and inline[-1][1] == depth:
                inline.pop()
        begins = position
        pending.clear()
    source.stray_ignores += _ignores_of(pending)
    return source


def without_ignore(text: str, line: int) -> str | None:
    """A source without the `#[ignore ...]` that begins on this line, and without the line if nothing else is on it. None if no
    attribute begins there that says just that: a `cfg_attr` may add more."""
    if line < 1:
        return None
    _, code = mask(text)
    lines = code.splitlines(keepends=True)
    if line > len(lines):
        return None
    start = sum(len(each) for each in lines[:line - 1])
    if (found := re.compile(r"[ \t]*\#\s*\[").match(code, start)) is None or _IGNORE_RE.match(code, found.end()) is None:
        return None
    end = _closing(code, found.end() - 1) + 1
    if (blank := re.compile(r"[ \t]*\n").match(text, end)) is not None:
        end = blank.end()
    return text[:start] + text[end:]


def read(root: Path, file: str) -> Source | None:
    """What a file of the checkout declares, or none if there is no such file."""
    path = root / file
    return parse(path.read_text(encoding="utf-8", errors="replace")) if path.is_file() else None


def files_of(root: Path, entry: str, reader: Callable[[str], Source | None] | None = None) -> list[tuple[str, str, Source]]:
    """The files that the target with this root is compiled from, found as the compiler does, whatever they are named: each with the
    module that it is, which is empty for the root. A file that two modules take counts for both. `reader` may keep what it read."""
    reader = reader or (lambda file: read(root, file))
    found: list[tuple[str, str, Source]] = []
    left: list[tuple[str, str, bool, tuple[str, ...]]] = [(entry, "", True, ())]
    while left:
        file, module, is_directory, above = left.pop()  # whether its modules lie beside it, and not in a directory of its name
        source = None if file in above else reader(file)
        if source is None:
            continue
        found.append((file, module, source))
        here = PurePosixPath(file).parent
        for child in reversed(source.children):
            within = (here if is_directory else here / PurePosixPath(file).stem).joinpath(*child.within)
            path_in = within if child.within else here
            places = [(path_in / child.path, True)] if child.path else [(within / f"{child.name}.rs", False), (within / child.name / "mod.rs", True)]
            name = "::".join(filter(None, (module, *child.within, child.name)))
            left += ((posixpath.normpath(place), name, directory, (*above, file)) for place, directory in places)
    return found


def target_roots(root: Path, crate: str) -> list[str]:
    """The roots of the targets that cargo finds in the directory of a crate by their place."""
    places = ("src/lib.rs", "src/main.rs", "src/bin/*.rs", "src/bin/*/main.rs", *(f"{kind}/{name}" for kind in ("tests", "examples", "benches") for name in ("*.rs", "*/main.rs")))
    return sorted(path.relative_to(root).as_posix() for place in places for path in (root / crate).glob(place))
