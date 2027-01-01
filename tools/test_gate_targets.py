#!/usr/bin/env python3
"""Which tests `tools/gate pregate` runs after a change, and what its pass stands for: in the scratch repository of
tools/test_gate_flow.py, and for the files of this one."""
from pathlib import Path
import re
import tempfile
import unittest
from unittest import mock

import test_gate_flow as flow
import test_gate_scope as scoped
import gate_scope
import gate_steps
import gate_targets
import run_scenarios
from gate_steps import Module, Wanted
from test_gate_flow import BUILD_HASH, SCENARIOS_BIN

ROOT = Path(__file__).resolve().parents[1]
STATIC = {name: call for name, call in flow.STATIC.items() if name != "deny"}
A_TEST = "#[test]\nfn ticks() {}\n"


def binary(name: str, *tests: str) -> str:
    return f"{name}-{BUILD_HASH} --exact {' '.join(tests)} --include-ignored"


class AfterAnEdit(flow.GateRepository):
    DECLARED = ()  # each test writes the scenarios that it is about

    def change(self):
        self.write("crates/gemdota_ui/src/lib.rs", "fn changed() {}\n")

    def back(self):
        self.git("reset", "-q", "--hard", "main")
        self.git("clean", "-fdq")

    def ui(self) -> dict[str, str]:
        """What is checked of a change of the library `gemdota_ui`."""
        return {"clippy": scoped.clippy("gemdota_ui"), "pregate-build": scoped.tests(("gemdota_ui",), f"--lib {scoped.NO_RUN}"),
                "pregate-tests": binary("gemdota_ui_lib_gemdota_ui", "unit::works")}

    # --- what runs

    def test_a_source_runs_the_checks_clippy_and_the_unit_tests_of_its_crate_and_tells_why(self):
        self.assertEqual(self.passes("pregate"), self.calls(STATIC, self.ui()))
        self.assertIn("  crates  gemdota_ui changed since main (", self.told)
        self.assertIn("  tests   gemdota_ui/lib:gemdota_ui: the unit tests of gemdota_ui, which changed\n", self.told)
        self.assertRegex(self.told, rf"GATE-OK pregate \(1 crate\): {len(STATIC) + 3} steps ran, .*; tools/gate standard checks the rest, and nothing twice\n$")

    def test_semantic_rules_run_selected_scenarios_in_pregate_and_do_not_suppress_standard(self):
        self.write("crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod clock;\n    mod menu_screens;\n}\n")
        self.write("crates/gemdota_e2e/tests/scenarios/clock.rs", "#[test]\nfn ticks() {}\n")
        self.write("crates/gemdota_e2e/tests/scenarios/menu_screens.rs", "#[test]\nfn title() {}\nmod chromium { #[test] fn title() {} }\n")
        self.write("tools/scenario_showcase.tsv", "test_path\tcategory\tnotes\nscenarios::clock::ticks\treplay\tClock\n")
        self.commit()
        self.git("branch", "-f", "main")
        self.write("crates/gemdota_ui/src/hud/minimap.rs", "fn minimap_changed() {}\n")

        plan = self.gate("pregate", "--plan")
        self.assertEqual(plan.returncode, 0, plan.stdout + plan.stderr)
        self.assertIn("rule    crates/gemdota_ui/src/hud/minimap.rs -> ui-hud-minimap (showcase + area:hud,minimap)", plan.stdout)
        self.assertIn("scene   scenarios::clock::ticks", plan.stdout)
        self.assertIn("gate: plan for pregate:", plan.stdout)

        pregate_calls = self.passes("pregate")
        self.assertIn(f"{SCENARIOS_BIN} --exact scenarios::clock::ticks --include-ignored --test-threads=1", pregate_calls)
        self.assertIn(binary("gemdota_ui_lib_gemdota_ui", "unit::works"), pregate_calls)
        # Re-running pregate reuses everything; running standard --all still runs the full scenarios step!
        self.assertEqual(self.passes("pregate"), [])
        std_dry = self.gate("standard", "--all", "--dry-run")
        self.assertEqual(std_dry.returncode, 0, std_dry.stdout + std_dry.stderr)
        std_due = set(re.findall(r"^  would   (\S+):", std_dry.stdout, re.MULTILINE))
        self.assertIn("scenarios", std_due)
        self.assertNotIn("red-ledger", std_due)
        self.assertNotIn("showcase-valid", std_due)

    def test_changed_rows_of_a_table_select_their_heroes_since_the_merge_base_without_a_base_named(self):
        table = "crates/gemdota_cooker/data/effects.tsv"
        self.back()
        heroes = "".join(f"hero {number} live npc_dota_hero_{name}\n" for number, name in enumerate(("axe", "invoker", "lina", "sven")))
        self.write("../dotaoss/crates/dotaoss_proto/registry/ids.txt", heroes)
        self.write(table, "npc_dota_hero_axe\tbefore\n")
        self.commit()
        self.git("branch", "-f", "main")
        self.write(table, "npc_dota_hero_axe\tbefore\nnpc_dota_hero_invoker\tcommitted\n")
        self.commit()
        # Meanwhile another change of the table has come to main, which is none of this one.
        self.git("checkout", "-q", "main")
        self.write(table, "npc_dota_hero_axe\tbefore\nnpc_dota_hero_sven\telsewhere\n")
        self.commit()
        self.git("checkout", "-q", "work")
        self.write(table, "npc_dota_hero_axe\tbefore\nnpc_dota_hero_invoker\tcommitted\nnpc_dota_hero_lina\tedited\n")
        for base in ((), ("--base", "main")):
            with self.subTest(base=base):
                plan = self.gate("pregate", "--plan", *base)
                self.assertEqual(plan.returncode, 0, plan.stdout + plan.stderr)
                self.assertIn(f"rule    {table} -> entity-hint (hero:invoker,lina): ", plan.stdout)

    def test_a_file_of_the_scenarios_runs_its_own_tests_and_none_in_a_browser(self):
        self.back()
        self.write("crates/gemdota_e2e/tests/scenarios/menu_screens.rs", A_TEST + "mod chromium { #[test] fn title() {} }\n")
        self.write("crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod menu_screens;\n}\n")
        self.assertEqual(self.passes("pregate"), self.calls(STATIC, {
            "clippy": scoped.clippy("gemdota_e2e"), "pregate-build": scoped.tests(("gemdota_e2e",), scoped.SCENARIOS_BUILD),
            "pregate-tests": f"{SCENARIOS_BIN} --exact scenarios::menu_screens::title --include-ignored --test-threads=4"}))
        self.assertIn("  tests   gemdota_e2e/test:scenarios (scenarios::menu_screens): in crates/gemdota_e2e/tests/scenarios/menu_screens.rs\n", self.told)
        self.assertIn("  later   crates/gemdota_e2e/tests/scenarios/menu_screens.rs: its tests in a browser are for tools/gate extended\n", self.told)

    def test_the_tests_of_several_crates_are_built_in_one_go(self):
        self.back()
        for crate, target in (("sample", "sample"), ("gemdota_ui", "ui")):
            self.write(f"crates/{crate}/tests/{target}.rs", A_TEST)
        self.write("crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod clock;\n}\n")
        self.write("crates/gemdota_e2e/tests/scenarios/clock.rs", A_TEST)
        crates = ("gemdota_e2e", "gemdota_ui", "sample")
        self.assertEqual(self.passes("pregate"), self.calls(STATIC, {
            "clippy": scoped.clippy(*crates), "pregate-build": scoped.tests(crates, f"--test scenarios --test ui --test sample {scoped.NO_RUN}"),
            "pregate-tests": (f"{SCENARIOS_BIN} --exact scenarios::clock::ticks --include-ignored --test-threads=4", binary("gemdota_ui_test_ui", "unit::works"),
                              binary("sample_test_sample", "unit::works"))}))

    def test_a_file_that_selects_every_crate_elsewhere_selects_none_here(self):
        self.back()
        self.write("Cargo.lock", "# another version of something\n")
        self.assertEqual(self.passes("pregate"), self.calls(flow.STATIC))
        self.assertIn("  later   Cargo.lock: every crate is built with it, and tools/gate standard checks them all\n", self.told)
        self.write("crates/gemdota_ui/src/lib.rs", "fn changed() {}\n")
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
        self.assertIn(f"gemdota_ui_lib_gemdota_ui-{BUILD_HASH} --include-ignored", standard, "a part of the tests stood for all of them")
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
        for crate in ("sample", "gemdota_audio"):
            self.write(f"crates/{crate}/src/lib.rs", "fn changed() {}\n")
        told = self.refused(1, "GATE-FAIL pregate-tests", "pregate", FLOW_FAILS="sample_lib;gemdota_ui_lib")
        self.assertEqual(set(re.findall(r"^GATE-FAIL pregate-tests after \d+ s \(([^:]+/lib:\w+):", told, re.MULTILINE)),
                         {"sample/lib:sample", "gemdota_ui/lib:gemdota_ui"})
        rerun = self.passes("pregate")
        self.assertEqual([call for call in rerun if BUILD_HASH in call], [binary("gemdota_ui_lib_gemdota_ui", "unit::works"), binary("sample_lib_sample", "unit::works")])

    def test_a_module_that_its_binary_does_not_have_is_a_failure(self):
        self.back()
        self.write("crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod renamed;\n}\n")
        self.write("crates/gemdota_e2e/tests/scenarios/renamed.rs", A_TEST)
        self.refused(1, "gemdota_e2e/test:scenarios has no test of its own in scenarios::renamed", "pregate")


