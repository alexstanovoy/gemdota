#!/usr/bin/env python3
"""The flow of tools/gate (what runs, what is remembered, what is refused), on a scratch repository where every tool and cargo
is a stand-in that writes down how it was called: no Rust is built."""
import contextlib
import fcntl
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
import gate_flow
import gate_machine
import gate_steps
from gate_steps import MEASURED, STATIC as STATIC_LANE, Step

OWN = ("browser.py", "gate", "gate_flow.py", "gate_machine.py", "gate_rules.py", "gate_scope.py", "gate_steps.py", "gate_targets.py", "precheck", "red_ledger.py", "run_scenarios.py", "rust_source.py", "scenario_index.py")
STAND_IN_MODULES = frozenset({"red_ledger.py", "scenario_index.py"})
STAND_INS = ("tools/bench_transitions.py", "tools/check-product", "tools/gates.py", "tools/no_wall_clock_tests.py", "tools/product",
             "tools/test_gates.py", "tools/test_other.py", "crates/gemdota_web/audio/probe/check.py")
# The crates of the scratch workspace: the manifest of each, and its sources.
CRATES = {
    "sample": ("", ("src/lib.rs", "src/main.rs", "tests/sample.rs")),
    "gemdota_ui": ("", ("src/lib.rs", "tests/ui.rs")),
    "gemdota_audio": ("", ("src/lib.rs",)),
    "gemdota_client": ('[dependencies]\ngemdota_ui = { path = "../gemdota_ui" }\n', ("src/lib.rs",)),
    "gemdota_native": ('[target."cfg(unix)".dependencies]\ngemdota_client = { path = "../gemdota_client" }\n', ("src/lib.rs", "src/main.rs")),
    "gemdota_web": ('[build-dependencies]\ngemdota_client = { path = "../gemdota_client" }\n', ("src/lib.rs",)),
    "gemdota_testkit": ('[dependencies]\ngemdota_ui = { path = "../gemdota_ui" }\n', ("src/lib.rs", "src/capture/chromium_tests.rs")),
    "gemdota_e2e": ('[dev-dependencies]\ngemdota_web = { path = "../gemdota_web" }\ngemdota_testkit = { path = "../gemdota_testkit" }\n', ("tests/scenarios.rs",)),
}
BUILD_HASH = "0123456789abcdef"
# What the scenarios binary lists, and what the sources of the scratch crate declare.
SCENES = ("scenarios::clock::ticks", "scenarios::menu::opens", "scenarios::menu_screens::title", "scenarios::menu_screens::chromium::title",
          "scenarios::hud::chromium::draws")
# Each stand-in tells its name and arguments, or its version. FLOW_FAILS names the calls that fail, by any part of them, and
# FLOW_KEPT_OUT the variables that must reach none.
STAND_IN = r'''#!/usr/bin/env python3
import json, os, shutil, signal, subprocess, sys, tomllib
from pathlib import Path
name, arguments = Path(sys.argv[0]).name, sys.argv[1:]
BUILD_HASH = "0123456789abcdef"

def tests_of_this():
    """What a test binary lists."""
    if name == f"scenarios-{BUILD_HASH}":
        return [scene for scene in os.environ["FLOW_SCENES"].split(";") if scene]
    if name.startswith("gemdota_testkit_lib_"):
        return ["capture::local", "capture::chromium::opens"]
    if name.startswith("gemdota_audio_lib_"):
        return ["mixer::plays", "cost_of_projected_fight_and_full_vmix_at_240_hz"]
    return ["unit::works"]

def taken():
    """Those that libtest takes by the arguments."""
    skipped = [word for before, word in zip(arguments, arguments[1:]) if before == "--skip"]
    names = [word for word in arguments if not word.startswith("-") and word not in skipped]
    is_exact = "--exact" in arguments
    return [test for test in tests_of_this() if not any(part in test for part in skipped)
            and (not names or any(test == part if is_exact else part in test for part in names))]

def package(manifest):
    """What `cargo metadata` tells of a crate."""
    table, crate = tomllib.loads(manifest.read_text()), manifest.parent
    tables = [table, *table.get("target", {}).values()]
    needs = {name: need["path"] for one in tables for kind in ("dependencies", "dev-dependencies", "build-dependencies") for name, need in one.get(kind, {}).items()}
    found = [("lib", "src/lib.rs"), ("bin", "src/main.rs"), *(("test", str(path.relative_to(crate))) for path in sorted(crate.glob("tests/*.rs")) + sorted(crate.glob("tests/*/main.rs")))]
    targets = [{"kind": [kind], "doctest": kind == "lib",
                "name": crate.name if kind in ("lib", "bin") else (Path(file).parent.name if file.endswith("/main.rs") else Path(file).stem)}
               for kind, file in found if (crate / file).is_file()]
    return {"name": crate.name, "manifest_path": str(manifest.resolve()), "targets": targets,
            "dependencies": [{"name": name, "path": str((crate / path).resolve())} for name, path in needs.items()]}

def ensure_binary(stem):
    bins = Path(os.environ["FLOW_BINS"])
    bins.mkdir(parents=True, exist_ok=True)
    path = bins / f"{stem}-{BUILD_HASH}"
    if not path.exists():
        tmp = bins / f".{stem}.{os.getpid()}"
        shutil.copy2(Path(sys.argv[0]), tmp)
        tmp.chmod(0o755)
        tmp.replace(path)
    return path

called = " ".join([name, *arguments])
leaked = [var for var in os.environ.get("FLOW_KEPT_OUT", "").split() if var in os.environ]
if leaked:
    sys.exit(f"leaked: {leaked}")
if arguments[:1] == ["--version"]:
    print(name, os.environ.get(f"FLOW_VERSION_OF_{name.upper().replace('-', '_')}", "1.0.0"))
    sys.exit(0)
if name == "cargo" and arguments[:1] == ["metadata"]:
    print(json.dumps({"packages": [package(manifest) for manifest in sorted(Path("crates").glob("*/Cargo.toml"))]}))
    sys.exit(0)
if name.endswith(f"-{BUILD_HASH}") and "--list" in arguments:
    for test in taken():
        print(f"{test}: test")
    print("\n1 test, 0 benchmarks")
    sys.exit(0)
with open(os.environ["FLOW_TRACE"], "a") as file:
    file.write(called + "\n")
if os.environ.get("FLOW_KEPT") and "GEMDOTA_PACK_CACHE" not in os.environ:
    sys.exit("the place of the packs is lost")
if name.endswith(f"-{BUILD_HASH}"):
    for var in ("MALLOC_MMAP_THRESHOLD_", "MALLOC_TRIM_THRESHOLD_", "CARGO_MANIFEST_DIR"):
        if var not in os.environ:
            sys.exit(f"missing {var}")
    if Path.cwd().resolve() != Path(os.environ["CARGO_MANIFEST_DIR"]).resolve():
        sys.exit(f"cwd {Path.cwd()} != CARGO_MANIFEST_DIR {os.environ['CARGO_MANIFEST_DIR']}")
    is_browser_scene = "--exact" in arguments and "::chromium::" in called
    if not is_browser_scene and os.environ.get("GEMDOTA_NO_BROWSER") != "1":
        sys.exit("a browser may start")
if "--skip ::chromium::" in called and os.environ.get("GEMDOTA_NO_BROWSER") != "1":
    sys.exit("a browser may start")
if name == "product" and "FLOW_GOVERNED" in os.environ and "HEAVY" not in os.environ:
    sys.exit("source the unit environment first")
if os.environ.get("FLOW_UPDATES") and os.environ["FLOW_UPDATES"].rsplit(":", 1)[0] in called:
    Path(os.environ["FLOW_UPDATES"].rsplit(":", 1)[1]).write_text("another one")
if os.environ.get("FLOW_WAITS") and os.environ["FLOW_WAITS"] in called:
    Path(os.environ["FLOW_TELL"]).write_text(str(os.getpid()))
    signal.pause()
if os.environ.get("FLOW_CHANGES") and os.environ["FLOW_CHANGES"] in called:
    Path(os.environ.get("FLOW_CHANGED", "written-meanwhile.txt")).write_text("by a step or by hand")
if os.environ.get("FLOW_NESTS") and os.environ["FLOW_NESTS"] in called:
    gate_script = next(p / "tools/gate" for p in (Path.cwd(), *Path.cwd().parents) if (p / "tools/gate").is_file())
    sys.exit(subprocess.run([sys.executable, str(gate_script), "extended"]).returncode)
if any(part in called for part in os.environ.get("FLOW_FAILS", "").split(";") if part):
    sys.exit(f"{name}: told to fail")
if name == "cargo" and arguments[:1] == ["test"] and "--no-run" in arguments:
    all_manifests = sorted(Path("crates").glob("*/Cargo.toml"))
    if "--workspace" in arguments:
        selected = [package(manifest) for manifest in all_manifests]
    else:
        wanted = {arguments[i + 1] for i, word in enumerate(arguments) if word == "-p" and i + 1 < len(arguments)}
        selected = [package(manifest) for manifest in all_manifests if manifest.parent.name in wanted]
    want_lib = "--lib" in arguments
    want_bins = "--bins" in arguments
    want_tests = {arguments[i + 1] for i, word in enumerate(arguments) if word == "--test" and i + 1 < len(arguments)}
    for pkg in selected:
        for target in pkg["targets"]:
            kind, tname = target["kind"][0], target["name"]
            if kind == "bin":
                # Production binary artifact (`profile.test == False`) must be ignored by test runners.
                print(json.dumps({"reason": "compiler-artifact", "package_id": f"path+file:///crates/{pkg['name']}#0.1.0",
                                  "manifest_path": pkg["manifest_path"], "target": {"name": tname, "kind": ["bin"]},
                                  "profile": {"test": False}, "executable": str(Path(os.environ["FLOW_BINS"]) / f"prod-{tname}")}))
            matches = (kind == "lib" and want_lib) or (kind == "bin" and want_bins) or (kind == "test" and tname in want_tests)
            if matches:
                stem = "scenarios" if (kind == "test" and tname == "scenarios") else f"{pkg['name']}_{kind}_{tname}"
                binary = ensure_binary(stem)
                print(json.dumps({"reason": "compiler-artifact", "package_id": f"path+file:///crates/{pkg['name']}#0.1.0",
                                  "manifest_path": pkg["manifest_path"], "target": {"name": tname, "kind": [kind]},
                                  "profile": {"test": True}, "executable": str(binary)}))
    sys.exit(0)
if name.endswith(f"-{BUILD_HASH}"):
    print(f"test result: ok. {len(taken()) - int(os.environ.get('FLOW_LEAVES_OUT', '0'))} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out")
if called.startswith("cargo test"):
    print("test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out")
'''
# The gate asks these for their versions after every step, so they start quicker than Python does.
VERSIONED = r'''#!/bin/sh
for name in $FLOW_KEPT_OUT; do
    if printenv "$name" >&2; then echo "leaked: $name" >&2; exit 1; fi
done
echo "NAME ${FLOW_VERSION_OF_NAME:-1.0.0}"
'''
TESTS = "cargo test --locked --no-fail-fast --workspace --all-features --profile test-release --quiet"
TESTS_NO_RUN = "cargo test --locked --workspace --all-features --profile test-release --quiet"
COST = "cost_of_projected_fight_and_full_vmix_at_240_hz"
WASM = "wasm32-unknown-unknown"
SCENARIOS_BIN = f"scenarios-{BUILD_HASH}"


