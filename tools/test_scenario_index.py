#!/usr/bin/env python3
"""Unit tests for `tools/scenario_index.py` and `tools/scenario_showcase.tsv` validation."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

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

    def test_every_tag_is_a_hero_that_can_be_asked_for(self):
        index = si.build_index(ROOT)
        heroes = {hero for test in index.tests for hero in test.heroes}
        self.assertGreater(len(heroes), 90)
        self.assertEqual(heroes - index.registry.canonical, set())

    def test_the_aliases_are_only_what_the_registry_does_not_know(self):
        with mock.patch.object(si, "HERO_ALIASES", {}):
            stock = si.load_hero_registry.__wrapped__(ROOT)
        self.assertEqual(len(stock.canonical), 128)
        self.assertEqual({name for name in si.HERO_ALIASES if stock.find(name)}, set())
        self.assertEqual(set(si.HERO_ALIASES.values()) - stock.canonical, set())
        self.assertEqual(stock.resolve("skeleton_king"), "wraith_king")

    def test_the_areas_of_modules_name_modules_and_areas_that_there_are(self):
        declared = {
            parts[1]
            for _, mod, _ in si.rust_source.files_of(ROOT, si.SCENARIOS_ROOT_REL)
            if len(parts := mod.split("::")) >= 2
        }
        self.assertEqual(si.MODULE_AREAS.keys() - declared, set())
        self.assertEqual({area for areas in si.MODULE_AREAS.values() for area in areas} - set(si.AREAS), set())


class SyntheticIndexAndValidation(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        areas = mock.patch.dict(si.MODULE_AREAS, {"fx_custom": ("fx",), "heroes": ("fx",)})
        areas.start()
        self.addCleanup(areas.stop)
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

    def test_a_hero_kind_or_area_that_there_is_not_is_refused(self):
        index = si.build_index(self.root)
        for selector, wrong, told in (
            ("heroes", "nevermor", r"^unknown hero 'nevermor' \(did you mean nevermore\?\)$"), ("heroes", "", "^unknown hero ''"),
            ("heroes", "npc_dota_hero_", "^unknown hero 'npc_dota_hero_'"), ("kinds", "", "^unknown entity kind ''"), ("areas", "", "^unknown area ''"),
        ):
            with self.subTest(selector=selector, wrong=wrong), self.assertRaisesRegex(ValueError, told):
                index.select(**{selector: si.split_csv([wrong])})
        self.assertEqual(si.split_csv(["axe, lina", "io"]), ["axe", "lina", "io"])

    def test_a_table_of_a_known_size_and_a_helper_that_takes_an_array_are_read_to_their_end(self):
        _write(self.root, "crates/gemdota_e2e/tests/scenarios/fx_custom.rs",
               'const HEROES: [&str; 2] = ["npc_dota_hero_axe", "npc_dota_hero_lina"];\nfn look(at: [i32; 2]) { let _ = HeroId::SVEN; }\n'
               '#[test]\nfn rows() { let _ = HEROES; look([0, 0]); }\n')
        self.assertEqual(si.build_index(self.root).by_path["scenarios::fx_custom::rows"].heroes, {"axe", "lina", "sven"})

    def test_the_bare_prefix_of_heroes_and_a_name_of_none_tag_no_test(self):
        _write(self.root, "crates/gemdota_e2e/tests/scenarios/fx_custom.rs",
               '#[test]\nfn rows() { let _ = name.strip_prefix("npc_dota_hero_"); let _ = "npc_dota_hero_nobody"; }\n')
        self.assertEqual(si.build_index(self.root).by_path["scenarios::fx_custom::rows"].heroes, frozenset())

    def test_an_ignored_test_is_selected_as_the_runner_takes_it_unless_it_is_red(self):
        _write(self.root, "crates/gemdota_e2e/tests/scenarios/fx_custom.rs",
               '#[test]\n#[ignore = "requires the installed game"]\nfn sven_cooks() {}\n#[test]\n#[ignore = "pv3 RED: why"]\nfn sven_fails() {}\n')
        index = si.build_index(self.root)
        self.assertEqual([test.test_path for test in index.select(heroes=["sven"])], ["scenarios::fx_custom::sven_cooks"])
        self.assertEqual(len(index.select(heroes=["sven"], include_red=True)), 2)

    def test_a_module_without_areas_fails_the_showcase_check(self):
        showcase = _write(self.root, "tools/scenario_showcase.tsv",
                          "test_path\tcategory\tnotes\nscenarios::buildings::tower_renders\tcombat\tValid building scenario\n")
        _write(self.root, "crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod buildings;\n    mod newcomer { #[test] fn a() {} }\n}\n")
        self.assertEqual(si.validate_showcase(self.root, showcase), ["scenarios::newcomer has no areas: add it to MODULE_AREAS in tools/scenario_index.py"])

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