class ThisRepository(unittest.TestCase):
    """The same rules on the files that are here."""

    @classmethod
    def setUpClass(cls):
        cls.crates = gate_scope.workspace()

    def choose(self, *files: str) -> gate_targets.Choice:
        for file in files:
            self.assertTrue((ROOT / file).exists(), file)
        return gate_targets.choose(files, self.crates, ROOT)

    def modules(self, *files: str) -> list[tuple[str, str]]:
        """The binary and the module of each of the tests that these files call for."""
        return [(wanted.binary, module.path) for wanted in self.choose(*files).tests() for module in wanted.modules or (Module(""),)]

    def test_each_file_calls_for_its_own_tests(self):
        e2e, ui, scenarios = "crates/gemdota_e2e/tests/scenarios", "crates/gemdota_ui/tests", "gemdota_e2e/test:scenarios"
        for files, wanted in (
            (["crates/gemdota_client/src/cast.rs"], [("gemdota_client/lib:gemdota_client", ""), (scenarios, "")]),
            (["crates/gemdota_client/Cargo.toml"], [("gemdota_client/lib:gemdota_client", ""), (scenarios, "")]),
            ([f"{e2e}/clock.rs"], [(scenarios, "scenarios::clock")]),
            ([f"{e2e}/clock.rs", f"{e2e}/camera.rs", f"{e2e}.rs"], [(scenarios, "scenarios::camera"), (scenarios, "scenarios::clock")]),
            ([f"{ui}/ui/stock.rs"], [("gemdota_ui/test:ui", "stock")]),
            ([f"{ui}/ui/stock.rs", f"{ui}/ui.rs"], [("gemdota_ui/test:ui", "stock")]),
            ([f"{ui}/ui.rs"], [("gemdota_ui/test:ui", "")]),
            ([f"{ui}/ui/stock.rs", "crates/gemdota_ui/src/draw.rs"], [(scenarios, ""), ("gemdota_ui/lib:gemdota_ui", ""), ("gemdota_ui/test:ui", "stock")]),
            (["crates/gemdota_assets/tests/scenarios/cache.rs"], [("gemdota_assets/test:pack", "cache")]),
        ):
            with self.subTest(files=files):
                self.assertEqual(self.modules(*files), wanted)

    def test_files_of_the_same_name_call_each_for_its_own_tests(self):
        e2e = "crates/gemdota_e2e/tests/scenarios"
        for name, twin in (("pointer", "sounds/pointer"), ("sounds/pointer", "pointer"), ("spells/change", "change")):
            with self.subTest(name=name):
                (wanted,) = self.choose(f"{e2e}/{name}.rs").tests()
                (module,) = wanted.modules
                self.assertEqual(module.path, f"scenarios::{name.replace('/', '::')}")
                self.assertTrue(module.holds(f"{module.path}::a_test"))
                self.assertFalse(module.holds(f"scenarios::{twin.replace('/', '::')}::a_test"))

    def test_a_file_that_only_names_modules_calls_for_their_tests_unless_one_of_them_changed(self):
        parent = "crates/gemdota_e2e/tests/scenarios/combat_feel"
        ((wanted,), (module,)) = (tests := self.choose(f"{parent}.rs").tests()), tests[0].modules
        self.assertEqual((wanted.binary, module), ("gemdota_e2e/test:scenarios", Module("scenarios::combat_feel")))
        self.assertTrue(module.holds("scenarios::combat_feel::duel::a_test"))
        self.assertEqual(self.modules(f"{parent}.rs", f"{parent}/duel.rs"), [("gemdota_e2e/test:scenarios", "scenarios::combat_feel::duel")])

    def test_a_file_above_what_cooks_packs_calls_for_its_own_test_alone(self):
        scenarios = "crates/gemdota_cooker/tests/scenarios"
        for files in ((f"{scenarios}/mod.rs",), (f"{scenarios}/mod.rs", "crates/gemdota_cooker/tests/cooker.rs")):
            with self.subTest(files=files):
                (wanted,) = self.choose(*files).tests()
                (module,) = wanted.modules
                self.assertEqual((wanted.binary, module.path), ("gemdota_cooker/test:cooker", "scenarios"))
                self.assertTrue(module.holds("scenarios::build_7029_has_the_model_archive_and_embedded_blocks"))
                below = [file.stem for file in (ROOT / scenarios).glob("*.rs") if file.name != "mod.rs"]
                self.assertGreater(len(below), 15)
                self.assertEqual([name for name in below if module.holds(f"scenarios::{name}::a_test")], [])

    def test_what_every_scenario_builds_on_or_what_cooks_packs_is_left_to_the_other_tiers(self):
        for file in ("crates/gemdota_e2e/tests/scenarios.rs", "crates/gemdota_e2e/tests/scenarios/effect_texts.tsv", "crates/gemdota_cooker/tests/cooker.rs"):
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
        for files, crates in (({"crates/gemdota_ui/src/draw.rs", "Cargo.toml", "tools/gate_flow.py"}, {"gemdota_ui"}), ({"tools/pack_cache.py"}, set())):
            with self.subTest(files=files):
                self.assertEqual(gate_scope.changed_themselves(files, self.crates), crates)
        self.assertTrue(gate_scope.changed_themselves({"tools/product_guard.rs"}, self.crates), "a crate compiles it")

    def test_every_check_of_it_is_the_one_of_the_other_tiers(self):
        """So a pass of it is one of theirs."""
        for files in (["Cargo.toml", "tools/gate_steps.py", "crates/gemdota_ui/src/draw.rs"], ["crates/gemdota_e2e/tests/scenarios/clock.rs"]):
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

    def test_every_file_with_tests_is_a_module_of_a_test_target(self):
        """Or a change of it would call for the wrong tests, or for none."""
        known = {}
        for crate in self.crates:
            for target in crate.test_targets:
                known |= gate_targets.modules_of(crate, target, ROOT)
        with_tests = [source.relative_to(ROOT).as_posix() for source in ROOT.glob("crates/*/tests/**/*.rs") if re.search(r"^\s*#\[test\]", source.read_text(), re.MULTILINE)]
        self.assertGreater(len(with_tests), 100)
        self.assertEqual([file for file in with_tests if file not in known or not known[file].has_tests], [])

    def test_every_target_that_is_wanted_is_named_to_cargo(self):
        def built(*binaries: str) -> list[str]:
            names = {binary.split("/")[0] for binary in binaries}
            scope = gate_scope.Scope(tuple(crate for crate in self.crates if crate.name in names), self.crates, "")
            command = gate_steps.wanted_steps(scope, tuple(Wanted(binary) for binary in binaries), "part")[0].command
            return [*command[command.index("--quiet") + 1:command.index("--no-run")]]

        self.assertEqual(built("gemdota_anim/test:anim", "gemdota_ui/test:ui"), ["--test", "anim", "--test", "ui"])
        self.assertEqual(built("gemdota_anim/test:anim", "gemdota_audio/test:audio", "gemdota_ui/test:ui"), ["--test", "anim", "--test", "audio", "--test", "ui"])
        self.assertEqual(built("gemdota_cooker/bin:gemdota_cooker", "gemdota_native/bin:gemdota_native"), ["--bin", "gemdota_cooker", "--bin", "gemdota_native"])
        self.assertEqual(built("gemdota_draw/lib:gemdota_draw", "gemdota_ui/lib:gemdota_ui", "gemdota_ui/test:ui"), ["--lib", "--test", "ui"])

    def test_the_gate_asks_git_once_what_changed(self):
        """What it asked twice could differ."""
        files = {"crates/gemdota_ui/src/draw.rs", "README.md"}
        with mock.patch.object(gate_scope, "changed_files", return_value=("main (0)", "0", files)) as asked:
            for tier in ("pregate", "standard", "extended"):
                self.assertEqual(gate_scope.scope(tier, None, False).changed, files, tier)
        self.assertEqual(asked.call_count, 3)
        self.assertNotIn("changed_files", (ROOT / "tools/gate_flow.py").read_text())


