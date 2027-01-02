"""The steps of tools/gate: what each checks, and what runs beside it.

A step belongs to a lane. The steps of a lane run in the order given here, because one needs what another has built or both
together would take too much memory. The steps of the `static` lane build next to nothing and run all at once. Once they passed,
the lanes of clippy and of the check for wasm32 run, and once these passed as well, the other lanes side by side. Those of
`measured` tell how long something takes, so each runs alone, after everything else.

The steps that build and test take the crates that tools/gate_scope.py has chosen. The static ones look at the whole tree.
"""

from collections.abc import Callable, Sequence
import os
from dataclasses import dataclass, field, replace
from pathlib import Path
import typing

if typing.TYPE_CHECKING:
    from gate_scope import Crate, Scope

TIERS = ("pregate", "standard", "extended", "full")
STATIC = "static"
MEASURED = "measured"
LINT = ("lint", "wasm")
# What builds next to nothing as well but takes longer than a check, so that nothing waits for it: it runs beside the lanes that build.
TOOLS = "tools"
# The lanes that build and test. tools/gate_flow.py starts them in this order.
LANES = ("scenarios", "tests", "release")
WASM = "wasm32-unknown-unknown"
CAPTURE = ("--features", "snapshot,deterministic-render")
END_TO_END, AUDIO, WEB, COOKER, TESTKIT = "gemdota_e2e", "gemdota_audio", "gemdota_web", "gemdota_cooker", "gemdota_testkit"
# The module that every test which starts a browser is in: among the scenarios, or in the library of the test kit, which starts it.
IN_A_BROWSER = "::chromium::"
# What some steps take from the machine that others do not. tools/gate_machine.py tells one from another.
BROWSER, BINDGEN, PICTURES = "browser", "wasm-bindgen", "pictures"
SOUND_COST = "cost_of_projected_fight_and_full_vmix_at_240_hz"
SCENARIOS = "scenarios"  # the test target of gemdota_e2e
# Each native scenario module runs in its own process with bounded threads so intra-module OnceLock caches stay warm
# while RAM and Vulkan VRAM are reclaimed as each module exits. Larger modules split cleanly between files at this cap.
NATIVE_SCENARIO_THREADS = 4
MAX_NATIVE_UNIT_TESTS = 24
BROWSER_SCENARIOS_AT_ONCE = "--test-threads=2"  # for browser-units in gemdota_testkit
# Cold-start memory lower bounds (and explicit VRAM where known) per child test process under heavy.py.
# Omitting --vram (None) lets heavy use cold_vram_gib on run #1 and learn exact peak VRAM per module/crate afterwards.
BROWSER_SCENE_MEMORY = "5G"
BROWSER_SCENE_GPU_MEMORY = "4G"
NATIVE_SCENE_MEMORY = "4G"
NATIVE_SCENE_GPU_MEMORY: str | None = None
COOKER_TEST_MEMORY = "6G"
COOKER_TEST_GPU_MEMORY = "0"
CRATE_TEST_MEMORY = "2G"
CRATE_TEST_GPU_MEMORY: str | None = None
NO_BROWSER = {"GEMDOTA_NO_BROWSER": "1"}
# Without these glibc keeps most of what a scenario has freed until the process ends.
FREED_IS_GIVEN_BACK = {"MALLOC_MMAP_THRESHOLD_": str(1 << 20), "MALLOC_TRIM_THRESHOLD_": str(64 << 20)}


def crate_test_resources(crate: str) -> tuple[str, str | None]:
    """Cold-start memory and VRAM policy for one crate's unit/integration test executable."""
    if crate == COOKER:
        return COOKER_TEST_MEMORY, COOKER_TEST_GPU_MEMORY
    return CRATE_TEST_MEMORY, CRATE_TEST_GPU_MEMORY


@dataclass(frozen=True, order=True)
class Module:
    """The tests in a module."""

    path: str  # from the top of the test binary: scenarios::clock
    apart: tuple[str, ...] = ()  # the modules below it whose tests are none of these

    def holds(self, test: str) -> bool:
        return test.startswith(f"{self.path}::") and not test.startswith(tuple(f"{module}::" for module in self.apart))


