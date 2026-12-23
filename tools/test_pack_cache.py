#!/usr/bin/env python3
"""The packs of the shared cache that the tools take: only whole ones, and none is removed while a tool uses it."""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))
import bench_transitions
import pack_cache

SHAPE = "ab" * 32


class Packs(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.cache = Path(directory.name).resolve()

    def pack(self, name: str, ready: bool = True, date: int = 0) -> Path:
        pack = self.cache / name
        (pack / "blobs").mkdir(parents=True)
        (pack / "blobs/one.gd2b").write_bytes(b"of a pack")
        (pack / "current.json").write_text(json.dumps({"format": 14, "schema": 14, "shape": SHAPE}))
        os.utime(pack / "current.json", (date, date))
        if ready:
            (pack / ".ready").touch()
            os.utime(pack / ".ready", (0, 0))
        return pack

    def can_be_removed(self, pack: Path) -> bool:
        """What the eviction asks before it removes one."""
        with open(pack.with_name(pack.name + ".lock"), "a") as evictor:
            try:
                fcntl.flock(evictor, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
            return True

    # --- the use of a pack

    def test_a_pack_in_use_is_locked_and_counts_as_used(self):
        pack = self.pack("key")
        with pack_cache.in_use(pack):
            self.assertFalse(self.can_be_removed(pack))
            self.assertGreater((pack / ".ready").stat().st_mtime, 0)
        self.assertTrue(self.can_be_removed(pack))

    def test_a_pack_that_a_link_leads_to_is_locked_itself(self):
        pack = self.pack("full/key")
        (self.cache / "latest").symlink_to(pack)
        with pack_cache.in_use(self.cache / "latest"):
            self.assertFalse(self.can_be_removed(pack))
        self.assertFalse((self.cache / "latest.lock").exists())

    def test_a_pack_of_no_cache_gets_no_lock(self):
        with pack_cache.in_use(self.pack("key", ready=False)):
            self.assertEqual([path.name for path in self.cache.iterdir()], ["key"])

    def test_a_pack_that_goes_before_it_is_locked_is_told_and_not_used(self):
        pack = self.pack("key")

        def evicted_first(held, operation):
            (pack / ".ready").unlink(missing_ok=True)
            flock(held, operation)

        flock = fcntl.flock
        for _ in ("it goes while the lock is awaited", "it has gone, and its lock is still there"):
            with mock.patch.object(fcntl, "flock", evicted_first), self.assertRaisesRegex(SystemExit, "^no whole pack: .*/key "):
                with pack_cache.in_use(pack):
                    self.fail("it is used")
            self.assertFalse((pack / ".ready").exists(), "nobody marks half a pack")
            self.assertTrue(self.can_be_removed(pack))

    def test_a_pack_of_somebody_else_can_be_used(self):
        pack = self.pack("key")
        with mock.patch.object(os, "utime", side_effect=PermissionError), pack_cache.in_use(pack):
            self.assertFalse(self.can_be_removed(pack))

    # --- which pack a benchmark takes

    def discovered(self) -> Path:
        named = {"GEMDOTA_PACK_CACHE": str(self.cache), "GEMDOTA_PROBE_PACK": ""}
        with mock.patch.dict(os.environ, named), mock.patch.object(bench_transitions, "expected_schema_shape", lambda: SHAPE):
            return bench_transitions.discover_pack_dir(None)

    def test_a_pack_that_is_being_made_or_removed_is_never_taken(self):
        whole = self.pack("v14-g45/whole", date=1)
        for name in (".tmp-key-1-1", ".evict-key-1-2"):
            self.pack(f"v14-g45/{name}", date=2)
        self.pack("v14-g45/unmarked", ready=False, date=3)
        self.assertEqual(self.discovered(), whole)

    def test_a_pack_that_goes_while_it_is_looked_at_is_passed_over(self):
        whole = self.pack("v14-g45/whole", date=1)
        going = self.pack("v14-g45/going", date=2)
        listed = Path.iterdir

        def while_it_goes(directory):
            if directory == going / "blobs":
                raise FileNotFoundError(directory)
            return listed(directory)

        with mock.patch.object(Path, "iterdir", while_it_goes):
            self.assertEqual(self.discovered(), whole)
        self.assertEqual(self.discovered(), going)

    # --- a page that is served

    @contextlib.contextmanager
    def served(self, store: Path):
        command = [sys.executable, "-B", str(TOOLS / "serve_web.py"), "--port", "0", "--pkg", str(self.cache), "--store", str(store)]
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as server:
            try:
                yield server
            finally:
                server.kill()

    def test_a_pack_stays_for_as_long_as_its_page_is_served(self):
        pack = self.pack("key")
        with self.served(pack) as server:
            self.assertRegex(server.stdout.readline(), "^Serving ")
            self.assertFalse(self.can_be_removed(pack))
            self.assertGreater((pack / ".ready").stat().st_mtime, 0)
        self.assertTrue(self.can_be_removed(pack))

    def test_a_pack_that_has_been_removed_is_not_served(self):
        pack = self.pack("key", ready=False)
        pack.with_name("key.lock").touch()
        with self.served(pack) as server:
            self.assertEqual(server.stdout.readline(), "")
            self.assertIn("no whole pack: ", server.stderr.read())


if __name__ == "__main__":
    unittest.main()