def crate_binary_call(crate: str, kind: str, target: str) -> str:
    base = f"{crate}_{kind}_{target}-{BUILD_HASH} --include-ignored"
    if crate == "gemdota_testkit" and kind == "lib":
        return f"{base} --skip ::chromium::"
    if crate == "gemdota_audio" and kind == "lib":
        return f"{base} --skip {COST}"
    return base


def crate_binary_calls(crates: dict[str, tuple[str, tuple[str, ...]]] = CRATES) -> tuple[str, ...]:
    calls = []
    for name, (_needs, files) in sorted(crates.items()):
        if "src/lib.rs" in files:
            calls.append(crate_binary_call(name, "lib", name))
        if "src/main.rs" in files:
            calls.append(crate_binary_call(name, "bin", name))
        for file in sorted(files):
            if file.startswith("tests/") and file != "tests/scenarios.rs":
                target = Path(file).parent.name if file.endswith("/main.rs") else Path(file).stem
                calls.append(crate_binary_call(name, "test", target))
    return tuple(sorted(calls))


NATIVE_SCENARIO_CALLS = (
    f"{SCENARIOS_BIN} scenarios::clock:: --include-ignored --test-threads=4",
    f"{SCENARIOS_BIN} scenarios::menu:: --include-ignored --test-threads=4",
    f"{SCENARIOS_BIN} scenarios::menu_screens:: --include-ignored --skip ::chromium:: --test-threads=4",
)
BROWSER_SCENARIO_CALLS = (
    f"{SCENARIOS_BIN} --exact scenarios::hud::chromium::draws --test-threads=1 --include-ignored",
    f"{SCENARIOS_BIN} --exact scenarios::menu_screens::chromium::title --test-threads=1 --include-ignored",
)
STANDARD: dict[str, str | tuple[str, ...]] = {
    "test-gates": "test_gates.py", "test-other": "test_other.py", "gates": "gates.py", "no-wall-clock-tests": "no_wall_clock_tests.py",
    "red-ledger": "red_ledger.py check", "showcase-valid": "scenario_index.py --validate-showcase",
    "check-product": "check-product", "deny": "cargo deny check", "fmt": "cargo fmt -- --check",
    "scenarios-build": f"{TESTS_NO_RUN} --test scenarios --no-run --message-format=json-render-diagnostics",
    "scenarios": NATIVE_SCENARIO_CALLS,
    "tests-build": f"{TESTS_NO_RUN} --lib --bins --test sample --test ui --no-run --message-format=json-render-diagnostics",
    "tests": crate_binary_calls(),
    "doc-tests": f"{TESTS} --doc",
    "clippy": "cargo clippy --locked --workspace --all-targets --keep-going --all-features --profile test-release -- --no-deps -D warnings",
}
WASM_CHECK: dict[str, str | tuple[str, ...]] = {"wasm-check": f"cargo check --locked -p gemdota_web --target {WASM}"}
EXTENDED: dict[str, str | tuple[str, ...]] = {
    "provenance": "gates.py --provenance --dota-dir {game}",
    "capture-build": f"cargo build --locked --profile test-release -p gemdota_web --target {WASM} --features snapshot,deterministic-render",
    "browser-tests": BROWSER_SCENARIO_CALLS,
    "browser-units": f"{TESTS} --lib -- --test-threads=2 --include-ignored ::chromium::",
    "probe-media": "cargo build --locked --release -p gemdota_audio --example probe_media",
    "probe-page": f"cargo build --locked --release -p gemdota_web --target {WASM} --features snapshot,deterministic-render --example browser_probe",
    "audio-probe": "check.py",
}
FULL: dict[str, str | tuple[str, ...]] = WASM_CHECK | {
    "product-native": "product native", "product-web": "product web",
    "product-page": f"wasm-bindgen --target web --out-dir {{target}}/web-pkg {{target}}/{WASM}/release/gemdota_web.wasm",
    "transitions": "bench_transitions.py --runs 3 --assert-budgets",
    "sound-cost": f"{TESTS} --test audio -- --include-ignored --nocapture {COST}",
}
ALL = len(STANDARD)
STATIC = {name: STANDARD[name] for name in ("gates", "no-wall-clock-tests", "red-ledger", "showcase-valid", "check-product", "deny", "fmt")}
LINT = {"clippy": STANDARD["clippy"]}
IN_A_BROWSER = {"browser-tests", "browser-units", "audio-probe", "transitions"}
# What would let a step pass that does not pass for anybody else.
OVERRIDES = (
    "GEMDOTA_CAPTURE_PACK", "GEMDOTA_CAPTURE_OUT", "GEMDOTA_CAPTURE_DIR", "GEMDOTA_WEB_CAPTURE_PKG", "GEMDOTA_PROBE_PACK", "GEMDOTA_GOLDENS",
    "DOTAOSS_LUA_LOCAL_PACK", "DOTAOSS_COVERAGE_RECORD_PIN", "GATE_ANY", "RENDER_CAPTURE", "AUDIO_TARGET", "WASM_BINDGEN", "PYTHONOPTIMIZE",
    "RUST_TEST_SHUFFLE", "RUST_MIN_STACK", "RUSTC", "RUSTDOC", "CARGO", "RUSTC_BOOTSTRAP", "RUSTC_WORKSPACE_WRAPPER", "RUSTFLAGS", "RUSTDOCFLAGS",
    "CARGO_ENCODED_RUSTFLAGS", "CARGO_ENCODED_RUSTDOCFLAGS", "CARGO_BUILD_RUSTFLAGS", "CARGO_BUILD_TARGET", "CARGO_BUILD_RUSTC", "CARGO_BUILD_JOBS",
    "CARGO_UNSTABLE_BUILD_STD", "CARGO_PROFILE_TEST_RELEASE_DEBUG_ASSERTIONS", "CARGO_PROFILE_RELEASE_OPT_LEVEL",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
    "HEAVY_EXTRA_RUSTFLAGS", "WGPU_BACKEND", "WGPU_POWER_PREF", "WGPU_ADAPTER_NAME", "VK_ICD_FILENAMES", "VK_DRIVER_FILES", "VK_INSTANCE_LAYERS",
    "MESA_VK_DEVICE_SELECT", "LIBGL_ALWAYS_SOFTWARE", "DRI_PRIME", "CHROMIUM_FLAGS", "CHROME_DEVEL_SANDBOX",
)


