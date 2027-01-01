#!/usr/bin/env python3
"""Unit tests for semantic `pregate` rules (`tools/gate_rules.py`) and `gate_targets` integration."""

from __future__ import annotations

from collections.abc import Iterator
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import gate_machine  # noqa: E402
import gate_rules  # noqa: E402
import gate_scope  # noqa: E402
import gate_targets  # noqa: E402
import scenario_index  # noqa: E402

# What was wrong once, the file that it was in, and scenarios that tell. Each comes from a fix in the history of this repository.
MISSES = (
    ("no spell was heard as it struck, and no effect as it ended", "crates/gemdota_audio/data/edges.tsv",
     "scenarios::audio_effects::a_spell_is_heard_as_it_strikes_and_as_its_effect_ends",
     "scenarios::audio_loops::whatever_lasts_is_heard_once_and_ends_with_what_it_belongs_to"),
    ("a ball rolled on the ground and did not lie in it", "crates/gemdota_engine/data/visual_lift.tsv",
     "scenarios::bodies::ball::a_ball_rises_to_where_it_lies_in_half_a_second"),
    ("rows of the effect table showed nothing", "crates/gemdota_cooker/data/effects.tsv",
     "scenarios::fx_rows::a_shuriken_is_seen_on_its_way_from_one_to_another"),
    ("a test server had no room for two players who dialed at once", "crates/gemdota_testkit/src/server.rs",
     "scenarios::radovid_e2e::friends_go_from_a_locked_lobby_into_a_match_over_websockets"),
    ("a gesture belonged to a modifier that was gone, and no pack could be cooked", "crates/gemdota_cooker/data/gestures.tsv",
     "scenarios::bodies::gestures::centaur_rears_as_he_winds_up_for_a_stomp_and_raises_his_arms_for_a_stampede"),
)


def tracked_files() -> list[str]:
    return subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT, text=True).split("\0")[:-1]


def alternatives(pattern: str) -> Iterator[tuple[str, str]]:
    """Each alternative of a pattern, with the pattern that is left when it is the only one of its group."""
    pattern = f"(?:{pattern})"
    opened: list[tuple[int, list[int]]] = []
    for place in (found.start() for found in re.finditer(r"(?<!\\)[(|)]", pattern)):
        if pattern[place] == "(":
            opened.append((place, [place + 2]))
        elif pattern[place] == "|":
            opened[-1][1].append(place)
        else:
            start, cuts = opened.pop()
            for left, right in zip(cuts, [*cuts[1:], place]):
                yield pattern[left + 1:right], f"{pattern[:start]}(?:{pattern[left + 1:right]}){pattern[place + 1:]}"


