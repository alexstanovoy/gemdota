#!/usr/bin/env python3
"""Unit tests for `tools/red_ledger.py` and `tools/red_ledger.tsv`."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import red_ledger  # noqa: E402


def _write(root: Path, rel: str, text: str) -> Path:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


class LiveRedLedger(unittest.TestCase):
    def test_workspace_ledger_checks_clean_and_stats_format(self):
        self.assertEqual(red_ledger.check_ledger(ROOT), [])
        entries = red_ledger.parse_entries(ROOT / "tools/red_ledger.tsv")
        summary = red_ledger.format_stats(entries)
        self.assertIn("red-ledger: total=", summary)


class SyntheticRedLedger(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.ledger = self.root / "tools/red_ledger.tsv"

    def write_ledger(self, *rows: str) -> Path:
        header = "\t".join(red_ledger.LEDGER_COLUMNS)
        content = "\n".join((header, *rows)) + "\n"
        return _write(self.root, "tools/red_ledger.tsv", content)

    def test_open_closed_and_non_red_ignores_coexist_cleanly(self):
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/hud_match.rs",
            "#[test]\n"
            '#[ignore = "red: missing overhead shield pip"]\n'
            "fn shield_pip_missing() {}\n\n"
            "#[test]\n"
            "fn fixed_healthbar_offset() {}\n\n"
            "#[test]\n"
            '#[ignore = "requires the installed game"]\n'
            "fn install_only_check() {}\n\n"
            '// #[ignore = "red: commented out should never match"]\n'
            'const DOC: &str = "#[ignore = \\"red: string literal\\"]";\n',
        )
        self.write_ledger(
            "RED-001\tOPEN\thud\tcrates/gemdota_e2e/tests/scenarios/hud_match.rs\tshield_pip_missing\t2\tmissing overhead shield pip",
            "RED-002\tCLOSED\thud\tcrates/gemdota_e2e/tests/scenarios/hud_match.rs\tfixed_healthbar_offset\t5\tnow passing",
        )
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])
        stats = red_ledger.format_stats(red_ledger.parse_entries(self.ledger))
        self.assertIn("total=2 open=1 closed=1", stats)
        self.assertIn("hud=2 (open=1)", stats)

    def test_unlogged_red_ignore_fails_check(self):
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/fx_rows.rs",
            "#[test]\n"
            '#[ignore = "red: missing trail"]\n'
            "fn unlogged_fx_test() {}\n",
        )
        self.write_ledger()
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertEqual(len(errors), 1)
        self.assertIn("unlogged", errors[0])
        self.assertIn("unlogged_fx_test", errors[0])
        self.assertIn(":2:", errors[0])

    def test_wrong_line_number_on_open_row_fails_check(self):
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/fx_rows.rs",
            "\n#[test]\n"
            '#[ignore = "red: bad line"]\n'
            "fn shifted_test() {}\n",
        )
        self.write_ledger(
            "RED-010\tOPEN\tfx\tcrates/gemdota_e2e/tests/scenarios/fx_rows.rs\tshifted_test\t99\tbad line",
        )
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertEqual(len(errors), 1)
        self.assertIn("records line 99", errors[0])
        self.assertIn("on line 3", errors[0])

    def test_open_row_missing_ignore_and_closed_row_still_ignored_both_fail(self):
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/audio.rs",
            "#[test]\n"
            "fn no_longer_ignored() {}\n\n"
            "#[test]\n"
            '#[ignore = "red: still broken"]\n'
            "fn marked_closed_too_early() {}\n",
        )
        self.write_ledger(
            "RED-020\tOPEN\taudio\tcrates/gemdota_e2e/tests/scenarios/audio.rs\tno_longer_ignored\t2\tfixed without closing",
            "RED-021\tCLOSED\taudio\tcrates/gemdota_e2e/tests/scenarios/audio.rs\tmarked_closed_too_early\t5\tstill ignored",
        )
        errors = red_ledger.check_ledger(self.root, self.ledger)
        joined = "\n".join(errors)
        self.assertIn("RED-020", joined)
        self.assertIn("has no #[ignore", joined)
        self.assertIn("RED-021", joined)
        self.assertIn("still has #[ignore", joined)

    def test_duplicate_ids_and_duplicate_pairs_fail_check(self):
        _write(
            self.root,
            "crates/gemdota_e2e/tests/scenarios/camera.rs",
            "#[test]\n#[ignore = \"red: a\"]\nfn cam_a() {}\n"
            "#[test]\n#[ignore = \"red: b\"]\nfn cam_b() {}\n",
        )
        self.write_ledger(
            "RED-001\tOPEN\tcamera\tcrates/gemdota_e2e/tests/scenarios/camera.rs\tcam_a\t2\ta",
            "RED-001\tOPEN\tcamera\tcrates/gemdota_e2e/tests/scenarios/camera.rs\tcam_a\t2\tdup",
            "RED-002\tOPEN\tcamera\tcrates/gemdota_e2e/tests/scenarios/camera.rs\tcam_b\t5\tb",
        )
        errors = red_ledger.check_ledger(self.root, self.ledger)
        joined = "\n".join(errors)
        self.assertIn("duplicate id 'RED-001'", joined)
        self.assertIn("duplicate (path, test)", joined)

    def test_open_red_matches_test_scopes_to_crate_and_module(self):
        entries = [
            red_ledger.RedEntry("RED-1", "OPEN", "hud", "crates/gemdota_e2e/tests/scenarios/hud_match.rs", "bad_pip", 2, "x"),
            red_ledger.RedEntry("RED-2", "OPEN", "fx", "crates/gemdota_e2e/tests/scenarios/fx_rows.rs", "scenarios::fx_rows::bad_fx", 4, "y"),
        ]
        self.assertTrue(red_ledger.open_red_matches_test("scenarios::hud_match::bad_pip", "gemdota_e2e", entries))
        self.assertFalse(red_ledger.open_red_matches_test("scenarios::camera::bad_pip", "gemdota_e2e", entries))
        self.assertFalse(red_ledger.open_red_matches_test("scenarios::hud_match::bad_pip", "gemdota_ui", entries))
        self.assertTrue(red_ledger.open_red_matches_test("scenarios::fx_rows::bad_fx", "gemdota_e2e", entries))
        self.assertFalse(red_ledger.open_red_matches_test("scenarios::fx_rows::bad_fx_extra", "gemdota_e2e", entries))


if __name__ == "__main__":
    unittest.main()
