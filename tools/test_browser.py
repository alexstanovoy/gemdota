#!/usr/bin/env python3
"""Where the browsers of the tools keep their profiles, and that they end with the tool. A script stands in for Chromium."""
import contextlib
import fcntl
import io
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
import browser

NOBODY = 2**22 + 1  # Linux gives out no number above 2^22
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
mkdir "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"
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
        self.assertEqual(self.places({"/fast", "/checkout"}, **named), Path("/cache/gemdota/web-profiles"))
        self.assertEqual(self.places({"/checkout"}), Path("/srv/me/.cache/gemdota/web-profiles"))
        self.assertEqual(self.places(set(), CARGO_TARGET_DIR="target-host"), Path("/checkout/target-host/web-profiles"), "as cargo has it")

    def test_profiles_never_go_to_memory(self):
        with self.assertRaisesRegex(SystemExit, "/tmp/x is no disk"):
            self.places({"/tmp"}, GEMDOTA_WEB_PROFILE_DIR="/tmp/x")
        with self.assertRaisesRegex(SystemExit, "would take memory: /checkout/target/web-profiles, /srv/me/.cache"):
            self.places({"/"})

    def make(self, name: str) -> Path:
        path = self.root / name
        (path / "Default").mkdir(parents=True)
        return path

    def test_a_profile_that_nobody_holds_is_swept_even_if_its_tool_has_a_living_namesake(self):
        left = [self.make(name) for name in (f"web_pid_{NOBODY}_1", f"web_pid_{os.getpid()}_900", f".web_pid_{os.getpid()}_901")]
        theirs = [self.make(name) for name in (f"web_pid_{NOBODY}_2", "mine", "a_pid_x_1", "a_pid_1")]
        held = browser.lease(theirs[0])
        with browser.profile("web") as made:
            self.assertEqual([path for path in left if path.exists()], [])
            self.assertEqual([path for path in theirs if not path.exists()], [])
            self.assertEqual(list(made.iterdir()), [])
            browser.sweep(self.root)
            self.assertTrue(made.exists(), "this process holds it")
        self.assertFalse(made.exists())
        os.close(held)
        browser.sweep(self.root)
        self.assertFalse(theirs[0].exists())

    def test_a_link_is_not_followed_to_what_somebody_else_owns(self):
        elsewhere = self.make("elsewhere")
        link = self.root / f"web_pid_{NOBODY}_1"
        link.symlink_to(elsewhere)
        with mock.patch.object(browser, "remove", side_effect=AssertionError):
            browser.sweep(self.root)
        self.assertTrue((elsewhere / "Default").exists())
        with contextlib.redirect_stderr(io.StringIO()) as told:
            browser.remove(link)
        self.assertIn(f"remove {link}: ", told.getvalue(), "it tries once and says what is wrong")
        self.assertTrue(link.is_symlink())

    def test_a_profile_is_never_swept_while_it_is_being_made(self):
        self.root.mkdir()
        ended = threading.Event()

        def sweep() -> None:
            while not ended.is_set():
                browser.sweep(self.root)

        sweepers = [threading.Thread(target=sweep) for _ in range(3)]
        for sweeper in sweepers:
            sweeper.start()
        try:
            with contextlib.ExitStack() as made:
                paths = [made.enter_context(browser.profile("web")) for _ in range(100)]
                self.assertEqual([path for path in paths if not path.is_dir()], [])
                self.assertEqual(len(set(paths)), 100)
        finally:
            ended.set()
            for sweeper in sweepers:
                sweeper.join()

    def test_a_profile_that_was_swept_before_it_was_locked_is_not_taken(self):
        hidden = self.make(".web_pid_1_1")
        swept = browser.lease(hidden)
        self.assertIsNone(browser.hold(hidden, "web_pid_1"), "somebody sweeps it at this moment")
        browser.remove(hidden)
        os.close(swept)
        self.assertIsNone(browser.hold(hidden, "web_pid_1"))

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
        for own in ("left", "xdg-config", "xdg-data"):
            self.assertTrue((directory / own).exists(), f"{own} is elsewhere")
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

    def test_a_browser_that_was_waited_for_gets_no_signal(self):
        """Its number may be that of another process by then."""
        alive = self.stand_in(child="", wait="")
        with browser.profile("web") as directory, mock.patch.object(os, "killpg") as killpg:
            with browser.Browser(directory, "about:blank") as chromium:
                with open(alive) as running:
                    running.read()
                chromium.process.wait()
            killpg.assert_not_called()

    def test_a_browser_leaves_session_dbus_and_desktop_displays_alone(self):
        observed = self.scratch / "env.txt"
        alive = self.stand_in(
            child=f'printf "DBUS=%s\\nDISPLAY=%s\\nWAYLAND=%s\\nSOCKET=%s\\n" '
                  f'"${{DBUS_SESSION_BUS_ADDRESS-UNSET}}" "${{DISPLAY-UNSET}}" '
                  f'"${{WAYLAND_DISPLAY-UNSET}}" "${{WAYLAND_SOCKET-UNSET}}" > "{observed}"',
            wait="",
        )
        caller = {
            "DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/1000/bus",
            "DISPLAY": ":0",
            "WAYLAND_DISPLAY": "wayland-0",
            "WAYLAND_SOCKET": "3",
        }
        with mock.patch.dict(os.environ, caller), browser.profile("web") as directory:
            with browser.Browser(directory, "about:blank"):
                with open(alive) as running:
                    running.read()
        self.assertEqual(
            observed.read_text().splitlines(),
            ["DBUS=disabled:", "DISPLAY=UNSET", "WAYLAND=UNSET", "SOCKET=UNSET"],
        )


if __name__ == "__main__":
    unittest.main()