@dataclass(frozen=True)
class Wanted:
    """A few tests of a test binary."""

    binary: str  # as tools/run_scenarios.py names it: gemdota_ui/test:ui
    modules: tuple[Module, ...] = ()  # all tests of the binary if neither modules nor tests are set
    tests: tuple[str, ...] = ()  # exact test names (batched per top-level module)


@dataclass(frozen=True)
class Step:
    name: str
    lane: str
    command: tuple[str, ...]
    environment: dict[str, str] = field(default_factory=dict)
    # The crates that it checks, each remembered by itself, and the command for any of them. Without any it is remembered as a whole.
    crates: tuple[str, ...] = ()
    command_for: Callable[[tuple[str, ...]], tuple[str, ...]] | None = None
    # The steps that take the files this one builds. It runs whenever one of them does, and is never remembered: another tree
    # may have written over the files since. Cargo knows what is still fresh.
    builds_for: tuple[str, ...] = ()
    needs_install: bool = False
    takes: tuple[str, ...] = ()  # of BROWSER, BINDGEN, PICTURES: with another one it has to pass again
    # What the resource governor sets aside for a first run, in memory and on the GPU. For what takes the most it is what three in
    # four runs were measured to stay under, by which the governor itself goes later: a step may take more while there is any.
    # None for `gpu_memory` omits `--vram` so the governor learns exact per-unit peak VRAM.
    memory: str = "4G"
    gpu_memory: str | None = "0"
    # Whether it fails for taking too long. Then it waits for the processors that the machine keeps for one benchmark at a time,
    # however long another one holds them.
    judges_time: bool = False
    remembered: bool = True
    idle: str = ""  # with exit status 2, output that says that there was nothing to do
    summary: str = ""  # finds what to tell about a pass in its output; otherwise the results of cargo's tests are told
    # When set, this step writes Cargo's JSON artifact messages on stdout to a dedicated `.json.log` file,
    # keeping stderr (`heavy:`, `env -v`, compiler diagnostics) in the step's `.log` without interleaving.
    json_stdout: bool = False
    # When set, this step discovers and executes child test processes (each in its own governor lease) from the Cargo JSON log
    # written by the named build step.
    per_unit_from: str = ""
    per_unit_mode: str = ""  # "native", "browser", "tests" or "wanted"
    wanted: tuple[Wanted, ...] = ()  # the tests of `pregate`
    part: str = ""  # a name for them: a pass of these is none of others
    # Crate metadata for `tests` steps so discovered test binaries are cross-checked against expected targets.
    crate_metadata: tuple["Crate", ...] = ()

    def for_only(self, crates: tuple[str, ...]) -> "Step":
        """The same step for some of its crates."""
        if crates == self.crates:
            return self
        assert self.command_for is not None, f"{self.name} has one command for all of its crates"
        kept = tuple(crate for crate in self.crate_metadata if crate.name in crates)
        return replace(self, crates=crates, command=self.command_for(crates), crate_metadata=kept)


def target_directory(root: Path) -> Path:
    """Where cargo builds."""
    return root / (os.environ.get("CARGO_TARGET_DIR") or "target")


def per_crate(name: str, lane: str, crates: tuple[str, ...], command_for: Callable[[tuple[str, ...]], tuple[str, ...]], **others) -> list[Step]:
    """A step for these crates: none if there are none."""
    return [Step(name, lane, command_for(crates), crates=crates, command_for=command_for, **others)] if crates else []


def cargo_test(scope: "Scope", names: tuple[str, ...], *, no_run: bool = False) -> tuple[str, ...]:
    """How the tests of these crates are built. The end-to-end crate is always taken with them if it is checked at all: it
    decides the features of most others, and without it cargo would compile those a second time for the scenarios."""
    beside = (END_TO_END,) if END_TO_END in scope else ()
    packages = scope.packages((*names, *beside))
    fail_fast = () if no_run else ("--no-fail-fast",)
    return ("cargo", "test", "--locked", *fail_fast, *packages, "--all-features", "--profile", "test-release", "--quiet")


def scenarios_build_command(packages: Sequence[str] = ("--workspace",)) -> tuple[str, ...]:
    """Cargo command that compiles `scenarios` once with unified features and emits JSON artifacts."""
    return (
        "cargo", "test", "--locked", *packages, "--all-features", "--profile", "test-release", "--quiet",
        "--test", SCENARIOS, "--no-run", "--message-format=json-render-diagnostics",
    )