class GateRepository(unittest.TestCase):
    """A scratch repository with the gate in it. What is under check there is a change of the build itself, so of every crate."""

    DECLARED = SCENES  # the scenarios that its sources hold

    def setUp(self):
        target = TOOLS.parent / "target"
        target.mkdir(exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=target)
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.repo = self.root / "repo"
        for name in OWN:
            text = (TOOLS / name).read_text()
            if name in STAND_IN_MODULES:
                marker = 'if __name__ == "__main__":'
                head, _, _ = text.partition(marker)
                body = "\n".join(f"    {line}" if line else "" for line in STAND_IN.splitlines()[1:])
                text = f"{head}{marker}\n{body}\n"
            self.write(f"tools/{name}", text, executable=True)
        for name in STAND_INS:
            self.write(name, STAND_IN, executable=True)
        for name, (needs, files) in CRATES.items():
            self.crate(name, *files, needs=needs)
        self.declare(*self.DECLARED)
        self.write(".gitignore", (TOOLS.parent / ".gitignore").read_text())
        for name in ("cargo", "wasm-bindgen"):
            self.write(f"../bin/{name}", STAND_IN, executable=True)
        for name in ("chromium", "rustc"):
            self.write(f"../bin/{name}", VERSIONED.replace("NAME", name.upper()), executable=True)
        self.game = self.root / "game"
        self.write("../game/pak01_dir.vpk", "")
        self.write("../game/steam.inf", "ClientVersion=1\n")
        self.trace = self.root / "trace"
        self.trace.touch()
        self.test_bins = self.root / "test-bins"
        clean = {name: value for name, value in os.environ.items()
                 if not name.startswith(("GEMDOTA", "DOTA", "GATE_", "FLOW_", "HEAVY", "CARGO", "RUST", "GIT_", "PYTHON"))}
        self.environment = clean | {
            "PATH": f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}", "FLOW_TRACE": str(self.trace),
            "FLOW_BINS": str(self.test_bins), "FLOW_SCENES": ";".join(SCENES), "GIT_CONFIG_GLOBAL": os.devnull,
            "DOTA_DIR": str(self.game), "HOME": str(self.root / "home"), "GEMDOTA_CHROMIUM": str(self.root / "bin/chromium"),
        }
        self.git("init", "-q", "-b", "work")
        self.commit()
        self.git("branch", "main")
        self.change()

    def change(self):
        self.write("Cargo.lock", "# another version of something\n")
        self.write("crates/sample/src/extra.rs", "fn extra() {}\n")

    def crate(self, name, *files, needs=""):
        self.write(f"crates/{name}/Cargo.toml", f'[package]\nname = "{name}"\n{needs}')
        for file in files:
            self.write(f"crates/{name}/{file}", "")

    def declare(self, *scenes):
        """Writes the sources of these scenarios."""
        modules = (scene.split("::") for scene in scenes)
        self.write("crates/gemdota_e2e/tests/scenarios.rs", "".join(
            f"{' '.join(f'mod {name} {{' for name in within)} #[test] fn {test}() {{}} {'}' * len(within)}\n" for *within, test in modules))

    def calls(self, *tables: dict[str, str | tuple[str, ...]]) -> list[str]:
        places = {"game": self.game, "target": self.repo.resolve() / "target"}
        expanded = [item for table in tables for value in table.values() for item in ((value,) if isinstance(value, str) else value)]
        return sorted(call.format(**places) if "{" in call else call for call in expanded)

    def write(self, name, text, executable=False):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        if executable:
            path.chmod(0o755)

    def git(self, *arguments):
        return subprocess.check_output(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments], cwd=self.repo,
                                       env=self.environment, text=True)

    def neighbour(self, name="neighbour", repository=True):
        """A crate beside the repository, in a repository of its own or in none."""
        directory = self.root / name
        self.write(f"../{name}/Cargo.toml", f'[package]\nname = "{name}"\n')
        self.write(f"../{name}/src/lib.rs", "fn near() {}\n")
        if repository:
            for command in (["init", "-q", "-b", "main"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "base"]):
                subprocess.run(["git", *command], cwd=directory, env=self.environment, check=True)
        return directory

    def commit(self, *arguments):
        self.git("add", ".")
        self.git("commit", "-qm", "base", *arguments)

    def gate(self, *arguments, **environment):
        return subprocess.run([sys.executable, "tools/gate", *arguments], cwd=self.repo, env=self.environment | environment, capture_output=True, text=True)

    def passes(self, *arguments, **environment):
        """The calls a passing gate made, in one order."""
        self.trace.write_text("")
        done = self.gate(*arguments, **environment)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertRegex(done.stdout.splitlines()[-1], r"^GATE-OK (pregate|standard|extended|full) \((\d+ crates?|all \d+ crates)\): ")
        self.told = done.stdout
        return sorted(self.trace.read_text().splitlines())

    def due(self, **environment) -> int:
        """How many steps of the standard tier have not passed with the tree as it is."""
        return len(self.due_of("standard", **environment))

    def due_of(self, tier: str, **environment) -> set[str]:
        """The steps of a tier that have not passed with the tree and the machine as they are."""
        done = self.gate(tier, "--dry-run", **environment)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        return set(re.findall(r"^  would   (\S+):", done.stdout, re.MULTILINE))

    def refused(self, status, message, *arguments, **environment):
        self.trace.write_text("")
        done = self.gate(*arguments, **environment)
        self.assertEqual(done.returncode, status, done.stdout + done.stderr)
        self.assertIn(message, done.stdout + done.stderr)
        self.assertNotIn("GATE-OK", done.stdout)
        return done.stdout + done.stderr


