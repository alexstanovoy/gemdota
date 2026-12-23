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
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
import gate_flow
from gate_steps import MEASURED, STATIC as STATIC_LANE, Step

OWN = ("gate", "gate_flow.py", "gate_steps.py", "precheck")
STAND_INS = ("tools/bench_transitions.py", "tools/check-product", "tools/gates.py", "tools/no_wall_clock_tests.py", "tools/product",
             "tools/test_gates.py", "tools/test_other.py", "crates/gemdota2_web/audio/probe/check.py")
# Each stand-in tells its name and arguments. FLOW_FAILS names the calls that fail, by any part of them.
STAND_IN = r'''#!/usr/bin/env python3
import os, signal, subprocess, sys
from pathlib import Path
name, arguments = Path(sys.argv[0]).name, sys.argv[1:]
called = " ".join([name, *arguments])
if name == "rustc":
    print(os.environ.get("FLOW_COMPILER", "rustc 1.0.0"))
    sys.exit(0)
with open(os.environ["FLOW_TRACE"], "a") as file:
    file.write(called + "\n")
leaked = sorted(key for key in os.environ if key.startswith(("GEMDOTA_CAPTURE", "GEMDOTA2_", "GEMDOTA_WEB_CAPTURE", "GEMDOTA_PROBE", "GATE_", "PYTHON", "CARGO_PROFILE_", "GIT_DIR"))
                or key.endswith(("RUSTFLAGS", "RUSTDOCFLAGS", "_RUNNER")) or key in ("RENDER_CAPTURE", "AUDIO_TARGET", "WASM_BINDGEN", "RUST_TEST_SHUFFLE"))
if leaked:
    sys.exit(f"leaked: {leaked}")
if os.environ.get("FLOW_KEPT") and "GEMDOTA_PACK_CACHE" not in os.environ:
    sys.exit("the place of the packs is lost")
if "--skip ::chromium::" in called and os.environ.get("GEMDOTA_NO_BROWSER") != "1":
    sys.exit("a browser may start")
if os.environ.get("FLOW_WAITS") and os.environ["FLOW_WAITS"] in called:
    Path(os.environ["FLOW_TELL"]).write_text(str(os.getpid()))
    signal.pause()
if os.environ.get("FLOW_CHANGES") and os.environ["FLOW_CHANGES"] in called:
    Path(os.environ.get("FLOW_CHANGED", "written-meanwhile.txt")).write_text("by a step or by hand")
if os.environ.get("FLOW_NESTS") and os.environ["FLOW_NESTS"] in called:
    sys.exit(subprocess.run([sys.executable, "tools/gate", "extended"]).returncode)
if any(part in called for part in os.environ.get("FLOW_FAILS", "").split(";") if part):
    sys.exit(f"{name}: told to fail")
if called.startswith("cargo test"):
    print("test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out")
'''
TESTS = "cargo test --locked --no-fail-fast --workspace --all-features --profile test-release --quiet"
COST = "cost_of_projected_fight_and_full_vmix_at_240_hz"
WASM = "wasm32-unknown-unknown"
STANDARD = {
    "test-gates": "test_gates.py", "test-other": "test_other.py", "gates": "gates.py", "no-wall-clock-tests": "no_wall_clock_tests.py",
    "check-product": "check-product", "deny": "cargo deny check", "fmt": "cargo fmt --all -- --check",
    "scenarios": f"{TESTS} --test scenarios -- --test-threads=12 --include-ignored --skip ::chromium::",
    "tests": f"{TESTS} --lib --bins --test sample -- --include-ignored --skip ::chromium:: --skip {COST}",
    "doc-tests": f"{TESTS} --doc",
    "clippy": "cargo clippy --locked --workspace --all-targets --all-features --profile test-release -- -D warnings",
    "wasm-check": f"cargo check --locked -p gemdota2_web --target {WASM}",
}
EXTENDED = {
    "provenance": "gates.py --provenance --dota-dir {game}",
    "capture-build": f"cargo build --locked --profile test-release -p gemdota2_web --target {WASM} --features snapshot,deterministic-render",
    "browser-tests": f"{TESTS} --lib --test scenarios -- --test-threads=2 --include-ignored ::chromium::",
    "probe-media": "cargo build --locked --release -p gemdota2_audio --example probe_media",
    "probe-page": f"cargo build --locked --release -p gemdota2_web --target {WASM} --features snapshot,deterministic-render --example browser_probe",
    "audio-probe": "check.py",
}
FULL = {
    "product-native": "product native", "product-web": "product web",
    "product-page": f"wasm-bindgen --target web --out-dir {{target}}/web-pkg {{target}}/{WASM}/release/gemdota2_web.wasm",
    "transitions": "bench_transitions.py --runs 3 --assert-budgets",
    "sound-cost": f"{TESTS} --test audio -- --include-ignored --nocapture {COST}",
}
ALL = len(STANDARD)