def tests_build_command(packages: Sequence[str], targets: Sequence[str]) -> tuple[str, ...]:
    """Cargo command that compiles crate unit/integration test binaries once and emits JSON artifacts."""
    return (
        "cargo", "test", "--locked", *packages, "--all-features", "--profile", "test-release", "--quiet",
        *targets, "--no-run", "--message-format=json-render-diagnostics",
    )


def capture_build_command() -> tuple[str, ...]:
    """Cargo command that builds the wasm32 capture page used by headless Chromium scenarios."""
    return ("cargo", "build", "--locked", "--profile", "test-release", "-p", WEB, "--target", WASM, *CAPTURE)


def test_targets(crates: list["Crate"]) -> tuple[str, ...]:
    """What cargo is told to take all tests of these crates but the scenarios and those in documentation. It refuses a kind of
    target that none of them has."""
    library = ("--lib",) if any(crate.has_library for crate in crates) else ()
    binaries = ("--bins",) if any(crate.has_binaries for crate in crates) else ()
    named = sorted({target for crate in crates for target in crate.test_targets} - {SCENARIOS})
    return (*library, *binaries, *(word for target in named for word in ("--test", target)))


def tool_steps(root: Path) -> list[Step]:
    """The tests of these tools."""
    return [Step(path.stem.replace("_", "-"), TOOLS, ("python3", "-B", f"tools/{path.name}")) for path in sorted(root.glob("tools/test_*.py"))]


def static_steps() -> list[Step]:
    def python(name: str, script: str, *args: str) -> Step:
        return Step(name, STATIC, ("python3", "-B", script, *args))

    return [
        python("gates", "tools/gates.py"),
        python("no-wall-clock-tests", "tools/no_wall_clock_tests.py"),
        python("red-ledger", "tools/red_ledger.py", "check"),
        python("showcase-valid", "tools/scenario_index.py", "--validate-showcase"),
        Step("check-product", STATIC, ("tools/check-product",)),
        Step("deny", STATIC, ("cargo", "deny", "check")),
        Step("fmt", STATIC, ("cargo", "fmt", "--", "--check")),
    ]


def crate_steps(scope: "Scope", *, with_browser: bool = False) -> list[Step]:
    """What is built and tested of each crate, without a browser.

    `scenarios` and `tests` compile once with unified features (`--no-run --message-format=json-render-diagnostics`),
    then run each native scenario module and each crate test executable in its own process and resource-governor lease.
    """
    crates = {crate.name: crate for crate in scope.crates}
    everything = tuple(crates)
    beside = (END_TO_END,) if END_TO_END in scope else ()

    def scenarios_build_cmd() -> tuple[str, ...]:
        return (*cargo_test(scope, everything, no_run=True), "--test", SCENARIOS, "--no-run", "--message-format=json-render-diagnostics")

    def scenarios_cmd(_names: tuple[str, ...]) -> tuple[str, ...]:
        return ("python3", "-B", "tools/run_scenarios.py", "--mode", "native", *scope.packages(everything))

    def tests_build_cmd(names: tuple[str, ...]) -> tuple[str, ...]:
        return (*cargo_test(scope, names, no_run=True), *test_targets([crates[name] for name in names]), "--no-run", "--message-format=json-render-diagnostics")

    def tests_cmd(names: tuple[str, ...]) -> tuple[str, ...]:
        return ("python3", "-B", "tools/run_scenarios.py", "--mode", "tests", *scope.packages((*names, *beside)))

    def doc_tests(names: tuple[str, ...]) -> tuple[str, ...]:
        return (*cargo_test(scope, names), "--doc")

    def clippy(names: tuple[str, ...]) -> tuple[str, ...]:
        taken = scope.packages(names)
        # A crate that fails keeps none from being linted but those that build on it.
        return ("cargo", "clippy", "--locked", *taken, "--all-targets", "--keep-going", "--all-features", "--profile", "test-release", "--", "--no-deps", "-D", "warnings")

    tested = tuple(name for name, crate in crates.items() if test_targets([crate]))
    tested_meta = tuple(crates[name] for name in tested)
    documented = tuple(name for name, crate in crates.items() if crate.has_doc_tests)
    scenario_targets = ("scenarios", "browser-tests") if with_browser else ("scenarios",)
    scenarios_steps = (
        [
            Step("scenarios-build", "scenarios", scenarios_build_cmd(), builds_for=scenario_targets, memory="4G", gpu_memory="0", json_stdout=True),
            *per_crate("scenarios", "scenarios", (END_TO_END,), scenarios_cmd, environment=NO_BROWSER | FREED_IS_GIVEN_BACK,
                       needs_install=True, takes=(PICTURES,), memory=NATIVE_SCENE_MEMORY, gpu_memory=NATIVE_SCENE_GPU_MEMORY,
                       per_unit_from="scenarios-build", per_unit_mode="native"),
        ]
        if END_TO_END in scope
        else []
    )
    unit_test_steps = (
        [
            Step("tests-build", "tests", tests_build_cmd(tested), crates=tested, command_for=tests_build_cmd,
                 builds_for=("tests",), memory="4G", gpu_memory="0", json_stdout=True),
            *per_crate("tests", "tests", tested, tests_cmd, environment=NO_BROWSER | FREED_IS_GIVEN_BACK, needs_install=True,
                       memory=COOKER_TEST_MEMORY if COOKER in scope else CRATE_TEST_MEMORY,
                       gpu_memory=COOKER_TEST_GPU_MEMORY if COOKER in scope else CRATE_TEST_GPU_MEMORY,
                       per_unit_from="tests-build", per_unit_mode="tests", crate_metadata=tested_meta),
        ]
        if tested
        else []
    )
    return [
        *scenarios_steps,
        *unit_test_steps,
        *per_crate("doc-tests", "tests", documented, doc_tests),
        *per_crate("clippy", "lint", tuple(crates), clippy, memory="2G"),
    ]


