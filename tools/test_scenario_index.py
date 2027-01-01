#!/usr/bin/env python3
"""Unit tests for `tools/scenario_index.py` and `tools/scenario_showcase.tsv` validation."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import scenario_index as si  # noqa: E402


def _write(root: Path, rel: str, text: str) -> Path:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


class LiveRepositoryIndex(unittest.TestCase):
    def test_showcase_tsv_is_valid_sorted_and_within_target_size(self):
        errors = si.validate_showcase(ROOT)
        self.assertEqual(errors, [])
        rows = si.load_showcase(ROOT / "tools/scenario_showcase.tsv")
        self.assertGreaterEqual(len(rows), 150)
        self.assertLessEqual(len(rows), 210)
        paths = [row.test_path for row in rows]
        self.assertEqual(paths, sorted(paths), "scenario_showcase.tsv must stay sorted by test_path")

    def test_live_index_populates_all_dimensions(self):
        index = si.build_index(ROOT)
        self.assertGreater(len(index.select()), 1000)
        self.assertGreaterEqual(len(index.select(showcase=True)), 150)
        self.assertTrue(index.select(heroes=["axe"]))
        self.assertTrue(index.select(heroes=["nevermore"]))  # alias -> shadow_fiend
        self.assertEqual(
            [t.test_path for t in index.select(heroes=["nevermore"])],
            [t.test_path for t in index.select(heroes=["shadow_fiend"])],
        )
        for kind in si.ENTITY_KINDS:
            with self.subTest(kind=kind):
                self.assertTrue(index.select(kinds=[kind]), f"no scenarios indexed for kind={kind}")
        for area in si.AREAS:
            with self.subTest(area=area):
                self.assertTrue(index.select(areas=[area]), f"no scenarios indexed for area={area}")


class SyntheticIndexAndValidation(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios.rs",
            "mod scenarios {\n"
            "    mod hud_match;\n"
            "    mod buildings;\n"
            "    mod fx_custom;\n"
            "    mod heroes;\n"
            "}\n",
        )
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/hud_match.rs",
            'const SHARED_DUMMY: &str = "npc_dota_hero_axe";\n'
            'fn shared_fixture() -> &\'static str { SHARED_DUMMY }\n'
            'fn pack_cooker() { let _ = CookOptions::default(); let _ = HeroId::AXE; let _ = HeroId::JAKIRO; }\n'
            'fn jakiro_helper() { let _ = HeroId::JAKIRO; }\n'
            '#[test]\nfn t1_plain() { let _ = shared_fixture(); pack_cooker(); }\n'
            '#[test]\nfn t2_plain() { let _ = shared_fixture(); }\n'
            '#[test]\nfn t3_plain() { let _ = shared_fixture(); }\n'
            '#[test]\nfn t4_plain() { let _ = shared_fixture(); }\n'
            '#[test]\nfn t5_plain() { let _ = shared_fixture(); }\n'
            '#[test]\nfn t6_plain() { let _ = shared_fixture(); }\n'
            '#[test]\nfn t7_plain() { let _ = shared_fixture(); }\n'
            '#[test]\nfn t8_jakiro() { jakiro_helper(); let _ = shared_fixture(); }\n'
            '#[test]\nfn t9_explicit_axe() { let _ = HeroId::AXE; /* HeroId::PUDGE */ }\n'
            '#[test]\n#[ignore = "red: pending fix"]\nfn t10_ignored_red() { let _ = HeroId::LINA; }\n'
            'mod chromium {\n'
            '    #[test]\n'
            '    fn browser_scene() { let _ = HeroId::AXE; }\n'
            '}\n',
        )
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/buildings.rs",
            '#[test]\nfn tower_renders() { let _ = UnitKind::Tower; let _ = UnitKind::CreepMelee; }\n',
        )
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/fx_custom.rs",
            '#[test]\nfn nevermore_raze_fx() { let _ = "npc_dota_hero_nevermore"; let _ = UnitKind::Ward; }\n',
        )
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/heroes/mod.rs",
            "mod crystal_maiden;\n",
        )
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/heroes/crystal_maiden.rs",
            "#[test]\nfn freezing_field_channel() {}\n",
        )

    def test_hero_indexing_respects_function_scope_aliases_and_hero_modules(self):
        index = si.build_index(self.root)
        # Shared fixture and pack cooker must not falsely tag unrelated plain tests with Axe.
        axe_paths = [t.test_path for t in index.select(heroes=["axe"])]
        self.assertEqual(axe_paths, ["scenarios::hud_match::t9_explicit_axe"])
        # Commented HeroId::PUDGE must not match.
        self.assertEqual(index.select(heroes=["pudge"]), [])
        # Local helper called by t8_jakiro tags only t8_jakiro.
        self.assertEqual([t.test_path for t in index.select(heroes=["jakiro"])], ["scenarios::hud_match::t8_jakiro"])
        # Alias nevermore resolves to shadow_fiend.
        self.assertEqual(
            [t.test_path for t in index.select(heroes=["shadow_fiend"])],
            ["scenarios::fx_custom::nevermore_raze_fx"],
        )
        # Dedicated hero module path tags all tests inside it.
        self.assertEqual(
            [t.test_path for t in index.select(heroes=["crystal_maiden"])],
            ["scenarios::heroes::crystal_maiden::freezing_field_channel"],
        )
        # Browser tests excluded by default, included when requested.
        self.assertIn(
            "scenarios::hud_match::chromium::browser_scene",
            [t.test_path for t in index.select(heroes=["axe"], include_browser=True)],
        )

    def test_kind_and_area_selection(self):
        index = si.build_index(self.root)
        self.assertEqual([t.test_path for t in index.select(kinds=["building"])], ["scenarios::buildings::tower_renders"])
        self.assertEqual([t.test_path for t in index.select(kinds=["creep"])], ["scenarios::buildings::tower_renders"])
        self.assertEqual([t.test_path for t in index.select(kinds=["ward"])], ["scenarios::fx_custom::nevermore_raze_fx"])
        with self.assertRaises(ValueError):
            si.normalize_kind("not_a_kind")
        with self.assertRaises(ValueError):
            si.normalize_area("not_an_area")

    def test_validate_showcase_rejects_stale_duplicate_ignored_and_browser_rows(self):
        showcase = _write(
            self.root,
            "tools/scenario_showcase.tsv",
            "test_path\tcategory\tnotes\n"
            "scenarios::buildings::tower_renders\tcombat\tValid building scenario\n",
        )
        self.assertEqual(si.validate_showcase(self.root, showcase), [])

        # Stale row fails.
        _write(
            self.root,
            "tools/scenario_showcase.tsv",
            "test_path\tcategory\tnotes\n"
            "scenarios::buildings::deleted_test\tcombat\tStale row\n",
        )
        errs = si.validate_showcase(self.root, showcase)
        self.assertEqual(len(errs), 1)
        self.assertIn("stale or missing scenario test", errs[0])

        # Duplicate row fails.
        _write(
            self.root,
            "tools/scenario_showcase.tsv",
            "test_path\tcategory\tnotes\n"
            "scenarios::buildings::tower_renders\tcombat\tFirst\n"
            "scenarios::buildings::tower_renders\tcombat\tSecond\n",
        )
        errs = si.validate_showcase(self.root, showcase)
        self.assertEqual(len(errs), 1)
        self.assertIn("duplicate showcase row", errs[0])

        # Ignored test fails.
        _write(
            self.root,
            "tools/scenario_showcase.tsv",
            "test_path\tcategory\tnotes\n"
            "scenarios::hud_match::t10_ignored_red\thud\tIgnored red test\n",
        )
        errs = si.validate_showcase(self.root, showcase)
        self.assertEqual(len(errs), 1)
        self.assertIn("#[ignore]", errs[0])

        # Browser test fails.
        _write(
            self.root,
            "tools/scenario_showcase.tsv",
            "test_path\tcategory\tnotes\n"
            "scenarios::hud_match::chromium::browser_scene\thud\tBrowser scene\n",
        )
        errs = si.validate_showcase(self.root, showcase)
        self.assertEqual(len(errs), 1)
        self.assertIn("native scenarios only", errs[0])


if __name__ == "__main__":
    unittest.main()
