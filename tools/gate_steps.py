"""The steps of tools/gate: what each checks, and what runs beside it.

A step belongs to a lane. The steps of a lane run in the order given here, because one needs what another has built or both
together would take too much memory; lanes run side by side. The steps of the `static` lane build next to nothing and run all
at once. Those of `measured` tell how long something takes, so each runs alone, after everything else.
"""

import os
from dataclasses import dataclass, field
from pathlib import Path

TIERS = ("standard", "extended", "full")
STATIC = "static"
MEASURED = "measured"
# The lanes that build. tools/gate_flow.py starts them in this order.
LANES = ("scenarios", "tests", "lint", "wasm", "release")
WASM = "wasm32-unknown-unknown"
CAPTURE = ("--features", "snapshot,deterministic-render")
# One build for every step that runs tests: another choice of packages or features would compile most of it again.
TESTS = ("cargo", "test", "--locked", "--no-fail-fast", "--workspace", "--all-features", "--profile", "test-release", "--quiet")
IN_A_BROWSER = "::chromium::"  # the module that every test which starts a browser is in
# What some steps take from the machine that others do not. tools/gate_machine.py tells one from another.
BROWSER, BINDGEN, PICTURES = "browser", "wasm-bindgen", "pictures"
SOUND_COST = "cost_of_projected_fight_and_full_vmix_at_240_hz"
SCENARIOS = "scenarios"  # the test target of gemdota2_e2e
# Each scenario holds a world, and many a scene on the GPU: memory grows with how many run at once.
SCENARIOS_AT_ONCE = "--test-threads=12"
BROWSER_SCENARIOS_AT_ONCE = "--test-threads=2"  # as many as there may be browsers: more would only wait and take memory
NO_BROWSER = {"GEMDOTA_NO_BROWSER": "1"}
# Without these glibc keeps most of what a scenario has freed until the process ends.
FREED_IS_GIVEN_BACK = {"MALLOC_MMAP_THRESHOLD_": str(1 << 20), "MALLOC_TRIM_THRESHOLD_": str(64 << 20)}


@dataclass(frozen=True)
class Step:
    name: str
    lane: str
    command: tuple[str, ...]
    environment: dict[str, str] = field(default_factory=dict)
    # The steps that take the files this one builds. It runs whenever one of them does, and is never remembered: another tree
    # may have written over the files since. Cargo knows what is still fresh.
    builds_for: tuple[str, ...] = ()
    needs_install: bool = False
    takes: tuple[str, ...] = ()  # of BROWSER, BINDGEN, PICTURES: with another one it has to pass again
    # What the resource governor sets aside for a first run, in memory and on the GPU. Later runs go by what earlier ones took.
    memory: str = "8G"
    gpu_memory: str = "0"
    remembered: bool = True
    idle: str = ""  # with exit status 2, output that says that there was nothing to do
    summary: str = ""  # finds what to tell about a pass in its output; otherwise the results of cargo's tests are told


def target_directory(root: Path) -> Path:
    """Where cargo builds."""
    return root / (os.environ.get("CARGO_TARGET_DIR") or "target")


def test_targets(root: Path) -> list[str]:
    """The integration tests of every crate but the end-to-end scenarios, by the names cargo gives them: of the file, or of the
    directory that has a main.rs."""
    files = {path.stem for path in root.glob("crates/*/tests/*.rs")}
    directories = {path.parent.name for path in root.glob("crates/*/tests/*/main.rs")}
    return sorted((files | directories) - {SCENARIOS})


def selected(names: list[str]) -> list[str]:
    return [word for name in names for word in ("--test", name)]


def static_steps(root: Path) -> list[Step]:
    def python(name: str, script: str) -> Step:
        return Step(name, STATIC, ("python3", "-B", script))

    own_tests = [python(path.stem.replace("_", "-"), f"tools/{path.name}") for path in sorted(root.glob("tools/test_*.py"))]
    return [
        *own_tests,
        python("gates", "tools/gates.py"),
        python("no-wall-clock-tests", "tools/no_wall_clock_tests.py"),
        Step("check-product", STATIC, ("tools/check-product",)),
        Step("deny", STATIC, ("cargo", "deny", "check")),
        Step("fmt", STATIC, ("cargo", "fmt", "--all", "--", "--check")),
    ]