class GateFlow(unittest.TestCase):
    def setUp(self):
        target = TOOLS.parent / "target"
        target.mkdir(exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=target)
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.repo = self.root / "repo"
        for name in OWN:
            self.write(f"tools/{name}", (TOOLS / name).read_text(), executable=True)
        for name in STAND_INS:
            self.write(name, STAND_IN, executable=True)
        self.write("crates/sample/src/lib.rs", "fn sample() {}\n")
        self.write("crates/sample/tests/sample.rs", "")
        self.write("crates/sample/tests/scenarios.rs", "")
        self.write(".gitignore", "/target/\n__pycache__/\n")
        for name in ("cargo", "rustc", "wasm-bindgen"):
            self.write(f"../bin/{name}", STAND_IN, executable=True)
        self.game = self.root / "game"
        self.write("../game/pak01_dir.vpk", "")
        self.write("../game/steam.inf", "ClientVersion=1\n")
        self.trace = self.root / "trace"
        self.trace.touch()
        clean = {name: value for name, value in os.environ.items()
                 if not name.startswith(("GEMDOTA", "DOTA", "GATE_", "FLOW_", "HEAVY", "CARGO", "RUST", "GIT_", "PYTHON"))}
        self.environment = clean | {
            "PATH": f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}", "FLOW_TRACE": str(self.trace), "GIT_CONFIG_GLOBAL": os.devnull,
            "DOTA_DIR": str(self.game),
        }
        self.git("init", "-q", "-b", "work")
        self.commit()
        self.write("crates/sample/src/extra.rs", "fn extra() {}\n")  # the change under check

    def calls(self, *tables: dict[str, str]) -> list[str]:
        places = {"game": self.game, "target": self.repo.resolve() / "target"}
        return sorted(call.format(**places) if "{" in call else call for table in tables for call in table.values())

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
        self.assertRegex(done.stdout.splitlines()[-1], r"^GATE-OK (standard|extended|full) \(")
        self.told = done.stdout
        return sorted(self.trace.read_text().splitlines())

    def due(self, **environment) -> int:
        """How many steps of the standard tier have not passed with the tree as it is."""
        done = self.gate("--dry-run", **environment)
        return int(re.search(r"standard: (\d+) steps would run", done.stdout)[1])

    def refused(self, status, message, *arguments, **environment):
        self.trace.write_text("")
        done = self.gate(*arguments, **environment)
        self.assertEqual(done.returncode, status, done.stdout + done.stderr)
        self.assertIn(message, done.stdout + done.stderr)
        self.assertNotIn("GATE-OK", done.stdout)
        return done.stdout + done.stderr

    # --- what a tier runs

    def test_a_standard_gate_runs_all_that_needs_no_browser(self):
        self.assertEqual(self.passes(), self.calls(STANDARD))
        self.assertIn("GATE-OK standard (12 steps ran, 0 had passed", self.told)
        self.assertRegex(self.told, r"ok      tests \S+ s \(3 passed, 0 failed, 1 ignored\)")

    def test_each_tier_holds_the_ones_before_it(self):
        self.assertEqual(self.passes("extended"), self.calls(STANDARD, EXTENDED))
        self.assertEqual(self.passes("full", "--again"), self.calls(STANDARD, EXTENDED, FULL))

    def test_each_check_that_fails_stops_the_gate_by_its_name(self):
        for name, call in (STANDARD | EXTENDED | FULL).items():
            told = call.format(game=self.game, target=self.repo.resolve() / "target")
            with self.subTest(step=name):
                self.refused(1, f"GATE-FAIL {name} after", "full", "--only", name, "--again", FLOW_FAILS=told)

    def test_what_is_measured_runs_alone_after_everything_else(self):
        self.passes("full")
        order = self.trace.read_text().splitlines()
        self.assertEqual(order[-2:], [FULL["transitions"], FULL["sound-cost"]])
        self.assertEqual(sorted(order[:-2]), sorted(set(self.calls(STANDARD, EXTENDED, FULL)) - set(order[-2:])))

    def test_every_test_target_of_the_crates_runs(self):
        self.write("crates/other/tests/more.rs", "")
        self.assertIn("--lib --bins --test more --test sample --", "\n".join(self.passes()))

    # --- what reaches a step

    def test_no_override_that_could_weaken_a_check_reaches_a_step(self):
        overrides = ("GEMDOTA_CAPTURE_PACK", "GEMDOTA_CAPTURE_OUT", "GEMDOTA2_CAPTURE_DIR", "GEMDOTA_WEB_CAPTURE_PKG", "GEMDOTA_PROBE_PACK", "GATE_ANY",
                     "RENDER_CAPTURE", "AUDIO_TARGET", "WASM_BINDGEN", "PYTHONOPTIMIZE", "RUST_TEST_SHUFFLE", "CARGO_PROFILE_TEST_RELEASE_DEBUG_ASSERTIONS",
                     "CARGO_PROFILE_RELEASE_OPT_LEVEL", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS",
                     "CARGO_BUILD_RUSTFLAGS", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "HEAVY_EXTRA_RUSTFLAGS")
        self.passes("full", FLOW_KEPT="1", GEMDOTA_PACK_CACHE="/packs", **dict.fromkeys(overrides, "1"))

    def test_a_gate_in_a_git_hook_checks_its_own_repository(self):
        other = self.neighbour()
        self.passes(GIT_DIR=str(other / ".git"), GIT_INDEX_FILE=str(other / ".git/index"))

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
        self.assertIn("GATE-OK standard (0 steps ran, 12 had passed", self.told)
        self.assertEqual(self.passes("--again"), self.calls(STANDARD))

    def test_a_run_after_a_failure_goes_on_where_it_stopped(self):
        # `deny` still runs when the gate fails, and is stopped. Which other steps have ended by then depends on the load.
        told = self.refused(1, "GATE-FAIL doc-tests", FLOW_FAILS="--doc", FLOW_WAITS="cargo deny", FLOW_TELL=os.devnull)
        passed = set(re.findall(r"^  ok +(\S+)", told, re.MULTILINE))
        self.assertIn("tests", passed)
        calls = self.passes()
        reused = set(re.findall(r"^  passed  (\S+):", self.told, re.MULTILINE))
        self.assertLessEqual(passed, reused)
        self.assertLessEqual({STANDARD["deny"], STANDARD["doc-tests"]}, set(calls))
        self.assertEqual(len(calls) + len(reused), len(STANDARD))

    def test_extended_and_full_run_only_what_no_earlier_tier_did(self):
        self.passes()
        self.assertEqual(self.passes("extended"), self.calls(EXTENDED))
        self.assertEqual(self.passes("full"), self.calls(FULL))
        for tier in ("standard", "extended", "full"):
            self.assertEqual(self.passes(tier), [], tier)

    def test_a_build_runs_again_for_the_step_that_takes_it_and_only_then(self):
        """Another tree may have written over what it had built, so its own pass says nothing."""
        self.refused(1, "GATE-FAIL browser-tests", "extended", FLOW_FAILS="--include-ignored ::chromium::")
        self.assertIn(EXTENDED["capture-build"], self.passes("extended"))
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
        self.assertEqual(self.due(FLOW_COMPILER="rustc 1.0.1"), ALL)
        self.write("../game/steam.inf", "ClientVersion=2\n")
        self.assertEqual(self.due(), ALL)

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
        self.refused(1, "the tree changed while it ran", FLOW_CHANGES="--test scenarios")
        (self.repo / "written-meanwhile.txt").unlink()
        self.assertIn(STANDARD["scenarios"], self.passes())
        self.neighbour("dotaoss")
        self.refused(1, "the tree changed while it ran, so what it checked is not known (git status --short, here and in ",
                     FLOW_CHANGES="--test scenarios", FLOW_CHANGED="../dotaoss/src/lib.rs")

    def test_one_step_alone_is_no_pass(self):
        self.refused(3, "GATE-PARTIAL standard: only deny", "--only", "deny")
        self.assertEqual(self.trace.read_text(), "cargo deny check\n")
        self.refused(2, "no such step: no-such-step", "--only", "no-such-step")

    def test_a_dry_run_says_what_would_run_and_runs_nothing(self):
        done = self.gate("extended", "--dry-run", HEAVY="/no/governor/needed")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.trace.read_text(), "")
        self.assertIn("  would   audio-probe: python3 -B crates/gemdota2_web/audio/probe/check.py\n", done.stdout)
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
        self.refused(1, "GATE-FAIL scenarios after", FLOW_NESTS="--test scenarios")
        self.assertRegex((self.repo / "target/gate/standard/scenarios.log").read_text(), r"a gate already runs in this worktree \(PID \d+, tier standard\)")

    def stopped(self, waits: str, number: signal.Signals, **environment) -> str:
        """Sends the gate a signal while the call `waits` runs. What it said, once neither it nor that call runs any more."""
        told = self.root / "told"
        os.mkfifo(told)
        flow = {"FLOW_WAITS": waits, "FLOW_TELL": str(told)}
        gate = subprocess.Popen([sys.executable, "tools/gate"], cwd=self.repo, env=self.environment | flow | environment, stdout=subprocess.PIPE, text=True)
        step = os.pidfd_open(int(told.read_text()))
        self.addCleanup(os.close, step)
        gate.send_signal(number)
        said, _ = gate.communicate(timeout=600)
        self.assertEqual(gate.returncode, 1, said)
        self.assertIn(f"GATE-FAIL interrupted by {number.name}", said)
        self.assertNotIn("GATE-OK", said)
        self.assertEqual(select.select([step], [], [], 600)[0], [step], "the step outlived its gate")
        return said

    def test_a_gate_that_is_stopped_stops_its_steps(self):
        self.stopped("--test scenarios", signal.SIGTERM)
        self.assertIn(STANDARD["scenarios"], self.passes())

    # --- the governor and the audit of the builds

    def governor(self, audit: str = STAND_IN) -> Path:
        runs = 'sys.stdout.flush()\ncommand = arguments[arguments.index("--") + 1:]\nos.execvp(command[0], command)\n'
        self.write("../governor/heavy.py", f"{STAND_IN}\n{runs}", executable=True)
        self.write("../governor/build_audit.py", audit)
        return self.root / "governor/heavy.py"

    def test_every_step_that_builds_or_measures_waits_for_the_governor_by_itself(self):
        heavy = str(self.governor())
        calls = self.passes("full", HEAVY=heavy)
        asked = {call.split(" -- ", 1)[1]: call.split(" -- ")[0] for call in calls if call.startswith("heavy.py")}
        static = [name for name in STANDARD | EXTENDED if name.startswith(("test-", "gates", "no-", "check-", "deny", "fmt", "provenance"))]
        self.assertEqual(len(asked), len(STANDARD | EXTENDED | FULL) - len(static))
        self.assertEqual(asked[STANDARD["scenarios"]], "heavy.py --mem 18G --vram 10G")
        self.assertEqual(asked[FULL["sound-cost"]], "heavy.py --bench --mem 8G --vram 0")
        self.assertEqual([call for call in calls if not call.startswith(("heavy.py", "build_audit.py"))], self.calls(STANDARD, EXTENDED, FULL))
        self.assertEqual(self.passes("full", HEAVY=heavy), [], "what passed needs no room on the machine")

    def test_a_gate_under_the_governor_does_not_ask_it_again(self):
        calls = self.passes(HEAVY=str(self.governor()), HEAVY_ACTIVE="1")
        self.assertFalse([call for call in calls if call.startswith("heavy.py")])

    def test_the_builds_are_audited_where_the_governor_is_there(self):
        self.passes()
        self.assertIn("build-audit: skipped (no build_audit.py beside $HEAVY or in ../heavy)", self.told)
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
        self.assertIn("gate: a dry run of standard: 12 steps would run", done.stdout)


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
        self.enterContext(contextlib.redirect_stdout(None))

    def runner(self, *steps, passed=gate_flow.Passed):
        return gate_flow.Runner(list(steps), passed(self.directory / "passed", "tree"), "tree", self.directory, again=False)

    def test_what_passed_is_read_only_under_its_lock(self):
        step = Step("tests", STATIC_LANE, ("true",))
        with contextlib.closing(self.runner(step, passed=WatchedPassed)) as runner:
            self.assertTrue(runner.is_due(step))
            runner.passed.add("tests")
            self.assertFalse(runner.is_due(step))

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
            with contextlib.closing(gate_flow.Runner([step], gate_flow.Passed(directory, "tree"), "tree", directory, again=False)) as runner:
                with gate_flow.stopped_by_signals(runner), runner.lock:
                    signal.raise_signal(signal.SIGTERM)
                    signal.raise_signal(signal.SIGINT)
                print(runner.run({{"fmt"}}), runner.outcome())
        """
        done = subprocess.run([sys.executable, "-B", "-c", code], cwd=TOOLS, capture_output=True, text=True, timeout=600)
        self.assertEqual(done.stdout.splitlines(), ["GATE-FAIL interrupted by SIGTERM", "False GATE-FAIL interrupted by SIGTERM"], done.stderr)
        self.assertFalse((self.directory / "ran").exists())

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


if __name__ == "__main__":
    unittest.main()
