#!/usr/bin/env python3
"""Unit tests for semantic `pregate` rules (`tools/gate_rules.py`) and `gate_targets` integration."""

from __future__ import annotations

from pathlib import Path
import sys
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import gate_rules  # noqa: E402
import gate_scope  # noqa: E402
import gate_targets  # noqa: E402
import scenario_index  # noqa: E402


class SemanticGateRules(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.index = scenario_index.build_index(ROOT)
        cls.crates = gate_scope.workspace(ROOT)
        cls.showcase_set = {t.test_path for t in cls.index.select(showcase=True)}

    def eval(self, *files: str, diff_text: dict[str, str] | None = None) -> gate_rules.SelectionPlan:
        return gate_rules.evaluate(files, ROOT, diff_text=diff_text, index=self.index)

    def test_hud_minimap_edit_selects_showcase_plus_hud_and_minimap(self):
        plan = self.eval("crates/gemdota_client/src/hud/minimap.rs")
        self.assertTrue(plan.showcase)
        self.assertIn("hud", plan.areas)
        self.assertIn("minimap", plan.areas)
        selected = set(plan.scenarios)
        self.assertLessEqual(self.showcase_set, selected)
        self.assertIn("scenarios::match_hud::minimap_arrows_and_self_hollow_marker_respect_team_and_spectator_mode", selected)

        choice = gate_targets.choose(["crates/gemdota_client/src/hud/minimap.rs"], self.crates, ROOT)
        by_bin = {w.binary: w for w in choice.tests()}
        self.assertIn("gemdota_client/lib:gemdota_client", by_bin)
        self.assertIn("gemdota_e2e/test:scenarios", by_bin)
        self.assertEqual(set(by_bin["gemdota_e2e/test:scenarios"].tests), selected)
        plan_lines = "\n".join(choice.told(detailed=True))
        self.assertIn("rule    crates/gemdota_client/src/hud/minimap.rs -> ui-hud-minimap", plan_lines)
        self.assertIn("scene   scenarios::match_hud::", plan_lines)

    def test_subsystem_rules_select_expected_areas_and_showcase(self):
        cases = [
            ("crates/gemdota_ui/src/draw.rs", {"hud", "ui"}, ()),
            ("crates/gemdota_client/src/effects/flight.rs", {"fx", "particles"}, ()),
            ("crates/gemdota_particles/src/sim.rs", {"fx", "particles"}, ()),
            ("crates/gemdota_cooker/data/effects.tsv", {"fx", "particles"}, ()),
            ("crates/gemdota_audio/src/mix/graph.rs", {"audio"}, ()),
            ("crates/gemdota_cooker/data/sounds.tsv", {"audio"}, ()),
            ("crates/gemdota_anim/src/blend.rs", {"bodies", "anim"}, ()),
            ("crates/gemdota_cooker/data/bodies.tsv", {"bodies", "anim"}, ()),
            ("crates/gemdota_cooker/data/gestures.tsv", {"bodies", "anim"}, ()),
            ("crates/gemdota_cooker/src/models.rs", {"cooker", "bodies", "anim"}, ("gemdota_cooker/lib:gemdota_cooker",)),
            ("crates/gemdota_render/src/renderer.rs", {"render"}, ()),
            ("crates/gemdota_client/src/lib.rs", {"render"}, ()),
            ("crates/gemdota_engine/src/clock.rs", {"replay"}, ()),
            ("crates/gemdota_present/src/api.rs", {"render"}, ()),
            ("crates/gemdota_feed/src/replay.rs", {"replay"}, ()),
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

        tsv_plan = self.eval(
            "crates/gemdota_cooker/data/effects.tsv",
            diff_text={"crates/gemdota_cooker/data/effects.tsv": "npc_dota_hero_invoker\tparticles/units/heroes/hero_invoker/emp.vpcf\n"},
        )
        self.assertIn("invoker", tsv_plan.heroes)
        self.assertIn("fx", tsv_plan.areas)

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


if __name__ == "__main__":
    unittest.main()