def standard_steps(root: Path) -> list[Step]:
    others = selected(test_targets(root))
    skipped = ("--include-ignored", "--skip", IN_A_BROWSER)
    clippy = ("cargo", "clippy", "--locked", "--workspace", "--all-targets", "--all-features", "--profile", "test-release")
    return [
        Step("scenarios", "scenarios", (*TESTS, "--test", SCENARIOS, "--", SCENARIOS_AT_ONCE, *skipped),
             NO_BROWSER | FREED_IS_GIVEN_BACK, needs_install=True, takes=(PICTURES,), memory="18G", gpu_memory="10G"),
        Step("tests", "tests", (*TESTS, "--lib", "--bins", *others, "--", *skipped, "--skip", SOUND_COST), NO_BROWSER, needs_install=True,
             gpu_memory="2G"),
        Step("doc-tests", "tests", (*TESTS, "--doc")),
        Step("clippy", "lint", (*clippy, "--", "-D", "warnings")),
        Step("wasm-check", "wasm", ("cargo", "check", "--locked", "-p", "gemdota2_web", "--target", WASM)),
    ]


def extended_steps(root: Path, dota_directory: str) -> list[Step]:
    def probe(name: str, *arguments: str) -> Step:
        return Step(name, "release", ("cargo", "build", "--locked", "--release", *arguments), builds_for=("audio-probe",))

    everywhere = ("--lib", "--bins", *selected([*test_targets(root), SCENARIOS]))  # whatever the standard gate skipped
    capture = ("cargo", "build", "--locked", "--profile", "test-release", "-p", "gemdota2_web", "--target", WASM, *CAPTURE)
    return [
        Step("provenance", STATIC, ("python3", "-B", "tools/gates.py", "--provenance", "--dota-dir", dota_directory), needs_install=True),
        # After the other scenarios, not beside them: that would take twice the memory.
        Step("capture-build", "scenarios", capture, builds_for=("browser-tests",)),
        Step("browser-tests", "scenarios", (*TESTS, *everywhere, "--", BROWSER_SCENARIOS_AT_ONCE, "--include-ignored", IN_A_BROWSER),
             FREED_IS_GIVEN_BACK, needs_install=True, takes=(BROWSER, BINDGEN, PICTURES), memory="18G", gpu_memory="10G"),
        probe("probe-media", "-p", "gemdota2_audio", "--example", "probe_media"),
        probe("probe-page", "-p", "gemdota2_web", "--target", WASM, *CAPTURE, "--example", "browser_probe"),
        Step("audio-probe", "release", ("python3", "-B", "crates/gemdota2_web/audio/probe/check.py"), takes=(BROWSER, BINDGEN)),
    ]


def full_steps(target: Path) -> list[Step]:
    transitions = ("transitions",)
    module = target / WASM / "release/gemdota2_web.wasm"
    cost = (*TESTS, "--test", "audio", "--", "--include-ignored", "--nocapture", SOUND_COST)
    return [
        Step("product-native", "release", ("tools/product", "native")),
        Step("product-web", "release", ("tools/product", "web"), builds_for=("product-page", *transitions)),
        Step("product-page", "release", ("wasm-bindgen", "--target", "web", "--out-dir", str(target / "web-pkg"), str(module)), builds_for=transitions),
        Step("transitions", MEASURED, ("python3", "-B", "tools/bench_transitions.py", "--runs", "3", "--assert-budgets"), needs_install=True,
             takes=(BROWSER, BINDGEN), gpu_memory="8G"),
        Step("sound-cost", MEASURED, cost, needs_install=True),
    ]


def steps(root: Path, tier: str, dota_directory: str) -> list[Step]:
    chosen = static_steps(root) + standard_steps(root)
    if tier != "standard":
        chosen += extended_steps(root, dota_directory)
    if tier == "full":
        chosen += full_steps(target_directory(root))
    names = [step.name for step in chosen]
    assert len(names) == len(set(names)), "a step is remembered by its name"
    assert all(step.lane in (STATIC, *LANES, MEASURED) for step in chosen)
    assert all(set(step.builds_for) <= set(names) for step in chosen)
    return chosen
