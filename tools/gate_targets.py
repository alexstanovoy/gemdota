"""The few tests that `tools/gate pregate` runs for a change: the ones that say soonest whether it works.

What a changed file calls for:
  - a source of a crate, or anything else its library is built of: all unit tests of the crate (its binaries', for a file of those);
  - a file of an integration test with tests in it: those tests; a helper or the root of one: that test target, unless another
    changed file is a module of it;
  - a file of the scenarios: its own tests, but those in a browser. A helper of the scenarios calls for none: that would be all of them;
  - a tool in Python: tools/test_NAME.py, or where there is none the tests that import it.
A changed file that calls for no test is named, with the reason. All of it is a part of what `tools/gate standard` runs whole, so a
pass of it stands for nothing there. Only the tests of the tools are steps of their own, and those pass for every tier.
"""

from collections.abc import Iterable
from dataclasses import dataclass, field
import hashlib
from pathlib import Path, PurePosixPath
import re

import gate_scope
from gate_scope import Crate, Scope
import gate_steps
from gate_steps import Wanted

A_TEST = re.compile(r"#\[(?:\w+::)*test\b")
IN_A_BROWSER = re.compile(r"\bmod\s+chromium\b")
MANIFEST = re.compile(r"(?:.*/)?Cargo\.(?:toml|lock)|deny\.toml")
MINUTES = frozenset({f"{gate_steps.COOKER}/test:cooker"})  # it cooks whole packs
NO_TEST = "it has no test of its own"


@dataclass
class Choice:
    """The tests that a change calls for."""

    files: frozenset[str]
    wanted: dict[str, set[str]] = field(default_factory=dict)  # by the test binary, its modules: none for all of it
    scripts: set[str] = field(default_factory=set)  # the steps of the tools' own tests
    reasons: dict[str, list[str]] = field(default_factory=dict)  # by the test binary or the script
    later: dict[str, str] = field(default_factory=dict)  # the changed files that call for none, and why

    @property
    def changes_a_manifest(self) -> bool:
        return any(MANIFEST.fullmatch(file) for file in self.files)

    def tests(self) -> tuple[Wanted, ...]:
        return tuple(Wanted(binary, tuple(sorted(modules))) for binary, modules in sorted(self.wanted.items()))

    def told(self) -> list[str]:
        """A line for each test binary and script, with its modules and why, and for each file that is left to the other tiers."""
        lines = []
        for what, reasons in self.reasons.items():
            modules = f" ({', '.join(sorted(self.wanted[what]))})" if self.wanted.get(what) else ""
            lines.append(f"tests   {what}{modules}: {'; '.join(reasons[:3])}{f'; and {len(reasons) - 3} more' if len(reasons) > 3 else ''}")
        return lines + [f"later   {file}: {why}" for file, why in self.later.items()]

    def because(self, what: str, reason: str) -> None:
        told = self.reasons.setdefault(what, [])
        if reason not in told:
            told.append(reason)

    def take(self, binary: str, reason: str, module: str = "") -> None:
        """Adds the tests of a module, or all of a binary, which holds for its modules as well."""
        known = self.wanted.get(binary)
        if not module or known == set():
            self.wanted[binary] = set()
        else:
            self.wanted.setdefault(binary, set()).add(module)
        self.because(binary, reason)


def choose(files: Iterable[str], crates: tuple[Crate, ...], root: Path) -> Choice:
    """What these changed files call for."""
    choice = Choice(frozenset(files))
    for file in sorted(choice.files):
        if file.endswith(".md"):
            continue
        crate = next((crate for crate in crates if gate_scope.is_in(file, crate)), None)
        if crate is None:
            chosen = of_a_tool(choice, file, root)
        elif (inside := PurePosixPath(file).relative_to(crate.directory)).parts[0] == "tests":
            chosen = of_an_integration_test(choice, file, crate, inside, root)
        else:
            chosen = inside.parts[0] not in ("benches", "examples") and of_a_source(choice, inside, crate)
        if not chosen:
            choice.later.setdefault(file, NO_TEST)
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


def of_an_integration_test(choice: Choice, file: str, crate: Crate, inside: PurePosixPath, root: Path) -> bool:
    """The tests in a file of an integration test, or else those that build on it."""
    text = (root / file).read_text(errors="replace") if file.endswith(".rs") and (root / file).is_file() else ""
    beside = [target for target in crate.test_targets if target in inside.with_suffix("").parts[1:]] or [*crate.test_targets]
    for target in beside:
        binary = f"{crate.name}/test:{target}"
        is_root = inside.with_suffix("").parts[1:] in ((target,), (target, "main"))
        if A_TEST.search(text) and not is_root:
            choice.take(binary, f"in {file}", module_of(inside))
            if target == gate_steps.SCENARIOS and IN_A_BROWSER.search(text):
                choice.later[file] = "its tests in a browser are for tools/gate extended"
        elif not A_TEST.search(text) and any(has_tests(root / other) for other in choice.files if other != file and other.startswith(f"{crate.directory}/tests/")):
            choice.later[file] = "the tests in the other changed files stand for those that build on it"
        elif target == gate_steps.SCENARIOS or binary in MINUTES:
            choice.later[file] = f"all of {binary} build on it, which takes minutes"
        else:
            choice.take(binary, f"all of them build on {file}")
    return bool(beside)


def has_tests(file: Path) -> bool:
    return file.suffix == ".rs" and file.is_file() and A_TEST.search(file.read_text(errors="replace")) is not None


def module_of(inside: PurePosixPath) -> str:
    """The last module that a file is: every one is named after its file or its directory."""
    return inside.parent.name if inside.name == "mod.rs" else inside.stem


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
        named, reason = {f"test_{word}" for line in gate_scope.IMPORT.findall(text) for word in line.split()} & tests, f"tests {file}"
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