def wanted_steps(scope: "Scope", wanted: tuple[Wanted, ...], part: str) -> list[Step]:
    """A few tests of the crates that changed, built as `tests` and `scenarios` build them. They are a part of what those run, so
    they pass under a name of their own."""
    if not wanted:
        return []
    crates = tuple(sorted({each.binary.split("/")[0] for each in wanted}))
    targets = [each.binary.split("/")[1].split(":") for each in wanted]
    flags = dict.fromkeys(("--lib",) if kind == "lib" else (f"--{kind}", name) for kind, name in targets)  # cargo takes --lib once, for all
    chosen = (word for flag in flags for word in flag)
    build = (*cargo_test(scope, crates, no_run=True), *chosen, "--no-run", "--message-format=json-render-diagnostics")
    shown = tuple(word for each in wanted for word in (each.binary, *(module.path for module in each.modules), *each.tests))
    looks_at = (PICTURES,) if any(each.binary == f"{END_TO_END}/test:{SCENARIOS}" for each in wanted) else ()
    return [
        Step("pregate-build", "tests", build, builds_for=("pregate-tests",), json_stdout=True),
        Step("pregate-tests", "tests", shown, environment=NO_BROWSER | FREED_IS_GIVEN_BACK, needs_install=True, takes=looks_at,
             per_unit_from="pregate-build", per_unit_mode="wanted", wanted=wanted, part=part),
    ]


def browser_steps(scope: "Scope") -> list[Step]:
    """The scenarios in a headless Chromium, with the page that they open, and the tests of what starts and ends it.

    Each `::chromium::` test runs in its own process (and its own governor lease) from the `scenarios` binary built by
    `scenarios-build`, so module caches and Vulkan/Chromium resources are reclaimed after every scene.
    """
    everything = tuple(crate.name for crate in scope.crates)

    def browser_scenarios(_names: tuple[str, ...]) -> tuple[str, ...]:
        return ("python3", "-B", "tools/run_scenarios.py", "--mode", "browser", *scope.packages(everything))

    def units(_names: tuple[str, ...]) -> tuple[str, ...]:
        # With all crates, as the `tests` step has built these libraries: another choice has other features and compiles most of them again.
        return (*cargo_test(scope, everything), "--lib", "--", BROWSER_SCENARIOS_AT_ONCE, "--include-ignored", IN_A_BROWSER)

    return [
        # After the other scenarios, not beside them: that would take twice the memory.
        Step("capture-build", "scenarios", capture_build_command(), builds_for=("browser-tests",)),
        *per_crate("browser-tests", "scenarios", (END_TO_END,), browser_scenarios, environment=FREED_IS_GIVEN_BACK, needs_install=True,
                   takes=(BROWSER, BINDGEN, PICTURES), memory=BROWSER_SCENE_MEMORY, gpu_memory=BROWSER_SCENE_GPU_MEMORY,
                   per_unit_from="scenarios-build", per_unit_mode="browser"),
        # A step of its own: a pass of the scenarios says nothing about the test kit where that was not checked.
        *per_crate("browser-units", "scenarios", (TESTKIT,) if TESTKIT in scope else (), units, takes=(BROWSER,), memory="1G", gpu_memory="1G"),
    ]


