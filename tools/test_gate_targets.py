#!/usr/bin/env python3
"""Which tests `tools/gate pregate` runs after a change, and what its pass stands for: in the scratch repository of
tools/test_gate_flow.py, and for the files of this one."""
from pathlib import Path
import re
import unittest

import test_gate_flow as flow
import test_gate_scope as scoped
import gate_scope
import gate_steps
import gate_targets
from gate_steps import Wanted
from test_gate_flow import BUILD_HASH, SCENARIOS_BIN

ROOT = Path(__file__).resolve().parents[1]
STATIC = {name: call for name, call in flow.STATIC.items() if name != "deny"}
A_TEST = "#[test]\nfn ticks() {}\n"


def binary(name: str, *tests: str) -> str:
    return f"{name}-{BUILD_HASH} --exact {' '.join(tests)} --include-ignored"


class AfterAnEdit(flow.GateRepository):
    def change(self):
        self.write("crates/gemdota2_ui/src/lib.rs", "fn changed() {}\n")

    def back(self):
        self.git("reset", "-q", "--hard", "main")
        self.git("clean", "-fdq")

    def ui(self) -> dict[str, str]:
        """What is checked of a change of the library `gemdota2_ui`."""
        return {"clippy": scoped.clippy("gemdota2_ui"), "pregate-build": scoped.tests(("gemdota2_ui",), f"--lib {scoped.NO_RUN}"),
                "pregate-tests": binary("gemdota2_ui_lib_gemdota2_ui", "unit::works")}

    # --- what runs

    def test_a_source_runs_the_checks_clippy_and_the_unit_tests_of_its_crate_and_tells_why(self):
        self.assertEqual(self.passes("pregate"), self.calls(STATIC, self.ui()))
        self.assertIn("  crates  gemdota2_ui changed since main (", self.told)
        self.assertIn("  tests   gemdota2_ui/lib:gemdota2_ui: the unit tests of gemdota2_ui, which changed\n", self.told)
        self.assertRegex(self.told, r"GATE-OK pregate \(1 crate\): 7 steps ran, .*; tools/gate standard checks the rest, and nothing twice\n$")

    def test_a_file_of_the_scenarios_runs_its_own_tests_and_none_in_a_browser(self):
        self.back()
        self.write("crates/gemdota2_e2e/tests/scenarios/menu_screens.rs", A_TEST + "mod chromium {}\n")
        self.write("crates/gemdota2_e2e/tests/scenarios.rs", "mod menu_screens;\n")
        self.assertEqual(self.passes("pregate"), self.calls(STATIC, {
            "clippy": scoped.clippy("gemdota2_e2e"), "pregate-build": scoped.tests(("gemdota2_e2e",), scoped.SCENARIOS_BUILD),
            "pregate-tests": f"{SCENARIOS_BIN} --exact scenarios::menu_screens::title --include-ignored --test-threads=4"}))
        self.assertIn("  tests   gemdota2_e2e/test:scenarios (menu_screens): in crates/gemdota2_e2e/tests/scenarios/menu_screens.rs\n", self.told)
        self.assertIn("  later   crates/gemdota2_e2e/tests/scenarios/menu_screens.rs: its tests in a browser are for tools/gate extended\n", self.told)

    def test_a_file_that_selects_every_crate_elsewhere_selects_none_here(self):
        self.back()
        self.write("Cargo.lock", "# another version of something\n")
        self.assertEqual(self.passes("pregate"), self.calls(flow.STATIC))
        self.assertIn("  later   Cargo.lock: it has no test of its own\n", self.told)
        self.write("crates/gemdota2_ui/src/lib.rs", "fn changed() {}\n")
        self.assertEqual(self.passes("pregate"), self.calls(flow.STATIC, self.ui()))

    def test_a_tool_runs_its_tests_and_those_of_the_rules(self):
        self.back()
        self.write("tools/other.py", "")
        self.assertEqual(self.passes("pregate"), self.calls(STATIC, {name: flow.STANDARD[name] for name in ("test-gates", "test-other")}))
        self.back()
        self.write("README.md", "")
        self.assertEqual(self.passes("pregate"), self.calls(STATIC))
        self.assertNotIn("  later ", self.told)

    def test_the_check_for_wasm32_runs_when_it_is_asked_for(self):
        self.assertEqual(self.passes("pregate", "--wasm"), self.calls(STATIC, self.ui(), flow.WASM_CHECK))

    def test_it_looks_at_the_change_and_not_at_everything(self):
        self.refused(2, "tools/gate: error: argument --all: not allowed with pregate, which looks at the change alone", "pregate", "--all")
        self.neighbour("dotaoss")
        self.passes("pregate")
        self.assertNotIn("as they are here", self.told, "that is for the gates before a merge")

    # --- what a pass stands for

    def test_the_other_tiers_take_its_checks_and_run_every_test_themselves(self):
        self.write("tools/other.py", "")
        pregate = self.passes("pregate")
        self.assertEqual(self.passes("pregate"), [])
        rest = {name: scoped.OF_UI[name] for name in ("tests-build", "tests", "doc-tests")}
        others = {name: call for name, call in flow.STANDARD.items() if name.startswith("test-") and name not in ("test-gates", "test-other")}
        standard = self.passes()
        self.assertEqual(standard, self.calls(rest, others, {"deny": flow.STANDARD["deny"]}))
        self.assertIn(f"gemdota2_ui_lib_gemdota2_ui-{BUILD_HASH} --include-ignored", standard, "a part of the tests stood for all of them")
        self.assertFalse(set(pregate) & set(standard), "nothing is repeated")

    def test_a_pass_of_every_test_is_none_of_pregate_and_a_pass_of_some_is_none_of_others(self):
        self.passes()
        self.assertEqual(self.due_of("pregate"), {"pregate-build", "pregate-tests"})
        self.passes("pregate")
        self.assertEqual(self.due_of("pregate"), set())
        self.commit()
        self.git("branch", "-f", "main")
        self.write("crates/sample/src/lib.rs", "fn changed() {}\n")
        self.passes("pregate")
        self.assertEqual(self.due_of("pregate"), set())
        self.assertEqual(self.of_the_base("main~1"), {"pregate-build", "pregate-tests", "clippy"}, "the same tree, and more of it changed")

    def of_the_base(self, base: str) -> set[str]:
        done = self.gate("pregate", "--dry-run", "--base", base)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        return set(re.findall(r"^  would   (\S+):", done.stdout, re.MULTILINE))

    def test_it_proves_nothing_of_the_repositories_beside_this_one(self):
        self.neighbour("dotaoss")
        for name in flow.CRATES:
            self.write(f"crates/{name}/src/extra.rs", "fn extra() {}\n")
        self.passes("pregate")
        self.assertIn(f"GATE-OK pregate (all {len(flow.CRATES)} crates): ", self.told)
        self.back()
        self.change()
        self.assertIn("no gate of every crate has passed yet with dotaoss as they are here", self.gate("--dry-run").stdout)

    # --- what fails

    def test_no_test_starts_when_a_check_or_clippy_fails(self):
        for failing in ("gates.py", "cargo clippy"):
            with self.subTest(failing=failing):
                told = self.refused(1, "not started, because that failed: ", "pregate", "--again", FLOW_FAILS=failing)
                self.assertRegex(told, r"not started, because that failed: .*\bpregate-tests\b")
                self.assertNotIn("cargo test", self.trace.read_text())

    def test_every_test_binary_that_fails_is_told(self):
        for crate in ("sample", "gemdota2_audio"):
            self.write(f"crates/{crate}/src/lib.rs", "fn changed() {}\n")
        told = self.refused(1, "GATE-FAIL pregate-tests", "pregate", FLOW_FAILS="sample_lib;gemdota2_ui_lib")
        self.assertEqual(set(re.findall(r"^GATE-FAIL pregate-tests after \d+ s \(([^:]+/lib:\w+):", told, re.MULTILINE)),
                         {"sample/lib:sample", "gemdota2_ui/lib:gemdota2_ui"})
        rerun = self.passes("pregate")
        self.assertEqual([call for call in rerun if BUILD_HASH in call], [binary("gemdota2_ui_lib_gemdota2_ui", "unit::works"), binary("sample_lib_sample", "unit::works")])

    def test_a_module_that_its_binary_does_not_have_is_a_failure(self):
        self.back()
        self.write("crates/gemdota2_e2e/tests/scenarios/renamed.rs", A_TEST)
        self.refused(1, "gemdota2_e2e/test:scenarios has no test in a module renamed", "pregate")


