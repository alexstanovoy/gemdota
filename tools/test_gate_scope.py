#!/usr/bin/env python3
"""Which crates tools/gate checks after a change: in the scratch repository of tools/test_gate_flow.py, and in this one."""
import os
from pathlib import Path
import re
import subprocess
import unittest

import test_gate_flow as flow
import gate_scope
import gate_steps
from test_gate_flow import (
    BROWSER_SCENARIO_CALLS,
    CRATES,
    EXTENDED,
    FULL,
    NATIVE_SCENARIO_CALLS,
    STANDARD,
    WASM_CHECK,
    crate_binary_calls,
)

ROOT = Path(__file__).resolve().parents[1]
OF_CRATES = ("scenarios", "tests", "doc-tests", "clippy")
STATIC = {name: call for name, call in STANDARD.items() if name not in ("scenarios-build", "scenarios", "tests-build", "tests", "doc-tests", "clippy")}
AUDIO_PROBE = {name: EXTENDED[name] for name in ("probe-media", "probe-page", "audio-probe")}
BROWSER_UNITS = "--lib -- --test-threads=2 --include-ignored ::chromium::"
SCENARIOS_BUILD = "--test scenarios --no-run --message-format=json-render-diagnostics"
NO_RUN = "--no-run --message-format=json-render-diagnostics"
CONSUMERS = ("gemdota2_client", "gemdota2_e2e", "gemdota2_native", "gemdota2_testkit", "gemdota2_web")  # of gemdota2_ui
WITH_UI = tuple(sorted((*CONSUMERS, "gemdota2_ui")))


def packages(*names: str) -> str:
    return " ".join(f"-p {name}" for name in names)


def tests(names: tuple[str, ...], rest: str) -> str:
    fail_fast = "" if "--no-run" in rest else "--no-fail-fast "
    return f"cargo test --locked {fail_fast}{packages(*names)} --all-features --profile test-release --quiet {rest}"


def clippy(*names: str) -> str:
    return f"cargo clippy --locked {packages(*names)} --all-targets --keep-going --all-features --profile test-release -- --no-deps -D warnings"


def binary_calls_for(*names: str) -> tuple[str, ...]:
    return crate_binary_calls({name: CRATES[name] for name in names})


def alone(name: str, targets: str) -> dict[str, str | tuple[str, ...]]:
    """What is checked of one crate."""
    return {
        "tests-build": tests((name,), f"{targets} {NO_RUN}"),
        "tests": binary_calls_for(name),
        "doc-tests": tests((name,), "--doc"),
        "clippy": clippy(name),
    }


OF_UI = alone("gemdota2_ui", "--lib --test ui")
OF_CONSUMERS: dict[str, str | tuple[str, ...]] = {
    "scenarios-build": tests(WITH_UI, SCENARIOS_BUILD),
    "scenarios": NATIVE_SCENARIO_CALLS,
    "tests-build": tests(CONSUMERS, f"--lib --bins {NO_RUN}"),
    "tests": binary_calls_for(*CONSUMERS),
    "doc-tests": tests(CONSUMERS, "--doc"),
    "clippy": clippy(*CONSUMERS),
    "provenance": EXTENDED["provenance"],
    "capture-build": EXTENDED["capture-build"],
    "browser-tests": BROWSER_SCENARIO_CALLS,
    "browser-units": tests(WITH_UI, BROWSER_UNITS),
    **AUDIO_PROBE,
}


def never_run(root: Path) -> list[str]:
    """The sources of tests that no step runs. `tests` skips every test in a module `chromium`. `browser-tests` runs those of the
    scenarios, and `browser-units` those in the library of the test kit; so no other file may have one, or hide one behind `#[path]`."""
    crates = root / "crates"
    scenarios, library = crates / gate_steps.END_TO_END / "tests" / gate_steps.SCENARIOS, crates / gate_steps.TESTKIT / "src"
    found = []
    for source in sorted(crates.glob("*/**/*.rs")):
        if source.with_suffix("").is_relative_to(scenarios) or source.is_relative_to(library) and not source.is_relative_to(library / "bin"):
            continue
        text = source.read_text()
        within = any("chromium" in part for part in source.relative_to(crates).with_suffix("").parts) or re.search(r"\bmod\s+chromium\s*\{", text)
        hidden = re.search(r"#\[path\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+chromium\s*;", text)
        away = within and any("chromium" not in name for name in re.findall(r'\bpath\s*=\s*"([^"]+\.rs)"', text))
        if hidden or away or within and re.search(r"#\[(?:\w+::)*test\b", text):
            found.append(source.relative_to(crates).as_posix())
    return found


