#!/usr/bin/env python3
"""Deterministic unit and integration tests for `tools/run_scenarios.py` (no Rust compilation, no wall-clock sleeps)."""
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
import gate_steps
import run_scenarios

BUILD_HASH = "0123456789abcdef"


def artifact_json(crate: str, kind: str, name: str, executable: Path, *, test: bool = True, package_id: str | None = None) -> str:
    pid = package_id or f"path+file:///repo/crates/{crate}#0.1.0"
    return json.dumps({
        "reason": "compiler-artifact",
        "package_id": pid,
        "manifest_path": f"/repo/crates/{crate}/Cargo.toml",
        "target": {"name": name, "kind": [kind]},
        "profile": {"test": test},
        "executable": str(executable),
    })


class ArtifactParsing(unittest.TestCase):
    def test_parse_test_binaries_filters_non_test_artifacts_and_noise(self):
        output = "\n".join([
            "heavy: queued (#1): ram: 2G short",
            "executing: cargo",
            "warning: unused variable",
            "{not valid json",
            # Non-test production binary (`profile.test == False`) must never be executed as a test harness.
            artifact_json("gemdota2_native", "bin", "gemdota2_native", Path("/target/test-release/gemdota2_native"), test=False),
            # Example / bench / custom-build targets are excluded.
            artifact_json("gemdota2_audio", "example", "probe_media", Path("/target/examples/probe_media"), test=True),
            artifact_json("gemdota2_audio", "bench", "mix", Path("/target/deps/mix-1"), test=True),
            # Valid test binaries (including `package_id` with explicit `@version` and duplicate re-emitted entry).
            artifact_json("gemdota2_native", "bin", "gemdota2_native", Path("/target/deps/gemdota2_native-old"), test=True),
            artifact_json("gemdota2_native", "bin", "gemdota2_native", Path("/target/deps/gemdota2_native-new"), test=True),
            artifact_json("gemdota2_web", "cdylib", "gemdota2_web", Path("/target/deps/gemdota2_web-1"), test=True,
                          package_id="path+file:///repo/crates/web_dir#gemdota2_web@0.1.0"),
            artifact_json("gemdota2_e2e", "test", "scenarios", Path("/target/deps/scenarios-1"), test=True),
            artifact_json("gemdota2_ui", "test", "ui", Path("/target/deps/ui-1"), test=True),
        ])
        binaries = run_scenarios.parse_test_binaries(output, exclude_targets=("scenarios",))
        self.assertEqual(
            [(b.crate, b.target_kind, b.target_name, str(b.path)) for b in binaries],
            [
                ("gemdota2_native", "bin", "gemdota2_native", "/target/deps/gemdota2_native-new"),
                ("gemdota2_ui", "test", "ui", "/target/deps/ui-1"),
                ("gemdota2_web", "lib", "gemdota2_web", "/target/deps/gemdota2_web-1"),
            ],
        )
        only_ui = run_scenarios.parse_test_binaries(output, crates={"gemdota2_ui"}, exclude_targets=("scenarios",))
        self.assertEqual([b.key for b in only_ui], ["gemdota2_ui/test:ui"])

    def test_parse_scenarios_binary_extracts_path_and_fails_loudly_when_missing(self):
        output = "\n".join([
            "heavy: ignored RUSTFLAGS",
            artifact_json("gemdota2_ui", "test", "ui", Path("/target/deps/ui-1")),
            artifact_json("gemdota2_e2e", "test", "scenarios", Path("/target/deps/scenarios-abc")),
        ])
        self.assertEqual(run_scenarios.parse_scenarios_binary(output), Path("/target/deps/scenarios-abc"))
        with self.assertRaisesRegex(RuntimeError, "no compiled `scenarios` test binary"):
            run_scenarios.parse_scenarios_binary("executing: cargo\n")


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
        # Pure-native modules (including `scenarios::menu::` whose name prefixes `menu_screens`) must NOT mention `chromium`.
        for pure in ("scenarios::clock::", "scenarios::menu::"):
            self.assertEqual(units[pure].command, (str(binary), pure, "--include-ignored", "--test-threads=4"))
            self.assertNotIn("chromium", " ".join(units[pure].command))
            self.assertEqual((units[pure].memory, units[pure].gpu_memory), ("4G", None))
        # Mixed modules DO skip `::chromium::`.
        for mixed in ("scenarios::menu_screens::", "scenarios::combat_feel::"):
            self.assertEqual(units[mixed].command, (str(binary), mixed, "--include-ignored", "--skip", "::chromium::", "--test-threads=4"))
        # Standalone tests run individually with `--exact`.
        for single in ("scenarios::standalone_fn", "root_test"):
            self.assertEqual(units[single].command, (str(binary), "--exact", single, "--include-ignored", "--test-threads=1"))
            self.assertNotIn("chromium", " ".join(units[single].command))
        # Whole-module filter keeps the module group; narrow test filter runs only matching `--exact` test(s).
        by_module = run_scenarios.native_units_from_list(binary, tests, filters=("clock",))
        self.assertEqual([(u.key, u.command) for u in by_module], [
            ("scenarios::clock::", (str(binary), "scenarios::clock::", "--include-ignored", "--test-threads=4")),
        ])
        by_test = run_scenarios.native_units_from_list(binary, tests, filters=("advances",))
        self.assertEqual([(u.key, u.command) for u in by_test], [
            ("scenarios::clock::advances", (str(binary), "--exact", "scenarios::clock::advances", "--include-ignored", "--test-threads=1")),
        ])

    def test_crate_test_units_skip_only_present_exclusions_and_set_cooker_resources(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def make_bin(name: str, listed: list[str]) -> Path:
                path = root / f"{name}-{BUILD_HASH}"
                body = "\n".join(f"echo '{line}: test'" for line in listed)
                path.write_text(f"#!/bin/sh\n{body}\necho '{len(listed)} tests, 0 benchmarks'\n")
                path.chmod(0o755)
                return path

            cooker = make_bin("gemdota2_cooker", ["pack::cooks"])
            ui = make_bin("ui", ["hud::draws"])
            testkit = make_bin("gemdota2_testkit", ["capture::local", "capture::chromium::opens"])
            audio = make_bin("audio", ["mix::plays", gate_steps.SOUND_COST])
            empty_bin = make_bin("gemdota2_native_bin", [])
            chromium_only = make_bin("only_web", ["page::chromium::boots"])

            build_out = "\n".join([
                artifact_json("gemdota2_cooker", "lib", "gemdota2_cooker", cooker),
                artifact_json("gemdota2_ui", "test", "ui", ui),
                artifact_json("gemdota2_testkit", "lib", "gemdota2_testkit", testkit),
                artifact_json("gemdota2_audio", "test", "audio", audio),
                artifact_json("gemdota2_native", "bin", "gemdota2_native", empty_bin),
                artifact_json("gemdota2_web", "lib", "gemdota2_web", chromium_only),
                # Extra crate from Cargo feature unification must be ignored when not in `crates`.
                artifact_json("gemdota2_e2e", "lib", "gemdota2_e2e", ui),
            ])
            crates = ("gemdota2_cooker", "gemdota2_ui", "gemdota2_testkit", "gemdota2_audio", "gemdota2_native", "gemdota2_web")
            units = {u.key: u for u in run_scenarios.crate_test_units(build_out, crates=crates, root=root)}
            # Empty bin and chromium-only binary are not launched.
            self.assertEqual(sorted(units), [
                "gemdota2_audio/test:audio",
                "gemdota2_cooker/lib:gemdota2_cooker",
                "gemdota2_testkit/lib:gemdota2_testkit",
                "gemdota2_ui/test:ui",
            ])
            self.assertEqual(units["gemdota2_cooker/lib:gemdota2_cooker"].command, (str(cooker), "--include-ignored"))
            self.assertEqual((units["gemdota2_cooker/lib:gemdota2_cooker"].memory, units["gemdota2_cooker/lib:gemdota2_cooker"].gpu_memory), ("6G", "0"))
            self.assertEqual(units["gemdota2_ui/test:ui"].command, (str(ui), "--include-ignored"))
            self.assertEqual((units["gemdota2_ui/test:ui"].memory, units["gemdota2_ui/test:ui"].gpu_memory), ("2G", None))
            self.assertEqual(units["gemdota2_testkit/lib:gemdota2_testkit"].command, (str(testkit), "--include-ignored", "--skip", "::chromium::"))
            self.assertEqual(units["gemdota2_audio/test:audio"].command, (str(audio), "--include-ignored", "--skip", gate_steps.SOUND_COST))

            with self.assertRaisesRegex(RuntimeError, "no compiled test binaries found for missing_crate"):
                run_scenarios.crate_test_units(build_out, crates=("missing_crate",), root=root)


class GovernorAndCapturePkg(unittest.TestCase):
    def test_governed_command_and_default_jobs_respect_heavy_active(self):
        gov = Path("/opt/heavy.py")
        cmd = ("/target/scenarios-1", "--exact", "scenarios::a::chromium::b", "--test-threads=1", "--include-ignored")
        self.assertEqual(
            run_scenarios.governed_command(cmd, governor=gov, memory="5G", gpu_memory="4G", env={}),
            ["/opt/heavy.py", "--mem", "5G", "--vram", "4G", "--", "env", "-v", *cmd],
        )
        self.assertEqual(
            run_scenarios.governed_command(cmd, governor=gov, memory="4G", gpu_memory=None, env={}),
            ["/opt/heavy.py", "--mem", "4G", "--", "env", "-v", *cmd],
        )
        self.assertEqual(run_scenarios.governed_command(cmd, governor=gov, memory="5G", gpu_memory="4G", env={"HEAVY_ACTIVE": "1"}), list(cmd))
        self.assertEqual(run_scenarios.governed_command(cmd, governor=None, memory="5G", gpu_memory="4G", env={}), list(cmd))
        self.assertEqual(run_scenarios.default_jobs("browser", gov, {}), 4)
        self.assertEqual(run_scenarios.default_jobs("browser", gov, {"HEAVY_ACTIVE": "1"}), 2)
        self.assertEqual(run_scenarios.default_jobs("browser", None, {}), 2)
        self.assertEqual(run_scenarios.default_jobs("native", gov, {}), 6)
        self.assertEqual(run_scenarios.default_jobs("native", None, {}), 3)
        self.assertEqual(run_scenarios.default_jobs("tests", gov, {}), 6)
        self.assertEqual(run_scenarios.default_jobs("tests", None, {}), 4)

    def test_ensure_capture_pkg_runs_wasm_bindgen_once_only_when_needed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wasm = root / "target/wasm32-unknown-unknown/test-release/gemdota2_web.wasm"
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
                "(out / 'gemdota2_web.js').write_text('export default 1;')\n"
                "bg = out / 'gemdota2_web_bg.wasm'\n"
                "bg.write_bytes(b'wasm')\n"
                "os.utime(bg, (2000, 2000))\n"
                f"with open({str(trace)!r}, 'a') as f: f.write(' '.join(sys.argv[1:]) + '\\n')\n"
            )
            bindgen.chmod(0o755)
            env = {"PATH": f"{bindgen.parent}{os.pathsep}{os.environ['PATH']}"}
            self.assertIsNone(run_scenarios.ensure_capture_pkg(root, env))
            self.assertEqual(len(trace.read_text().splitlines()), 1)
            # Second call is a no-op because web-pkg-capture is already newer than gemdota2_web.wasm.
            self.assertIsNone(run_scenarios.ensure_capture_pkg(root, env))
            self.assertEqual(len(trace.read_text().splitlines()), 1)
            # Updating gemdota2_web.wasm triggers a refresh.
            os.utime(wasm, (3000, 3000))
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
        )
        script.chmod(0o755)
        scenes = ["scenarios::a::chromium::one", "scenarios::b::chromium::two", "scenarios::c::chromium::three"]
        units = run_scenarios.browser_units_from_list(script, scenes)
        passed: set[str] = set()
        base_env = dict(os.environ) | gate_steps.FREED_IS_GIVEN_BACK

        # First run with jobs=1: scene 1 passes and is cached; scene 2 fails; scene 3 never runs.
        res1 = run_scenarios.run_units(
            units, self.root / "logs1", env=base_env | {"FAIL_SCENE": scenes[1]}, cwd=self.root,
            mode="browser", jobs=1, is_passed=lambda u: u.key in passed,
            on_pass=lambda u, *_rest: passed.add(u.key),
        )
        self.assertIsNotNone(res1.failure)
        self.assertEqual(res1.failure.unit, scenes[1])
        self.assertEqual(res1.ran, (scenes[0],))
        self.assertEqual(passed, {scenes[0]})

        # Rerun without failure: scene 1 is skipped from cache, scenes 2 & 3 run in distinct OS processes.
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

    def test_fail_fast_cancels_remaining_units_and_reaps_sibling_process_groups(self):
        started = self.root / "started"
        alive = self.root / "alive"
        third_marker = self.root / "third-ran"
        os.mkfifo(started)
        os.mkfifo(alive)

        # Unit 1 spawns a grandchild that ignores SIGTERM and holds `alive` open; Unit 2 waits for Unit 1 to start then fails.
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

        # Open read end of `alive` non-blocking so sleeper's `exec 5>` does not block before starting.
        alive_fd = os.open(alive, os.O_RDONLY | os.O_NONBLOCK)
        self.addCleanup(os.close, alive_fd)

        units = [
            run_scenarios.Unit("unit-sleeper", (str(sleeper),), "1G"),
            run_scenarios.Unit("unit-failer", (str(failer),), "1G"),
            run_scenarios.Unit("unit-never", (str(never),), "1G"),
        ]
        # `stop_seconds=0` immediately escalates to SIGKILL on the SIGTERM-ignoring grandchild after SIGTERM.
        result = run_scenarios.run_units(
            units, self.root / "logs", env=dict(os.environ), cwd=self.root,
            jobs=2, stop_seconds=0,
        )
        self.assertIsNotNone(result.failure)
        self.assertEqual(result.failure.unit, "unit-failer")
        self.assertFalse(third_marker.exists(), "queued unit must not start after fail-fast")
        # Wait for EOF on `alive`: returns only once every process (including the SIGTERM-ignoring grandchild) has exited.
        os.set_blocking(alive_fd, True)
        self.assertEqual(select.select([alive_fd], [], [], 600)[0], [alive_fd])
        self.assertEqual(os.read(alive_fd, 64), b"", "sibling process group outlived fail-fast teardown")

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


