"""The few tests that `tools/gate pregate` runs for a change: the ones that say soonest whether it works.

What a changed file calls for:
  - a source of a crate, or anything else its library is built of: all unit tests of the crate (its binaries', for a file of those);
  - a file of an integration test with tests in it: those tests, and not those in the modules below it that are files as well;
  - a file without: the tests in the modules below it, or else, for a helper or the root, the whole test target. Another changed
    file of the target that has tests stands for them;
  - none of the scenarios in a browser. What all of the scenarios or of what cooks packs build on calls for none: that takes minutes;
  - a tool in Python: tools/test_NAME.py, or where there is none the tests that import it.
A changed file that calls for no test is named, with the reason. All of it is a part of what `tools/gate standard` runs whole, so a
pass of it stands for nothing there. Only the tests of the tools are steps of their own, and those pass for every tier.
"""

from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
import functools
import hashlib
from pathlib import Path, PurePosixPath
import posixpath
import re

import gate_rules
import gate_scope
from gate_scope import Crate, Scope
import gate_steps
from gate_steps import Module, Wanted

MANIFEST = re.compile(r"(?:.*/)?Cargo\.(?:toml|lock)|deny\.toml")
SCENARIOS = f"{gate_steps.END_TO_END}/test:{gate_steps.SCENARIOS}"
MINUTES = frozenset({f"{gate_steps.COOKER}/test:cooker"})  # it cooks whole packs, in every module
NO_TEST = "it has no test of its own"


@dataclass
class Choice:
    """The tests that a change calls for."""

    files: frozenset[str]
    wanted: dict[str, set[Module]] = field(default_factory=dict)  # by the test binary, its modules: none for all of it
    exact_tests: dict[str, set[str]] = field(default_factory=dict)  # by the test binary, exact scenario/test paths
    scripts: set[str] = field(default_factory=set)  # the steps of the tools' own tests
    reasons: dict[str, list[str]] = field(default_factory=dict)  # by the test binary or the script
    later: dict[str, str] = field(default_factory=dict)  # the changed files that call for none, and why
    rule_plan: gate_rules.SelectionPlan | None = None

    @property
    def changes_a_manifest(self) -> bool:
        return any(MANIFEST.fullmatch(file) for file in self.files)

    def tests(self) -> tuple[Wanted, ...]:
        binaries = sorted(self.wanted.keys() | self.exact_tests.keys())
        result: list[Wanted] = []
        for binary in binaries:
            if binary in self.wanted and not self.wanted[binary]:
                result.append(Wanted(binary))
            else:
                modules = tuple(sorted(self.wanted.get(binary, ())))
                exact = tuple(sorted(self.exact_tests.get(binary, ())))
                result.append(Wanted(binary, modules, exact))
        return tuple(result)

    def told(self, *, detailed: bool = False) -> list[str]:
        """A line for each test binary and script, with its modules/scenarios and why, and for each file left to other tiers."""
        lines = []
        for what, reasons in self.reasons.items():
            parts: list[str] = []
            if self.wanted.get(what):
                parts.append(", ".join(module.path for module in sorted(self.wanted[what])))
            if exact := self.exact_tests.get(what):
                mods = {f"{p.split('::')[0]}::{p.split('::')[1]}" if len(p.split("::")) >= 3 else p for p in exact}
                sel = f": {self.rule_plan.selector_label()}" if (self.rule_plan and self.rule_plan.has_selectors and what == SCENARIOS) else ""
                parts.append(f"{len(exact)} scenario{'' if len(exact) == 1 else 's'} across {len(mods)} module{'' if len(mods) == 1 else 's'}{sel}")
            detail = f" ({'; '.join(parts)})" if parts else ""
            shown_reasons = reasons if detailed else reasons[:3]
            more = "" if detailed or len(reasons) <= 3 else f"; and {len(reasons) - 3} more"
            lines.append(f"tests   {what}{detail}: {'; '.join(shown_reasons)}{more}")
        if detailed and self.rule_plan is not None:
            for match in self.rule_plan.matches:
                lines.append(f"rule    {match.path} -> {match.rule} ({match.selectors}): {match.reason}")
            for scenario in self.rule_plan.scenarios:
                lines.append(f"scene   {scenario}")
        return lines + [f"later   {file}: {why}" for file, why in self.later.items()]

    def because(self, what: str, reason: str) -> None:
        told = self.reasons.setdefault(what, [])
        if reason not in told:
            told.append(reason)

    def take(self, binary: str, reason: str, module: Module | None = None) -> None:
        """Adds the tests of a module, or all of a binary, which holds for its modules as well."""
        if module is None or self.wanted.get(binary) == set():
            self.wanted[binary] = set()
            self.exact_tests.pop(binary, None)
        else:
            self.wanted.setdefault(binary, set()).add(module)
        self.because(binary, reason)

    def take_tests(self, binary: str, reason: str, tests: Iterable[str]) -> None:
        """Adds exact tests of a binary (ignored when the whole binary is already selected)."""
        added = set(tests)
        if not added:
            return
        if self.wanted.get(binary) != set():
            self.exact_tests.setdefault(binary, set()).update(added)
        self.because(binary, reason)