class GateFlow(GateRepository):
    # --- what a tier runs

    def test_a_standard_gate_runs_all_that_needs_no_browser(self):
        self.assertEqual(self.passes(), self.calls(STANDARD))
        self.assertIn(f"GATE-OK standard (all {len(CRATES)} crates): {ALL} steps ran, 0 had passed", self.told)
        n = len(crate_binary_calls())
        self.assertRegex(self.told, rf"ok      tests \S+ s \({n} passed, 0 failed, 0 ignored\)")

    def test_each_tier_holds_the_ones_before_it(self):
        self.assertEqual(self.passes("extended"), self.calls(STANDARD, EXTENDED))
        self.assertEqual(self.passes("full", "--again"), self.calls(STANDARD, EXTENDED, FULL))

    def test_each_check_that_fails_stops_the_gate_by_its_name(self):
        for name, call in (STANDARD | EXTENDED | FULL).items():
            sample = call[0] if isinstance(call, tuple) else call
            told = sample.format(game=self.game, target=self.repo.resolve() / "target")
            with self.subTest(step=name):
                self.refused(1, f"GATE-FAIL {name} after", "full", "--only", name, "--again", FLOW_FAILS=told)

    def failures(self, told):
        """The steps that a gate names at its end as failed."""
        return re.findall(r"^GATE-FAIL (\S+) after", told[told.rindex("\n  --      not started"):], re.MULTILINE)

    def test_every_static_check_that_fails_is_told_in_one_go_and_nothing_is_linted_or_built(self):
        for tier in ("standard", "extended", "full"):
            with self.subTest(tier=tier):
                failing = {name: STATIC[name] for name in ("fmt", "gates", "deny")}
                told = self.refused(1, "gates.py: told to fail", tier, "--again", FLOW_FAILS=";".join(failing.values()))
                self.assertEqual(set(self.failures(told)), set(failing))
                self.assertEqual(sorted(self.trace.read_text().splitlines()), self.calls(STATIC), "the others ran to their end")
                waiting = re.search(r"^  --      not started, because that failed: (.*)", told, re.MULTILINE)[1].split(", ")
                self.assertLessEqual(set(STANDARD) - set(STATIC), set(waiting))
        self.assertEqual(self.due(), ALL - len(STATIC) + len(failing), "what passed beside a failure is remembered")

    def test_every_lint_that_fails_is_told_in_one_go_and_nothing_is_tested(self):
        for tier in ("standard", "extended", "full"):
            with self.subTest(tier=tier):
                told = self.refused(1, "cargo: told to fail", tier, "--wasm", "--again", FLOW_FAILS="cargo clippy;cargo check")
                self.assertEqual(set(self.failures(told)), {"clippy", "wasm-check"})
                self.assertEqual(sorted(self.trace.read_text().splitlines()), self.calls(STATIC, LINT, WASM_CHECK))

    def test_what_builds_starts_after_the_last_lint_and_that_after_the_last_static_check(self):
        self.passes("full")
        order = self.trace.read_text().splitlines()
        linted = len(STATIC) + len(LINT | WASM_CHECK)
        self.assertEqual(sorted(order[:len(STATIC)]), self.calls(STATIC))
        self.assertEqual(sorted(order[len(STATIC):linted]), self.calls(LINT, WASM_CHECK))
        self.assertEqual(sorted(order[linted:]), sorted(set(self.calls(STANDARD, EXTENDED, FULL)) - set(order[:linted])))

    def test_no_check_waits_for_the_tests_of_the_tools(self):
        """They take longer than all of the checks together, so they run beside what builds."""
        told = self.refused(1, "GATE-FAIL doc-tests", FLOW_FAILS="--doc", FLOW_WAITS="test_other.py", FLOW_TELL=os.devnull)
        self.assertIn("  ok      clippy ", told)

    def test_a_tree_that_changes_under_a_static_check_stops_the_others(self):
        """What they would find is of neither tree."""
        told = self.refused(1, "the tree changed while it ran", FLOW_CHANGES="check-product", FLOW_WAITS="cargo deny", FLOW_TELL=os.devnull)
        self.assertEqual(len(set(re.findall(r"^GATE-FAIL .*", told, re.MULTILINE))), 1)

    def test_what_is_measured_runs_alone_after_everything_else(self):
        self.passes("full")
        order = self.trace.read_text().splitlines()
        self.assertEqual(order[-2:], [FULL["transitions"], FULL["sound-cost"]])
        self.assertEqual(sorted(order[:-2]), sorted(set(self.calls(STANDARD, EXTENDED, FULL)) - set(order[-2:])))

    def test_every_test_target_of_the_crates_runs(self):
        self.crate("other", "tests/more.rs", "tests/large/main.rs", "tests/large/part.rs")
        ran = self.passes()
        self.assertIn("--lib --bins --test large --test more --test sample --test ui --no-run", "\n".join(ran))
        self.assertIn(f"other_test_more-{BUILD_HASH} --include-ignored", ran)
        self.assertIn(f"other_test_large-{BUILD_HASH} --include-ignored", ran)

    # --- what reaches a step

    def test_no_override_that_could_weaken_a_check_reaches_a_step(self):
        """Nor the programs whose versions a pass is remembered by."""
        self.passes("full", FLOW_KEPT="1", GEMDOTA_PACK_CACHE="/packs", FLOW_KEPT_OUT=" ".join(OVERRIDES), **dict.fromkeys(OVERRIDES, "1"))
        self.assertEqual(self.passes("full"), [], "so what passed with them has passed without")

    def test_a_gate_in_a_git_hook_checks_its_own_repository(self):
        other = self.neighbour()
        self.passes(GIT_DIR=str(other / ".git"), GIT_INDEX_FILE=str(other / ".git/index"), FLOW_KEPT_OUT="GIT_DIR GIT_INDEX_FILE")

    def test_every_step_is_told_the_whole_path_that_cargo_builds_in(self):
        """Not all of them start in the checkout."""
        self.write("tools/product", "#!/bin/sh\necho $CARGO_TARGET_DIR > target/told\n", executable=True)
        (self.repo / "target").mkdir()
        self.refused(3, "GATE-PARTIAL", "full", "--only", "product-native", CARGO_TARGET_DIR="target-of-host")
        self.assertEqual((self.repo / "target/told").read_text(), f"{self.repo.resolve()}/target-of-host\n")

    def test_every_step_gets_a_persistent_per_build_shader_disk_cache(self):
        self.write(
            "tools/product",
            '#!/bin/sh\nprintf "%s\\n%s\\n%d\\n" "$__GL_SHADER_DISK_CACHE_PATH" "$__GL_SHADER_DISK_CACHE_SKIP_CLEANUP" "$(test -d "$__GL_SHADER_DISK_CACHE_PATH" && echo 1 || echo 0)" > target/shader_env\n',
            executable=True,
        )
        (self.repo / "target").mkdir()
        self.refused(
            3,
            "GATE-PARTIAL",
            "full",
            "--only",
            "product-native",
            __GL_SHADER_DISK_CACHE_PATH="/tmp/ignored",
            __GL_SHADER_DISK_CACHE_SKIP_CLEANUP="0",
        )
        self.assertEqual(
            (self.repo / "target/shader_env").read_text().splitlines(),
            [f"{self.repo.resolve()}/target/shader-cache", "1", "1"],
        )
        self.refused(3, "GATE-PARTIAL", "full", "--only", "product-native", "--again", CARGO_TARGET_DIR="target-of-host")
        self.assertEqual(
            (self.repo / "target/shader_env").read_text().splitlines(),
            [f"{self.repo.resolve()}/target-of-host/shader-cache", "1", "1"],
        )

    def test_what_cargo_builds_is_no_change_of_the_tree(self):
        self.passes(CARGO_TARGET_DIR="target-of-host")
        self.assertTrue((self.repo / "target-of-host/gate").is_dir())
        self.assertEqual(self.due(), 0)
        self.assertEqual(self.due(CARGO_TARGET_DIR=str(self.root / "builds")), 0)
        self.refused(2, "GATE-FAIL CARGO_TARGET_DIR is builds, which git does not ignore: ", CARGO_TARGET_DIR="builds")
        self.assertFalse((self.repo / "builds").exists())

    def test_the_tests_need_an_install_and_the_static_checks_do_not(self):
        for named in ("", "game", str(self.root / "absent")):
            told = self.refused(2, "GATE-FAIL DOTA_DIR must be the absolute path of an installed game/dota", DOTA_DIR=named)
            self.assertIn("scenarios, tests cannot run", told)
        self.assertEqual(self.trace.read_text(), "")
        self.refused(3, "GATE-PARTIAL", "--only", "gates", DOTA_DIR="")
        self.assertEqual(self.gate("--dry-run", DOTA_DIR="").returncode, 0)

    # --- what is remembered

    def test_nothing_that_passed_runs_again_with_the_same_tree(self):
        self.passes()
        self.assertEqual(self.passes(), [])
        self.assertIn(f"GATE-OK standard (all {len(CRATES)} crates): 0 steps ran, {ALL} had passed", self.told)
        self.assertEqual(self.passes("--again"), self.calls(STANDARD))

    def test_a_run_after_a_failure_goes_on_where_it_stopped(self):
        # The build of the scenarios still runs when the gate fails, and is stopped.
        told = self.refused(1, "GATE-FAIL doc-tests", FLOW_FAILS="--doc", FLOW_WAITS="--test scenarios", FLOW_TELL=os.devnull)
        passed = set(re.findall(r"^  ok +(\S+) \d+\.\d+ s", told, re.MULTILINE))
        self.assertLessEqual({*STATIC, *LINT, "tests"}, passed)
        calls = self.passes()
        reused = set(re.findall(r"^  passed  (\S+):", self.told, re.MULTILINE))
        ran_steps = set(re.findall(r"^  ok +(\S+) \d+\.\d+ s", self.told, re.MULTILINE))
        self.assertLessEqual(passed, reused)
        self.assertLessEqual({STANDARD["scenarios-build"], STANDARD["doc-tests"]}, set(calls))
        self.assertEqual(len(ran_steps) + len(reused), len(STANDARD))
        self.assertEqual(ran_steps | reused, set(STANDARD))
        self.assertEqual(ran_steps & reused, set())

    def test_per_unit_passes_are_cached_across_reruns_after_a_browser_scene_failure(self):
        # With browser concurrency=2 and 3 scenes: worker 2 holds `two` via `FLOW_WAITS` while worker 1 finishes `one`
        # (and records its pass) before picking up `three`, which then fails — guaranteeing `one` is cached deterministically.
        scenes = ("scenarios::a::chromium::one", "scenarios::b::chromium::two", "scenarios::c::chromium::three")
        env = {"FLOW_SCENES": ";".join(("scenarios::clock::ticks", *scenes))}
        self.declare("scenarios::clock::ticks", *scenes)
        self.passes(**env)
        self.refused(1, "GATE-FAIL browser-tests", "extended", "--only", "browser-tests",
                     FLOW_WAITS=scenes[1], FLOW_TELL=os.devnull, FLOW_FAILS=scenes[2], **env)
        self.trace.write_text("")
        done = self.gate("extended", "--only", "browser-tests", **env)
        self.assertEqual(done.returncode, 3, done.stdout + done.stderr)
        self.assertIn("  passed  browser-tests: 1 of 3 units earlier, with this very tree", done.stdout)
        rerun_calls = self.trace.read_text().splitlines()
        self.assertIn(STANDARD["scenarios-build"], rerun_calls)
        self.assertIn(EXTENDED["capture-build"], rerun_calls)
        self.assertNotIn(f"{SCENARIOS_BIN} --exact {scenes[0]} --test-threads=1 --include-ignored", rerun_calls)
        self.assertIn(f"{SCENARIOS_BIN} --exact {scenes[1]} --test-threads=1 --include-ignored", rerun_calls)
        self.assertIn(f"{SCENARIOS_BIN} --exact {scenes[2]} --test-threads=1 --include-ignored", rerun_calls)
        self.assertNotIn("browser-tests", self.due_of("extended", **env))
        self.assertNotIn("capture-build", self.due_of("extended", **env))
        self.assertNotIn("scenarios-build", self.due_of("extended", **env))

    def test_scenarios_that_the_index_does_not_see_as_they_are_fail_the_gate(self):
        for scenes, message in (
            ((*SCENES, "scenarios::clock::made_by_a_macro"), "1 test only in the binary: scenarios::clock::made_by_a_macro"),
            (SCENES[1:], "1 test only in the sources: scenarios::clock::ticks"),
        ):
            with self.subTest(message):
                told = self.refused(1, "GATE-FAIL scenarios", "--only", "scenarios", FLOW_SCENES=";".join(scenes))
                self.assertIn(f"tools/scenario_index.py does not match {SCENARIOS_BIN}: {message}", told)

    def test_a_test_binary_that_ends_well_before_all_its_tests_ran_fails_the_gate(self):
        for step in ("scenarios", "tests"):
            with self.subTest(step):
                self.assertIn("ran 0 of its 1 test", self.refused(1, f"GATE-FAIL {step}", "--only", step, FLOW_LEAVES_OUT="1"))

    def test_unopenable_unit_log_fails_gate_and_caches_nothing(self):
        blocker = self.repo / "target/gate/extended/browser-tests/scenarios.hud.chromium.draws.log"
        blocker.mkdir(parents=True)
        self.refused(1, "GATE-FAIL browser-tests", "extended", "--only", "browser-tests")
        self.assertIn("browser-tests", self.due_of("extended"))
        blocker.rmdir()
        done = self.gate("extended", "--only", "browser-tests")
        self.assertEqual(done.returncode, 3, done.stdout + done.stderr)
        self.assertNotIn("browser-tests", self.due_of("extended"))

    def test_per_module_and_per_crate_passes_are_cached_after_partial_failure(self):
        # Fail one native scenario module after another module can pass, then verify rerun skips already-passed modules.
        told = self.refused(1, "GATE-FAIL scenarios", "--only", "scenarios", FLOW_FAILS="scenarios::menu_screens::")
        cached_modules = set(re.findall(r"^  ok      scenarios (\S+)", told, re.MULTILINE))
        self.trace.write_text("")
        done = self.gate("--only", "scenarios")
        self.assertEqual(done.returncode, 3, done.stdout + done.stderr)
        rerun_trace = self.trace.read_text().splitlines()
        self.assertIn(NATIVE_SCENARIO_CALLS[2], rerun_trace)
        for module in cached_modules:
            self.assertFalse(any(f" {module} " in line for line in rerun_trace), f"cached module {module} re-ran")
        self.assertNotIn("scenarios", self.due_of("standard"))

        # Fail one crate binary in `tests`; already-completed crates must be remembered and omitted from the next `tests-build`.
        told_tests = self.refused(1, "GATE-FAIL tests", "--only", "tests", FLOW_FAILS="sample_test_sample")
        passed_binaries = set(re.findall(r"^  ok      tests (\S+)", told_tests, re.MULTILINE))
        self.trace.write_text("")
        done_tests = self.gate("--only", "tests")
        self.assertEqual(done_tests.returncode, 3, done_tests.stdout + done_tests.stderr)
        rerun_tests = self.trace.read_text().splitlines()
        self.assertIn(crate_binary_call("sample", "test", "sample"), rerun_tests)
        for unit_key in passed_binaries:
            crate, rest = unit_key.split("/", 1)
            kind, target = rest.split(":", 1)
            self.assertNotIn(crate_binary_call(crate, kind, target), rerun_tests, f"cached binary {unit_key} re-ran")
        self.assertNotIn("tests", self.due_of("standard"))

    def test_extended_and_full_run_only_what_no_earlier_tier_did(self):
        self.passes()
        # `scenarios-build` runs again for `browser-tests` because build steps are never remembered across trees.
        self.assertEqual(self.passes("extended"), self.calls({"scenarios-build": STANDARD["scenarios-build"]}, EXTENDED))
        self.assertEqual(self.passes("full"), self.calls(FULL))
        for tier in ("standard", "extended", "full"):
            self.assertEqual(self.passes(tier), [], tier)

    def test_a_step_alone_runs_with_all_the_builds_it_needs(self):
        self.refused(3, "GATE-PARTIAL", "full", "--only", "product-page")
        self.assertEqual(sorted(self.trace.read_text().splitlines()), self.calls({name: FULL[name] for name in ("product-web", "product-page")}))
        self.trace.write_text("")
        self.refused(3, "GATE-PARTIAL", "extended", "--only", "browser-tests")
        self.assertEqual(sorted(self.trace.read_text().splitlines()),
                         self.calls({"scenarios-build": STANDARD["scenarios-build"], "capture-build": EXTENDED["capture-build"],
                                     "browser-tests": EXTENDED["browser-tests"]}))

    def test_a_build_runs_again_for_the_step_that_takes_it_and_only_then(self):
        """Another tree may have written over what it had built, so its own pass says nothing."""
        self.refused(1, "GATE-FAIL browser-tests", "extended", FLOW_FAILS="scenarios::hud::chromium::draws")
        rerun = self.passes("extended")
        self.assertIn(EXTENDED["capture-build"], rerun)
        self.assertIn(STANDARD["scenarios-build"], rerun)
        self.assertEqual(self.passes("extended"), [])
        self.refused(3, "GATE-PARTIAL", "extended", "--only", "audio-probe", "--again")
        builds = {name: EXTENDED[name] for name in ("probe-media", "probe-page", "audio-probe")}
        self.assertEqual(sorted(self.trace.read_text().splitlines()), self.calls(builds))

    def test_any_change_of_the_tree_checks_it_anew_and_going_back_does_not(self):
        self.passes()
        self.write("crates/sample/src/extra.rs", "fn extra() { changed() }\n")
        self.assertEqual(self.due(), ALL)
        self.passes()
        self.git("add", ".")
        self.assertEqual(self.due(), 0, "staged or not, the content is the same")
        self.write("crates/sample/src/extra.rs", "fn extra() {}\n")
        self.assertEqual(self.due(), 0)
        self.commit()
        self.assertEqual(self.due(), 0, "a commit changes no content")

    def test_another_compiler_or_game_checks_everything_anew(self):
        self.passes()
        self.assertEqual(self.due(FLOW_VERSION_OF_RUSTC="1.0.1"), ALL)
        for name in ("game/steam.inf", "game/pak01_dir.vpk", "core/pak01_dir.vpk"):
            with self.subTest(name=name):
                self.write(f"../{name}", "of another build\n")
                self.assertEqual(self.due(), ALL)
                self.passes()

    def test_another_browser_or_bindgen_runs_again_what_starts_it_and_nothing_else(self):
        self.passes("full")
        other = self.root / "bin/chromium-of-somebody"
        self.write("../bin/chromium-of-somebody", (self.root / "bin/chromium").read_text(), executable=True)
        builds = {"scenarios-build", "capture-build", "probe-media", "probe-page", "product-web", "product-page"}
        of_a_page = IN_A_BROWSER - {"browser-units"}  # those open pages that no wasm-bindgen has made
        for what, environment, due in (("another path", {"GEMDOTA_CHROMIUM": str(other)}, IN_A_BROWSER),
                                       ("another version", {"FLOW_VERSION_OF_CHROMIUM": "2.0.0"}, IN_A_BROWSER),
                                       ("another bindgen", {"FLOW_VERSION_OF_WASM_BINDGEN": "2.0.0"}, of_a_page)):
            with self.subTest(what):
                self.assertEqual(self.due_of("full", **environment), due | builds)
                self.assertEqual(self.due(**environment), 0)
        self.assertEqual(self.due_of("full"), set())
        os.utime(self.root / "bin/chromium", (1, 1))
        self.assertEqual(self.due_of("full"), IN_A_BROWSER | builds, "a build of the same version")
        self.passes("full")
        self.write("../home/.cargo/bin/wasm-bindgen", STAND_IN, executable=True)
        self.assertEqual(self.due_of("full"), of_a_page | builds, "the audio probe and the test kit look there, too")

    def test_the_pictures_of_the_game_run_again_the_scenarios_that_look_for_them(self):
        self.passes("extended")
        self.write("../pictures/tower.png", "a tower")
        looking = {"scenarios-build", "scenarios", "browser-tests", "capture-build"}
        for name in gate_machine.PICTURES:
            with self.subTest(name=name):
                named = {name: str(self.root / "pictures")}
                self.assertEqual(self.due_of("extended", **named), looking)
                self.passes("extended", **named)
                self.assertEqual(self.due_of("extended", **named), set())
                (self.root / "pictures/tower.png").rename(self.root / "pictures/fort.png")
                self.assertEqual(self.due_of("extended", **named), looking)
                (self.root / "pictures/fort.png").rename(self.root / "pictures/tower.png")
        self.assertEqual(self.due_of("extended"), set())

    def test_a_machine_that_changes_while_a_step_runs_gives_no_pass(self):
        for part, step, call, file in (("the compiler, the game: one", "check-product", "check-product", "game/steam.inf"),
                                       ("browser, wasm-bindgen: one", "audio-probe", "check.py", "bin/chromium"),
                                       ("browser, wasm-bindgen, pictures: one", "browser-tests", "scenarios::hud::chromium::draws", "bin/chromium")):
            with self.subTest(file=file, step=step):
                target = self.root / file
                original = target.read_bytes()
                try:
                    self.refused(1, f"{part} of them changed while it ran", "extended", "--only", step, FLOW_UPDATES=f"{call}:{target}")
                    self.assertIn(step, self.due_of("extended"))
                finally:
                    target.write_bytes(original)

    def test_a_change_in_a_repository_beside_this_one_checks_everything_anew(self):
        for name in gate_flow.BESIDE:
            with self.subTest(name=name):
                near = self.neighbour(name)
                self.passes()
                kept = {path: path.read_bytes() for path in (near / ".git").rglob("*") if path.is_file()}
                self.assertEqual(self.due(), 0)
                (near / "src/lib.rs").write_text("fn near() { changed() }\n")
                self.assertEqual(self.due(), ALL)
                (near / "src/more.rs").write_text("fn more() {}\n")
                self.assertEqual(self.due(), ALL, "a file it does not track yet counts, too")
                (near / "src/more.rs").unlink()
                (near / "src/lib.rs").write_text("fn near() {}\n")
                self.assertEqual(self.due(), 0)
                self.assertEqual(kept, {path: path.read_bytes() for path in (near / ".git").rglob("*") if path.is_file()}, "the gate wrote into it")

    def test_a_crate_that_a_manifest_names_counts_with_or_without_a_repository_of_its_own(self):
        self.neighbour("far", repository=False)
        near = self.neighbour()
        with open(near / "Cargo.toml", "a") as manifest:
            manifest.write('[target."cfg(unix)".dev-dependencies]\nfar = { path = "../far" }\nabsent = { path = "../absent", optional = true }\n')
        self.write("Cargo.toml", '[workspace.dependencies]\nneighbour = { path = "../neighbour" }\n')
        self.passes()
        self.assertEqual(self.due(), 0)
        self.write("../far/src/lib.rs", "fn far() {}\n")
        self.assertEqual(self.due(), ALL)
        self.neighbour("absent")
        self.assertEqual(self.due(), ALL, "a crate that was not there is there now")

    def test_an_edit_in_the_second_in_which_the_index_was_written_is_seen(self):
        """Such an edit of the same length changes no date and no size that the index holds: git reads the file again because
        it is as new as the index."""
        self.git("config", "core.trustctime", "false")
        edited = self.repo / "crates/sample/src/extra.rs"
        edited.write_text("fn extra() { 1 }\n")
        os.utime(edited, (10**9, 10**9))
        self.git("add", ".")
        os.utime(self.repo / ".git/index", (10**9, 10**9))
        self.passes()
        edited.write_text("fn extra() { 2 }\n")
        os.utime(edited, (10**9, 10**9))
        self.assertEqual(self.due(), ALL)

    def test_a_tree_that_changes_while_it_is_checked_does_not_pass(self):
        self.refused(1, "the tree changed while it ran", FLOW_CHANGES="scenarios::clock::")
        (self.repo / "crates/gemdota_e2e/written-meanwhile.txt").unlink()
        self.assertIn(NATIVE_SCENARIO_CALLS[0], self.passes())
        self.neighbour("dotaoss")
        self.refused(1, "the tree changed while it ran, so what it checked is not known (git status --short, here and in ",
                     FLOW_CHANGES="scenarios::clock::", FLOW_CHANGED=str(self.root / "dotaoss/src/lib.rs"))

    def test_one_step_alone_is_no_pass(self):
        self.refused(3, "GATE-PARTIAL standard: only deny", "--only", "deny")
        self.assertEqual(self.trace.read_text(), "cargo deny check\n")
        self.refused(2, "no such step: no-such-step", "--only", "no-such-step")

    def test_a_dry_run_says_what_would_run_and_runs_nothing(self):
        done = self.gate("extended", "--dry-run", HEAVY="/no/governor/needed")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.trace.read_text(), "")
        self.assertIn("  would   audio-probe: python3 -B crates/gemdota_web/audio/probe/check.py\n", done.stdout)
        self.assertIn("  would   browser-tests: python3 -B tools/run_scenarios.py --mode browser --workspace\n", done.stdout)
        self.assertNotIn("GATE-OK", done.stdout)
        self.assertEqual(self.passes(), self.calls(STANDARD))

    # --- what is refused

    def test_what_cannot_be_read_is_refused(self):
        self.write("unreadable.txt", "cannot be indexed")
        (self.repo / "unreadable.txt").chmod(0)
        self.refused(2, "GATE-FAIL git add")
        (self.repo / "unreadable.txt").unlink()
        self.write("crates/sample/Cargo.toml", "[package\n")
        self.refused(2, "GATE-FAIL crates/sample/Cargo.toml: ")

    def test_a_second_gate_is_refused_at_once_with_the_first_ones_process_and_tier(self):
        with open(self.repo / ".git/gate.lock", "w") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            held.write("PID 4711, tier extended\n")
            held.flush()
            self.refused(75, "a gate already runs in this worktree (PID 4711, tier extended)")
            self.assertEqual(self.trace.read_text(), "")
        self.passes()

    def test_a_gate_within_a_gate_is_refused(self):
        self.refused(1, "GATE-FAIL scenarios after", FLOW_NESTS="scenarios::clock::")
        self.assertRegex((self.repo / "target/gate/standard/scenarios/scenarios.clock.log").read_text(),
                         r"a gate already runs in this worktree \(PID \d+, tier standard\)")

    def stopped(self, waits: str, number: signal.Signals, *gate_args: str, **environment) -> str:
        """Sends the gate a signal while the call `waits` runs. What it said, once neither it nor that call runs any more."""
        told = self.root / "told"
        os.mkfifo(told)
        telling = os.open(told, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, telling)
        flow = {"FLOW_WAITS": waits, "FLOW_TELL": str(told)}
        gate = subprocess.Popen([sys.executable, "tools/gate", *gate_args], cwd=self.repo, env=self.environment | flow | environment, stdout=subprocess.PIPE, text=True)
        ending = os.pidfd_open(gate.pid)
        self.addCleanup(os.close, ending)
        self.assertIn(telling, select.select([telling, ending], [], [])[0], "the gate ended before that call")
        step = os.pidfd_open(int(os.read(telling, 64)))
        self.addCleanup(os.close, step)
        gate.send_signal(number)
        said, _ = gate.communicate(timeout=600)
        self.assertEqual(gate.returncode, 1, said)
        self.assertIn(f"GATE-FAIL interrupted by {number.name}", said)
        self.assertNotIn("GATE-OK", said)
        self.assertEqual(select.select([step], [], [], 600)[0], [step], "the step outlived its gate")
        return said

    def test_a_gate_that_is_stopped_stops_its_steps(self):
        self.stopped("scenarios::clock::", signal.SIGTERM)
        self.assertIn(NATIVE_SCENARIO_CALLS[0], self.passes())

    def test_a_gate_that_is_stopped_during_browser_scene_reaps_it(self):
        self.stopped("scenarios::hud::chromium::draws", signal.SIGTERM, "extended", "--only", "browser-tests")
        self.assertIn("browser-tests", self.due_of("extended"))

    # --- the governor and the audit of the builds

    def governor(self, audit: str = STAND_IN, before: str = "") -> Path:
        runs = before + 'sys.stdout.flush()\ncommand = arguments[arguments.index("--") + 1:]\nos.execvp(command[0], command)\n'
        self.write("../governor/heavy.py", f"{STAND_IN}\n{runs}", executable=True)
        self.write("../governor/build_audit.py", audit)
        return self.root / "governor/heavy.py"

    def test_every_step_that_builds_or_measures_waits_for_the_governor_by_itself(self):
        heavy = str(self.governor())
        calls = self.passes("full", HEAVY=heavy)
        # `env -v` says when it starts the command, which may say nothing for minutes. The governor looks past it.
        asked = {call.split(" -- env -v ", 1)[1]: call.split(" -- ")[0] for call in calls if call.startswith("heavy.py")}
        static = {name for name in STANDARD | EXTENDED if name.startswith(("test-", "gates", "no-", "red-", "showcase-", "check-", "deny", "fmt", "provenance"))}
        non_static_calls = self.calls(
            {k: v for k, v in STANDARD.items() if k not in static},
            {k: v for k, v in EXTENDED.items() if k not in static},
            FULL,
        )
        self.assertEqual(len(asked), len(non_static_calls))
        # Each native module, browser scene, and crate test binary gets its own governor lease (never wrapped in one outer runner).
        self.assertFalse([cmd for cmd in asked if "run_scenarios.py" in cmd])
        self.assertEqual(asked[STANDARD["scenarios-build"]], "heavy.py --mem 4G --vram 0")
        self.assertEqual(asked[STANDARD["tests-build"]], "heavy.py --mem 4G --vram 0")
        scenarios_bin = str(self.test_bins / SCENARIOS_BIN)
        e2e_dir = f"CARGO_MANIFEST_DIR={(self.repo / 'crates/gemdota_e2e').resolve()}"
        ui_dir = f"CARGO_MANIFEST_DIR={(self.repo / 'crates/gemdota_ui').resolve()}"
        self.assertEqual(asked[f"{e2e_dir} {scenarios_bin} scenarios::clock:: --include-ignored --test-threads=4"], "heavy.py --mem 4G")
        self.assertEqual(asked[f"{e2e_dir} {scenarios_bin} scenarios::menu_screens:: --include-ignored --skip ::chromium:: --test-threads=4"], "heavy.py --mem 4G")
        self.assertEqual(asked[f"{e2e_dir} {scenarios_bin} --exact scenarios::hud::chromium::draws --test-threads=1 --include-ignored"],
                         "heavy.py --mem 5G --vram 4G")
        self.assertEqual(asked[f"{ui_dir} {self.test_bins}/gemdota_ui_lib_gemdota_ui-{BUILD_HASH} --include-ignored"], "heavy.py --mem 2G")
        self.assertEqual([call for call, how in asked.items() if "--bench" in how], [f"python3 -B tools/{FULL['transitions']}"], "nothing else judges time")
        self.assertEqual(asked[FULL["sound-cost"]], "heavy.py --mem 1G --vram 0")
        self.assertEqual([call for call in calls if not call.startswith(("heavy.py", "build_audit.py"))], self.calls(STANDARD, EXTENDED, FULL))
        self.assertEqual(self.passes("full", HEAVY=heavy), [], "what passed needs no room on the machine")

    def test_a_step_that_waited_in_the_queue_says_for_what_and_how_long(self):
        waits = 'if "--bench" in arguments:\n    print("heavy: queued (#1): bench: another benchmark is running")\n'
        self.passes("full", HEAVY=str(self.governor(before=waits)))
        self.assertRegex(self.told, r"ok      transitions \S+ s, of that \d+\.\d s in the queue \(bench: another benchmark is running\)\n")
        self.assertRegex(self.told, r"ok      sound-cost \S+ s \(3 passed, 0 failed, 1 ignored\)\n")

    def test_the_governor_is_found_where_its_home_is_named_and_beside_the_repository(self):
        self.governor()
        for environment in ({"HEAVY": str(self.root / "governor")}, {"HEAVY_HOME": str(self.root / "governor")}, {}):
            with self.subTest(environment=environment):
                if not environment:
                    (self.root / "governor").rename(self.root / "heavy")
                calls = self.passes("full", "--again", FLOW_GOVERNED="1", **environment)
                self.assertIn(f"heavy.py --bench --mem 5G --vram 3G -- env -v python3 -B tools/{FULL['transitions']}", calls)
                self.assertTrue([call for call in calls if call.startswith("build_audit.py check")])

    def test_a_governor_that_is_not_where_it_is_said_to_be_is_refused(self):
        self.refused(2, "GATE-FAIL HEAVY names no resource governor: /no/such/heavy.py", HEAVY="/no/such/heavy.py")
        self.assertEqual(self.trace.read_text(), "")

    def test_a_gate_under_the_governor_does_not_ask_it_again(self):
        calls = self.passes("extended", HEAVY=str(self.governor()), HEAVY_ACTIVE="1")
        self.assertFalse([call for call in calls if call.startswith("heavy.py")])

    def test_nothing_is_measured_without_processors_of_its_own_unsaid(self):
        heavy = str(self.governor())
        told = self.refused(2, "transitions cannot be measured inside heavy.py: run tools/gate full directly", "full", HEAVY=heavy,
                            HEAVY_ACTIVE="1")
        self.assertEqual((self.trace.read_text(), told.count("\n")), ("", 1))
        self.assertEqual(len(self.due_of("full", HEAVY=heavy, HEAVY_ACTIVE="1")), len(STANDARD | EXTENDED | FULL))
        self.passes("full")
        self.assertIn("no resource governor (HEAVY, HEAVY_HOME, ../heavy): transitions will be measured beside whatever else", self.told)
        self.passes("full", HEAVY=heavy, HEAVY_ACTIVE="1")  # they have passed

    def test_the_builds_are_audited_where_the_governor_is_there(self):
        self.passes()
        self.assertIn("build-audit: skipped (no build_audit.py beside the resource governor)", self.told)
        heavy = str(self.governor())
        calls = [call for call in self.passes("--again", HEAVY=heavy) if call.startswith("build_audit.py")]
        self.assertRegex(calls[0], rf"^build_audit.py check --baseline \S+ --workspace {self.repo.resolve()} --target-dir {self.repo.resolve()}/target ")
        self.assertRegex(calls[1], r"^build_audit.py snapshot --out \S+$")
        self.refused(1, "GATE-FAIL build-audit", "--again", HEAVY=heavy, FLOW_FAILS="build_audit.py check")

    def test_a_gate_that_compiled_nothing_passes_and_an_audit_that_broke_does_not(self):
        answers = "import sys\nif sys.argv[1] == 'check':\n    print('build audit: {}', file=sys.stderr)\n    sys.exit(2)\n"
        self.passes(HEAVY=str(self.governor(answers.format("nothing was built in target"))))
        self.assertRegex(self.told, r"ok      build-audit \S+ s \(nothing was built\)")
        self.refused(1, "GATE-FAIL build-audit", "--again", HEAVY=str(self.governor(answers.format("the counters of the cache cannot be read"))))

    def test_a_signal_during_the_audit_of_the_builds_stops_the_gate(self):
        self.stopped("build_audit.py check", signal.SIGINT, HEAVY=str(self.governor()))

    def test_precheck_is_the_standard_gate(self):
        done = subprocess.run(["tools/precheck", "--dry-run"], cwd=self.repo, env=self.environment, capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn(f"gate: a dry run of standard: {ALL} steps would run", done.stdout)


class WatchedPassed(gate_flow.Passed):
    """Refuses to tell what passed to a thread that does not hold the lock."""

    @property
    def steps(self):
        assert self.lock.locked(), "read while another thread may add to it"
        return self.known

    @steps.setter
    def steps(self, steps):
        self.known = steps


class RunnerAlone(unittest.TestCase):
    """The parts of the runner that several threads, several gates or a signal reach at once."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.enterContext(mock.patch.object(gate_flow, "tree_key", lambda: "tree"))
        self.enterContext(mock.patch.object(gate_machine, "key", lambda: "machine"))
        self.enterContext(contextlib.redirect_stdout(None))

    def runner(self, *steps, passed=gate_flow.Passed):
        return gate_flow.Runner(list(steps), passed(self.directory / "passed", "tree"), "tree", "machine", self.directory, again=False)

    def test_what_passed_is_read_only_under_its_lock(self):
        step = Step("tests", STATIC_LANE, ("true",))
        with contextlib.closing(self.runner(step, passed=WatchedPassed)) as runner:
            self.assertIs(runner.due(step), step)
            runner.passed.add("tests")
            self.assertIsNone(runner.due(step))

    def test_what_ran_is_counted_only_under_the_lock(self):
        class Watched(list):
            def append(self, step):
                assert runner.lock.locked(), "another thread may add to it"
                super().append(step)

        with contextlib.closing(self.runner(Step("tests", STATIC_LANE, ("true",)))) as runner:
            runner.tally = gate_flow.Tally(Watched(), Watched())
            runner.take(runner.steps["tests"])
            runner.take(runner.steps["tests"])
            self.assertEqual((runner.tally.ran, runner.tally.reused), (["tests"], ["tests"]))

    def test_the_wait_in_the_queue_ends_with_the_first_word_that_is_not_of_the_governor(self):
        log, now = self.directory / "step.log", iter((100, 401.1))
        with open(log, "w", buffering=1) as said:
            queue = gate_flow.Queue(log, clock=lambda: next(now))
            for line in ("", "heavy: queued (#2): ram: 3 GiB short\n", "heavy: queued (#1): bench: another one is running\n", "heavy: ignored RUSTFLAGS\n", "execut"):
                said.write(line)
                said.flush()
                self.assertFalse(queue.is_over(), line)
            said.write("ing: cargo\n")
            self.assertTrue(queue.is_over())
            said.write("test result: ok.\n")
            self.assertTrue(queue.is_over(), "and asks for no other time")
        self.assertEqual(str(queue), ", of that 301.1 s in the queue (bench: another one is running)")

    def test_a_step_that_did_not_wait_in_the_queue_says_nothing_of_it(self):
        log = self.directory / "step.log"
        log.write_bytes(b"heavy: ignored RUSTFLAGS\nexecuting: cargo\n\xff\n")
        queue = gate_flow.Queue(log, clock=lambda: 0)
        self.assertTrue(queue.is_over())
        self.assertEqual(str(queue), "")
        queue = gate_flow.Queue(self.directory / "cleaned meanwhile.log")
        self.assertFalse(queue.is_over())
        self.assertEqual(str(queue), "")

    def test_what_another_gate_pruned_first_is_no_failure(self):
        passed = gate_flow.Passed(self.directory, "tree")
        for number in range(gate_flow.TREES_KEPT + 3):
            (self.directory / f"{number}").touch()
            os.utime(self.directory / f"{number}", (number, number))
        listed = Path.iterdir
        with mock.patch.object(Path, "iterdir", lambda directory: iter([directory / "pruned meanwhile", *listed(directory)])):
            passed.add("fmt")
        self.assertEqual({path.name for path in self.directory.iterdir()}, {"tree", *map(str, range(4, gate_flow.TREES_KEPT + 3))})

    def test_a_signal_does_not_wait_for_a_lock_that_its_own_thread_holds(self):
        """In a process of its own, which a handler that waits would never leave."""
        code = f"""if True:
            import contextlib, signal
            from pathlib import Path
            import gate_flow
            from gate_steps import STATIC, Step
            directory = Path({str(self.directory)!r})
            step = Step("fmt", STATIC, ("touch", "{self.directory}/ran"))
            with contextlib.closing(gate_flow.Runner([step], gate_flow.Passed(directory, "tree"), "tree", "machine", directory, again=False)) as runner:
                with gate_flow.stopped_by_signals(runner), runner.lock:
                    signal.raise_signal(signal.SIGTERM)
                    signal.raise_signal(signal.SIGINT)
                print(runner.run({{"fmt"}}), runner.outcome())
        """
        done = subprocess.run([sys.executable, "-B", "-c", code], cwd=TOOLS, capture_output=True, text=True, timeout=600)
        self.assertEqual(done.stdout.splitlines(), ["GATE-FAIL interrupted by SIGTERM", "False GATE-FAIL interrupted by SIGTERM"], done.stderr)
        self.assertFalse((self.directory / "ran").exists())

    def test_a_signal_stops_the_steps_although_the_main_thread_sleeps_through_it(self):
        """Python runs a handler in the main thread alone, and nothing wakes that for a signal that came just before it slept."""
        stopping = []

        def elsewhere():
            signal.pthread_kill(threading.get_ident(), signal.SIGTERM)
            stopping.append(runner.is_stopping())

        with contextlib.closing(self.runner()) as runner, gate_flow.stopped_by_signals(runner):
            thread = threading.Thread(target=elsewhere)
            thread.start()
            thread.join()
            self.assertEqual(stopping, [True])
            self.assertEqual(runner.outcome(), "GATE-FAIL interrupted by SIGTERM")

    def test_a_gate_that_another_signal_has_stopped_does_not_pass(self):
        """Any signal with a handler wakes what waits, so the steps stop. Nothing was checked by them."""
        earlier = signal.signal(signal.SIGUSR1, lambda *_: None)
        self.addCleanup(signal.signal, signal.SIGUSR1, earlier)
        with contextlib.closing(self.runner(Step("fmt", STATIC_LANE, ("true",)))) as runner, gate_flow.stopped_by_signals(runner):
            signal.raise_signal(signal.SIGUSR1)
            self.assertFalse(runner.run({"fmt"}))
            self.assertEqual(runner.outcome(), "GATE-FAIL stopped by signal")
            self.assertEqual(runner.tally.ran, [])

    def test_a_runner_leaves_no_descriptor_open_whether_it_passes_or_fails(self):
        before = os.listdir("/proc/self/fd")
        for command, passes in (("true", True), ("false", False)):
            with self.subTest(command=command), contextlib.closing(self.runner(Step(command, MEASURED, (command,)))) as runner:
                self.assertEqual(runner.run({command}), passes)
            self.assertEqual(os.listdir("/proc/self/fd"), before)

    def test_a_step_that_is_gone_when_it_is_stopped_is_no_failure_of_the_gate(self):
        with contextlib.closing(self.runner()) as runner:
            step = subprocess.Popen(["cat"], stdin=subprocess.PIPE, start_new_session=True)

            def gone(_group, _number):
                step.stdin.close()
                raise ProcessLookupError

            runner.interrupt(signal.SIGTERM)
            with mock.patch.object(os, "killpg", gone):
                self.assertIsNone(runner.wait(step))

    def test_take_per_unit_refuses_duplicate_unit_keys_and_never_caches_a_pass(self):
        fake = self.directory / "unit.sh"
        fake.write_text('#!/bin/sh\necho "test result: ok. 1 passed; 0 failed; 0 ignored"\nexit 0\n')
        fake.chmod(0o755)
        dup_key = "gemdota_e2e/test:scenarios scenarios::sounds::1-of-2"
        units = [
            gate_flow.run_scenarios.Unit(dup_key, (str(fake), "a"), "1G", None, "gemdota_e2e", None, ("a",)),
            gate_flow.run_scenarios.Unit(dup_key, (str(fake), "b"), "1G", None, "gemdota_e2e", None, ("b",)),
        ]
        step = Step("pregate-tests", "tests", ("x",), per_unit_from="pregate-build", per_unit_mode="wanted", part="p")
        with contextlib.closing(self.runner(step)) as runner:
            with mock.patch.object(runner, "discover_units", return_value=units):
                runner.take_per_unit(step)
                self.assertIn("duplicate unit key", runner.outcome() or "")
                self.assertEqual(runner.passed.steps, set())
                self.assertEqual(runner.tally.ran, [])


if __name__ == "__main__":
    unittest.main()
