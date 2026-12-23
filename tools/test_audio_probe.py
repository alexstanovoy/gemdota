#!/usr/bin/env python3
"""Where the audio probe takes the examples from that cargo has built."""
import importlib.util
import os
from pathlib import Path
import sys
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))
import gate_steps


class AudioProbe(unittest.TestCase):
    def target(self, **environment: str) -> Path:
        """What the probe finds when it starts in another directory."""
        kept = {name: value for name, value in os.environ.items() if name not in ("AUDIO_TARGET", "CARGO_TARGET_DIR")}
        script = ROOT / "crates/gemdota2_web/audio/probe/check.py"
        with mock.patch.dict(os.environ, kept | environment, clear=True):
            specification = importlib.util.spec_from_file_location("audio_probe", script)
            probe = importlib.util.module_from_spec(specification)
            specification.loader.exec_module(probe)
            if "AUDIO_TARGET" not in environment:
                self.assertEqual(probe.TARGET, gate_steps.target_directory(ROOT).resolve(), "the gate builds elsewhere")
        return probe.TARGET

    def test_it_runs_what_cargo_built_where_it_was_told_to(self):
        self.assertEqual(self.target(CARGO_TARGET_DIR="target-host"), ROOT / "target-host")
        self.assertEqual(self.target(CARGO_TARGET_DIR="/builds/of/this"), Path("/builds/of/this"))

    def test_it_runs_what_is_in_target_where_cargo_was_told_nothing(self):
        self.assertEqual(self.target(), (ROOT / "target").resolve())
        self.assertEqual(self.target(CARGO_TARGET_DIR=""), (ROOT / "target").resolve())

    def test_a_directory_of_its_own_comes_first(self):
        self.assertEqual(self.target(AUDIO_TARGET="/probe", CARGO_TARGET_DIR="/builds"), Path("/probe"))


if __name__ == "__main__":
    unittest.main()