class Reading(unittest.TestCase):
    """What a source declares, whatever else it says."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.crate = gate_scope.Crate("sample", "crates/sample", frozenset(), False, False, False, ("all",))

    def write(self, name: str, text: str) -> None:
        path = self.root / "crates/sample/tests" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def modules(self) -> dict[str, tuple[str, bool]]:
        found = gate_targets.modules_of(self.crate, "all", self.root)
        return {file.removeprefix("crates/sample/tests/"): (source.module, source.has_tests) for file, source in found.items()}

    def test_the_modules_of_a_target_are_found_as_the_compiler_finds_them(self):
        self.write("all.rs", 'mod support;\n#[path = "parts/first.rs"]\n#[cfg(unix)]\npub(crate) mod renamed;\nmod outer {\n    fn f() { if true { "}" } else { \'}\' }; }\n    mod inner;\n}\nmod last;\n')
        self.write("support/mod.rs", "mod deep;\n")
        self.write("support/deep.rs", A_TEST)
        self.write("parts/first.rs", "mod beside;\n")
        self.write("parts/beside.rs", "#[tokio::test(start_paused = true)]\nasync fn waits() {}\n")
        self.write("outer/inner.rs", "mod below;\n")
        self.write("outer/inner/below.rs", A_TEST)
        self.write("last.rs", A_TEST)
        self.write("orphan.rs", A_TEST)
        self.assertEqual(self.modules(), {
            "all.rs": ("", False), "support/mod.rs": ("support", False), "support/deep.rs": ("support::deep", True), "parts/first.rs": ("renamed", False),
            "parts/beside.rs": ("renamed::beside", True), "outer/inner.rs": ("outer::inner", False), "outer/inner/below.rs": ("outer::inner::below", True),
            "last.rs": ("last", True)})

    def test_a_comment_or_a_string_declares_nothing(self):
        self.write("all/main.rs", "mod helper;\nmod tested;\n")
        self.write("all/helper.rs", '// #[test]\n/* mod tested; #[test] */\n/// mod gone;\nconst A: &str = "#[test] mod gone; {";\nconst B: &str = r#"\n#[test] " mod gone;"#;\n')
        self.write("all/tested.rs", A_TEST)
        self.assertEqual(self.modules(), {"all/main.rs": ("", False), "all/helper.rs": ("helper", False), "all/tested.rs": ("tested", True)})
        choice = gate_targets.choose({"crates/sample/tests/all/helper.rs"}, (self.crate,), self.root)
        self.assertEqual(choice.tests(), (Wanted("sample/test:all"),), "a helper, and all of them build on it")

    def test_a_command_calls_for_the_tests_of_all_that_it_imports(self):
        (self.root / "tools").mkdir()
        for name, text in (("command", "import sys, first;import second\n"), ("test_first.py", ""), ("test_second.py", ""), ("test_third.py", "")):
            (self.root / "tools" / name).write_text(text)
        self.assertEqual(gate_targets.choose({"tools/command"}, (), self.root).scripts, {"test-first", "test-second"})

    def test_a_binary_whose_crate_is_not_there_any_more_is_asked_from_the_top(self):
        binary = run_scenarios.TestBinary("sample", "test", "all", self.root / "all", self.root / "gone")
        with mock.patch.object(run_scenarios, "parse_test_binaries", return_value=[binary]), \
                mock.patch.object(run_scenarios, "list_tests", return_value=["works"]) as asked:
            run_scenarios.wanted_units("", (Wanted("sample/test:all"),), root=self.root)
        self.assertEqual(asked.call_args.kwargs["cwd"], self.root)


if __name__ == "__main__":
    unittest.main()