def choose(files: Iterable[str], crates: tuple[Crate, ...], root: Path, *, base: str | None = None) -> Choice:
    """What these changed files call for."""
    choice = Choice(frozenset(files))
    trees = functools.cache(lambda crate, target: modules_of(crate, target, root))
    for file in sorted(choice.files):
        if file.endswith(".md"):
            continue
        crate = next((crate for crate in crates if gate_scope.is_in(file, crate)), None)
        if crate is None:
            chosen = of_a_tool(choice, file, root)
        elif (inside := PurePosixPath(file).relative_to(crate.directory)).parts[0] == "tests":
            chosen = of_an_integration_test(choice, file, crate, trees)
        else:
            chosen = inside.parts[0] not in ("benches", "examples") and of_a_source(choice, inside, crate)
        if not chosen:
            choice.later.setdefault(file, NO_TEST)

    plan = gate_rules.evaluate(choice.files, root, base=base)
    choice.rule_plan = plan
    crate_names = {crate.name for crate in crates}
    if plan.scenarios and gate_steps.END_TO_END in crate_names:
        for match in plan.matches:
            if match.selectors != "scripts":
                choice.later.pop(match.path, None)
        reasons = [f"{m.path} ({m.rule}: {m.selectors})" for m in plan.matches if m.selectors != "scripts"]
        for reason in reasons or [plan.selector_label()]:
            choice.take_tests(SCENARIOS, reason, plan.scenarios)
    for binary in plan.extra_binaries:
        crate_name = binary.split("/", 1)[0]
        if crate_name in crate_names:
            choice.take(binary, f"semantic rule for {crate_name}")
    available_scripts = {path.stem.replace("_", "-") for path in root.glob("tools/test_*.py")}
    for script in plan.extra_scripts:
        if script in available_scripts:
            choice.scripts.add(script)
            script_file = f"tools/{script.replace('-', '_')}.py"
            for match in plan.matches:
                if script in match.extra_scripts:
                    choice.later.pop(match.path, None)
                    choice.because(script_file, match.reason or f"tests {match.path}")
    return choice


def of_a_source(choice: Choice, inside: PurePosixPath, crate: Crate) -> bool:
    """The unit tests of a crate."""
    reason = f"the unit tests of {crate.name}, which changed"
    of_a_binary = inside.parts[:2] in (("src", "bin"), ("src", "main.rs"))
    if crate.has_library and not of_a_binary:
        choice.take(f"{crate.name}/lib:{crate.name}", reason)
        return True
    for name in crate.bin_targets:
        choice.take(f"{crate.name}/bin:{name}", reason)
    return bool(crate.bin_targets)


def of_an_integration_test(choice: Choice, file: str, crate: Crate, trees: Callable[[Crate, str], dict[str, Source]]) -> bool:
    """The tests in a file of an integration test, or else those that build on it."""
    holding = [target for target in crate.test_targets if file in trees(crate, target)]
    if not holding:  # what the tests read, or a source that is gone: of the target that its directory is named after, if one is
        holding = [target for target in crate.test_targets if target in PurePosixPath(file).parts] or [*crate.test_targets]
    for target in holding:
        of_a_module(choice, file, f"{crate.name}/test:{target}", trees(crate, target))
    return bool(holding)


def of_a_module(choice: Choice, file: str, binary: str, tree: dict[str, Source]) -> None:
    """The tests in a file of this binary, or else those in the modules below it, or else all of the binary."""
    own = tree.get(file, Source(""))
    below = [other for other in tree.values() if own.module and other.module.startswith(f"{own.module}::")]
    if own.module and own.has_tests:
        choice.take(binary, f"in {file}", Module(own.module, tuple(sorted(other.module for other in below))))
        below = []
    elif not own.has_tests and any(tree[other].has_tests for other in choice.files & tree.keys() - {file}):
        choice.later[file] = "the tests in the other changed files stand for those that build on it"
        return
    elif any(other.has_tests for other in below) and binary not in MINUTES:
        choice.take(binary, f"below {file}", Module(own.module))
    elif binary in MINUTES or binary == SCENARIOS:
        choice.later[file] = f"all of {binary} build on it, which takes minutes"
        return
    else:
        choice.take(binary, f"all of them build on {file}")
    if binary == SCENARIOS and any(source.in_a_browser for source in (own, *below)):
        choice.later[file] = "its tests in a browser are for tools/gate extended"


# --- the modules of an integration test --------------------------------------------------------------------------------------


