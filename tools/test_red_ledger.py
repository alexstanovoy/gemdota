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
from test_rust_source import NO_CONSTANTS, RED_SPELLINGS  # noqa: E402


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
        _write(self.root, "crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod audio;\n    mod camera;\n    mod fx_rows;\n    mod hud_match;\n}\n")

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
            "RED-001\tOPEN\thud\tcrates/gemdota_e2e/tests/scenarios/hud_match.rs\tscenarios::hud_match::shield_pip_missing\t2\tmissing overhead shield pip",
            "RED-002\tCLOSED\thud\tcrates/gemdota_e2e/tests/scenarios/hud_match.rs\tscenarios::hud_match::fixed_healthbar_offset\t5\tnow passing",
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
            "RED-010\tOPEN\tfx\tcrates/gemdota_e2e/tests/scenarios/fx_rows.rs\tscenarios::fx_rows::shifted_test\t99\tbad line",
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
            "RED-020\tOPEN\taudio\tcrates/gemdota_e2e/tests/scenarios/audio.rs\tscenarios::audio::no_longer_ignored\t2\tfixed without closing",
            "RED-021\tCLOSED\taudio\tcrates/gemdota_e2e/tests/scenarios/audio.rs\tscenarios::audio::marked_closed_too_early\t5\tstill ignored",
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
            "RED-001\tOPEN\tcamera\tcrates/gemdota_e2e/tests/scenarios/camera.rs\tscenarios::camera::cam_a\t2\ta",
            "RED-001\tOPEN\tcamera\tcrates/gemdota_e2e/tests/scenarios/camera.rs\tscenarios::camera::cam_a\t2\tdup",
            "RED-002\tOPEN\tcamera\tcrates/gemdota_e2e/tests/scenarios/camera.rs\tscenarios::camera::cam_b\t5\tb",
        )
        errors = red_ledger.check_ledger(self.root, self.ledger)
        joined = "\n".join(errors)
        self.assertIn("duplicate id 'RED-001'", joined)
        self.assertIn("duplicate (path, test)", joined)

    def check(self, source: str, *rows: tuple[str, str], path: str = "crates/gemdota_e2e/tests/scenarios/hud_match.rs", line: int = 2) -> str:
        """What the check says of a source, with a row for each of these statuses and tests."""
        _write(self.root, path, source)
        self.write_ledger(*(f"RED-{number}\t{status}\thud\t{path}\t{test}\t{line}\twhy" for number, (status, test) in enumerate(rows, start=1)))
        return "\n".join(red_ledger.check_ledger(self.root, self.ledger))

    def test_a_red_test_without_a_row_is_found_however_it_is_written(self):
        for how, (source, line) in RED_SPELLINGS.items():
            with self.subTest(how):
                self.assertEqual(self.check(source), f'crates/gemdota_e2e/tests/scenarios/hud_match.rs:{line}: unlogged #[ignore = "red: ..."] test '
                                                     "scenarios::hud_match::a (add an OPEN row to red_ledger.tsv)")
                self.assertEqual(self.check(source, ("OPEN", "scenarios::hud_match::a"), line=line), "")
                self.assertIn("CLOSED row RED-1 still has #[ignore", self.check(source, ("CLOSED", "scenarios::hud_match::a")))

    def test_a_red_test_without_a_row_is_found_after_any_parameter_pointer_or_lifetime(self):
        path = "crates/gemdota_ui/src/lib.rs"
        for how, before in NO_CONSTANTS.items():
            with self.subTest(how):
                source = f'{before}\n#[cfg(test)]\nmod probes {{\n    #[test]\n    #[ignore = "red: why"]\n    fn probe() {{}}\n}}\n'
                line = before.count("\n") + 5
                self.assertEqual(self.check(source, path=path),
                                 f'{path}:{line}: unlogged #[ignore = "red: ..."] test probes::probe (add an OPEN row to red_ledger.tsv)')
                self.assertEqual(self.check(source, ("OPEN", "probes::probe"), path=path, line=line), "")

    def test_a_native_test_and_its_browser_twin_need_a_row_each(self):
        red = '#[test]\n#[ignore = "red: why"]\nfn title() {}\n'
        both = f"{red}mod chromium {{\n{red}}}\n"
        native, browser = "scenarios::hud_match::title", "scenarios::hud_match::chromium::title"
        self.assertRegex(self.check(both, ("OPEN", native)), rf"^\S+hud_match\.rs:6: unlogged .* {browser} \(add an OPEN row to red_ledger\.tsv\)$")
        _write(self.root, "crates/gemdota_e2e/tests/scenarios/hud_match.rs", both)
        rows = [f"RED-{line}\tOPEN\thud\tcrates/gemdota_e2e/tests/scenarios/hud_match.rs\t{test}\t{line}\twhy" for test, line in ((native, 2), (browser, 6))]
        self.write_ledger(*rows)
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])
        self.assertIn("CLOSED row RED-1 points to a missing test", self.check(red, ("CLOSED", browser), ("OPEN", native)))

    def test_a_row_names_its_test_in_full_and_as_the_binary_does(self):
        red = '#[test]\n#[ignore = "red: why"]\nfn a() {}\n'
        for wrong in ("a", "hud_match::a", "scenarios::nope::a"):
            with self.subTest(wrong):
                told = self.check(red, ("OPEN", wrong))
                self.assertIn(f"OPEN row RED-1 points to a missing test: crates/gemdota_e2e/tests/scenarios/hud_match.rs has no {wrong} "
                              "(its tests of that name: scenarios::hud_match::a)", told)
                self.assertIn("unlogged", told)

    def test_a_row_whose_name_another_target_has_as_well_is_refused(self):
        red, green = '#[test]\n#[ignore = "red: why"]\nfn a() {}\n', "#[test]\nfn a() {}\n"
        _write(self.root, "crates/gemdota_ui/src/main.rs", green)
        self.assertEqual(self.check(red, ("OPEN", "a"), path="crates/gemdota_ui/src/lib.rs"),
                         f"{self.ledger}:2: OPEN row RED-1 (a) also names a test of crates/gemdota_ui/src/main.rs, which would not run either: rename one")
        _write(self.root, "crates/gemdota_ui/src/main.rs", "")
        _write(self.root, "crates/gemdota_draw/src/lib.rs", green)
        self.assertEqual(self.check(red, ("OPEN", "a"), path="crates/gemdota_ui/src/lib.rs"), "")

    def test_a_red_ignore_that_no_row_could_stand_for_fails_check(self):
        red = '#[test]\n#[ignore = "red: why"]\nfn a() {}\n'
        for how, path, source, told in (
            ("a macro names the test", "crates/gemdota_ui/src/lib.rs", f"macro_rules! case {{ ($name:ident) => {{\n{red.replace('a()', '$name()')}}} }}\n",
             '3: #[ignore = "red: ..."] is on no #[test] fn that libtest could name'),
            ("no target has the file", "crates/gemdota_ui/src/orphan.rs", red, '2: #[ignore = "red: ..."] is in a file that no target of its crate compiles'),
            ("a `cfg` takes one of two", "crates/gemdota_ui/src/main.rs", f"#[cfg(unix)]\n{red}#[cfg(windows)]\n#[test]\nfn a() {{}}\n",
             '3: #[ignore = "red: ..."] is on one of two tests named a'),
        ):
            with self.subTest(how):
                self.assertIn(f"{path}:{told}", self.check(source, path=path).splitlines())
                (self.root / path).unlink()

    def test_a_row_that_is_no_row_of_the_table_fails_check(self):
        for row, told in (("RED-1\tOPEN\thud\tp\tt\t1\twhy\tmore", "more columns than the header"), ("RED-1\topen\thud\tp\tt\t1\twhy", "invalid status 'open'"),
                          ("RED-1\tOPEN\thud\tp\tt\t0\twhy", "invalid line number '0'"), ('RED-1\tOPEN\thud\tp\tt\t1\t', "empty reason")):
            with self.subTest(told):
                self.write_ledger(row)
                self.assertIn(told, "\n".join(red_ledger.check_ledger(self.root, self.ledger)))
        self.write_ledger('RED-1\tOPEN\thud\tp\tt\t1\t"half a quote', "RED-2\tOPEN\thud\tp\tu\t1\twhy")
        self.assertEqual([entry.entry_id for entry in red_ledger.open_entries(self.root)], ["RED-1", "RED-2"], "a quote swallows no row")

    def test_a_row_matches_its_own_test_alone(self):
        entries = [
            red_ledger.RedEntry("RED-1", "OPEN", "hud", "crates/gemdota_e2e/tests/scenarios/hud_match.rs", "scenarios::hud_match::title", 2, "x"),
            red_ledger.RedEntry("RED-2", "OPEN", "hud", "crates/gemdota_e2e/tests/scenarios/hud/mod.rs", "title", 4, "a short name matches nothing but itself"),
        ]
        for crate, test, matches in (
            ("gemdota_e2e", "scenarios::hud_match::title", True), ("gemdota_e2e", "scenarios::hud_match::chromium::title", False),
            ("gemdota_e2e", "scenarios::hud::title", False), ("gemdota_e2e", "scenarios::camera::title", False),
            ("gemdota_e2e", "scenarios::hud_match::title_extra", False), ("gemdota_ui", "scenarios::hud_match::title", False), ("", "scenarios::hud_match::title", False),
        ):
            with self.subTest(crate=crate, test=test):
                self.assertEqual(red_ledger.open_red_matches_test(test, crate, entries), matches)


if __name__ == "__main__":
    unittest.main()