def audio_probe_steps() -> list[Step]:
    def probe(name: str, *arguments: str) -> Step:
        return Step(name, "release", ("cargo", "build", "--locked", "--release", *arguments), builds_for=("audio-probe",))

    return [
        probe("probe-media", "-p", AUDIO, "--example", "probe_media"),
        probe("probe-page", "-p", WEB, "--target", WASM, *CAPTURE, "--example", "browser_probe"),
        Step("audio-probe", "release", ("python3", "-B", "crates/gemdota_web/audio/probe/check.py"), takes=(BROWSER, BINDGEN), memory="2G"),
    ]


def extended_steps(scope: "Scope", dota_directory: str) -> list[Step]:
    provenance = ("python3", "-B", "tools/gates.py", "--provenance", "--dota-dir", dota_directory)
    return [
        Step("provenance", TOOLS, provenance, needs_install=True),
        *(browser_steps(scope) if END_TO_END in scope else ()),
        *(audio_probe_steps() if AUDIO in scope or WEB in scope else ()),
    ]


def full_steps(scope: "Scope", target: Path) -> list[Step]:
    transitions = ("transitions",)
    module = target / WASM / "release/gemdota_web.wasm"
    # As the other tests are built, so that nothing is left to compile here.
    cost = (*cargo_test(scope, tuple(crate.name for crate in scope.crates)), "--test", "audio", "--", "--include-ignored", "--nocapture", SOUND_COST)
    return [
        Step("product-native", "release", ("tools/product", "native")),
        Step("product-web", "release", ("tools/product", "web"), builds_for=("product-page", *transitions)),
        Step("product-page", "release", ("wasm-bindgen", "--target", "web", "--out-dir", str(target / "web-pkg"), str(module)), builds_for=transitions,
             memory="1G"),
        Step("transitions", MEASURED, ("python3", "-B", "tools/bench_transitions.py", "--runs", "3", "--assert-budgets"), needs_install=True,
             takes=(BROWSER, BINDGEN), memory="5G", gpu_memory="3G", judges_time=True),
        # It prints what the sound costs and fails only for what it plays, so it does not wait for the processors of the benchmarks.
        Step("sound-cost", MEASURED, cost, needs_install=True, memory="1G"),
    ]


WASM_CHECK = Step("wasm-check", "wasm", ("cargo", "check", "--locked", "-p", WEB, "--target", WASM), memory="2G")


def steps(root: Path, tier: str, dota_directory: str, scope: "Scope", wasm: bool = False) -> list[Step]:
    """The steps of a tier. Those of `pregate` follow the changed files: tools/gate_targets.py lists them."""
    assert tier != "pregate"
    chosen = static_steps() + tool_steps(root) + crate_steps(scope, with_browser=tier != "standard")
    if wasm or tier == "full":
        chosen.append(WASM_CHECK)
    if tier != "standard":
        chosen += extended_steps(scope, dota_directory)
    if tier == "full":
        chosen += full_steps(scope, target_directory(root))
    names = [step.name for step in chosen]
    assert len(names) == len(set(names)), "a step is remembered by its name"
    assert all(step.lane in (STATIC, *LINT, TOOLS, *LANES, MEASURED) for step in chosen)
    assert all(set(step.builds_for) <= set(names) for step in chosen)
    assert all(not step.per_unit_from or step.per_unit_from in names for step in chosen)
    return chosen
