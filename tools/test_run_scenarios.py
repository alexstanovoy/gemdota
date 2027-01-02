#!/usr/bin/env python3
"""Deterministic unit and integration tests for `tools/run_scenarios.py` (no Rust compilation, no wall-clock sleeps)."""
import contextlib
import errno
import io
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
import gate_scope
import gate_steps
import red_ledger
import run_scenarios
import scenario_index

BUILD_HASH = "0123456789abcdef"


def artifact_json(crate: str, kind: str, name: str, executable: Path, *, test: bool = True,
                  package_id: str | None = None, manifest_path: Path | None = None) -> str:
    pid = package_id or f"path+file:///repo/crates/{crate}#0.1.0"
    manifest = str(manifest_path) if manifest_path is not None else f"/repo/crates/{crate}/Cargo.toml"
    return json.dumps({
        "reason": "compiler-artifact",
        "package_id": pid,
        "manifest_path": manifest,
        "target": {"name": name, "kind": [kind]},
        "profile": {"test": test},
        "executable": str(executable),
    })


class ArtifactParsing(unittest.TestCase):
    def test_parse_test_binaries_filters_non_test_artifacts(self):
        output = "\n".join([
            # Non-test production binary (`profile.test == False`) must never be executed as a test harness.
            artifact_json("gemdota_native", "bin", "gemdota_native", Path("/target/test-release/gemdota_native"), test=False),
            # Example / bench targets are excluded.
            artifact_json("gemdota_audio", "example", "probe_media", Path("/target/examples/probe_media"), test=True),
            artifact_json("gemdota_audio", "bench", "mix", Path("/target/deps/mix-1"), test=True),
            # Valid test binaries (including `package_id` with explicit `@version` and duplicate re-emitted entry).
            artifact_json("gemdota_native", "bin", "gemdota_native", Path("/target/deps/gemdota_native-old"), test=True),
            artifact_json("gemdota_native", "bin", "gemdota_native", Path("/target/deps/gemdota_native-new"), test=True),
            artifact_json("gemdota_web", "cdylib", "gemdota_web", Path("/target/deps/gemdota_web-1"), test=True,
                          package_id="path+file:///repo/crates/web_dir#gemdota_web@0.1.0"),
            artifact_json("gemdota_e2e", "test", "scenarios", Path("/target/deps/scenarios-1"), test=True),
            artifact_json("gemdota_ui", "test", "ui", Path("/target/deps/ui-1"), test=True),
        ])
        binaries = run_scenarios.parse_test_binaries(output, exclude_targets=("scenarios",))
        self.assertEqual(
            [(b.crate, b.target_kind, b.target_name, str(b.path), str(b.manifest_dir)) for b in binaries],
            [
                ("gemdota_native", "bin", "gemdota_native", "/target/deps/gemdota_native-new", "/repo/crates/gemdota_native"),
                ("gemdota_ui", "test", "ui", "/target/deps/ui-1", "/repo/crates/gemdota_ui"),
                ("gemdota_web", "lib", "gemdota_web", "/target/deps/gemdota_web-1", "/repo/crates/gemdota_web"),
            ],
        )
        only_ui = run_scenarios.parse_test_binaries(output, crates={"gemdota_ui"}, exclude_targets=("scenarios",))
        self.assertEqual([b.key for b in only_ui], ["gemdota_ui/test:ui"])

    def test_parse_test_binaries_fails_loudly_on_corrupted_or_interleaved_json(self):
        interleaved = "\n".join([
            artifact_json("gemdota_ui", "test", "ui", Path("/target/deps/ui-1")),
            '{"reason":"compiler-artifact","package_id":"gemdota_anim"warning: interleaved stderr',
            artifact_json("gemdota_anim", "lib", "gemdota_anim", Path("/target/deps/gemdota_anim-1")),
        ])
        with self.assertRaisesRegex(RuntimeError, "corrupted JSON on line 2"):
            run_scenarios.parse_test_binaries(interleaved)

    def test_run_build_step_separates_json_stdout_from_stderr(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fake = root / "fake_cargo.py"
            fake.write_text(
                "#!/usr/bin/env python3\n"
                "import json, sys\n"
                "print('heavy: ignored RUSTFLAGS', file=sys.stderr)\n"
                "print('warning: compiler diagnostic on stderr', file=sys.stderr)\n"
                "print(json.dumps({'reason': 'compiler-artifact', 'package_id': 'path+file:///r/crates/gemdota_anim#0.1.0', "
                "'manifest_path': '/r/crates/gemdota_anim/Cargo.toml', 'target': {'name': 'anim', 'kind': ['test']}, "
                "'profile': {'test': True}, 'executable': '/target/deps/anim-1'}))\n"
            )
            fake.chmod(0o755)
            log_path = root / "build.log"
            stdout_json, _secs, _q = run_scenarios.run_build_step((str(fake),), log_path, root=root, env=dict(os.environ), json_stdout=True)
            binaries = run_scenarios.parse_test_binaries(stdout_json)
            self.assertEqual([b.key for b in binaries], ["gemdota_anim/test:anim"])
            self.assertIn("compiler diagnostic on stderr", log_path.read_text())

    def test_parse_scenarios_binary_extracts_path_and_fails_loudly_when_missing(self):
        output = "\n".join([
            artifact_json("gemdota_ui", "test", "ui", Path("/target/deps/ui-1")),
            artifact_json("gemdota_e2e", "test", "scenarios", Path("/target/deps/scenarios-abc")),
        ])
        artifact = run_scenarios.parse_scenarios_artifact(output)
        self.assertEqual(artifact.path, Path("/target/deps/scenarios-abc"))
        self.assertEqual(artifact.manifest_dir, Path("/repo/crates/gemdota_e2e"))
        self.assertEqual(run_scenarios.parse_scenarios_binary(output), Path("/target/deps/scenarios-abc"))
        with self.assertRaisesRegex(RuntimeError, "no compiled `scenarios` test binary"):
            run_scenarios.parse_scenarios_binary(json.dumps({"reason": "build-finished", "success": True}) + "\n")


class DiscoveryAndGrouping(unittest.TestCase):
    def test_parse_test_list_sorts_deduplicates_and_ignores_non_test_lines(self):
        raw = (
            "scenarios::menu::chromium::b: test\n"
            "scenarios::audio::bench_mix: benchmark\n"
            "scenarios::hud::chromium::a: test\n"
            "scenarios::menu::chromium::b: test\n"
            "scenarios::clock::ticks: test\n"
            "\n"
            "4 tests, 1 benchmark\n"
        )
        self.assertEqual(
            run_scenarios.parse_test_list(raw),
            ["scenarios::clock::ticks", "scenarios::hud::chromium::a", "scenarios::menu::chromium::b"],
        )
        self.assertEqual(
            run_scenarios.parse_test_list(raw, required="::chromium::"),
            ["scenarios::hud::chromium::a", "scenarios::menu::chromium::b"],
        )

    def test_browser_units_run_exact_single_thread_with_browser_priors(self):
        binary = Path("/target/deps/scenarios-0123456789abcdef")
        tests = [
            "scenarios::clock::ticks",
            "scenarios::menu_screens::chromium::title",
            "scenarios::hud_match::chromium::radiant",
        ]
        units = run_scenarios.browser_units_from_list(binary, tests)
        self.assertEqual([u.key for u in units], [
            "scenarios::hud_match::chromium::radiant",
            "scenarios::menu_screens::chromium::title",
        ])
        for unit in units:
            self.assertEqual(unit.command, (str(binary), "--exact", unit.key, "--test-threads=1", "--include-ignored"))
            self.assertEqual((unit.memory, unit.gpu_memory), ("5G", "4G"))
        filtered = run_scenarios.browser_units_from_list(binary, tests, filters=("menu_screens",))
        self.assertEqual([u.key for u in filtered], ["scenarios::menu_screens::chromium::title"])

    def test_browser_and_native_discovery_fail_loudly_when_empty(self):
        with tempfile.TemporaryDirectory() as directory:
            empty_bin = Path(directory) / f"scenarios-{BUILD_HASH}"
            empty_bin.write_text("#!/bin/sh\necho '0 tests, 0 benchmarks'\n")
            empty_bin.chmod(0o755)
            with self.assertRaisesRegex(RuntimeError, "no ::chromium:: scenarios found"):
                run_scenarios.browser_units(empty_bin)
            with self.assertRaisesRegex(RuntimeError, "no native scenarios found"):
                run_scenarios.native_units(empty_bin)

            only_native = Path(directory) / f"scenarios-only-native-{BUILD_HASH}"
            only_native.write_text("#!/bin/sh\necho 'scenarios::clock::ticks: test'\n")
            only_native.chmod(0o755)
            with self.assertRaisesRegex(RuntimeError, "no ::chromium:: scenarios found"):
                run_scenarios.browser_units(only_native)
            with self.assertRaisesRegex(RuntimeError, "no native scenarios matched nonexistent"):
                run_scenarios.native_units(only_native, filters=("nonexistent",))

    def test_native_units_group_by_module_and_omit_chromium_from_pure_native_argv(self):
        binary = Path("/target/deps/scenarios-0123456789abcdef")
        tests = [
            "scenarios::clock::ticks",
            "scenarios::clock::advances",
            "scenarios::menu::opens",
            "scenarios::menu_screens::title",
            "scenarios::menu_screens::chromium::title",
            "scenarios::combat_feel::duel::hit",
            "scenarios::combat_feel::duel::chromium::hit",
            "scenarios::browser_only::chromium::draws",
            "scenarios::standalone_fn",
            "root_test",
        ]
        units = {u.key: u for u in run_scenarios.native_units_from_list(binary, tests)}
        self.assertEqual(sorted(units), [
            "root_test",
            "scenarios::clock::",
            "scenarios::combat_feel::",
            "scenarios::menu::",
            "scenarios::menu_screens::",
            "scenarios::standalone_fn",
        ])
        for pure in ("scenarios::clock::", "scenarios::menu::"):
            self.assertEqual(units[pure].command, (str(binary), pure, "--include-ignored", "--test-threads=4"))
            self.assertNotIn("chromium", " ".join(units[pure].command))
            self.assertEqual((units[pure].memory, units[pure].gpu_memory), ("4G", None))
        for mixed in ("scenarios::menu_screens::", "scenarios::combat_feel::"):
            self.assertEqual(units[mixed].command, (str(binary), mixed, "--include-ignored", "--skip", "::chromium::", "--test-threads=4"))
        for single in ("scenarios::standalone_fn", "root_test"):
            self.assertEqual(units[single].command, (str(binary), "--exact", single, "--include-ignored", "--test-threads=1"))
            self.assertNotIn("chromium", " ".join(units[single].command))
        by_module = run_scenarios.native_units_from_list(binary, tests, filters=("clock",))
        self.assertEqual([(u.key, u.command) for u in by_module], [
            ("scenarios::clock::", (str(binary), "scenarios::clock::", "--include-ignored", "--test-threads=4")),
        ])
        by_test = run_scenarios.native_units_from_list(binary, tests, filters=("advances",))
        self.assertEqual([(u.key, u.command) for u in by_test], [
            ("scenarios::clock::advances", (str(binary), "--exact", "scenarios::clock::advances", "--include-ignored", "--test-threads=1")),
        ])

    def test_large_native_modules_split_at_24_tests_cut_cleanly_between_files(self):
        binary = Path("/target/deps/scenarios-0123456789abcdef")

        # Exactly 24 tests stay in one unsplit unit.
        at_cap = [f"scenarios::hud_shop::t{i:02d}" for i in range(24)]
        units_at_cap = run_scenarios.native_units_from_list(binary, at_cap)
        self.assertEqual([u.key for u in units_at_cap], ["scenarios::hud_shop::"])
        self.assertEqual(units_at_cap[0].command, (str(binary), "scenarios::hud_shop::", "--include-ignored", "--test-threads=4"))

        # A multi-file module (like `heroes`) packs whole files up to 24 tests without splitting any file.
        hero_counts = [("abaddon", 8), ("axe", 9), ("bane", 8), ("dazzle", 7), ("lina", 6), ("zeus", 1)]
        hero_tests = [f"scenarios::heroes::{hero}::t{i:02d}" for hero, count in hero_counts for i in range(count)]
        hero_units = run_scenarios.native_units_from_list(binary, hero_tests)
        self.assertEqual([u.key for u in hero_units], ["scenarios::heroes::1-of-2", "scenarios::heroes::2-of-2"])
        self.assertEqual([len(u.tests) for u in hero_units], [17, 22])
        self.assertEqual([t for u in hero_units for t in u.tests], sorted(hero_tests))
        for unit in hero_units:
            self.assertLessEqual(len(unit.tests), 24)
            self.assertNotIn("chromium", " ".join(unit.command))
            self.assertEqual(unit.command, (str(binary), "--exact", *unit.tests, "--include-ignored", "--test-threads=4"))
            # Log filename stays readable without hash collision fallback.
            self.assertEqual(run_scenarios.unit_log_name(unit.key), f"{unit.key.replace('::', '.')}.log")
        # Every file belongs to exactly one unit.
        files_per_unit = [{t.split("::")[2] for t in u.tests} for u in hero_units]
        self.assertEqual(files_per_unit, [{"abaddon", "axe"}, {"bane", "dazzle", "lina", "zeus"}])

        # A mixed module with top-level tests + submodule files keeps each file intact when <= 24 and splits an oversized file cleanly.
        mixed = (
            [f"scenarios::sounds::top_{i:02d}" for i in range(34)]
            + [f"scenarios::sounds::fog::f{i:02d}" for i in range(9)]
            + [f"scenarios::sounds::pace::p{i:02d}" for i in range(8)]
            + [f"scenarios::sounds::places::pl{i:02d}" for i in range(10)]
            + [f"scenarios::sounds::pointer::pt{i:02d}" for i in range(4)]
        )
        mixed_units = run_scenarios.native_units_from_list(binary, mixed)
        self.assertEqual([u.key for u in mixed_units], [f"scenarios::sounds::{i}-of-4" for i in range(1, 5)])
        self.assertEqual([len(u.tests) for u in mixed_units], [17, 17, 17, 14])
        self.assertEqual(sorted(t for u in mixed_units for t in u.tests), sorted(mixed))

        # A flat single-file module with 25 tests splits into balanced 13 + 12 units.
        flat = [f"scenarios::loader_barrier::t{i:02d}" for i in range(25)]
        flat_units = run_scenarios.native_units_from_list(binary, flat)
        self.assertEqual([u.key for u in flat_units], ["scenarios::loader_barrier::1-of-2", "scenarios::loader_barrier::2-of-2"])
        self.assertEqual([len(u.tests) for u in flat_units], [13, 12])

        # Selective exact selection exceeding 24 tests in one module also splits cleanly.
        exact_units = run_scenarios.native_units_from_list(binary, hero_tests, exact_tests=hero_tests)
        self.assertEqual([(u.key, len(u.tests)) for u in exact_units], [("scenarios::heroes::1-of-2", 17), ("scenarios::heroes::2-of-2", 22)])

        # Open RED harvest units also split big native modules cleanly between files.
        red_entries = [
            red_ledger.RedEntry(f"GD-G01-{i:03d}", "OPEN", "fx", f"crates/gemdota_e2e/tests/scenarios/heroes/{t.split('::')[2]}.rs", t, 2, "why")
            for i, t in enumerate(hero_tests, start=1)
        ]
        red_units = run_scenarios.red_open_units_from_list(binary, hero_tests, red_entries)
        self.assertEqual([(u.key, len(u.tests)) for u in red_units], [("scenarios::heroes::1-of-2", 17), ("scenarios::heroes::2-of-2", 22)])

    def test_wanted_units_keeps_split_module_and_exact_keys_and_logs_distinct(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            own_tests = [f"scenarios::sounds::top_{i:02d}" for i in range(34)]
            child_tests = (
                [f"scenarios::sounds::fog::f{i:02d}" for i in range(9)]
                + [f"scenarios::sounds::pace::p{i:02d}" for i in range(8)]
                + [f"scenarios::sounds::places::pl{i:02d}" for i in range(10)]
                + [f"scenarios::sounds::pointer::pt{i:02d}" for i in range(4)]
            )
            all_tests = own_tests + child_tests
            scenarios_bin = root / f"scenarios-{BUILD_HASH}"
            lines = "\n".join(f"echo '{name}: test'" for name in all_tests)
            scenarios_bin.write_text(f"#!/bin/sh\n{lines}\necho '{len(all_tests)} tests, 0 benchmarks'\n")
            scenarios_bin.chmod(0o755)
            build_out = artifact_json("gemdota_e2e", "test", "scenarios", scenarios_bin)
            apart = ("scenarios::sounds::fog", "scenarios::sounds::pace", "scenarios::sounds::places", "scenarios::sounds::pointer")
            wanted = (
                gate_steps.Wanted(
                    "gemdota_e2e/test:scenarios",
                    modules=(gate_steps.Module("scenarios::sounds", apart=apart),),
                    tests=tuple(child_tests),
                ),
            )
            units = run_scenarios.wanted_units(build_out, wanted, root=root)
            keys = [u.key for u in units]
            log_names = [run_scenarios.unit_log_name(k) for k in keys]
            self.assertEqual(len(keys), len(set(keys)), f"duplicate unit keys: {keys}")
            self.assertEqual(len(log_names), len(set(log_names)), f"duplicate log names: {log_names}")
            self.assertEqual(keys, [
                "gemdota_e2e/test:scenarios scenarios::sounds 1-of-2",
                "gemdota_e2e/test:scenarios scenarios::sounds 2-of-2",
                "gemdota_e2e/test:scenarios scenarios::sounds::1-of-2",
                "gemdota_e2e/test:scenarios scenarios::sounds::2-of-2",
            ])
            self.assertEqual([len(u.tests) for u in units], [17, 17, 17, 14])
            self.assertEqual(sorted(t for u in units for t in u.tests), sorted(all_tests))

            # Unsplit module + split exact, and split module + unsplit exact also keep keys and logs disjoint.
            for label, mod_count, child_slice in (
                ("unsplit-mod_split-exact", 10, child_tests),
                ("split-mod_unsplit-exact", 34, child_tests[:10]),
                ("unsplit-mod_unsplit-exact", 10, child_tests[:10]),
            ):
                with self.subTest(label):
                    subset = own_tests[:mod_count] + child_slice
                    sub_bin = root / f"scenarios-{label}-{BUILD_HASH}"
                    sub_lines = "\n".join(f"echo '{name}: test'" for name in subset)
                    sub_bin.write_text(f"#!/bin/sh\n{sub_lines}\necho '{len(subset)} tests, 0 benchmarks'\n")
                    sub_bin.chmod(0o755)
                    sub_out = artifact_json("gemdota_e2e", "test", "scenarios", sub_bin)
                    sub_wanted = (
                        gate_steps.Wanted(
                            "gemdota_e2e/test:scenarios",
                            modules=(gate_steps.Module("scenarios::sounds", apart=apart),),
                            tests=tuple(child_slice),
                        ),
                    )
                    sub_units = run_scenarios.wanted_units(sub_out, sub_wanted, root=root)
                    sub_keys = [u.key for u in sub_units]
                    sub_logs = [run_scenarios.unit_log_name(k) for k in sub_keys]
                    self.assertEqual(len(sub_keys), len(set(sub_keys)), sub_keys)
                    self.assertEqual(len(sub_logs), len(set(sub_logs)), sub_logs)
                    self.assertEqual(sorted(t for u in sub_units for t in u.tests), sorted(subset))

    def test_wanted_and_crate_units_stay_under_argv_limit_on_large_binaries(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            many = [f"mod::t_{i:03d}" for i in range(300)]
            client_bin = root / f"gemdota_client-{BUILD_HASH}"
            body = "\n".join(f"echo '{name}: test'" for name in many)
            client_bin.write_text(f"#!/bin/sh\n{body}\necho '{len(many)} tests, 0 benchmarks'\n")
            client_bin.chmod(0o755)
            build_out = artifact_json("gemdota_client", "lib", "gemdota_client", client_bin)

            # Whole-binary wanted unit with > MAX_EXACT_ARGS tests splits into <= MAX_EXACT_ARGS --exact chunks.
            whole = run_scenarios.wanted_units(build_out, (gate_steps.Wanted("gemdota_client/lib:gemdota_client"),), root=root)
            self.assertEqual(len(whole), 2)
            self.assertTrue(all(len(u.command) <= 256 for u in whole), [len(u.command) for u in whole])
            self.assertEqual(sorted(t for u in whole for t in u.tests), many)

            # When an open red forces --exact, both wanted_units and crate_test_units split into <= MAX_EXACT_ARGS chunks.
            tools_dir = root / "tools"
            tools_dir.mkdir()
            (tools_dir / "red_ledger.tsv").write_text(
                "id\tstatus\tarea\tpath\ttest\tline\treason\n"
                "GD-TEST-001\tOPEN\tfx\tcrates/gemdota_client/src/lib.rs\tmod::t_000\t1\topen\n"
            )
            split_wanted = run_scenarios.wanted_units(build_out, (gate_steps.Wanted("gemdota_client/lib:gemdota_client"),), root=root)
            split_crate = run_scenarios.crate_test_units(build_out, root=root)
            for label, units in (("wanted", split_wanted), ("crate", split_crate)):
                with self.subTest(label):
                    self.assertEqual(len(units), 2)
                    self.assertTrue(all(len(u.command) <= 256 for u in units), [len(u.command) for u in units])
                    self.assertEqual(sorted(t for u in units for t in u.tests), many[1:])

    def test_crate_test_units_skip_only_present_exclusions_and_cross_check_expected_targets(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def make_bin(name: str, listed: list[str]) -> Path:
                path = root / f"{name}-{BUILD_HASH}"
                body = "\n".join(f"echo '{line}: test'" for line in listed)
                path.write_text(f"#!/bin/sh\n{body}\necho '{len(listed)} tests, 0 benchmarks'\n")
                path.chmod(0o755)
                return path

            cooker = make_bin("gemdota_cooker", ["pack::cooks"])
            ui = make_bin("ui", ["hud::draws"])
            testkit = make_bin("gemdota_testkit", ["capture::local", "capture::chromium::opens"])
            audio = make_bin("audio", ["mix::plays", gate_steps.SOUND_COST])
            empty_bin = make_bin("gemdota_native_bin", [])
            chromium_only = make_bin("only_web", ["page::chromium::boots"])

            build_out = "\n".join([
                artifact_json("gemdota_cooker", "lib", "gemdota_cooker", cooker),
                artifact_json("gemdota_ui", "test", "ui", ui),
                artifact_json("gemdota_testkit", "lib", "gemdota_testkit", testkit),
                artifact_json("gemdota_audio", "test", "audio", audio),
                artifact_json("gemdota_native", "bin", "gemdota_native", empty_bin),
                artifact_json("gemdota_web", "lib", "gemdota_web", chromium_only),
                artifact_json("gemdota_e2e", "lib", "gemdota_e2e", ui),
            ])
            crates = ("gemdota_cooker", "gemdota_ui", "gemdota_testkit", "gemdota_audio", "gemdota_native", "gemdota_web")
            units = {u.key: u for u in run_scenarios.crate_test_units(build_out, crates=crates, root=root)}
            self.assertEqual(sorted(units), [
                "gemdota_audio/test:audio",
                "gemdota_cooker/lib:gemdota_cooker",
                "gemdota_testkit/lib:gemdota_testkit",
                "gemdota_ui/test:ui",
            ])
            self.assertEqual(units["gemdota_cooker/lib:gemdota_cooker"].command, (str(cooker), "--include-ignored"))
            self.assertEqual((units["gemdota_cooker/lib:gemdota_cooker"].memory, units["gemdota_cooker/lib:gemdota_cooker"].gpu_memory), ("6G", "0"))
            self.assertEqual(units["gemdota_ui/test:ui"].command, (str(ui), "--include-ignored"))
            self.assertEqual((units["gemdota_ui/test:ui"].memory, units["gemdota_ui/test:ui"].gpu_memory), ("2G", None))
            self.assertEqual(units["gemdota_testkit/lib:gemdota_testkit"].command, (str(testkit), "--include-ignored", "--skip", "::chromium::"))
            self.assertEqual(units["gemdota_audio/test:audio"].command, (str(audio), "--include-ignored", "--skip", gate_steps.SOUND_COST))

            # Expected target cross-check catches a missing integration test target (e.g. `anim`) even when the crate's lib exists.
            anim_lib = make_bin("gemdota_anim", ["clip::runs"])
            partial_anim = artifact_json("gemdota_anim", "lib", "gemdota_anim", anim_lib)
            expected_anim = gate_scope.Crate("gemdota_anim", "crates/gemdota_anim", frozenset(), True, False, True, ("anim",), ())
            with self.assertRaisesRegex(RuntimeError, r"missing compiled test target\(s\) in cargo output: gemdota_anim/test:anim"):
                run_scenarios.crate_test_units(partial_anim, expected_crates=(expected_anim,), root=root)


class GovernorAndCapturePkg(unittest.TestCase):
    def test_governed_command_and_default_jobs_respect_heavy_active(self):
        gov = Path("/opt/heavy.py")
        cmd = ("/target/scenarios-1", "--exact", "scenarios::a::chromium::b", "--test-threads=1", "--include-ignored")
        self.assertEqual(
            run_scenarios.governed_command(cmd, governor=gov, memory="5G", gpu_memory="4G", env={}),
            ["/opt/heavy.py", "--mem", "5G", "--vram", "4G", "--", "env", "-v", *cmd],
        )
        self.assertEqual(
            run_scenarios.governed_command(cmd, governor=gov, memory="4G", gpu_memory=None, env={},
                                           extra_env=(("CARGO_MANIFEST_DIR", "/repo/crates/gemdota_e2e"),)),
            ["/opt/heavy.py", "--mem", "4G", "--", "env", "-v", "CARGO_MANIFEST_DIR=/repo/crates/gemdota_e2e", *cmd],
        )
        self.assertEqual(run_scenarios.governed_command(cmd, governor=gov, memory="5G", gpu_memory="4G", env={"HEAVY_ACTIVE": "1"}), list(cmd))
        self.assertEqual(run_scenarios.governed_command(cmd, governor=None, memory="5G", gpu_memory="4G", env={}), list(cmd))
        # Browser concurrency defaults to 2 both governed and ungoverned (matching chromium.rs MOST_AT_ONCE = 2).
        self.assertEqual(run_scenarios.default_jobs("browser", gov, {}), 2)
        self.assertEqual(run_scenarios.default_jobs("browser", gov, {"HEAVY_ACTIVE": "1"}), 2)
        self.assertEqual(run_scenarios.default_jobs("browser", None, {}), 2)
        self.assertEqual(run_scenarios.default_jobs("native", gov, {}), 6)
        self.assertEqual(run_scenarios.default_jobs("native", None, {}), 3)
        self.assertEqual(run_scenarios.default_jobs("tests", gov, {}), 6)
        self.assertEqual(run_scenarios.default_jobs("tests", None, {}), 4)

    def test_ensure_capture_pkg_runs_atomically_and_recovers_from_mid_write_failure(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wasm = root / "target/wasm32-unknown-unknown/test-release/gemdota_web.wasm"
            wasm.parent.mkdir(parents=True)
            wasm.write_bytes(b"\x00asm")
            os.utime(wasm, (1000, 1000))
            trace = root / "bindgen.log"
            bindgen = root / "bin/wasm-bindgen"
            bindgen.parent.mkdir()
            bindgen.write_text(
                "#!/usr/bin/env python3\n"
                "import os, sys\n"
                "from pathlib import Path\n"
                "out = Path(sys.argv[sys.argv.index('--out-dir') + 1])\n"
                "out.mkdir(parents=True, exist_ok=True)\n"
                "(out / 'gemdota_web.js').write_text('export default 1;')\n"
                "if os.environ.get('BINDGEN_CRASH_HALFWAY') == '1':\n"
                "    sys.exit(1)\n"
                "bg = out / 'gemdota_web_bg.wasm'\n"
                "bg.write_bytes(b'wasm')\n"
                "os.utime(bg, (2000, 2000))\n"
                "os.utime(out / 'gemdota_web.js', (2000, 2000))\n"
                f"with open({str(trace)!r}, 'a') as f: f.write(' '.join(sys.argv[1:]) + '\\n')\n"
            )
            bindgen.chmod(0o755)
            env = {"PATH": f"{bindgen.parent}{os.pathsep}{os.environ['PATH']}"}

            # A crashed mid-write `wasm-bindgen` must not leave a broken `web-pkg-capture` or leftover staging directory.
            err = run_scenarios.ensure_capture_pkg(root, env | {"BINDGEN_CRASH_HALFWAY": "1"})
            self.assertIsNotNone(err)
            self.assertIn("wasm-bindgen failed", err)
            self.assertFalse((root / "target/web-pkg-capture").exists())
            self.assertEqual(list((root / "target").glob(".web-pkg-capture.*")), [])

            # Subsequent healthy run populates `web-pkg-capture` atomically; a second run is a no-op.
            self.assertIsNone(run_scenarios.ensure_capture_pkg(root, env))
            self.assertEqual(len(trace.read_text().splitlines()), 1)
            self.assertTrue((root / "target/web-pkg-capture/gemdota_web.js").is_file())
            self.assertTrue((root / "target/web-pkg-capture/gemdota_web_bg.wasm").is_file())
            self.assertIsNone(run_scenarios.ensure_capture_pkg(root, env))
            self.assertEqual(len(trace.read_text().splitlines()), 1)

            # Updating `gemdota_web.wasm` triggers an atomic swap; a failed swap leaves the prior good package untouched.
            os.utime(wasm, (3000, 3000))
            self.assertIsNotNone(run_scenarios.ensure_capture_pkg(root, env | {"BINDGEN_CRASH_HALFWAY": "1"}))
            self.assertTrue((root / "target/web-pkg-capture/gemdota_web_bg.wasm").is_file())
            self.assertIsNone(run_scenarios.ensure_capture_pkg(root, env))
            self.assertEqual(len(trace.read_text().splitlines()), 2)

            # Explicit GEMDOTA_WEB_CAPTURE_PKG skips bindgen completely.
            os.utime(wasm, (4000, 4000))
            self.assertIsNone(run_scenarios.ensure_capture_pkg(root, env | {"GEMDOTA_WEB_CAPTURE_PKG": str(root / "custom")}))
            self.assertEqual(len(trace.read_text().splitlines()), 2)


class ExecutionAndTeardown(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def test_units_run_with_crate_cwd_and_cargo_manifest_dir_even_under_heavy(self):
        crate_a = self.root / "crates/alpha"
        crate_b = self.root / "crates/beta"
        crate_a.mkdir(parents=True)
        crate_b.mkdir(parents=True)
        records = self.root / "cwd_records"
        script = self.root / f"crate_bin-{BUILD_HASH}"
        script.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            f"with open({str(records)!r}, 'a') as f:\n"
            "    f.write(json.dumps({'tag': sys.argv[1], 'cwd': os.getcwd(), 'manifest': os.environ.get('CARGO_MANIFEST_DIR')}) + '\\n')\n"
        )
        script.chmod(0o755)
        # Fake heavy.py scrubs all CARGO_* env vars (just like real heavy.py) before executing `env -v ...`.
        fake_heavy = self.root / "heavy.py"
        fake_heavy.write_text(
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            "for key in [k for k in os.environ if k.startswith('CARGO_')]:\n"
            "    os.environ.pop(key, None)\n"
            "cmd = sys.argv[sys.argv.index('--') + 1:]\n"
            "os.execvp(cmd[0], cmd)\n"
        )
        fake_heavy.chmod(0o755)
        units = [
            run_scenarios.Unit("alpha/lib:alpha", (str(script), "alpha"), "2G", None, "alpha", crate_a),
            run_scenarios.Unit("beta/lib:beta", (str(script), "beta"), "2G", None, "beta", crate_b),
        ]
        for label, gov in (("direct", None), ("governed", fake_heavy)):
            with self.subTest(label):
                records.write_text("")
                res = run_scenarios.run_units(units, self.root / f"logs-{label}", env=dict(os.environ), cwd=self.root, governor=gov, jobs=2)
                self.assertIsNone(res.failure)
                seen = {row["tag"]: (row["cwd"], row["manifest"]) for row in map(json.loads, records.read_text().splitlines())}
                self.assertEqual(seen, {
                    "alpha": (str(crate_a), str(crate_a)),
                    "beta": (str(crate_b), str(crate_b)),
                })

    def test_units_run_in_separate_processes_with_malloc_env_and_per_unit_pass_caching(self):
        records = self.root / "records"
        script = self.root / f"scenarios-{BUILD_HASH}"
        script.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "scene = sys.argv[sys.argv.index('--exact') + 1]\n"
            f"with open({str(records)!r}, 'a') as f:\n"
            "    f.write(json.dumps({'scene': scene, 'pid': os.getpid(), 'mmap': os.environ.get('MALLOC_MMAP_THRESHOLD_'), 'trim': os.environ.get('MALLOC_TRIM_THRESHOLD_')}) + '\\n')\n"
            "if scene == os.environ.get('FAIL_SCENE'):\n"
            "    sys.exit(1)\n"
            "print('test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out')\n"
        )
        script.chmod(0o755)
        scenes = ["scenarios::a::chromium::one", "scenarios::b::chromium::two", "scenarios::c::chromium::three"]
        units = run_scenarios.browser_units_from_list(script, scenes)
        passed: set[str] = set()
        base_env = dict(os.environ) | gate_steps.FREED_IS_GIVEN_BACK

        res1 = run_scenarios.run_units(
            units, self.root / "logs1", env=base_env | {"FAIL_SCENE": scenes[1]}, cwd=self.root,
            mode="browser", jobs=1, is_passed=lambda u: u.key in passed,
            on_pass=lambda u, *_rest: passed.add(u.key),
        )
        self.assertIsNotNone(res1.failure)
        self.assertEqual(res1.failure.unit, scenes[1])
        self.assertEqual(res1.ran, (scenes[0],))
        self.assertEqual(passed, {scenes[0]})

        records.write_text("")
        res2 = run_scenarios.run_units(
            units, self.root / "logs2", env=base_env, cwd=self.root,
            mode="browser", jobs=2, is_passed=lambda u: u.key in passed,
            on_pass=lambda u, *_rest: passed.add(u.key),
        )
        self.assertIsNone(res2.failure)
        self.assertEqual(res2.reused, (scenes[0],))
        self.assertEqual(sorted(res2.ran), [scenes[1], scenes[2]])
        rows = [json.loads(line) for line in records.read_text().splitlines()]
        self.assertEqual(len(rows), 2)
        self.assertEqual(len({row["pid"] for row in rows}), 2, "each scene must run in its own OS process")
        for row in rows:
            self.assertEqual(row["mmap"], gate_steps.FREED_IS_GIVEN_BACK["MALLOC_MMAP_THRESHOLD_"])
            self.assertEqual(row["trim"], gate_steps.FREED_IS_GIVEN_BACK["MALLOC_TRIM_THRESHOLD_"])

    def test_worker_exceptions_record_failure_and_never_pass(self):
        # 1. `verify_unit` raising inside worker must surface a UnitFailure and stop remaining units.
        marker = self.root / "second-ran"
        ok_bin = self.root / "ok.sh"
        ok_bin.write_text("#!/bin/sh\nexit 0\n")
        ok_bin.chmod(0o755)
        second_bin = self.root / "second.sh"
        second_bin.write_text(f'#!/bin/sh\ntouch "{marker}"\n')
        second_bin.chmod(0o755)
        units = [
            run_scenarios.Unit("unit-one", (str(ok_bin),), "1G"),
            run_scenarios.Unit("unit-two", (str(second_bin),), "1G"),
        ]

        def broken_verify(_unit):
            raise RuntimeError("verify exploded")

        res = run_scenarios.run_units(units, self.root / "vlogs", env=dict(os.environ), cwd=self.root, jobs=1, verify_unit=broken_verify)
        self.assertIsNotNone(res.failure)
        self.assertEqual(res.failure.unit, "unit-one")
        self.assertIn("verify exploded", res.failure.problem)
        self.assertEqual(res.ran, ())
        self.assertFalse(marker.exists())

        # 2. Unopenable log path (directory where log file goes) must record failure instead of passing.
        log_dir = self.root / "blocked-logs"
        (log_dir / run_scenarios.unit_log_name("unit-one")).mkdir(parents=True)
        res_log = run_scenarios.run_units(units[:1], log_dir, env=dict(os.environ), cwd=self.root, jobs=1)
        self.assertIsNotNone(res_log.failure)
        self.assertEqual(res_log.failure.unit, "unit-one")
        self.assertEqual(res_log.ran, ())

    def test_pidfd_open_emfile_kills_and_reaps_child_process_group(self):
        alive = self.root / "pidfd_alive"
        started = self.root / "pidfd_started"
        os.mkfifo(alive)
        os.mkfifo(started)
        alive_fd = os.open(alive, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, alive_fd)

        child_script = self.root / "child.sh"
        child_script.write_text(
            "#!/bin/sh\n"
            f'exec 5>"{alive}"\n'
            'sh -c \'trap "" TERM; while :; do sleep 600; done\' &\n'
            f'echo ready > "{started}"\n'
            "wait\n"
        )
        child_script.chmod(0o755)
        proc = subprocess.Popen([str(child_script)], start_new_session=True)
        started_fd = os.open(started, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, started_fd)
        self.assertEqual(select.select([started_fd], [], [], 600)[0], [started_fd])
        os.read(started_fd, 64)

        with mock.patch.object(os, "pidfd_open", side_effect=OSError(errno.EMFILE, "too many open files")):
            with self.assertRaises(OSError) as ctx:
                run_scenarios.wait_process(proc)
        self.assertEqual(ctx.exception.errno, errno.EMFILE)
        self.assertIsNotNone(proc.returncode, "child process must be reaped before wait_process re-raises")
        os.set_blocking(alive_fd, True)
        self.assertEqual(select.select([alive_fd], [], [], 600)[0], [alive_fd])
        self.assertEqual(os.read(alive_fd, 64), b"", "grandchild survived pidfd_open failure")

    def test_fail_fast_cancels_remaining_units_and_reaps_sibling_process_groups(self):
        started = self.root / "started"
        alive = self.root / "alive"
        third_marker = self.root / "third-ran"
        os.mkfifo(started)
        os.mkfifo(alive)

        sleeper = self.root / "unit_sleeper.sh"
        sleeper.write_text(
            "#!/bin/sh\n"
            f'exec 5>"{alive}"\n'
            'sh -c \'trap "" TERM; while :; do sleep 600; done\' &\n'
            f'echo ready > "{started}"\n'
            "wait\n"
        )
        sleeper.chmod(0o755)
        failer = self.root / "unit_failer.sh"
        failer.write_text(f'#!/bin/sh\nread _ < "{started}"\nexit 1\n')
        failer.chmod(0o755)
        never = self.root / "unit_never.sh"
        never.write_text(f'#!/bin/sh\ntouch "{third_marker}"\n')
        never.chmod(0o755)

        alive_fd = os.open(alive, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, alive_fd)

        units = [
            run_scenarios.Unit("unit-sleeper", (str(sleeper),), "1G"),
            run_scenarios.Unit("unit-failer", (str(failer),), "1G"),
            run_scenarios.Unit("unit-never", (str(never),), "1G"),
        ]
        result = run_scenarios.run_units(units, self.root / "logs", env=dict(os.environ), cwd=self.root, jobs=2, stop_seconds=0)
        self.assertIsNotNone(result.failure)
        self.assertEqual(result.failure.unit, "unit-failer")
        self.assertFalse(third_marker.exists(), "queued unit must not start after fail-fast")
        os.set_blocking(alive_fd, True)
        self.assertEqual(select.select([alive_fd], [], [], 600)[0], [alive_fd])
        self.assertEqual(os.read(alive_fd, 64), b"", "sibling process group outlived fail-fast teardown")

    def test_no_fail_fast_runs_all_units_and_reports_every_failure(self):
        script = self.root / "unit.py"
        script.write_text("#!/usr/bin/env python3\nimport sys\nsys.exit(1 if sys.argv[1] in ('u1', 'u3') else 0)\n")
        script.chmod(0o755)
        units = [run_scenarios.Unit(name, (str(script), name), "1G") for name in ("u1", "u2", "u3")]
        res = run_scenarios.run_units(units, self.root / "nff-logs", env=dict(os.environ), cwd=self.root, jobs=1, fail_fast=False)
        self.assertEqual(res.ran, ("u2",))
        self.assertEqual([f.unit for f in res.failures], ["u1", "u3"])

    def test_run_units_refuses_duplicate_keys_and_colliding_log_names(self):
        marker = self.root / "ran"
        script = self.root / "touch.sh"
        script.write_text(f'#!/bin/sh\ntouch "{marker}"\nexit 0\n')
        script.chmod(0o755)
        passed: set[str] = set()

        dup_key_units = [
            run_scenarios.Unit("gemdota_e2e/test:scenarios scenarios::sounds::1-of-2", (str(script),), "1G"),
            run_scenarios.Unit("gemdota_e2e/test:scenarios scenarios::sounds::1-of-2", (str(script),), "1G"),
        ]
        with self.assertRaisesRegex(RuntimeError, r"duplicate unit key"):
            run_scenarios.run_units(
                dup_key_units, self.root / "dup-key-logs", env=dict(os.environ), cwd=self.root,
                jobs=1, is_passed=lambda u: u.key in passed, on_pass=lambda u, *_: passed.add(u.key),
            )
        self.assertFalse(marker.exists())
        self.assertEqual(passed, set())

        # Distinct keys whose sanitized log filenames collide must also be refused before any process starts.
        self.assertEqual(run_scenarios.unit_log_name("scenarios::sounds"), run_scenarios.unit_log_name("scenarios::sounds::"))
        dup_log_units = [
            run_scenarios.Unit("scenarios::sounds", (str(script),), "1G"),
            run_scenarios.Unit("scenarios::sounds::", (str(script),), "1G"),
        ]
        with self.assertRaisesRegex(RuntimeError, r"duplicate unit log name"):
            run_scenarios.run_units(
                dup_log_units, self.root / "dup-log-logs", env=dict(os.environ), cwd=self.root,
                jobs=1, is_passed=lambda u: u.key in passed, on_pass=lambda u, *_: passed.add(u.key),
            )
        self.assertFalse(marker.exists())
        self.assertEqual(passed, set())

    def test_signal_to_standalone_cli_reaps_child_process_groups(self):
        started = self.root / "cli_started"
        alive = self.root / "cli_alive"
        os.mkfifo(started)
        os.mkfifo(alive)
        alive_fd = os.open(alive, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, alive_fd)

        mock_bin = self.root / f"scenarios-{BUILD_HASH}"
        mock_bin.write_text(
            "#!/bin/sh\n"
            'for arg in "$@"; do\n'
            '  if [ "$arg" = "--list" ]; then\n'
            '    echo "scenarios::menu::chromium::hangs: test"\n'
            '    echo "1 test, 0 benchmarks"\n'
            '    exit 0\n'
            '  fi\n'
            'done\n'
            f'exec 5>"{alive}"\n'
            'sh -c \'while :; do sleep 600; done\' &\n'
            f'echo $$ > "{started}"\n'
            "wait\n"
        )
        mock_bin.chmod(0o755)
        cli = subprocess.Popen(
            [sys.executable, "-B", str(TOOLS / "run_scenarios.py"), "--mode", "browser", "--bin", str(mock_bin),
             "--no-heavy", "--log-dir", str(self.root / "cli-logs")],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        started_fd = os.open(started, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, started_fd)
        cli_ending = os.pidfd_open(cli.pid)
        self.addCleanup(os.close, cli_ending)
        self.assertIn(started_fd, select.select([started_fd, cli_ending], [], [], 600)[0], "CLI exited before starting scene")
        os.read(started_fd, 64)
        cli.send_signal(signal.SIGTERM)
        out, err = cli.communicate(timeout=600)
        self.assertEqual(cli.returncode, 128 + signal.SIGTERM, out + err)
        self.assertIn("interrupted by SIGTERM", err)
        os.set_blocking(alive_fd, True)
        self.assertEqual(select.select([alive_fd], [], [], 600)[0], [alive_fd])
        self.assertEqual(os.read(alive_fd, 64), b"", "child process group outlived signalled CLI")


class MockedCli(unittest.TestCase):
    """The command line, with mocks of cargo, of heavy.py and of the scenarios."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.trace = self.root / "trace"
        self.trace.touch()
        self.mock_bin = self.root / f"scenarios-{BUILD_HASH}"
        self.mock_bin.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "args = sys.argv[1:]\n"
            "scenes = os.environ.get('MOCK_SCENES', '').split(';') if os.environ.get('MOCK_SCENES') else [\n"
            "    'scenarios::clock::ticks',\n"
            "    'scenarios::menu_screens::title',\n"
            "    'scenarios::menu_screens::chromium::title',\n"
            "    'scenarios::hud::chromium::draws',\n"
            "]\n"
            "skip = [b for a, b in zip(args, args[1:]) if a == '--skip']\n"
            "filt = [a for a in args if not a.startswith('-') and a not in skip]\n"
            "taken = [s for s in scenes if (not filt or (s in filt if '--exact' in args else any(p in s for p in filt))) and not any(p in s for p in skip)]\n"
            "if '--list' in args:\n"
            "    for s in taken:\n"
            "        print(f'{s}: test')\n"
            "    sys.exit(0)\n"
            f"with open({str(self.trace)!r}, 'a') as f:\n"
            "    f.write(json.dumps({'args': args, 'no_browser': os.environ.get('GEMDOTA_NO_BROWSER'), 'mmap': os.environ.get('MALLOC_MMAP_THRESHOLD_')}) + '\\n')\n"
            "if '--ignored' in args:\n"
            "    for s in taken:\n"
            "        if s not in os.environ.get('MOCK_SILENT', ''):\n"
            "            print(f'test {s} ... ' + ('ok' if s in os.environ.get('MOCK_MENDED', '') else 'FAILED'))\n"
            "    sys.exit(101)\n"
            "if any(p in ' '.join(args) for p in os.environ.get('MOCK_FAIL', '').split(';') if p):\n"
            "    sys.exit(1)\n"
            "ran = len(taken) - int(os.environ.get('MOCK_LEAVES_OUT', '0'))\n"
            "print(f'test result: ok. {ran} passed; 0 failed; 0 ignored; 0 measured; {len(scenes) - ran} filtered out')\n"
        )
        self.mock_bin.chmod(0o755)
        self.heavy_trace = self.root / "heavy_trace"
        self.heavy_trace.touch()
        self.fake_heavy = self.root / "heavy.py"
        self.fake_heavy.write_text(
            "#!/usr/bin/env python3\n"
            "import os, sys\n"
            "args = sys.argv[1:]\n"
            f"with open({str(self.heavy_trace)!r}, 'a') as f:\n"
            "    f.write(' '.join(args) + '\\n')\n"
            "cmd = args[args.index('--') + 1:]\n"
            "os.execvp(cmd[0], cmd)\n"
        )
        self.fake_heavy.chmod(0o755)
        self.clean_env = {k: v for k, v in os.environ.items() if not k.startswith(("HEAVY", "GEMDOTA", "MOCK_"))}

    def run_cli(self, *args: str, **extra_env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-B", str(TOOLS / "run_scenarios.py"), *args],
            env=self.clean_env | extra_env, capture_output=True, text=True, timeout=600,
        )

    def fake_cargo(self) -> tuple[Path, dict[str, str]]:
        """A cargo that builds the mock of the scenarios and a test binary of `gemdota_cooker`, and the environment that finds it."""
        bin_dir = self.root / "fake-bin"
        bin_dir.mkdir()
        cooker_bin = self.root / f"gemdota_cooker-{BUILD_HASH}"
        cooker_bin.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "if '--list' in sys.argv:\n"
            "    print('pack::cooks: test')\n"
            "    sys.exit(0)\n"
            f"with open({str(self.trace)!r}, 'a') as f:\n"
            "    f.write(json.dumps({'bin': 'cooker', 'args': sys.argv[1:], 'no_browser': os.environ.get('GEMDOTA_NO_BROWSER')}) + '\\n')\n"
            "print('test pack::cooks ... FAILED' if '--ignored' in sys.argv else 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out')\n"
        )
        cooker_bin.chmod(0o755)
        fake_cargo = bin_dir / "cargo"
        fake_cargo.write_text(
            "#!/usr/bin/env python3\n"
            "import json, sys\n"
            "args = sys.argv[1:]\n"
            "if args[:1] == ['metadata']:\n"
            "    print(json.dumps({'packages': [{'name': 'gemdota_cooker', 'manifest_path': "
            f"{str((TOOLS.parent / 'crates/gemdota_cooker/Cargo.toml').resolve())!r}, "
            "'targets': [{'kind': ['lib'], 'doctest': True, 'name': 'gemdota_cooker'}], 'dependencies': []}]}))\n"
            "    sys.exit(0)\n"
            "if args[:1] == ['build']:\n"
            "    sys.exit(0)\n"
            "if '--test' in args and 'scenarios' in args:\n"
            "    print(json.dumps({'reason': 'compiler-artifact', 'package_id': 'path+file:///repo/crates/gemdota_e2e#0.1.0', "
            f"'manifest_path': {str((TOOLS.parent / 'crates/gemdota_e2e/Cargo.toml').resolve())!r}, "
            "'target': {'name': 'scenarios', 'kind': ['test']}, "
            f"'profile': {{'test': True}}, 'executable': {str(self.mock_bin)!r}}}))\n"
            "    sys.exit(0)\n"
            "print(json.dumps({'reason': 'compiler-artifact', 'package_id': 'path+file:///repo/crates/gemdota_cooker#0.1.0', "
            f"'manifest_path': {str((TOOLS.parent / 'crates/gemdota_cooker/Cargo.toml').resolve())!r}, "
            "'target': {'name': 'gemdota_cooker', 'kind': ['lib']}, "
            f"'profile': {{'test': True}}, 'executable': {str(cooker_bin)!r}}}))\n"
        )
        fake_cargo.chmod(0o755)
        env = {"PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "HEAVY": str(self.fake_heavy)}
        return cooker_bin, env


class StandaloneCli(MockedCli):
    def test_dry_run_with_bin_prints_per_unit_commands_and_runs_nothing(self):
        e2e_dir = f"CARGO_MANIFEST_DIR={TOOLS.parent / 'crates/gemdota_e2e'}"
        done = self.run_cli("--mode", "all", "--bin", str(self.mock_bin), "--dry-run", HEAVY=str(self.fake_heavy))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.trace.read_text(), "")
        self.assertEqual(self.heavy_trace.read_text(), "")
        self.assertIn(f"{self.fake_heavy} --mem 4G -- env -v {e2e_dir} {self.mock_bin} scenarios::clock:: --include-ignored --test-threads=4", done.stdout)
        self.assertIn(f"{self.fake_heavy} --mem 4G -- env -v {e2e_dir} {self.mock_bin} scenarios::menu_screens:: --include-ignored --skip ::chromium:: --test-threads=4", done.stdout)
        self.assertIn(f"{self.fake_heavy} --mem 5G --vram 4G -- env -v {e2e_dir} {self.mock_bin} --exact scenarios::hud::chromium::draws --test-threads=1 --include-ignored", done.stdout)

    def test_dry_run_without_bin_never_compiles(self):
        for mode in ("all", "browser", "native", "tests"):
            with self.subTest(mode=mode):
                done = self.run_cli("--mode", mode, "--dry-run", "--no-heavy")
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertIn("would build:", done.stdout)
                if mode in ("all", "browser"):
                    self.assertIn("would build (capture):", done.stdout)
                else:
                    self.assertNotIn("would build (capture):", done.stdout)
        no_build = self.run_cli("--mode", "browser", "--dry-run", "--no-heavy", "--no-build")
        self.assertEqual(no_build.returncode, 0, no_build.stderr)
        self.assertNotIn("would build (capture):", no_build.stdout)

    def test_cli_runs_governed_per_unit_and_skips_heavy_when_active_or_disabled(self):
        e2e_dir = f"CARGO_MANIFEST_DIR={TOOLS.parent / 'crates/gemdota_e2e'}"
        done = self.run_cli(
            "--mode", "all", "--bin", str(self.mock_bin), "--log-dir", str(self.root / "logs"),
            "menu_screens", HEAVY=str(self.fake_heavy),
        )
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        heavy_lines = sorted(self.heavy_trace.read_text().splitlines())
        self.assertEqual(heavy_lines, [
            f"--mem 4G -- env -v {e2e_dir} {self.mock_bin} scenarios::menu_screens:: --include-ignored --skip ::chromium:: --test-threads=4",
            f"--mem 5G --vram 4G -- env -v {e2e_dir} {self.mock_bin} --exact scenarios::menu_screens::chromium::title --test-threads=1 --include-ignored",
        ])
        runs = [json.loads(line) for line in self.trace.read_text().splitlines()]
        by_mode = {("browser" if "--exact" in r["args"] else "native"): r for r in runs}
        self.assertEqual(by_mode["native"]["no_browser"], "1")
        self.assertIsNone(by_mode["browser"]["no_browser"])
        self.assertEqual(by_mode["browser"]["mmap"], gate_steps.FREED_IS_GIVEN_BACK["MALLOC_MMAP_THRESHOLD_"])

        for label, args, extra in (
            ("heavy_active", ("--mode", "browser", "--bin", str(self.mock_bin), "--log-dir", str(self.root / "logs2"), "--filter", "hud"),
             {"HEAVY": str(self.fake_heavy), "HEAVY_ACTIVE": "1"}),
            ("no_heavy", ("--mode", "browser", "--bin", str(self.mock_bin), "--log-dir", str(self.root / "logs3"), "--no-heavy", "hud"),
             {"HEAVY": str(self.fake_heavy)}),
        ):
            with self.subTest(label):
                self.heavy_trace.write_text("")
                self.trace.write_text("")
                done = self.run_cli(*args, **extra)
                self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
                self.assertEqual(self.heavy_trace.read_text(), "")
                runs = [json.loads(line) for line in self.trace.read_text().splitlines()]
                self.assertEqual(len(runs), 1)
                self.assertEqual(runs[0]["args"], ["--exact", "scenarios::hud::chromium::draws", "--test-threads=1", "--include-ignored"])

    def test_cli_no_fail_fast_runs_remaining_units_and_lists_all_failures(self):
        done = self.run_cli(
            "--mode", "all", "--bin", str(self.mock_bin), "--no-heavy", "--no-fail-fast", "-j", "1",
            "--log-dir", str(self.root / "nff-logs"),
            MOCK_FAIL="scenarios::clock::;scenarios::hud::chromium::draws",
        )
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        self.assertIn("2 failed (scenarios::clock::, scenarios::hud::chromium::draws), 2 passed (2 tests) in ", done.stdout)

    def test_cli_builds_capture_wasm_and_scenarios_via_cargo_json(self):
        cooker_bin, env = self.fake_cargo()

        # Default `--mode browser` builds BOTH `scenarios` AND `gemdota_web` capture wasm before running scenes.
        done_browser = self.run_cli("--mode", "browser", "--log-dir", str(self.root / "b-logs"), "hud", **env)
        self.assertEqual(done_browser.returncode, 0, done_browser.stdout + done_browser.stderr)
        heavy_browser = self.heavy_trace.read_text().splitlines()
        self.assertTrue(any("--mem 4G --vram 0 -- env -v cargo test" in line and "--test scenarios --no-run" in line for line in heavy_browser))
        self.assertTrue(any("--mem 4G --vram 0 -- env -v cargo build" in line and "gemdota_web" in line for line in heavy_browser))
        self.assertTrue(any("--mem 5G --vram 4G -- env -v" in line and "scenarios::hud::chromium::draws" in line for line in heavy_browser))

        # `--no-build` skips building capture wasm.
        self.heavy_trace.write_text("")
        done_nobuild = self.run_cli("--mode", "browser", "--no-build", "--log-dir", str(self.root / "b-logs2"), "hud", **env)
        self.assertEqual(done_nobuild.returncode, 0, done_nobuild.stdout + done_nobuild.stderr)
        self.assertFalse(any("cargo build" in line for line in self.heavy_trace.read_text().splitlines()))

        # `--mode tests` builds and runs cooker binary with `--mem 6G --vram 0` and `CARGO_MANIFEST_DIR`.
        self.heavy_trace.write_text("")
        self.trace.write_text("")
        done_tests = self.run_cli("--mode", "tests", "-p", "gemdota_cooker", "--log-dir", str(self.root / "t-logs"), **env)
        self.assertEqual(done_tests.returncode, 0, done_tests.stdout + done_tests.stderr)
        heavy_tests = self.heavy_trace.read_text().splitlines()
        cooker_dir = f"CARGO_MANIFEST_DIR={(TOOLS.parent / 'crates/gemdota_cooker').resolve()}"
        self.assertTrue(any("--mem 4G --vram 0 -- env -v cargo test" in line and "--lib --no-run" in line for line in heavy_tests))
        self.assertTrue(any(f"--mem 6G --vram 0 -- env -v {cooker_dir} {cooker_bin} --include-ignored" == line for line in heavy_tests))
        runs = [json.loads(line) for line in self.trace.read_text().splitlines()]
        self.assertEqual(runs, [{"bin": "cooker", "args": ["--include-ignored"], "no_browser": "1"}])

    def test_selective_exact_tests_batch_by_top_level_module_and_skip_open_red(self):
        binary = Path("/target/deps/scenarios-0123456789abcdef")
        all_tests = [
            "scenarios::hud::a",
            "scenarios::hud::b",
            "scenarios::hud::c",
            "scenarios::fx::one",
            "scenarios::fx::two",
            "scenarios::fx::red_broken",
            "scenarios::audio::play",
        ]
        # Partial exact selection across two modules spawns 2 batched units (NOT 4 separate processes!).
        exact = ["scenarios::hud::a", "scenarios::hud::c", "scenarios::fx::one", "scenarios::fx::two"]
        units = {u.key: u for u in run_scenarios.native_units_from_list(binary, all_tests, exact_tests=exact)}
        self.assertEqual(sorted(units), ["scenarios::fx::", "scenarios::hud::"])
        self.assertEqual(
            units["scenarios::hud::"].command,
            (str(binary), "--exact", "scenarios::hud::a", "scenarios::hud::c", "--include-ignored", "--test-threads=4"),
        )
        self.assertEqual(
            units["scenarios::fx::"].command,
            (str(binary), "--exact", "scenarios::fx::one", "scenarios::fx::two", "--include-ignored", "--test-threads=4"),
        )

        # Open RED skip omits the RED test in normal module runs while leaving clean modules untouched.
        normal = {
            u.key: u
            for u in run_scenarios.native_units_from_list(binary, all_tests, skip_tests=("scenarios::fx::red_broken",))
        }
        self.assertEqual(
            normal["scenarios::audio::"].command,
            (str(binary), "scenarios::audio::", "--include-ignored", "--test-threads=4"),
        )
        self.assertEqual(
            normal["scenarios::fx::"].command,
            (str(binary), "--exact", "scenarios::fx::one", "scenarios::fx::two", "--include-ignored", "--test-threads=4"),
        )

    def test_red_open_units_and_still_red_verification(self):
        binary = Path("/target/deps/scenarios-0123456789abcdef")
        all_tests = ["scenarios::fx::red_a", "scenarios::fx::red_b", "scenarios::fx::green"]
        open_rows = [
            red_ledger.RedEntry("RED-1", "OPEN", "fx", "crates/gemdota_e2e/tests/scenarios/fx.rs", "scenarios::fx::red_a", 2, "a"),
            red_ledger.RedEntry("RED-2", "OPEN", "fx", "crates/gemdota_e2e/tests/scenarios/fx.rs", "scenarios::fx::red_b", 5, "b"),
        ]
        units = run_scenarios.red_open_units_from_list(binary, all_tests, open_rows)
        self.assertEqual(len(units), 1)
        self.assertEqual(
            units[0].command,
            (str(binary), "--exact", "scenarios::fx::red_a", "scenarios::fx::red_b", "--ignored", "--test-threads=4"),
        )
        self.assertEqual((units[0].key, units[0].tests), ("scenarios::fx::", ("scenarios::fx::red_a", "scenarios::fx::red_b")))

        log = self.root / "red.log"
        log.write_text("test scenarios::fx::red_a ... FAILED\ntest scenarios::fx::red_b ... FAILED\n")
        self.assertIsNone(run_scenarios.still_red_problem(log, units[0].tests))

        log.write_text("test scenarios::fx::red_a ... ok\ntest scenarios::fx::red_b ... FAILED\n")
        problem = run_scenarios.still_red_problem(log, units[0].tests)
        self.assertIsNotNone(problem)
        self.assertIn("passed unexpectedly", problem)
        self.assertIn("scenarios::fx::red_a", problem)

    def test_cli_list_selection_for_showcase_hero_kind_area_and_red_open(self):
        for args in (
            ("--showcase", "--list-selection"),
            ("--hero", "axe", "--list-selection"),
            ("--kind", "building", "--list-selection"),
            ("--area", "hud", "--list-selection"),
            ("--red-open", "--list-selection"),
        ):
            with self.subTest(args=args):
                done = self.run_cli(*args)
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertIn("selection:", done.stdout)


    def test_a_selected_test_that_the_binary_does_not_have_is_refused_in_every_way_to_run_it(self):
        binary = Path("/target/deps/scenarios-0123456789abcdef")
        listed = ["scenarios::clock::ticks", "scenarios::hud::chromium::draws"]
        told = r"is missing 1 selected test\(s\): scenarios::clock::gone$"
        for build in (run_scenarios.native_units_from_list, run_scenarios.browser_units_from_list):
            with self.subTest(build.__name__), self.assertRaisesRegex(RuntimeError, told):
                build(binary, listed, exact_tests=[*listed, "scenarios::clock::gone"])
        wanted = gate_steps.Wanted("gemdota_e2e/test:scenarios", tests=("scenarios::clock::gone", "scenarios::clock::ticks"))
        with self.assertRaisesRegex(RuntimeError, told):
            run_scenarios.wanted_units(artifact_json("gemdota_e2e", "test", "scenarios", self.mock_bin), (wanted,), env=self.clean_env)
        # The mock has none of the showcase, and a run says so instead of passing with what is left.
        done = self.run_cli("--showcase", "--bin", str(self.mock_bin), "--no-heavy", "--log-dir", str(self.root / "logs"))
        self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
        count = len(scenario_index.load_showcase())
        self.assertRegex(done.stderr, rf"scenarios-{BUILD_HASH} is missing {count} selected test\(s\): (scenarios::\S+, ){{4}}scenarios::\S+ and {count - 5} more\n")
        self.assertEqual(self.trace.read_text(), "")

    def test_a_run_tells_how_many_tests_ran_and_fails_when_a_process_ran_fewer(self):
        arguments = ("--mode", "native", "--bin", str(self.mock_bin), "--no-heavy", "--log-dir", str(self.root / "logs"))
        scenes = "scenarios::clock::ticks;scenarios::clock::stops;scenarios::menu::opens"
        done = self.run_cli(*arguments, MOCK_SCENES=scenes)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("run-scenarios: running 2 native units with 3 tests (jobs=", done.stdout)
        self.assertRegex(done.stdout, r"run-scenarios: 3 tests in 2 units passed in \S+ s\n$")
        fewer = self.run_cli(*arguments, "clock", MOCK_SCENES=scenes, MOCK_LEAVES_OUT="1")
        self.assertEqual(fewer.returncode, 1, fewer.stdout + fewer.stderr)
        self.assertIn("FAIL    scenarios::clock:: after", fewer.stdout)
        self.assertIn("(ran 1 of its 2 tests;", fewer.stdout)
        silent = self.root / "silent.log"
        silent.write_text("running 1 test\n")
        self.assertEqual(run_scenarios.shortfall(run_scenarios.Unit("u", (), "1G", tests=("a",)), silent), "ran 0 of its 1 test")
        silent.write_text("test result: ok. 9 passed; 0 failed; 0 ignored\ntest result: ok. 1 passed; 0 failed; 0 ignored\n")
        self.assertIsNone(run_scenarios.shortfall(run_scenarios.Unit("u", (), "1G", tests=("a",)), silent), "a test may start a test binary as well")

    def test_the_index_and_the_binary_have_to_know_the_same_tests(self):
        root = self.root / "checkout"
        source = root / "crates/gemdota_e2e/tests/scenarios.rs"
        source.parent.mkdir(parents=True)
        source.write_text("mod scenarios { mod clock { #[test] fn ticks() {}\n#[cfg(windows)] #[test] fn elsewhere() {} } }\n")
        listed = "scenarios::clock::ticks;scenarios::clock::made_by_a_macro"
        with self.assertRaisesRegex(RuntimeError, rf"^tools/scenario_index\.py does not match scenarios-{BUILD_HASH}: 1 test only in the sources: "
                                                  r"scenarios::clock::elsewhere; 1 test only in the binary: scenarios::clock::made_by_a_macro$"):
            run_scenarios.native_units(self.mock_bin, root=root, env=self.clean_env | {"MOCK_SCENES": listed})
        source.write_text("mod scenarios { mod clock { #[test] fn ticks() {} } }\n")
        units = run_scenarios.native_units(self.mock_bin, root=root, env=self.clean_env | {"MOCK_SCENES": "scenarios::clock::ticks"})
        self.assertEqual([unit.tests for unit in units], [("scenarios::clock::ticks",)])

    def test_a_name_that_selects_nothing_is_refused_before_anything_runs(self):
        for arguments, told in (
            (("--hero", "notahero"), "run-scenarios: unknown hero 'notahero'"), (("--hero", "notahero", "--area", "hud"), "run-scenarios: unknown hero 'notahero'"),
            (("--hero", ""), "run-scenarios: unknown hero ''"), (("--kind", "axe"), "run-scenarios: unknown entity kind 'axe'"), (("--area", "axe"), "run-scenarios: unknown area 'axe'"),
        ):
            for how in (("--list-selection",), ("--dry-run",), ("--bin", str(self.mock_bin), "--log-dir", str(self.root / "logs"))):
                with self.subTest(arguments=arguments, how=how[0]):
                    done = self.run_cli(*arguments, *how, "--no-heavy")
                    self.assertEqual(done.returncode, 2, done.stdout + done.stderr)
                    self.assertIn(told, done.stderr)

    def test_a_showcase_with_a_row_that_cannot_run_is_refused(self):
        table = self.root / "tools/scenario_showcase.tsv"
        table.parent.mkdir()
        table.write_text("test_path\tcategory\tnotes\nscenarios::clock::gone\treplay\tClock\n")
        with self.assertRaisesRegex(run_scenarios.Refusal, r"run-scenarios: \S+:2: stale or missing scenario test scenarios::clock::gone"):
            run_scenarios.resolve_exact_selection(run_scenarios.parse_args(["--showcase"]), root=self.root)


class RedOpen(MockedCli):
    """`--red-open`: every OPEN row is shown to fail still, or the run fails."""

    NATIVE = red_ledger.RedEntry("RED-1", "OPEN", "replay", "crates/gemdota_e2e/tests/scenarios/clock.rs", "scenarios::clock::ticks", 2, "x")
    BROWSER = red_ledger.RedEntry("RED-2", "OPEN", "hud", "crates/gemdota_e2e/tests/scenarios/hud.rs", "scenarios::hud::chromium::draws", 2, "x")
    CRATE = red_ledger.RedEntry("RED-3", "OPEN", "cooker", "crates/gemdota_cooker/src/pack.rs", "pack::cooks", 2, "x")

    def setUp(self):
        super().setUp()
        _, self.found = self.fake_cargo()

    def red(self, *arguments: str, rows: tuple[red_ledger.RedEntry, ...] = (NATIVE, BROWSER, CRATE), **env: str) -> tuple[int, str]:
        """The status and the output of a run with these OPEN rows."""
        told = io.StringIO()
        with mock.patch.object(red_ledger, "open_entries", return_value=list(rows)), mock.patch.dict(os.environ, self.clean_env | self.found | env, clear=True), \
                contextlib.redirect_stdout(told), contextlib.redirect_stderr(told):
            status = run_scenarios.main(["--red-open", "--log-dir", str(self.root / "red-logs"), *arguments])
        return status, told.getvalue()

    def ran(self) -> list[tuple[list[str], str | None]]:
        return sorted((row["args"], row["no_browser"]) for row in map(json.loads, self.trace.read_text().splitlines()))

    def test_every_open_row_is_run_where_its_test_is_and_only_a_browser_test_may_start_one(self):
        status, told = self.red()
        self.assertEqual(status, 0, told)
        self.assertEqual(self.ran(), [
            (["--exact", "pack::cooks", "--ignored", "--test-threads=1"], "1"),
            (["--exact", "scenarios::clock::ticks", "--ignored", "--test-threads=1"], "1"),
            (["--exact", "scenarios::hud::chromium::draws", "--ignored", "--test-threads=1"], None),
        ])
        self.assertIn("  ok      capture-build ", told)
        self.assertRegex(told, r"run-scenarios: 3 tests in 3 units still red as the ledger says in \S+ s\n$")

    def test_a_row_that_matches_no_test_fails_the_run_before_it_starts(self):
        for gone in (red_ledger.RedEntry("RED-7", "OPEN", "hud", self.NATIVE.path, "scenarios::clock::gone", 2, "x"),
                     red_ledger.RedEntry("RED-7", "OPEN", "cooker", self.CRATE.path, "pack::gone", 2, "x")):
            for rows in ((gone,), (self.NATIVE, self.CRATE, gone)):
                with self.subTest(test=gone.test, rows=len(rows)):
                    status, told = self.red(rows=rows)
                    self.assertEqual(status, 1, told)
                    self.assertIn(f"run-scenarios: no test binary has the test of 1 OPEN row: RED-7 ({gone.test})\n", told)
                    self.assertEqual(self.ran(), [])

    def test_a_test_that_passes_again_fails_the_run(self):
        status, told = self.red(rows=(self.NATIVE,), MOCK_MENDED=self.NATIVE.test)
        self.assertEqual(status, 1, told)
        self.assertIn("OPEN RED test(s) passed unexpectedly (close in tools/red_ledger.tsv): scenarios::clock::ticks", told)

    def test_a_harvest_runs_every_row_and_writes_the_ids_of_those_that_pass(self):
        closable = self.root / "closable.txt"
        status, told = self.red("--write-closable", str(closable), MOCK_MENDED=self.NATIVE.test)
        self.assertEqual((status, closable.read_text(encoding="utf-8")), (0, "RED-1\n"), told)
        self.assertIn("run-scenarios: 1 of 3 OPEN rows pass, told in ", told)
        self.assertEqual(len(self.ran()), 3)
        status, told = self.red("--write-closable", str(closable))
        self.assertEqual((status, closable.read_text(encoding="utf-8")), (0, ""), told)
        empty = self.root / "nested/empty.txt"
        status, told = self.red("--write-closable", str(empty), rows=())
        self.assertEqual((status, empty.read_text(encoding="utf-8")), (0, ""), told)

    def test_a_harvest_still_fails_on_a_row_that_tells_no_result(self):
        status, told = self.red("--write-closable", str(self.root / "closable.txt"), rows=(self.NATIVE,), MOCK_SILENT=self.NATIVE.test)
        self.assertEqual(status, 1, told)
        self.assertIn("reported no result: scenarios::clock::ticks", told)

    def test_a_harvest_clears_stale_closable_file_at_start_but_dry_run_does_not(self):
        closable = self.root / "stale-closable.txt"
        closable.write_text("STALE-1\n", encoding="utf-8")
        status, told = self.red("--dry-run", "--write-closable", str(closable), rows=(self.NATIVE,))
        self.assertEqual(status, 0, told)
        self.assertEqual(closable.read_text(encoding="utf-8"), "STALE-1\n")

        gone = red_ledger.RedEntry("RED-7", "OPEN", "hud", self.NATIVE.path, "scenarios::clock::gone", 2, "x")
        status, told = self.red("--write-closable", str(closable), rows=(gone,))
        self.assertEqual(status, 1, told)
        self.assertEqual(closable.read_text(encoding="utf-8"), "")

    def test_write_closable_requires_red_open(self):
        done = self.run_cli("--write-closable", str(self.root / "out.txt"))
        self.assertEqual(done.returncode, 2)
        self.assertIn("only with --red-open", done.stderr)

    def test_rows_that_a_mode_or_a_filter_leaves_out_are_told(self):
        for arguments, ran, left in ((("--mode", "native"), "RED-1", "2 OPEN rows: RED-2, RED-3"), (("--mode", "tests"), "RED-3", "2 OPEN rows: RED-1, RED-2"),
                                     (("--mode", "all"), "RED-1", "1 OPEN row: RED-3"), (("clock",), "RED-1", "2 OPEN rows: RED-2, RED-3")):
            with self.subTest(arguments):
                status, told = self.red(*arguments, "--list-selection")
                self.assertEqual(status, 0, told)
                self.assertIn(f"{ran}\t", told)
                self.assertIn(f"run-scenarios: --mode or a filter leaves out {left}\n", told)
        status, told = self.red("nothing_of_this_name")
        self.assertEqual((status, "no OPEN row of tools/red_ledger.tsv is left to run" in told), (1, True), told)
        self.assertEqual(self.ran(), [])

    def test_a_test_that_needs_a_browser_outside_of_the_scenarios_is_refused(self):
        """Without one it would fail for that, and count as still red."""
        row = red_ledger.RedEntry("RED-9", "OPEN", "render", "crates/gemdota_testkit/src/capture/chromium_tests.rs", "capture::chromium::opens", 2, "x")
        status, told = self.red(rows=(row,))
        self.assertEqual(status, 1, told)
        self.assertIn("--red-open starts a browser for scenarios alone: RED-9", told)

    def test_a_dry_run_names_every_build_and_row_and_an_empty_ledger_passes(self):
        status, told = self.red("--dry-run")
        self.assertEqual(status, 0, told)
        self.assertEqual(told.count("would build: "), 2, told)
        self.assertIn("would run:   RED-3 gemdota_cooker pack::cooks\n", told)
        status, told = self.red("--dry-run", "--bin", str(self.mock_bin))
        self.assertIn("run-scenarios: dry run of 2 red-open units\n", told)
        self.assertEqual(self.ran(), [])
        self.assertEqual(self.red(rows=()), (0, "run-scenarios: no OPEN red ledger tests\n"))


if __name__ == "__main__":
    unittest.main()
