#!/usr/bin/env python3
"""Unit tests for `tools/red_ledger.py` and `tools/red_ledger.tsv`."""

from __future__ import annotations

import contextlib
import io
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


class CratesOfATest(unittest.TestCase):
    """A ledger and the scenarios of a repository that is made for one test."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.ledger = self.root / "tools/red_ledger.tsv"
        _write(self.root, "crates/gemdota_e2e/tests/scenarios.rs", "mod scenarios {\n    mod audio;\n    mod camera;\n    mod fx_rows;\n    mod hud_match;\n    mod spells;\n}\n")

    def write_ledger(self, *rows: str) -> Path:
        header = "\t".join(red_ledger.LEDGER_COLUMNS)
        content = "\n".join((header, *rows)) + "\n"
        return _write(self.root, "tools/red_ledger.tsv", content)


class SyntheticRedLedger(CratesOfATest):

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


class LedgerEdgeCases(CratesOfATest):
    """The eight edge cases of writing, closing, folding, naming, numbering, unmarked IDs, and macros."""

    FILE = "crates/gemdota_e2e/tests/scenarios/spells.rs"
    PREFIX = "scenarios::spells::"

    @staticmethod
    def red_fn(name: str, reason: str = "red: GD-G01-001: why") -> str:
        return f'#[test]\n#[ignore = "{reason}"]\nfn {name}() {{}}\n'

    def row(self, entry_id: str, status: str, test: str, line: int) -> str:
        return f"{entry_id}\t{status}\tfx\t{self.FILE}\t{test}\t{line}\twhy"

    def test_two_reds_each_logged_pass_check(self):
        _write(self.root, self.FILE, self.red_fn("a", "red: GD-G01-001: why") + self.red_fn("b", "red: GD-G01-002: why"))
        self.write_ledger(self.row("GD-G01-001", "OPEN", self.PREFIX + "a", 2), self.row("GD-G01-002", "OPEN", self.PREFIX + "b", 5))
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_closing_first_red_by_hand_shifts_second_line_and_sync_repairs_it(self):
        _write(self.root, self.FILE, "#[test]\nfn a() {}\n" + self.red_fn("b", "red: GD-G01-002: why"))
        self.write_ledger(self.row("GD-G01-001", "CLOSED", self.PREFIX + "a", 2), self.row("GD-G01-002", "OPEN", self.PREFIX + "b", 5))
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("records line 5, but #[ignore = \"red: ...\"] is on line 4", errors[0])
        red_ledger.sync_ledger(self.root, self.ledger)
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_closed_test_folded_into_a_table_fails_check_and_sync(self):
        _write(self.root, self.FILE, "#[test]\nfn struck() {}\n")
        self.write_ledger(self.row("GD-G01-001", "CLOSED", self.PREFIX + "a", 2))
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertTrue(any("CLOSED row GD-G01-001 points to a missing test" in err for err in errors), errors)
        with self.assertRaisesRegex(ValueError, "GD-G01-001 names a test that is gone"):
            red_ledger.sync_ledger(self.root, self.ledger)

    def test_two_folded_closed_rows_naming_one_table_test_fail_duplicate_pair(self):
        _write(self.root, self.FILE, "#[test]\nfn struck() {}\n")
        self.write_ledger(
            self.row("GD-G01-001", "CLOSED", self.PREFIX + "struck", 2),
            self.row("GD-G01-002", "CLOSED", self.PREFIX + "struck", 2),
        )
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertTrue(any("duplicate (path, test)" in err for err in errors), errors)

    def test_bare_function_name_fails_check_with_missing_and_unlogged(self):
        _write(self.root, self.FILE, self.red_fn("a"))
        self.write_ledger(self.row("GD-G01-001", "OPEN", "a", 2))
        joined = "\n".join(red_ledger.check_ledger(self.root, self.ledger))
        self.assertIn("points to a missing test", joined)
        self.assertIn("its tests of that name: scenarios::spells::a", joined)
        self.assertIn("unlogged", joined)

    def test_line_zero_fails_check(self):
        _write(self.root, self.FILE, self.red_fn("a"))
        self.write_ledger(self.row("GD-G01-001", "OPEN", self.PREFIX + "a", 0))
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertTrue(any("invalid line number '0'" in err for err in errors), errors)

    def test_id_ignore_without_red_prefix_fails_check_and_sync(self):
        for reason in ("GD-G22-001: why", "GD-G22-001", "GD-G22-001 missing trail"):
            with self.subTest(reason=reason):
                _write(self.root, self.FILE, f'#[test]\n#[ignore = "{reason}"]\nfn a() {{}}\n')
                self.write_ledger()
                errors = red_ledger.check_ledger(self.root, self.ledger)
                self.assertTrue(any(f"{reason!r} has an id and no `red:`" in err for err in errors), errors)
                with self.assertRaisesRegex(ValueError, "has an id and no `red:`"):
                    red_ledger.sync_ledger(self.root, self.ledger)

    def test_macro_generated_red_test_fails_check_and_sync(self):
        _write(
            self.root,
            self.FILE,
            'macro_rules! t { ($n:ident) => { #[test] #[ignore = "red: GD-G01-001: why"] fn $n() {} } }\nt!(a);\n',
        )
        self.write_ledger(self.row("GD-G01-001", "OPEN", self.PREFIX + "a", 1))
        joined = "\n".join(red_ledger.check_ledger(self.root, self.ledger))
        self.assertIn("is on no #[test] fn that libtest could name", joined)
        self.assertIn("OPEN row GD-G01-001 points to a missing test", joined)
        with self.assertRaisesRegex(ValueError, "is on no #\\[test\\] fn that libtest could name"):
            red_ledger.sync_ledger(self.root, self.ledger)


class WrittenLedger(CratesOfATest):
    """`sync` and `unignore`: nobody writes a row by hand."""

    FILE = "crates/gemdota_e2e/tests/scenarios/fx_rows.rs"
    SOURCE = (
        "#[test]\n"
        '#[ignore = "red: GD-G01-002: no trail"]\n'
        "fn a_trail_is_drawn() {}\n\n"
        "/// Kept as it is.\n"
        "#[test]\n"
        '#[ignore = "red: GD-G01-001: no spark"]\n'
        "fn a_spark_is_drawn() {}\n\n"
        "#[test]\n"
        "fn a_flame_is_drawn() {}\n"
    )

    def setUp(self):
        super().setUp()
        self.source = _write(self.root, self.FILE, self.SOURCE)
        self.write_ledger()

    def rows(self) -> list[tuple[str, str, str, int, str]]:
        return [(row.entry_id, row.status, row.area, row.line, row.reason) for row in red_ledger.parse_entries(self.ledger)]

    def refused(self, call, *arguments) -> str:
        """What a call says that refuses, once it has left the ledger and the source alone."""
        before = self.ledger.read_text(encoding="utf-8"), self.source.read_text(encoding="utf-8")
        with self.assertRaises(ValueError) as told:
            call(*arguments, self.root, self.ledger)
        self.assertEqual((self.ledger.read_text(encoding="utf-8"), self.source.read_text(encoding="utf-8")), before)
        return str(told.exception)

    def test_sync_writes_a_row_for_each_mark_by_its_id_and_the_check_agrees(self):
        red_ledger.sync_ledger(self.root, self.ledger)
        self.assertEqual(self.rows(), [("GD-G01-001", "OPEN", "fx", 7, "no spark"), ("GD-G01-002", "OPEN", "fx", 2, "no trail")])
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_sync_files_a_test_of_another_crate_under_the_name_of_that_crate(self):
        _write(self.root, "crates/gemdota_cooker/tests/cooker.rs", "mod scenarios {\n    mod sound_coverage;\n}\n")
        _write(self.root, "crates/gemdota_cooker/tests/scenarios/sound_coverage.rs",
               '#[test]\n#[ignore = "red: GD-G25-002: misfiled"]\nfn a_sound_of_the_game_is_no_cosmetic() {}\n')
        red_ledger.sync_ledger(self.root, self.ledger)
        self.assertIn(("GD-G25-002", "OPEN", "cooker", 2, "misfiled"), self.rows())
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_sync_follows_lines_that_move_and_closes_a_row_whose_mark_has_gone(self):
        red_ledger.sync_ledger(self.root, self.ledger)
        moved = self.SOURCE.replace('#[ignore = "red: GD-G01-002: no trail"]\n', "")
        _write(self.root, self.FILE, "//! Moved.\n" + moved)
        self.assertNotEqual(red_ledger.check_ledger(self.root, self.ledger), [])
        red_ledger.sync_ledger(self.root, self.ledger)
        self.assertEqual(self.rows(), [("GD-G01-001", "OPEN", "fx", 7, "no spark"), ("GD-G01-002", "CLOSED", "fx", 3, "no trail")])
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_sync_deduplicates_conflicting_ledger_rows_after_merge(self):
        self.write_ledger(
            f"GD-G01-001\tOPEN\tfx\t{self.FILE}\tscenarios::fx_rows::a_spark_is_drawn\t7\tno spark",
            f"GD-G01-001\tOPEN\tfx\t{self.FILE}\tscenarios::fx_rows::a_spark_is_drawn\t99\tstale copy",
            f"GD-G01-003\tCLOSED\tfx\t{self.FILE}\tscenarios::fx_rows::a_flame_is_drawn\t10\tdone",
            f"GD-G01-003\tCLOSED\tfx\t{self.FILE}\tscenarios::fx_rows::a_flame_is_drawn\t10\tdone",
        )
        red_ledger.sync_ledger(self.root, self.ledger)
        self.assertEqual(self.rows(), [
            ("GD-G01-001", "OPEN", "fx", 7, "no spark"),
            ("GD-G01-002", "OPEN", "fx", 2, "no trail"),
            ("GD-G01-003", "CLOSED", "fx", 11, "done"),
        ])
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_sync_refuses_what_the_sources_do_not_say(self):
        red_ledger.sync_ledger(self.root, self.ledger)
        for source, told in (
            (self.SOURCE.replace("GD-G01-002: ", ""), "has no id"),
            (self.SOURCE.replace("GD-G01-002", "GD-G01-001"), "has the id GD-G01-001 of scenarios::fx_rows::a_spark_is_drawn"),
            (self.SOURCE.replace("a_trail_is_drawn", "a_tail_is_drawn").replace("GD-G01-002", "GD-G01-003"), "GD-G01-002 names a test that is gone"),
            (self.SOURCE.replace("GD-G01-002", "GD-G01-003"), "GD-G01-002 names scenarios::fx_rows::a_trail_is_drawn, which has the id GD-G01-003 now"),
        ):
            with self.subTest(told=told):
                _write(self.root, self.FILE, source)
                self.assertIn(told, self.refused(red_ledger.sync_ledger))

    def test_an_id_without_red_before_it_fails_the_check(self):
        _write(self.root, self.FILE, self.SOURCE.replace("red: GD-G01-002", "GD-G01-002"))
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertTrue(any("'GD-G01-002: no trail' has an id and no `red:`" in error for error in errors), errors)

    def test_row_id_mismatch_with_mark_id_fails_check_and_unignore(self):
        _write(self.root, self.FILE, '#[test]\n#[ignore = "red: GD-G01-777: different"]\nfn a_spark_is_drawn() {}\n')
        self.write_ledger(f"GD-G01-001\tOPEN\tfx\t{self.FILE}\tscenarios::fx_rows::a_spark_is_drawn\t2\tdifferent")
        errors = red_ledger.check_ledger(self.root, self.ledger)
        self.assertTrue(any("disagrees with #[ignore] id GD-G01-777" in error for error in errors), errors)
        self.assertIn("has #[ignore] id GD-G01-777", self.refused(red_ledger.unignore, ["GD-G01-001"]))

    def test_unignore_takes_off_just_those_marks_and_closes_their_rows(self):
        red_ledger.sync_ledger(self.root, self.ledger)
        red_ledger.unignore(["GD-G01-002"], self.root, self.ledger)
        self.assertEqual(self.source.read_text(encoding="utf-8"), self.SOURCE.replace('#[ignore = "red: GD-G01-002: no trail"]\n', ""))
        self.assertEqual(self.rows(), [("GD-G01-001", "OPEN", "fx", 6, "no spark"), ("GD-G01-002", "CLOSED", "fx", 2, "no trail")])
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])
        red_ledger.unignore(["GD-G01-001"], self.root, self.ledger)
        self.assertNotIn("ignore", self.source.read_text(encoding="utf-8"))

    def test_unignore_closes_several_marks_in_one_file_together(self):
        red_ledger.sync_ledger(self.root, self.ledger)
        red_ledger.unignore(["GD-G01-002", "GD-G01-001"], self.root, self.ledger)
        self.assertNotIn("ignore", self.source.read_text(encoding="utf-8"))
        self.assertEqual(self.rows(), [("GD-G01-001", "CLOSED", "fx", 6, "no spark"), ("GD-G01-002", "CLOSED", "fx", 2, "no trail")])
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

    def test_unignore_refuses_all_if_one_id_cannot_be_closed(self):
        red_ledger.sync_ledger(self.root, self.ledger)
        red_ledger.unignore(["GD-G01-002"], self.root, self.ledger)
        for ids, told in ((["GD-G01-001", "GD-G09-999"], "GD-G09-999 is no OPEN row"), (["GD-G01-001", "GD-G01-002"], "GD-G01-002 is no OPEN row"),
                          (["GD-G01-001", "GD-G01-001"], "GD-G01-001 is told 2 times")):
            with self.subTest(ids=ids):
                self.assertIn(told, self.refused(red_ledger.unignore, ids))

    def test_unignore_leaves_an_attribute_that_says_more_to_a_person(self):
        _write(self.root, self.FILE, '#[test]\n#[cfg_attr(unix, ignore = "red: GD-G01-001: no spark", doc = "x")]\nfn a_spark_is_drawn() {}\n')
        red_ledger.sync_ledger(self.root, self.ledger)
        self.assertIn("take the `ignore` at", self.refused(red_ledger.unignore, ["GD-G01-001"]))

    def test_unignore_is_all_or_none_when_closing_sync_refuses(self):
        other = "crates/gemdota_e2e/tests/scenarios/spells.rs"
        red_a = '#[test]\n#[ignore = "red: GD-G01-001: no spark"]\nfn a_spark_is_drawn() {}\n'
        row_open = f"GD-G01-001\tOPEN\tfx\t{self.FILE}\tscenarios::fx_rows::a_spark_is_drawn\t2\tno spark"
        cases = (
            (
                "missing test for a CLOSED row",
                red_a,
                (row_open, f"GD-G01-009\tCLOSED\tfx\t{self.FILE}\tscenarios::fx_rows::gone\t2\tfolded"),
                {},
                "GD-G01-009 names a test that is gone",
            ),
            (
                "another red mark without an ID",
                red_a + '#[test]\n#[ignore = "red: no id yet"]\nfn unmarked_second() {}\n',
                (row_open,),
                {},
                "has no id",
            ),
            (
                "id ignore without red: in another file",
                red_a,
                (row_open,),
                {other: '#[test]\n#[ignore = "GD-G22-001: why"]\nfn other_test() {}\n'},
                "has an id and no `red:`",
            ),
        )
        ids_file = self.root / "closable.txt"
        ids_file.write_text("GD-G01-001\n", encoding="utf-8")
        for label, src, rows, extra, expected_err in cases:
            with self.subTest(label):
                other_path = self.root / other
                other_path.unlink(missing_ok=True)
                _write(self.root, self.FILE, src)
                for rel, text in extra.items():
                    _write(self.root, rel, text)
                self.write_ledger(*rows)
                watched = [self.source, self.ledger, *(self.root / rel for rel in extra)]
                before = {p: (p.read_text(encoding="utf-8"), p.stat().st_mtime_ns) for p in watched}

                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    status = red_ledger.main(["--root", str(self.root), "--ledger", str(self.ledger), "unignore", "--ids-file", str(ids_file)])

                self.assertNotEqual(status, 0)
                self.assertIn(expected_err, err.getvalue())
                after = {p: (p.read_text(encoding="utf-8"), p.stat().st_mtime_ns) for p in watched}
                self.assertEqual(after, before, f"files were modified on refused unignore ({label})")

    def test_cli_sync_and_unignore_ids_file_roundtrip(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = red_ledger.main(["--root", str(self.root), "--ledger", str(self.ledger), "sync"])
        self.assertEqual(status, 0)
        self.assertIn("total=2 open=2 closed=0", out.getvalue())

        ids_file = self.root / "closed.txt"
        ids_file.write_text("", encoding="utf-8")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = red_ledger.main(["--root", str(self.root), "--ledger", str(self.ledger), "unignore", "--ids-file", str(ids_file)])
        self.assertEqual(status, 0)
        self.assertIn("total=2 open=2 closed=0", out.getvalue())

        ids_file.write_text("GD-G01-002\n", encoding="utf-8")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = red_ledger.main(["--root", str(self.root), "--ledger", str(self.ledger), "unignore", "--ids-file", str(ids_file)])
        self.assertEqual(status, 0)
        self.assertIn("total=2 open=1 closed=1", out.getvalue())
        self.assertEqual(red_ledger.check_ledger(self.root, self.ledger), [])

        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            status = red_ledger.main(["--root", str(self.root), "--ledger", str(self.ledger), "unignore", "--ids-file", str(ids_file)])
        self.assertEqual(status, 1)
        self.assertIn("GD-G01-002 is no OPEN row", err.getvalue())


if __name__ == "__main__":
    unittest.main()