# What a source declares. Comments, strings and characters come first, for they may hold the same words and declare nothing.
DECLARED = re.compile(r"""
    //[^\n]* | /\*.*?\*/ | \bb?r(?P<hashes>\#*)".*?"(?P=hashes)
  | \#\[\s*path\s*=\s*"(?P<path>[^"]+)"\s*\]
  | "(?:\\.|[^"\\])*" | '(?:\\u\{\w+\}|\\x..|\\.|[^'\\])'
  | \#\[\s*(?P<test>(?:\w+::)*test)\b
  | \bmod\s+(?P<module>\w+)\s*(?P<opens>[;{])
  | (?P<brace>[{}])
""", re.VERBOSE | re.DOTALL)


@dataclass(frozen=True)
class Source:
    """A file of an integration test."""

    module: str  # as its tests name it: scenarios::clock; empty for the root
    has_tests: bool = False
    in_a_browser: bool = False  # whether some of them are


def modules_of(crate: Crate, target: str, root: Path) -> dict[str, Source]:
    """The files that a test target is compiled from, found from its root as the compiler does, whatever they are named."""
    top = f"{crate.directory}/tests"
    left = [(name, "", True) for name in (f"{top}/{target}.rs", f"{top}/{target}/main.rs") if (root / name).is_file()]
    found: dict[str, Source] = {}
    while left:
        file, module, is_directory = left.pop()  # whether its modules lie beside it, and not in a directory of its name
        if file in found or not (root / file).is_file():
            continue
        found[file], children = read_source((root / file).read_text(errors="replace"), module)
        here = PurePosixPath(file).parent
        for inline, name, path in children:
            within = (here if is_directory else here / PurePosixPath(file).stem).joinpath(*inline)
            path_in = within if inline else here
            places = [(path_in / path, True)] if path else [(within / f"{name}.rs", False), (within / name / "mod.rs", True)]
            left += [(posixpath.normpath(place), "::".join(filter(None, (module, *inline, name))), directory) for place, directory in places]
    return found


def read_source(text: str, module: str) -> tuple[Source, list[tuple[tuple[str, ...], str, str]]]:
    """What a file is, and the modules that it takes from other files: the inline modules around each, its name and its `#[path]`."""
    children, inline, depth, path = [], [], 0, ""  # `inline`: the modules that are open, each with the depth it opened at
    has_tests = in_a_browser = False
    for declared in DECLARED.finditer(text):
        if declared["path"]:
            path = declared["path"]
        elif declared["test"]:
            has_tests = True
        elif name := declared["module"]:
            in_a_browser |= name == "chromium"
            if declared["opens"] == "{":
                inline.append((name, depth))
                depth += 1
            else:
                children.append((tuple(name for name, _ in inline), name, path))
            path = ""
        elif declared["brace"] == "{":
            depth += 1
        elif declared["brace"] == "}":
            depth -= 1
            if inline and inline[-1][1] == depth:
                inline.pop()
    return Source(module, has_tests, in_a_browser), children


# --- the tools ---------------------------------------------------------------------------------------------------------------


def of_a_tool(choice: Choice, file: str, root: Path) -> bool:
    """The tests of a Python tool. A tool that is no module does what it imports."""
    path = PurePosixPath(file)
    if path.parts[0] != "tools" or path.suffix not in (".py", ""):
        return False
    tests = {test.stem for test in root.glob("tools/test_*.py")}
    if path.suffix and "test_gates" in tests:  # the rules of tools/gates.py look at every tool, and their tests take seconds
        choice.scripts.add("test-gates")
        choice.because("tools/test_gates.py", "a tool changed")
    if path.stem in tests:
        named, reason = {path.stem}, "it changed"
    elif f"test_{path.stem}" in tests:
        named, reason = {f"test_{path.stem}"}, f"tests {file}"
    elif path.suffix:
        named, reason = {test for test in tests if file in gate_scope.imported_by({f"tools/{test}.py"}, root)}, f"tests {file}"
    else:
        text = (root / file).read_text(errors="replace") if (root / file).is_file() else ""
        named, reason = {f"test_{word}" for line in gate_scope.IMPORT.findall(text) for word in re.findall(r"\w+", line)} & tests, f"tests {file}"
    for name in sorted(named):
        choice.scripts.add(name.replace("_", "-"))
        choice.because(f"tools/{name}.py", reason)
    return bool(named)


def digest(wanted: tuple[Wanted, ...]) -> str:
    """A name for these tests: a pass of others with the same tree is none of theirs."""
    return hashlib.sha256(repr(wanted).encode()).hexdigest()[:16]


def steps(root: Path, scope: Scope, choice: Choice, wasm: bool) -> list[gate_steps.Step]:
    """The steps of `pregate`: the checks are those of the other tiers and pass for them."""
    checks = [step for step in gate_steps.static_steps() if step.name != "deny" or choice.changes_a_manifest]
    scripts = [step for step in gate_steps.tool_steps(root) if step.name in choice.scripts]
    lint = [step for step in gate_steps.crate_steps(scope) if step.lane in gate_steps.LINT]
    wanted = gate_steps.wanted_steps(scope, choice.tests(), digest(choice.tests()))
    return [*checks, *scripts, *lint, *([gate_steps.WASM_CHECK] if wasm else []), *wanted]
