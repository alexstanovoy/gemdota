#!/usr/bin/env python3
"""Where the browsers of the tools keep their profiles, and that they end with the tool. A script stands in for Chromium."""
import contextlib
import fcntl
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_transitions
import browser

NOBODY = 2**32 - 1  # Linux gives out no number above 2^22
MOUNTS = """\
1 0 8:1 / / rw - ext4 /dev/sda rw
2 1 0:5 / /tmp rw shared:3 - tmpfs tmpfs rw
3 2 8:2 / /tmp/my\\040disk rw - xfs /dev/sdb rw
4 3 0:6 / /tmp/my\\040disk/fast rw - ramfs none rw
"""
# Writes a line to a named pipe and holds it open. Whoever reads the pipe finds its end once no process of the browser is left.
STAND_IN = """#!/bin/sh
exec 5>"$ALIVE"
{child}
echo "$@" >&5
echo temporary > "$TMPDIR/left"
{wait}
"""
TOOL = """
import sys, time
sys.path.insert(0, sys.argv[1])
import browser
with browser.profile("killed") as directory, browser.Browser(directory, "about:blank"):
    print(directory, flush=True)
    time.sleep(600)
"""


class Profiles(unittest.TestCase):
    def setUp(self):
        target = browser.ROOT / "target"  # not the default place, which may be memory: no profile goes there
        target.mkdir(exist_ok=True)
        scratch = tempfile.TemporaryDirectory(dir=target)
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.root = self.scratch / "profiles"
        environment = mock.patch.dict(os.environ, {"GEMDOTA_WEB_PROFILE_DIR": str(self.root)})
        environment.start()
        self.addCleanup(environment.stop)

    def test_the_nearest_mount_tells_the_filesystem(self):
        for path, expected in (("/srv/me", "ext4"), ("/tmp/x", "tmpfs"), ("/tmpfiles", "ext4"), ("/tmp/my disk/x", "xfs"),
                               ("/tmp/my disk/fast/x", "ramfs")):
            with self.subTest(path):
                self.assertEqual(browser.filesystem(Path(path), MOUNTS), expected)

    def places(self, in_memory: set[str], **environment: str) -> Path:
        def filesystem(path: Path) -> str:
            return "tmpfs" if any(path.is_relative_to(place) for place in in_memory) else "ext4"

        with (mock.patch.object(browser, "filesystem", filesystem), mock.patch.object(browser, "ROOT", Path("/checkout")),
              mock.patch.dict(os.environ, {"HOME": "/srv/me", **environment}, clear=True)):
            return browser.profile_root()

    def test_profiles_go_to_the_first_place_that_is_a_disk(self):
        named = {"GEMDOTA_WEB_PROFILE_DIR": "/disk/profiles", "CARGO_TARGET_DIR": "/fast/target", "XDG_CACHE_HOME": "/cache"}
        self.assertEqual(self.places(set(), **named), Path("/disk/profiles"))
        del named["GEMDOTA_WEB_PROFILE_DIR"]
        self.assertEqual(self.places(set(), **named), Path("/fast/target/web-profiles"))
        self.assertEqual(self.places({"/fast"}, **named), Path("/checkout/target/web-profiles"))
        self.assertEqual(self.places({"/fast", "/checkout"}, **named), Path("/cache/gemdota2/web-profiles"))
        self.assertEqual(self.places({"/checkout"}), Path("/srv/me/.cache/gemdota2/web-profiles"))

    def test_profiles_never_go_to_memory(self):
        with self.assertRaisesRegex(SystemExit, "/tmp/x is no disk"):
            self.places({"/tmp"}, GEMDOTA_WEB_PROFILE_DIR="/tmp/x")
        with self.assertRaisesRegex(SystemExit, "would take memory: /checkout/target/web-profiles, /srv/me/.cache"):
            self.places({"/"})

    def test_only_profiles_of_dead_tools_that_nobody_holds_are_swept(self):
        names = {"dead": f"web_pid_{NOBODY}_1", "held": f"web_pid_{NOBODY}_2", "alive": f"web_pid_{os.getpid()}_900", "other": "mine"}
        paths = {what: self.root / name for what, name in names.items()}
        for path in paths.values():
            (path / "Default").mkdir(parents=True)
        held = browser.lease(paths["held"])
        with browser.profile("web") as made:
            self.assertEqual({what for what, path in paths.items() if path.exists()}, {"held", "alive", "other"})
            self.assertEqual(list(made.iterdir()), [])
        self.assertFalse(made.exists())
        os.close(held)
        browser.sweep(self.root)
        self.assertFalse(paths["held"].exists())

    def test_a_profile_is_gone_after_a_failure_too(self):
        with self.assertRaises(KeyError), browser.profile("web") as made:
            (made / "file").write_text("data")
            raise KeyError
        self.assertFalse(made.exists())

    def test_a_profile_goes_even_while_a_dying_browser_still_writes_to_it(self):
        with browser.profile("web") as made:
            def write() -> None:
                with contextlib.suppress(FileNotFoundError):
                    for number in range(500):
                        (made / f"{number}").touch()

            writer = threading.Thread(target=write)
            writer.start()
        self.assertFalse(made.exists())
        writer.join()
        self.assertFalse(made.exists())

    def stand_in(self, child: str, wait: str) -> Path:
        """Makes the script the browser. Returns the pipe that it holds open."""
        program, alive = self.scratch / "chromium", self.scratch / "alive"
        program.write_text(STAND_IN.format(child=child, wait=wait))
        program.chmod(0o755)
        os.mkfifo(alive)
        environment = mock.patch.dict(os.environ, {"GEMDOTA_CHROMIUM": str(program), "ALIVE": str(alive)})
        environment.start()
        self.addCleanup(environment.stop)
        return alive

    def test_a_browser_sees_the_end_of_its_pipe_when_its_tool_is_killed(self):
        alive = self.stand_in(child="", wait="cat <&3 >/dev/null")
        tool = subprocess.Popen([sys.executable, "-c", TOOL, str(Path(browser.__file__).parent)], stdout=subprocess.PIPE, text=True,
                                env={**os.environ, "GEMDOTA_WEB_PROFILE_DIR": str(self.root)})
        with tool.stdout as told:
            answer = told.readline().strip()
        self.assertTrue(answer, "the tool has not started its browser")
        directory = Path(answer)
        with open(alive) as running:
            command = running.readline()
            self.assertIn("--headless=new", command)
            self.assertIn("--remote-debugging-pipe", command)
            self.assertIn(f"--user-data-dir={directory}", command)
            tool.send_signal(signal.SIGKILL)
            self.assertEqual(tool.wait(), -signal.SIGKILL)
            self.assertEqual(running.read(), "")  # returns once every process of the browser has gone
        self.assertTrue((directory / "left").exists(), "its temporary files are elsewhere")
        browser.sweep(self.root)
        self.assertFalse(directory.exists())

    def test_all_processes_of_a_browser_end_with_its_context_whatever_they_do(self):
        alive = self.stand_in(child="sh -c 'trap \"\" TERM; while :; do sleep 60; done' &", wait="wait")
        with browser.profile("web") as directory:
            with browser.Browser(directory, "about:blank"):
                running = open(alive)
                self.assertIn("--disable-gpu-compositing", running.readline())
            with running:
                self.assertEqual(running.read(), "")


class Packs(unittest.TestCase):
    def test_a_pack_in_use_is_locked_and_counts_as_used(self):
        with tempfile.TemporaryDirectory() as cache:
            pack = Path(cache) / "key"
            pack.mkdir()
            with bench_transitions.in_use(pack):
                self.assertFalse((Path(cache) / "key.lock").exists(), "it is of no cache")
            ready = pack / ".ready"
            ready.touch()
            os.utime(ready, (0, 0))
            with open(Path(cache) / "key.lock", "a") as evictor:
                with bench_transitions.in_use(pack):
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(evictor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(evictor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertGreater(ready.stat().st_mtime, 0)


if __name__ == "__main__":
    unittest.main()