class StandaloneCli(unittest.TestCase):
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
            "scenes = [\n"
            "    'scenarios::clock::ticks',\n"
            "    'scenarios::menu_screens::title',\n"
            "    'scenarios::menu_screens::chromium::title',\n"
            "    'scenarios::hud::chromium::draws',\n"
            "]\n"
            "if '--list' in args:\n"
            "    filt = [a for a in args if not a.startswith('-')]\n"
            "    for s in scenes:\n"
            "        if not filt or any(p in s for p in filt):\n"
            "            print(f'{s}: test')\n"
            "    sys.exit(0)\n"
            f"with open({str(self.trace)!r}, 'a') as f:\n"
            "    f.write(json.dumps({'args': args, 'no_browser': os.environ.get('GEMDOTA_NO_BROWSER'), 'mmap': os.environ.get('MALLOC_MMAP_THRESHOLD_')}) + '\\n')\n"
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
        self.clean_env = {k: v for k, v in os.environ.items() if not k.startswith(("HEAVY", "GEMDOTA"))}

    def run_cli(self, *args: str, **extra_env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-B", str(TOOLS / "run_scenarios.py"), *args],
            env=self.clean_env | extra_env, capture_output=True, text=True, timeout=600,
        )

    def test_dry_run_with_bin_prints_per_unit_commands_and_runs_nothing(self):
        done = self.run_cli("--mode", "all", "--bin", str(self.mock_bin), "--dry-run", HEAVY=str(self.fake_heavy))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.trace.read_text(), "")
        self.assertEqual(self.heavy_trace.read_text(), "")
        self.assertIn(f"{self.fake_heavy} --mem 4G -- env -v {self.mock_bin} scenarios::clock:: --include-ignored --test-threads=4", done.stdout)
        self.assertIn(f"{self.fake_heavy} --mem 4G -- env -v {self.mock_bin} scenarios::menu_screens:: --include-ignored --skip ::chromium:: --test-threads=4", done.stdout)
        self.assertIn(f"{self.fake_heavy} --mem 5G --vram 4G -- env -v {self.mock_bin} --exact scenarios::hud::chromium::draws --test-threads=1 --include-ignored", done.stdout)

    def test_dry_run_without_bin_never_compiles(self):
        for mode in ("all", "browser", "native", "tests"):
            with self.subTest(mode=mode):
                done = self.run_cli("--mode", mode, "--dry-run", "--no-heavy")
                self.assertEqual(done.returncode, 0, done.stderr)
                self.assertIn("would build:", done.stdout)

    def test_cli_runs_governed_per_unit_and_skips_heavy_when_active_or_disabled(self):
        done = self.run_cli(
            "--mode", "all", "--bin", str(self.mock_bin), "--log-dir", str(self.root / "logs"),
            "menu_screens", HEAVY=str(self.fake_heavy),
        )
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        heavy_lines = sorted(self.heavy_trace.read_text().splitlines())
        self.assertEqual(heavy_lines, [
            f"--mem 4G -- env -v {self.mock_bin} scenarios::menu_screens:: --include-ignored --skip ::chromium:: --test-threads=4",
            f"--mem 5G --vram 4G -- env -v {self.mock_bin} --exact scenarios::menu_screens::chromium::title --test-threads=1 --include-ignored",
        ])
        runs = [json.loads(line) for line in self.trace.read_text().splitlines()]
        by_mode = {("browser" if "--exact" in r["args"] else "native"): r for r in runs}
        self.assertEqual(by_mode["native"]["no_browser"], "1")
        self.assertIsNone(by_mode["browser"]["no_browser"])
        self.assertEqual(by_mode["browser"]["mmap"], gate_steps.FREED_IS_GIVEN_BACK["MALLOC_MMAP_THRESHOLD_"])

        # When HEAVY_ACTIVE=1 or --no-heavy, heavy.py is never invoked.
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

    def test_cli_builds_via_cargo_json_for_browser_and_tests_modes(self):
        bin_dir = self.root / "fake-bin"
        bin_dir.mkdir()
        cooker_bin = self.root / f"gemdota2_cooker-{BUILD_HASH}"
        cooker_bin.write_text(
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "if '--list' in sys.argv:\n"
            "    print('pack::cooks: test')\n"
            "    sys.exit(0)\n"
            f"with open({str(self.trace)!r}, 'a') as f:\n"
            "    f.write(json.dumps({'bin': 'cooker', 'args': sys.argv[1:], 'no_browser': os.environ.get('GEMDOTA_NO_BROWSER')}) + '\\n')\n"
        )
        cooker_bin.chmod(0o755)
        fake_cargo = bin_dir / "cargo"
        fake_cargo.write_text(
            "#!/usr/bin/env python3\n"
            "import json, sys\n"
            "args = sys.argv[1:]\n"
            "if args[:1] == ['metadata']:\n"
            "    print(json.dumps({'packages': [{'name': 'gemdota2_cooker', 'manifest_path': "
            f"{str((TOOLS.parent / 'crates/gemdota2_cooker/Cargo.toml').resolve())!r}, "
            "'targets': [{'kind': ['lib'], 'doctest': True, 'name': 'gemdota2_cooker'}], 'dependencies': []}]}))\n"
            "    sys.exit(0)\n"
            "if '--test' in args and 'scenarios' in args:\n"
            "    print(json.dumps({'reason': 'compiler-artifact', 'package_id': 'path+file:///repo/crates/gemdota2_e2e#0.1.0', "
            "'manifest_path': '/repo/crates/gemdota2_e2e/Cargo.toml', 'target': {'name': 'scenarios', 'kind': ['test']}, "
            f"'profile': {{'test': True}}, 'executable': {str(self.mock_bin)!r}}}))\n"
            "    sys.exit(0)\n"
            "print(json.dumps({'reason': 'compiler-artifact', 'package_id': 'path+file:///repo/crates/gemdota2_cooker#0.1.0', "
            "'manifest_path': '/repo/crates/gemdota2_cooker/Cargo.toml', 'target': {'name': 'gemdota2_cooker', 'kind': ['lib']}, "
            f"'profile': {{'test': True}}, 'executable': {str(cooker_bin)!r}}}))\n"
        )
        fake_cargo.chmod(0o755)
        env = {"PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}", "HEAVY": str(self.fake_heavy)}

        done_browser = self.run_cli("--mode", "browser", "--log-dir", str(self.root / "b-logs"), "hud", **env)
        self.assertEqual(done_browser.returncode, 0, done_browser.stdout + done_browser.stderr)
        heavy_browser = self.heavy_trace.read_text().splitlines()
        self.assertTrue(any("--mem 4G --vram 0 -- env -v cargo test" in line and "--test scenarios --no-run" in line for line in heavy_browser))
        self.assertTrue(any("--mem 5G --vram 4G -- env -v" in line and "scenarios::hud::chromium::draws" in line for line in heavy_browser))

        self.heavy_trace.write_text("")
        self.trace.write_text("")
        done_tests = self.run_cli("--mode", "tests", "-p", "gemdota2_cooker", "--log-dir", str(self.root / "t-logs"), **env)
        self.assertEqual(done_tests.returncode, 0, done_tests.stdout + done_tests.stderr)
        heavy_tests = self.heavy_trace.read_text().splitlines()
        self.assertTrue(any("--mem 4G --vram 0 -- env -v cargo test" in line and "--lib --no-run" in line for line in heavy_tests))
        self.assertTrue(any(f"--mem 6G --vram 0 -- env -v {cooker_bin} --include-ignored" == line for line in heavy_tests))
        runs = [json.loads(line) for line in self.trace.read_text().splitlines()]
        self.assertEqual(runs, [{"bin": "cooker", "args": ["--include-ignored"], "no_browser": "1"}])


if __name__ == "__main__":
    unittest.main()