class ChangeOfACrate(flow.GateRepository):
    def change(self):
        self.write("crates/gemdota2_ui/src/lib.rs", "fn changed() {}\n")

    def of_crates(self, *arguments) -> dict[str, set[str]]:
        """The crates that each step would take."""
        told = self.gate(*arguments, "--dry-run")
        self.assertEqual(told.returncode, 0, told.stdout + told.stderr)
        self.told = told.stdout
        commands = re.findall(rf"^  would   ({'|'.join(OF_CRATES)}): (.*)", told.stdout, re.MULTILINE)
        return {name: {"every crate"} if "--workspace" in command else set(re.findall(r"-p (\S+)", command)) for name, command in commands}

    def back(self):
        """To the tree without any change."""
        self.git("reset", "-q", "--hard", "main")
        self.git("clean", "-fdq")

    # --- standard

    def test_standard_checks_the_crate_that_changed_and_nothing_that_builds_on_it(self):
        self.assertEqual(self.passes(), self.calls(STATIC, OF_UI))
        self.assertIn("  crates  gemdota2_ui changed since main (", self.told)
        self.assertIn("GATE-OK standard (1 crate): ", self.told)

    def test_standard_runs_the_scenarios_when_they_changed_and_the_tests_of_no_other_crate(self):
        self.back()
        self.write("crates/gemdota2_e2e/tests/scenarios.rs", "fn changed() {}\n")
        self.assertEqual(self.passes(), self.calls(STATIC, {
            "scenarios-build": tests(("gemdota2_e2e",), SCENARIOS_BUILD),
            "scenarios": NATIVE_SCENARIO_CALLS,
            "clippy": clippy("gemdota2_e2e"),
        }))

    def test_a_crate_that_changed_with_the_scenarios_is_built_once_for_both(self):
        self.write("crates/gemdota2_e2e/tests/scenarios.rs", "fn changed() {}\n")
        both = ("gemdota2_e2e", "gemdota2_ui")
        self.assertEqual(self.passes(), self.calls(STATIC, {
            "scenarios-build": tests(both, SCENARIOS_BUILD),
            "scenarios": NATIVE_SCENARIO_CALLS,
            "tests-build": tests(both, f"--lib --test ui {NO_RUN}"),
            "tests": binary_calls_for("gemdota2_ui"),
            "doc-tests": tests(both, "--doc"),
            "clippy": clippy(*both),
        }))

    # --- extended

    def test_extended_checks_every_crate_that_builds_on_the_one_that_changed_however_far(self):
        self.assertEqual(self.passes("extended"), self.calls(STATIC, OF_CONSUMERS | {
            "tests-build": tests(WITH_UI, f"--lib --bins --test ui {NO_RUN}"),
            "tests": binary_calls_for(*WITH_UI),
            "doc-tests": tests(WITH_UI, "--doc"),
            "clippy": clippy(*WITH_UI),
        }))
        self.assertIn("gemdota2_ui changed since main (", self.told)
        self.assertIn("; built on that: gemdota2_client, gemdota2_e2e, gemdota2_native, gemdota2_testkit, gemdota2_web\n", self.told)
        self.assertIn("GATE-OK extended (6 crates): ", self.told)

    def test_extended_starts_no_browser_for_a_crate_that_no_page_is_built_of(self):
        self.back()
        self.write("crates/gemdota2_native/src/main.rs", "fn changed() {}\n")
        self.assertEqual(self.passes("extended"), self.calls(STATIC, {"provenance": EXTENDED["provenance"]}, alone("gemdota2_native", "--lib --bins")))

    def test_extended_probes_the_sound_when_it_changed_even_if_no_scenario_builds_on_it(self):
        self.back()
        self.write("crates/gemdota2_audio/src/lib.rs", "fn changed() {}\n")
        self.assertEqual(self.passes("extended"), self.calls(STATIC, {"provenance": EXTENDED["provenance"]}, alone("gemdota2_audio", "--lib"), AUDIO_PROBE))

    def test_the_browser_tests_of_the_harness_run_when_it_is_checked_and_no_pass_of_the_scenarios_stands_for_them(self):
        self.back()
        self.write("crates/gemdota2_web/src/lib.rs", "fn changed() {}\n")
        both = ("gemdota2_e2e", "gemdota2_web")
        calls = self.passes("extended")
        self.assertIn(tests(both, SCENARIOS_BUILD), calls)
        for browser_call in BROWSER_SCENARIO_CALLS:
            self.assertIn(browser_call, calls)
        self.assertNotIn(tests(both, BROWSER_UNITS), calls)
        due = self.due_of("full")
        self.assertIn("browser-units", due)
        self.assertNotIn("browser-tests", due)
        self.write("crates/gemdota2_testkit/src/capture/chromium_tests.rs", "fn changed() {}\n")
        self.assertNotIn("browser-units", self.due_of("standard"))
        self.assertIn("browser-units", self.due_of("extended"))

    # --- the check for wasm32

    def test_the_check_for_wasm32_runs_when_it_is_asked_for_and_in_full(self):
        for tier, due in (("standard", False), ("extended", False), ("full", True)):
            with self.subTest(tier=tier):
                self.assertEqual("wasm-check" in self.due_of(tier), due)
                asked = self.gate(tier, "--wasm", "--dry-run").stdout
                self.assertIn(f"  would   wasm-check: {WASM_CHECK['wasm-check']}\n", asked)

    def test_the_check_for_wasm32_is_all_that_is_left_of_an_extended_gate_that_passed_without(self):
        self.passes("extended")
        self.assertEqual(self.passes("extended", "--wasm"), self.calls(WASM_CHECK))

    # --- what is remembered

    def test_extended_takes_what_standard_passed_for_its_crate_and_checks_all_the_others(self):
        self.passes()
        self.assertEqual(self.passes("extended"), self.calls(OF_CONSUMERS))
        for step in ("tests", "doc-tests", "clippy"):
            self.assertIn(f"  passed  {step} of gemdota2_ui: earlier, with this very tree\n", self.told)
        for tier in ("extended", "standard"):
            self.assertEqual(self.passes(tier), [], tier)

    def test_a_pass_of_one_crate_is_none_of_another(self):
        self.passes()
        self.assertEqual(self.of_crates("standard"), {})
        self.assertEqual(self.of_crates("extended")["tests"], set(CONSUMERS))
        self.assertEqual(self.of_crates("standard", "--all"), {
            "scenarios": {"every crate"}, "tests": {"gemdota2_audio", "sample", *CONSUMERS}, "doc-tests": {"gemdota2_audio", "sample", *CONSUMERS},
            "clippy": {"gemdota2_audio", "sample", *CONSUMERS}})

    def test_consumers_that_failed_have_not_passed_and_the_crate_that_did_has(self):
        self.passes()
        self.refused(1, "GATE-FAIL tests", "extended", "--only", "tests", FLOW_FAILS="gemdota2_web_lib_gemdota2_web")
        self.assertIn("gemdota2_web", self.of_crates("extended")["tests"])
        self.assertNotIn("gemdota2_ui", self.of_crates("extended")["tests"])
        self.assertEqual(self.passes(), [])

    def test_again_checks_all_crates_again(self):
        self.passes()
        self.assertEqual(self.passes("--again"), self.calls(STATIC, OF_UI))

    # --- every crate

    def test_a_change_of_what_every_crate_is_built_or_checked_with_checks_them_all(self):
        for name in ("Cargo.toml", "Cargo.lock", ".cargo/config.toml", "clippy.toml", "rust-toolchain.toml", "tools/gate_more.py", "tools/gates.py", "tools/run_scenarios.py"):
            with self.subTest(name=name):
                self.back()
                self.write(name, "# changed\n")
                self.assertEqual(self.of_crates("standard"), dict.fromkeys(OF_CRATES, {"every crate"}))
                self.assertIn(f"  crates  every crate: {name} changed since main (", self.told)

    def test_all_and_full_check_every_crate_whatever_changed(self):
        self.back()
        for arguments in (("standard", "--all"), ("extended", "--all"), ("full",)):
            with self.subTest(arguments=arguments):
                self.assertEqual(self.of_crates(*arguments), dict.fromkeys(OF_CRATES, {"every crate"}))
        self.assertEqual(self.passes("full"), self.calls(STANDARD, EXTENDED, FULL))

    def test_a_change_of_no_crate_runs_the_static_checks_and_says_so(self):
        self.back()
        for name in ("README.md", "tools/other.py", "tools/gates/data.json"):
            self.write(name, "")
        self.write("tools/test_gate_more.py", flow.STAND_IN)
        self.assertEqual(self.of_crates(), {})
        self.assertEqual(self.passes(), self.calls(STATIC, {"test-gate-more": "test_gate_more.py"}))
        self.assertIn("  crates  no crate: none changed since main (", self.told)
        self.assertIn("GATE-OK standard (0 crates): ", self.told)

    # --- the repositories beside this one

    NOTE = "  --      no gate of every crate has passed yet with dotaoss, heatel as they are here: --all checks what a change there can break\n"
    UPGRADE = "  crates  every crate: no gate of them all has passed yet with dotaoss, heatel as they are here\n"

    def beside(self):
        for name in ("heatel", "dotaoss"):
            self.neighbour(name)

    def test_standard_warns_and_extended_checks_every_crate_until_all_have_passed_with_the_repositories_beside_this_one(self):
        self.beside()
        every = dict.fromkeys(OF_CRATES, {"every crate"})
        self.assertEqual(self.passes(), self.calls(STATIC, OF_UI))
        self.assertIn(self.NOTE, self.told)
        self.assertEqual(self.passes(), [])
        self.assertIn(self.NOTE, self.told, "a pass of one crate is none of them all")
        self.assertEqual(self.of_crates("extended", "--again"), every)
        self.assertIn(self.UPGRADE, self.told)
        self.assertNotIn(self.NOTE, self.told)
        self.passes("extended")
        self.assertIn(f"GATE-OK extended (all {len(flow.CRATES)} crates): ", self.told)
        for tier in ("standard", "extended"):
            with self.subTest(tier=tier):
                self.assertNotEqual(self.of_crates(tier, "--again"), every)
                self.assertNotIn("as they are here", self.told)
        self.write("crates/gemdota2_ui/src/lib.rs", "fn changed_again() {}\n")
        self.assertEqual(self.of_crates("extended")["clippy"], set(WITH_UI), "a change here is no change there")
        self.write("../dotaoss/src/lib.rs", "fn near() { changed() }\n")
        self.assertEqual(self.of_crates("extended"), every)
        self.assertEqual(self.of_crates("standard")["clippy"], {"gemdota2_ui"})
        self.assertIn(self.NOTE, self.told)
        self.write("../dotaoss/src/lib.rs", "fn near() {}\n")
        self.assertEqual(self.of_crates("extended")["clippy"], set(WITH_UI), "it is as it was when all passed")

    def test_only_a_whole_pass_of_every_crate_stands_for_the_repositories_beside_this_one(self):
        self.beside()
        self.refused(3, "GATE-PARTIAL", "extended", "--all", "--only", "clippy")
        self.refused(1, "GATE-FAIL doc-tests", "extended", FLOW_FAILS="--doc")
        self.assertEqual(self.gate("full", "--dry-run").returncode, 0)
        self.of_crates()
        self.assertIn(self.NOTE, self.told)
        self.passes("standard", "--all")
        self.of_crates("standard")
        self.assertNotIn(self.NOTE, self.told)
        self.of_crates("extended")
        self.assertIn(self.UPGRADE, self.told, "the standard gate starts no browser")
        self.passes("full")
        self.of_crates("extended")
        self.assertNotIn(self.UPGRADE, self.told)

    def test_a_change_of_no_crate_is_no_reason_to_miss_one_beside_this_repository(self):
        self.back()
        self.write("README.md", "")
        self.beside()
        self.assertEqual(self.of_crates("standard"), {})
        self.assertIn(self.NOTE, self.told)
        self.assertEqual(self.of_crates("extended"), dict.fromkeys(OF_CRATES, {"every crate"}))

    def test_extended_checks_every_crate_for_a_repository_beside_this_one_only_if_somebody_works_on_it(self):
        self.beside()
        for name in ("heatel", "dotaoss"):
            self.git("-C", str(self.root / name), "update-ref", "refs/remotes/origin/main", "HEAD")
        every = dict.fromkeys(OF_CRATES, {"every crate"})
        self.assertEqual(self.of_crates("extended")["clippy"], set(WITH_UI), "a new clone, with nothing changed beside it")
        self.assertIn(self.NOTE, self.told)
        self.write("../dotaoss/src/lib.rs", "fn near() { changed() }\n")
        self.assertEqual(self.of_crates("extended"), every, "edited")
        self.assertIn("every crate: no gate of them all has passed yet with dotaoss as they are here", self.told)
        self.git("-C", str(self.root / "dotaoss"), "commit", "-qam", "more")
        self.assertEqual(self.of_crates("extended"), every, "committed, and not in its origin")
        self.passes("extended")
        self.assertEqual(self.of_crates("extended", "--again")["clippy"], set(WITH_UI), "all have passed with it")

    # --- what counts as a change

    def test_a_file_counts_new_staged_or_committed_deleted_and_at_both_places_when_it_moved(self):
        self.back()
        self.write("crates/sample/src/new.rs", "")
        self.assertEqual(self.of_crates()["clippy"], {"sample"})
        self.git("add", ".")
        self.assertEqual(self.of_crates()["clippy"], {"sample"})
        self.commit()
        self.assertEqual(self.of_crates()["clippy"], {"sample"})
        self.back()
        (self.repo / "crates/gemdota2_audio/src/lib.rs").unlink()
        self.assertEqual(self.of_crates()["clippy"], {"gemdota2_audio"})
        self.back()
        self.git("mv", "crates/gemdota2_ui/tests/ui.rs", "crates/sample/tests/ui.rs")
        self.assertEqual(self.of_crates()["clippy"], {"gemdota2_ui", "sample"})

    def test_what_the_other_branch_got_since_is_no_change_of_this_one(self):
        self.commit()
        self.git("checkout", "-q", "main")
        self.write("crates/sample/src/lib.rs", "fn of_somebody_else() {}\n")
        self.commit()
        self.git("checkout", "-q", "work")
        self.assertEqual(self.of_crates()["clippy"], {"gemdota2_ui"})
        self.git("merge", "-q", "--no-edit", "main")
        self.assertEqual(self.of_crates()["clippy"], {"gemdota2_ui"})

    def test_the_change_is_measured_from_the_branch_of_the_origin_or_from_the_one_that_is_named(self):
        self.commit()
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.write("crates/sample/src/lib.rs", "fn changed() {}\n")
        self.assertEqual(self.of_crates()["clippy"], {"sample"})
        self.assertIn("changed since origin/main (", self.told)
        self.assertEqual(self.of_crates("--base", "main")["clippy"], {"gemdota2_ui", "sample"})

    def test_a_gate_without_anything_to_measure_the_change_from_is_refused(self):
        self.refused(2, "GATE-FAIL HEAD has no merge-base with no-such-branch: name another with --base, or check every crate with --all", "--base",
                     "no-such-branch")
        self.git("branch", "-D", "main")
        self.refused(2, "GATE-FAIL HEAD has no merge-base with main: ")
        self.assertEqual(self.of_crates("--all")["clippy"], {"every crate"})

    def test_the_main_branch_is_not_compared_with_itself(self):
        """A commit on it would be no change, whatever is in it."""
        itself = "GATE-FAIL HEAD is main itself, and there is no origin/main to tell what changed on it: name a commit with --base, or check every crate with --all"
        self.git("checkout", "-q", "main")
        self.refused(2, itself)
        self.commit()
        for tier in ("standard", "extended"):
            self.refused(2, itself, tier)
        self.git("checkout", "-q", "--detach")
        self.refused(2, itself)
        self.assertEqual(self.of_crates("--base", "HEAD~1")["clippy"], {"gemdota2_ui"})
        self.assertEqual(self.of_crates("--all")["clippy"], {"every crate"})
        self.assertEqual(self.of_crates("full")["clippy"], {"every crate"})
        self.git("checkout", "-q", "main")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD~1")
        self.assertEqual(self.of_crates()["clippy"], {"gemdota2_ui"})
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.assertEqual(self.of_crates(), {}, "it is all there already")

    def test_a_name_that_is_no_text_counts_as_any_other(self):
        name = os.fsencode(self.repo / "crates/sample/src") + b"/\xff.txt"
        with open(name, "w"):
            self.assertEqual(self.of_crates()["clippy"], {"gemdota2_ui", "sample"})
        os.rename(name, os.fsencode(self.repo / "tools") + b"/gate\xff")
        self.assertEqual(self.of_crates()["clippy"], {"every crate"})
        self.assertIn(r"  crates  every crate: tools/gate\xff changed since main (", self.told)

    def test_a_file_that_other_crates_compile_or_start_is_part_of_them_as_well(self):
        self.write("crates/sample/src/lib.rs", '#[path = "../../gemdota2_ui/src/shared.rs"]\nmod shared;\n')
        self.write("crates/gemdota2_audio/src/lib.rs", 'include!("../../../tools/guard.rs");\nfn page() { tools.join("serve.py") }\n')
        self.write("crates/gemdota2_native/src/lib.rs", 'fn page() { checkout.join("tools/serve.py") }\n')
        self.assert_touched({"crates/gemdota2_ui/src/shared.rs": {"gemdota2_ui", "sample"}, "tools/guard.rs": {"gemdota2_audio"},
                             "tools/serve.py": {"gemdota2_audio", "gemdota2_native"}})

    def test_a_file_that_a_crate_names_from_its_manifest_is_part_of_it_as_well(self):
        self.write("crates/sample/src/deep/er.rs", 'fn style() { Path::new(env!("CARGO_MANIFEST_DIR")).join("../gemdota2_ui/assets/hud.css") }\n')
        self.write("crates/gemdota2_audio/src/lib.rs", 'const PAGE: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../gemdota2_ui/assets/page.xml"));\n')
        self.assert_touched({"crates/gemdota2_ui/assets/hud.css": {"gemdota2_ui", "sample"}, "crates/gemdota2_ui/assets/page.xml": {"gemdota2_ui", "gemdota2_audio"}})

    def test_a_script_is_part_of_a_crate_with_all_that_it_imports_however_far(self):
        self.write("crates/sample/src/lib.rs", 'fn page() { checkout.join("tools/serve.py") }\n')
        self.write("tools/serve.py", "import os, leases as held\n")
        self.write("tools/leases.py", "def lease():\n    from locks import lock\n    import serve\n")
        self.write("crates/gemdota2_audio/probe/check.py", "import page\n")
        self.write("tools/unrelated.py", "import page\n")
        self.assert_touched({"tools/leases.py": {"sample"}, "tools/locks.py": {"sample"}, "tools/page.py": {"gemdota2_audio"}, "tools/unrelated.py": None})

    def assert_touched(self, files: dict[str, set[str] | None]):
        """That each file touches these crates when it is new or has changed, and when it is gone. None: no crate."""
        self.commit()
        self.git("branch", "-f", "main")
        for name, touched in files.items():
            with self.subTest(name=name):
                self.write(name, "changed")
                self.assertEqual(self.of_crates().get("clippy"), touched)
                self.back()
                if (self.repo / name).is_file():
                    (self.repo / name).unlink()
                    self.assertEqual(self.of_crates().get("clippy"), touched)
                    self.back()

    def test_a_browser_test_that_no_step_would_run_is_found_wherever_it_hides(self):
        self.write("crates/gemdota2_e2e/tests/scenarios.rs", "mod chromium {\n    #[test]\n    fn page() {}\n}\n")
        self.write("crates/gemdota2_e2e/tests/scenarios/camera.rs", "mod chromium {\n    #[test]\n    fn page() {}\n}\n")
        self.write("crates/gemdota2_testkit/src/capture/chromium.rs", '#[cfg(test)]\n#[path = "chromium_tests.rs"]\nmod tests;\n')
        self.write("crates/gemdota2_testkit/src/capture/chromium_tests.rs", "#[test]\nfn browser() {}\n")
        self.write("crates/sample/src/chromium.rs", "pub fn no_test() {}\n")
        self.assertEqual(never_run(self.repo), [])
        for name, text in (("crates/sample/src/chromium_tests.rs", "#[test]\nfn browser() {}\n"),
                           ("crates/sample/src/chromium/page.rs", "#[tokio::test(start_paused = true)]\nasync fn browser() {}\n"),
                           ("crates/sample/src/page.rs", "mod chromium {\n    #[test]\n    fn browser() {}\n}\n"),
                           ("crates/sample/src/other.rs", '#[path = "page_tests.rs"]\n#[cfg(test)]\npub(crate) mod chromium;\n'),
                           ("crates/sample/src/page/chromium.rs", '#[cfg(test)]\n#[path = "page_tests.rs"]\nmod tests;\n'),
                           ("crates/gemdota2_e2e/tests/more.rs", "mod chromium {\n    #[test]\n    fn page() {}\n}\n"),
                           ("crates/gemdota2_testkit/src/bin/chromium.rs", "#[test]\nfn browser() {}\n")):
            with self.subTest(name=name):
                self.write(name, text)
                self.assertEqual(never_run(self.repo), [name.removeprefix("crates/")])
                (self.repo / name).unlink()

    def test_a_step_for_no_crate_that_changed_is_refused_with_the_way_to_run_it(self):
        self.refused(2, "GATE-FAIL scenarios: for no crate that changed; --all checks every crate\n", "--only", "scenarios", "--only", "tests")
        told = self.refused(2, "GATE-FAIL no such step: wasm-check (steps: ", "--only", "wasm-check", "--only", "scenarios")
        self.assertNotIn("--all", told)
        self.refused(3, "GATE-PARTIAL", "--all", "--only", "scenarios")

    def test_a_full_gate_takes_no_base(self):
        self.refused(2, "tools/gate: error: argument --base: not allowed with full, which checks every crate", "full", "--base", "main")