class SemanticGateRules(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.index = scenario_index.build_index(ROOT)
        cls.crates = gate_scope.workspace(ROOT)
        cls.showcase_set = {t.test_path for t in cls.index.select(showcase=True)}

    def eval(self, *files: str, diff_text: dict[str, str] | None = None) -> gate_rules.SelectionPlan:
        for file in files:
            self.assertTrue((ROOT / file).is_file(), f"{file} is not there, so a rule for it protects nothing")
        return gate_rules.evaluate(files, ROOT, diff_text=diff_text, index=self.index)

    def test_hud_minimap_edit_selects_showcase_plus_hud_and_minimap(self):
        for file, crate in (("crates/gemdota_ui/src/hud/minimap.rs", "gemdota_ui"), ("crates/gemdota_engine/src/ui/minimap.rs", "gemdota_engine")):
            with self.subTest(file):
                plan = self.eval(file)
                self.assertTrue(plan.showcase)
                self.assertIn("hud", plan.areas)
                self.assertIn("minimap", plan.areas)
                selected = set(plan.scenarios)
                self.assertLessEqual(self.showcase_set, selected)
                self.assertIn("scenarios::match_hud::minimap_arrows_and_self_hollow_marker_respect_team_and_spectator_mode", selected)

                choice = gate_targets.choose([file], self.crates, ROOT)
                by_bin = {w.binary: w for w in choice.tests()}
                self.assertIn(f"{crate}/lib:{crate}", by_bin)
                self.assertIn("gemdota_e2e/test:scenarios", by_bin)
                self.assertEqual(set(by_bin["gemdota_e2e/test:scenarios"].tests), selected)
                plan_lines = "\n".join(choice.told(detailed=True))
                self.assertIn(f"rule    {file} -> ui-hud-minimap", plan_lines)
                self.assertIn("scene   scenarios::match_hud::", plan_lines)

    def test_subsystem_rules_select_expected_areas_and_showcase(self):
        cases = [
            ("crates/gemdota_ui/src/draw.rs", {"hud", "ui"}, ()),
            ("crates/gemdota_client/src/effects/flight.rs", {"fx", "particles"}, ()),
            ("crates/gemdota_particles/src/sim.rs", {"fx", "particles"}, ()),
            ("crates/gemdota_cooker/data/effects.tsv", {"fx", "particles"}, ()),
            ("crates/gemdota_audio/src/mix/graph.rs", {"audio"}, ()),
            ("crates/gemdota_audio/data/bindings.tsv", {"audio"}, ()),
            ("crates/gemdota_audio/data/criteria.tsv", {"audio"}, ()),
            ("crates/gemdota_audio/data/talker.tsv", {"audio"}, ()),
            ("crates/gemdota_anim/src/blend.rs", {"bodies", "anim"}, ()),
            ("crates/gemdota_client/data/airborne_poses.tsv", {"bodies", "anim"}, ()),
            ("crates/gemdota_cooker/data/bodies.tsv", {"bodies", "anim"}, ()),
            ("crates/gemdota_cooker/data/gestures.tsv", {"bodies", "anim"}, ()),
            ("crates/gemdota_cooker/src/models.rs", {"cooker", "bodies", "anim"}, ("gemdota_cooker/lib:gemdota_cooker",)),
            ("crates/gemdota_cooker/build/main.rs", {"cooker"}, ("gemdota_cooker/lib:gemdota_cooker",)),
            ("crates/gemdota_render/src/renderer.rs", {"render"}, ()),
            ("crates/gemdota_render/build.rs", {"render"}, ()),
            ("crates/gemdota_client/src/lib.rs", {"render"}, ()),
            ("crates/gemdota_engine/src/clock.rs", {"replay"}, ()),
            ("crates/gemdota_present/src/api.rs", {"render"}, ()),
            ("crates/gemdota_feed/src/replay.rs", {"replay"}, ()),
            # What no narrower rule names still runs the showcase.
            ("crates/gemdota_testkit/src/capture/native.rs", set(), ()),
            ("crates/gemdota_video/src/vp8.rs", set(), ()),
            ("crates/gemdota_wire/src/tsv.rs", set(), ()),
            ("crates/gemdota_engine/data/aims.tsv", set(), ()),
            ("crates/gemdota_ui/Cargo.toml", set(), ()),
        ]
        for path, expected_areas, expected_bins in cases:
            with self.subTest(path=path):
                plan = self.eval(path)
                self.assertTrue(plan.showcase)
                self.assertLessEqual(expected_areas, set(plan.areas))
                self.assertEqual(plan.extra_binaries, expected_bins)
                self.assertLessEqual(self.showcase_set, set(plan.scenarios))
                self.assertFalse(any("::chromium::" in s for s in plan.scenarios))

    def test_hero_and_entity_hints_from_paths_and_data_diffs(self):
        courier_plan = self.eval("crates/gemdota_engine/src/world/courier.rs")
        self.assertTrue(courier_plan.showcase)
        self.assertIn("courier", courier_plan.kinds)

        tree_plan = self.eval("crates/gemdota_client/src/trees.rs")
        self.assertTrue(tree_plan.showcase)
        self.assertIn("tree", tree_plan.kinds)

        for table, area in (("crates/gemdota_cooker/data/effects.tsv", "fx"), ("crates/gemdota_audio/data/criteria.tsv", "audio")):
            with self.subTest(table):
                tsv_plan = self.eval(table, diff_text={table: "npc_dota_hero_invoker\tparticles/units/heroes/hero_invoker/emp.vpcf\n"})
                self.assertEqual(tsv_plan.heroes, ("invoker",))
                self.assertIn(area, tsv_plan.areas)
                no_hero = self.eval(table, diff_text={table: "npc_dota_hero_\tnpc_dota_hero_nobody\n"})
                self.assertEqual(no_hero.heroes, ())

        # Wholesale TSV edits touching >5 heroes must not blow up hero selectors.
        many_heroes = "\n".join(f"npc_dota_hero_{h}" for h in ("axe", "lina", "pudge", "sven", "lion", "invoker"))
        bulk_plan = self.eval(
            "crates/gemdota_cooker/data/effects.tsv",
            diff_text={"crates/gemdota_cooker/data/effects.tsv": many_heroes},
        )
        self.assertEqual(bulk_plan.heroes, ())
        self.assertIn("fx", bulk_plan.areas)

    def test_pure_tool_edits_skip_gpu_scenarios_and_run_matching_python_tests(self):
        for tool_file, expected_script in (
            ("tools/run_scenarios.py", "test-run-scenarios"),
            ("tools/scenario_index.py", "test-scenario-index"),
            ("tools/rust_source.py", "test-rust-source"),
            ("tools/red_ledger.py", "test-red-ledger"),
            ("tools/gate_rules.py", "test-gate-rules"),
            ("tools/scenario_showcase.tsv", "test-scenario-index"),
            ("tools/red_ledger.tsv", "test-red-ledger"),
        ):
            with self.subTest(tool_file=tool_file):
                plan = self.eval(tool_file)
                self.assertEqual(plan.scenarios, ())
                choice = gate_targets.choose([tool_file], self.crates, ROOT)
                self.assertEqual(choice.tests(), (), "pure tool edit must not trigger GPU scenario compile")
                self.assertIn(expected_script, choice.scripts)
                self.assertNotIn(tool_file, choice.later)

    def test_miss_ratchet_rules_layer_on_top_of_scenario_rules(self):
        ratchet = (
            gate_rules.Rule("miss-fog-shadow", r"crates/gemdota_client/src/fog\.rs", areas=("camera",), reason="miss-ratchet regression"),
        )
        with mock.patch.object(gate_rules, "MISS_RATCHET_RULES", ratchet):
            plan = self.eval("crates/gemdota_client/src/fog.rs")
        self.assertLessEqual({"fow", "lighting", "camera"}, set(plan.areas))
        self.assertIn("miss-fog-shadow", [m.rule for m in plan.matches])

    def test_what_was_wrong_once_is_told_by_the_scenarios_of_its_file(self):
        for why, file, *scenarios in MISSES:
            with self.subTest(why):
                self.assertEqual([name for name in scenarios if name not in self.index.by_path], [], "a scenario that is not there tells nothing")
                self.assertEqual(sorted(set(scenarios) - set(self.eval(file).scenarios)), [])


class EveryFile(unittest.TestCase):
    """No file is left out unsaid, and no rule speaks of files that are not there."""

    @classmethod
    def setUpClass(cls):
        cls.files = tracked_files()
        cls.index = scenario_index.build_index(ROOT)

    def test_every_tracked_file_has_a_rule_that_selects_scenarios_or_says_why_none(self):
        plan = gate_rules.evaluate(self.files, ROOT, index=self.index)
        self.assertEqual([file for file, why in plan.later.items() if why == gate_rules.NO_RULE], [])
        quiet = {match.path for match in plan.matches if not match.selectors} - {match.path for match in plan.matches if match.selectors}
        built = [file for file in quiet if re.match(r"crates/", file) and not re.match(r"crates/[^/]+/(?:tests|examples)/", file)]
        self.assertEqual(
            sorted(file for file in built if not file.endswith((".gitignore", ".md"))),
            ["crates/gemdota_e2e/clippy.toml", *(f"crates/gemdota_web/{name}" for name in (
                "audio/device.js", "audio/probe/check.py", "audio/probe/index.html", "audio/worklet.js", "client.js", "index.html", "pack_worker.js"))],
            "a new file of a crate runs the showcase, unless it is named here as well",
        )

    def test_a_file_without_any_rule_is_told_as_left_out(self):
        choice = gate_targets.choose(["somewhere/new.toml"], (), ROOT)
        self.assertEqual(choice.later, {"somewhere/new.toml": "no rule of tools/gate_rules.py names it"})

    def test_what_only_a_browser_runs_is_told_as_left_to_extended(self):
        choice = gate_targets.choose(["crates/gemdota_web/client.js"], gate_scope.workspace(ROOT), ROOT)
        self.assertNotIn("gemdota_e2e/test:scenarios", {wanted.binary for wanted in choice.tests()})
        self.assertIn("later   crates/gemdota_web/client.js: only a browser runs it, in the browser tests and the audio probe of tools/gate extended",
                      choice.told())

    def test_every_alternative_of_every_rule_matches_a_file_that_is_there(self):
        for rule in (*gate_rules.SCENARIO_RULES, *gate_rules.MISS_RATCHET_RULES):
            dead = [part for part, pattern in alternatives(rule.files) if not any(re.fullmatch(pattern, file) for file in self.files)]
            self.assertEqual(dead, [], rule.name)
        self.assertEqual([part for part, _ in alternatives(r"a/(?:b|c(?:/.*|\.rs))|d\(e")], ["/.*", r"\.rs", "b", r"c(?:/.*|\.rs)", r"a/(?:b|c(?:/.*|\.rs))", r"d\(e"])

    def test_every_rule_selects_something_that_is_there_or_says_why_it_does_not(self):
        crates = {crate.name: crate for crate in gate_scope.workspace(ROOT)}
        rules = (*gate_rules.SCENARIO_RULES, *gate_rules.MISS_RATCHET_RULES)
        self.assertEqual(len({rule.name for rule in rules}), len(rules))
        for rule in rules:
            with self.subTest(rule.name):
                self.assertTrue(rule.reason)
                for selector in ({"areas": rule.areas}, {"kinds": rule.kinds}, {"heroes": rule.heroes}):
                    for name in next(iter(selector.values())):
                        self.assertTrue(self.index.select(**{next(iter(selector)): [name]}), name)
                for binary in rule.extra_binaries:
                    self.assertTrue(crates[binary.split("/")[0]].has_library, binary)
                for script in rule.extra_scripts:
                    self.assertTrue((TOOLS / f"{script.replace('-', '_')}.py").is_file(), script)


class LinesOfATable(unittest.TestCase):
    """What `_git_diff_lines` takes for changed: since the commit that it is given, committed or not."""

    TABLE = "crates/gemdota_cooker/data/effects.tsv"

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.git("init", "-q", "-b", "main")
        self.base = self.commit("npc_dota_hero_sven\told\nnpc_dota_hero_axe\tkept\n")

    def git(self, *arguments: str) -> str:
        return gate_machine.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", *arguments, cwd=self.root, environment={"GIT_CONFIG_GLOBAL": "/dev/null"})

    def write(self, text: str, table: str = TABLE) -> None:
        (self.root / table).parent.mkdir(parents=True, exist_ok=True)
        (self.root / table).write_text(text)

    def commit(self, text: str) -> str:
        self.write(text)
        self.git("add", ".")
        self.git("commit", "-qm", "table")
        return self.git("rev-parse", "HEAD")

    def test_rows_are_told_that_were_gained_or_lost_committed_or_not(self):
        self.commit("npc_dota_hero_axe\tkept\nnpc_dota_hero_invoker\tcommitted\n")
        self.write("npc_dota_hero_axe\tkept\nnpc_dota_hero_invoker\tcommitted\nnpc_dota_hero_lina\tedited\n")
        lines = gate_rules._git_diff_lines(self.root, self.TABLE, self.base)
        self.assertEqual(sorted(lines.splitlines()), ["npc_dota_hero_invoker\tcommitted", "npc_dota_hero_lina\tedited", "npc_dota_hero_sven\told"])
        self.assertEqual(gate_rules.evaluate([self.TABLE], self.root, base=self.base).heroes, ("invoker", "lina", "sven"))

    def test_rows_that_begin_like_the_head_of_a_diff_are_told_as_well(self):
        self.commit("npc_dota_hero_sven\told\nnpc_dota_hero_axe\tkept\n++ npc_dota_hero_lina\n")
        self.assertEqual(gate_rules._git_diff_lines(self.root, self.TABLE, self.base), "++ npc_dota_hero_lina")

    def test_a_table_that_git_does_not_know_yet_is_told_whole(self):
        self.write("npc_dota_hero_lina\tnew\n", "crates/gemdota_audio/data/new.tsv")
        self.assertEqual(gate_rules._git_diff_lines(self.root, "crates/gemdota_audio/data/new.tsv", self.base), "npc_dota_hero_lina\tnew\n")

    def test_a_commit_that_is_not_there_is_refused_and_is_no_table_without_a_change(self):
        with self.assertRaisesRegex(gate_machine.Refusal, "GATE-FAIL git diff -U0: fatal: bad revision 'nowhere'"):
            gate_rules.evaluate([self.TABLE], self.root, base="nowhere")


if __name__ == "__main__":
    unittest.main()
