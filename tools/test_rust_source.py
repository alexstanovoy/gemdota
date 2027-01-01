#!/usr/bin/env python3
"""Unit tests for the reader of Rust sources (`tools/rust_source.py`)."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import rust_source  # noqa: E402

# Every way to write a RED `ignore` on the test `a` that Rust takes: the source, and the line on which its attribute begins.
RED_SPELLINGS = {
    "as the convention has it": ('#[test]\n#[ignore = "red: why"]\nfn a() {}\n', 2),
    "in capitals": ('#[test]\n#[ignore = "RED: why"]\nfn a() {}\n', 2),
    "after another word": ('#[test]\n#[ignore = "pv3 RED: why"]\nfn a() {}\n', 2),
    "with quotes in the reason": ('#[test]\n#[ignore = "red: \\"why\\" [not]"]\nfn a() {}\n', 2),
    "after an escape": ('#[test]\n#[ignore = "since:\\nred: why"]\nfn a() {}\n', 2),
    "as a raw string": ('#[test]\n#[ignore = r#"red: "why""#]\nfn a() {}\n', 2),
    "over several lines": ('#[test]\n#[ignore =\n    "red: why"\n]\nfn a() {}\n', 2),
    "with a comment in it": ('#[test]\n#[ignore /* ] */ = "red: why"] // not yet\nfn a() {}\n', 2),
    "under a condition": ('#[test]\n#[cfg_attr(all(unix, not(miri)), ignore = "red: why")]\nfn a() {}\n', 2),
    "under two conditions": ('#[test]\n#[cfg_attr(unix, allow(dead_code), cfg_attr(not(miri), ignore = "red: why"))]\nfn a() {}\n', 2),
    "beside another reason": ('#[test]\n#[cfg_attr(windows, ignore = "no device")]\n#[cfg_attr(unix, ignore = "red: why")]\nfn a() {}\n', 3),
    "on the line of the test attribute": ('#[test] #[ignore = "red: why"]\nfn a() {}\n', 1),
    "on the line of the function": ('#[test]\n#[ignore = "red: why"] pub(crate) async fn a() {}\n', 2),
    "before the test attribute": ('#[ignore = "red: why"]\n\n/// Why.\n#[tokio::test(flavor = "current_thread")]\nasync fn a() {}\n', 1),
}


def tests_in(text: str) -> dict[str, rust_source.Test]:
    return {test.path_in(""): test for test in rust_source.parse(text).tests}


class OneSource(unittest.TestCase):
    def test_every_spelling_of_a_red_ignore_is_found_on_its_line(self):
        for how, (text, line) in RED_SPELLINGS.items():
            with self.subTest(how):
                source = rust_source.parse(text)
                (test,) = source.tests
                self.assertEqual((test.name, test.ignore.line, test.ignore.is_red), ("a", line, True))
                self.assertIn("red:", test.ignore.reason.lower())
                self.assertEqual(source.stray_ignores, [])

    def test_what_is_no_red_ignore_is_taken_for_none(self):
        for text in ('#[ignore = "requires the installed game"]', '#[ignore = "shared: another test has it"]', '#[ignore]', '// #[ignore = "red: why"]',
                     '/* /* nested */ #[ignore = "red: why"] */', '/// #[ignore = "red: why"]', '#[doc = "#[ignore = red: why]"]'):
            with self.subTest(text):
                (test,) = rust_source.parse(f"#[test]\n{text}\nfn a() {{}}\n").tests
                self.assertFalse(test.ignore is not None and test.ignore.is_red)
        self.assertEqual(rust_source.parse('const DOC: &str = "#[test] #[ignore = \\"red: why\\"] fn a() {}";\n').ignores, [])

    def test_an_ignore_that_is_on_no_test_is_kept_apart(self):
        for how, text, line in (
            ("a macro that names the test", 'macro_rules! case {\n    ($name:ident) => {\n        #[test]\n        #[ignore = "red: why"]\n        fn $name() {}\n    };\n}\n', 4),
            ("a function that is no test", '#[ignore = "red: why"]\nfn a() {}\n', 1),
            ("a module", '#[ignore = "red: why"]\nmod a {}\n', 1),
            ("a test of another harness", '#[wasm_bindgen_test]\n#[ignore = "red: why"]\nfn a() {}\n', 2),
            ("nothing at all", 'fn a() {}\n#[ignore = "red: why"]\n', 2),
        ):
            with self.subTest(how):
                source = rust_source.parse(text)
                self.assertEqual(source.tests, [])
                self.assertEqual([(ignore.line, ignore.is_red) for ignore in source.stray_ignores], [(line, True)])

    def test_only_what_the_test_harness_takes_is_a_test(self):
        self.assertEqual(list(tests_in(
            "#[cfg(test)]\nfn helper() {}\n#[cfg(test)]\nuse std::fs;\nfn after_a_use() {}\n#[cfg_attr(test, allow(dead_code))]\nfn allowed() {}\n"
            "#[test]\nfn plain() {}\n#[cfg_attr(unix, test)]\nfn conditional() {}\n#[test_log::test]\nfn logged() {}\n#[cfg(feature = \"test\")]\nfn gated() {}\n"
        )), ["plain", "conditional", "logged"])

    def test_modules_name_their_tests_and_nothing_within_a_text_or_a_body_is_a_module(self):
        found = tests_in(
            "mod outer {\n    const TEXT: &str = \"mod no { }\";\n    fn f() { let _ = '{'; let _ = b\"}\"; }\n    /* mod no { /* { */ */\n"
            "    mod chromium {\n        #[test]\n        fn title() {}\n    }\n    #[test]\n    fn title() {}\n}\n#[test]\nfn title() {}\n"
        )
        self.assertEqual({name: test.line for name, test in found.items()}, {"outer::chromium::title": 7, "outer::title": 10, "title": 13})

    def test_an_array_type_ends_no_item(self):
        source = rust_source.parse(
            'const HEROES: [&str; 2] = ["npc_dota_hero_axe", "npc_dota_hero_lina"];\n'
            "static mut COUNTS: [[u8; 2]; 2] = [[0; 2]; 2];\n"
            "fn look(place: [i32; 2], of: fn([u8; 4]) -> u8) -> [f32; 3] { HeroId::SVEN }\n"
            "trait Seen { fn told(&self) -> [u8; 2]; }\n"
            "#[test]\nfn last() {}\n"
        )
        bodies = {item.name: item.body for item in source.items}
        self.assertEqual(list(bodies), ["HEROES", "COUNTS", "look", "told"])
        self.assertIn("npc_dota_hero_lina", bodies["HEROES"])
        self.assertIn("HeroId::SVEN", bodies["look"])
        self.assertEqual([test.name for test in source.tests], ["last"])


class FilesOfATarget(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def write(self, files: dict[str, str]) -> None:
        for name, text in files.items():
            path = self.root / "crates/sample" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)

    def names_in(self, entry: str) -> list[str]:
        return sorted(test.path_in(module) for _, module, source in rust_source.files_of(self.root, f"crates/sample/{entry}") for test in source.tests)

    def test_a_file_that_two_modules_take_counts_for_both(self):
        self.write({"tests/all.rs": '#[path = "both.rs"]\nmod one;\n#[path = "both.rs"]\nmod two;\n', "tests/both.rs": "#[test]\nfn a() {}\n"})
        self.assertEqual(self.names_in("tests/all.rs"), ["one::a", "two::a"])

    def test_modules_that_take_each_other_end(self):
        self.write({"tests/all.rs": "mod a;\n", "tests/a.rs": '#[test]\nfn t() {}\n#[path = "all.rs"]\nmod again;\n#[path = "a.rs"]\nmod itself;\n'})
        self.assertEqual(self.names_in("tests/all.rs"), ["a::t"])

    def test_the_targets_of_a_crate_are_found_where_cargo_looks(self):
        self.write(dict.fromkeys(("src/lib.rs", "src/main.rs", "src/other.rs", "src/bin/tool.rs", "src/bin/large/main.rs", "src/bin/large/part.rs", "tests/all.rs",
                                  "tests/more/main.rs", "tests/more/part.rs", "examples/show.rs", "benches/fast.rs", "build.rs"), ""))
        self.assertEqual([root.removeprefix("crates/sample/") for root in rust_source.target_roots(self.root, "crates/sample")],
                         ["benches/fast.rs", "examples/show.rs", "src/bin/large/main.rs", "src/bin/tool.rs", "src/lib.rs", "src/main.rs", "tests/all.rs", "tests/more/main.rs"])


if __name__ == "__main__":
    unittest.main()