class ThisRepository(unittest.TestCase):
    """The same rules on the crates that are here."""

    @classmethod
    def setUpClass(cls):
        cls.crates = gate_scope.workspace()

    def test_what_builds_on_the_ui_is_found_through_every_kind_of_dependency(self):
        found = gate_scope.with_consumers({"gemdota2_ui"}, self.crates)
        self.assertLessEqual({"gemdota2_client", "gemdota2_present", "gemdota2_e2e", "gemdota2_native", "gemdota2_web", "gemdota2_testkit"}, found)
        self.assertFalse({"gemdota2_assets", "gemdota2_audio", "gemdota2_wire"} & found)

    def test_every_file_of_another_crate_that_a_source_compiles_touches_its_crate(self):
        """The scan of the sources reads every form in which they name such a file."""
        listed = subprocess.run(["git", "grep", "-nE", r'(#\[path *= *|include(_str|_bytes)?!\()"(\.\./)+(crates/|gemdota2_|tools/)', "--", "crates"],
                                cwd=ROOT, capture_output=True, text=True, check=True).stdout.splitlines()
        self.assertTrue(listed)
        for line in listed:
            source, _, text = line.split(":", 2)
            file = re.search(r'"(?:\.\./)+([^"]+)"', text)[1]
            file = file if file.startswith(("tools/", "crates/")) else f"crates/{file}"
            with self.subTest(line=line):
                self.assertTrue((ROOT / file).is_file())
                self.assertIn(Path(source).parts[1], gate_scope.touched_by({file}, self.crates))

    def test_what_the_scripts_import_that_a_crate_starts_touches_it(self):
        for file, touched in (("tools/serve_web.py", {"gemdota2_cooker", "gemdota2_e2e"}), ("tools/pack_cache.py", {"gemdota2_cooker", "gemdota2_e2e"}),
                              ("tools/browser.py", {"gemdota2_web"}), ("tools/bench_replay.py", set())):
            with self.subTest(file=file):
                self.assertEqual(gate_scope.touched_by({file}, self.crates), touched)
        names = gate_scope.with_consumers({"gemdota2_web"}, self.crates)
        scope = gate_scope.Scope(tuple(crate for crate in self.crates if crate.name in names), self.crates, "")
        self.assertLessEqual({"audio-probe", "browser-tests"}, {step.name for step in gate_steps.steps(ROOT, "extended", "", scope)})

    def test_every_test_that_starts_a_browser_is_where_a_step_looks_for_it(self):
        self.assertEqual(never_run(ROOT), [])

    def test_the_tests_ask_for_the_memory_of_the_cooker_only_with_the_cooker(self):
        for name, expected in (("gemdota2_ui", ("2G", None)), ("gemdota2_cooker", ("6G", "0"))):
            with self.subTest(name=name):
                self.assertEqual(gate_steps.crate_test_resources(name), expected)
                scope = gate_scope.Scope(tuple(crate for crate in self.crates if crate.name == name), self.crates, "")
                self.assertEqual({step.memory for step in gate_steps.crate_steps(scope) if step.name == "tests"}, {expected[0]})


if __name__ == "__main__":
    unittest.main()