class ThisRepository(unittest.TestCase):
    """The same rules on the files that are here."""

    @classmethod
    def setUpClass(cls):
        cls.crates = gate_scope.workspace()

    def choose(self, *files: str) -> gate_targets.Choice:
        for file in files:
            self.assertTrue((ROOT / file).exists(), file)
        return gate_targets.choose(files, self.crates, ROOT)

    def test_each_file_calls_for_its_own_tests(self):
        e2e, ui = "crates/gemdota2_e2e/tests/scenarios", "crates/gemdota2_ui/tests"
        for files, wanted in (
            (["crates/gemdota2_client/src/cast.rs"], [Wanted("gemdota2_client/lib:gemdota2_client")]),
            (["crates/gemdota2_client/Cargo.toml"], [Wanted("gemdota2_client/lib:gemdota2_client")]),
            ([f"{e2e}/clock.rs"], [Wanted("gemdota2_e2e/test:scenarios", ("clock",))]),
            ([f"{e2e}/clock.rs", f"{e2e}/camera.rs", f"{e2e}.rs"], [Wanted("gemdota2_e2e/test:scenarios", ("camera", "clock"))]),
            ([f"{ui}/ui/stock.rs"], [Wanted("gemdota2_ui/test:ui", ("stock",))]),
            ([f"{ui}/ui/stock.rs", f"{ui}/ui.rs"], [Wanted("gemdota2_ui/test:ui", ("stock",))]),
            ([f"{ui}/ui.rs"], [Wanted("gemdota2_ui/test:ui")]),
            ([f"{ui}/ui/stock.rs", "crates/gemdota2_ui/src/draw.rs"], [Wanted("gemdota2_ui/lib:gemdota2_ui"), Wanted("gemdota2_ui/test:ui", ("stock",))]),
        ):
            with self.subTest(files=files):
                self.assertEqual(self.choose(*files).tests(), tuple(wanted))

    def test_what_every_scenario_builds_on_or_what_cooks_packs_is_left_to_the_other_tiers(self):
        for file in ("crates/gemdota2_e2e/tests/scenarios.rs", "crates/gemdota2_e2e/tests/scenarios/effect_texts.tsv", "crates/gemdota2_cooker/tests/cooker.rs"):
            with self.subTest(file=file):
                choice = self.choose(file)
                self.assertEqual(choice.tests(), ())
                self.assertIn("takes minutes", choice.later[file])

    def test_a_tool_calls_for_the_tests_of_its_name_or_else_for_those_that_import_it(self):
        for file, scripts in (("tools/gates.py", {"test-gates"}), ("tools/pack_cache.py", {"test-pack-cache", "test-gates"}), ("tools/gate", {"test-gate-flow"}),
                              ("tools/test_browser.py", {"test-browser", "test-gates"}), ("tools/product_guard.rs", set()), ("tools/wall_clock_escapes.json", set())):
            with self.subTest(file=file):
                self.assertEqual(self.choose(file).scripts, scripts)
        self.assertLessEqual({"test-gate-flow", "test-gate-scope", "test-run-scenarios"}, self.choose("tools/gate_steps.py").scripts)

    def test_only_the_crates_whose_own_files_changed_are_linted(self):
        for files, crates in (({"crates/gemdota2_ui/src/draw.rs", "Cargo.toml", "tools/gate_flow.py"}, {"gemdota2_ui"}), ({"tools/pack_cache.py"}, set())):
            with self.subTest(files=files):
                self.assertEqual(gate_scope.changed_themselves(files, self.crates), crates)
        self.assertTrue(gate_scope.changed_themselves({"tools/product_guard.rs"}, self.crates), "a crate compiles it")

    def test_every_check_of_it_is_the_one_of_the_other_tiers(self):
        """So a pass of it is one of theirs."""
        for files in (["Cargo.toml", "tools/gate_steps.py", "crates/gemdota2_ui/src/draw.rs"], ["crates/gemdota2_e2e/tests/scenarios/clock.rs"]):
            names = gate_scope.changed_themselves(set(files), self.crates)
            scope = gate_scope.Scope(tuple(crate for crate in self.crates if crate.name in names), self.crates, "")
            standard = {step.name: step for step in gate_steps.steps(ROOT, "standard", "", scope)}
            pregate = gate_targets.steps(ROOT, scope, self.choose(*files), wasm=False)
            own = {step.name for step in pregate} - set(standard)
            self.assertEqual(own, {"pregate-build", "pregate-tests"})
            for step in pregate:
                if step.name not in own:
                    with self.subTest(step=step.name):
                        self.assertEqual((step.command, step.crates, step.environment, step.takes, step.lane),
                                         (standard[step.name].command, standard[step.name].crates, standard[step.name].environment, standard[step.name].takes,
                                          standard[step.name].lane))

    def test_every_module_of_an_integration_test_is_named_after_its_file(self):
        """By that name its tests are found."""
        named = re.compile(r'#\[path\s*=\s*"([^"]+)"\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;')
        seen = 0
        for source in sorted(ROOT.glob("crates/*/tests/**/*.rs")):
            for path, module in named.findall(source.read_text()):
                if gate_targets.has_tests(source.parent / path):
                    seen += 1
                    with self.subTest(source=source.relative_to(ROOT).as_posix(), path=path):
                        self.assertEqual(module, gate_targets.module_of(Path(path)))
        self.assertGreater(seen, 0)


if __name__ == "__main__":
    unittest.main()
