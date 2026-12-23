#!/usr/bin/env python3
"""Checks of what `bench_replay.py` computes, without a GPU or a recording."""
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_replay


class BenchReplay(unittest.TestCase):
    def test_a_saved_frame_reads_back_bit_for_bit(self):
        pixels = bytes(range(256)) * 3
        self.assertEqual(bench_replay.decode_png(bench_replay.encode_png(pixels, (16, 12))), (pixels, (16, 12)))

    def test_a_frame_of_another_size_is_refused(self):
        with self.assertRaisesRegex(ValueError, "are not 16x12 RGBA pixels"):
            bench_replay.encode_png(bytes(8), (16, 12))

    def test_a_png_of_another_tool_is_refused(self):
        with self.assertRaisesRegex(ValueError, "not a PNG file"):
            bench_replay.decode_png(b"GIF89a")

    def test_changed_pixels_are_counted_once_however_many_channels_moved(self):
        before = bytes(16)
        after = bytes([0, 0, 0, 0, 3, 9, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2])
        self.assertEqual(bench_replay.compare_pixels(before, after), {"changed_pixels": 2, "max_difference": 9})
        self.assertEqual(bench_replay.compare_pixels(after, after), {"changed_pixels": 0, "max_difference": 0})

    def compare(self, saved: dict[str, bytes], drawn: bytes, *more: str) -> tuple[int | str, str]:
        """Runs the tool with `drawn` as the only native frame, 4x1 pixels, against a directory with
        the files `saved`. Returns its exit code or last words, and what it wrote to stderr."""
        with tempfile.TemporaryDirectory() as scratch, contextlib.redirect_stdout(io.StringIO()):
            recording = Path(scratch) / "match.drp"
            for path, data in {recording: b"", **{Path(scratch) / name: data for name, data in saved.items()}}.items():
                path.write_bytes(data)
            argv = ["--replay", str(recording), "--follow-slot", "0", "--start-sec", "3", "--backend", "native",
                    "--resolution", "4x1", "--frame-count", "1", "--compare-frames", scratch, "--json",
                    *(word.format(scratch=scratch) for word in more)]

            def run_native(args, _):
                return {"keyframes": [bench_replay.store_frame(args, "native", 0, drawn)]}

            with (mock.patch.object(bench_replay, "run_native", side_effect=run_native) as run,
                  mock.patch.object(bench_replay, "discover_pack_dir", return_value=Path(scratch)),
                  contextlib.redirect_stderr(io.StringIO()) as said):
                try:
                    return bench_replay.main(argv), said.getvalue()
                except SystemExit as exit:
                    run.assert_not_called()
                    return exit.code, said.getvalue()

    def test_the_tool_fails_only_when_a_compared_frame_differs(self):
        before, after = bytes(16), bytes([*range(16)])
        saved = {"native-0.png": bench_replay.encode_png(before, (4, 1))}
        self.assertEqual(self.compare(saved, before), (0, ""))
        self.assertEqual(self.compare(saved, after), (1, "frames changed: native-0.png\n"))

    def test_a_frame_is_compared_before_a_new_one_takes_its_place(self):
        saved = {"native-0.png": bench_replay.encode_png(bytes(16), (4, 1))}
        code, _ = self.compare(saved, bytes([*range(16)]), "--save-frames", "{scratch}")
        self.assertEqual(code, 1)

    def test_a_saved_frame_of_another_shape_is_refused_before_anything_is_drawn(self):
        saved = {"native-0.png": bench_replay.encode_png(bytes(16), (2, 2))}
        words, _ = self.compare(saved, bytes(16))
        self.assertRegex(words, r"cannot compare with .*native-0\.png: it is 2x2, not 4x1")

    def test_a_missing_or_broken_saved_frame_is_named_before_anything_is_drawn(self):
        words, _ = self.compare({}, bytes(16))
        self.assertRegex(words, r"no frame to compare with: .*native-0\.png")
        whole = bench_replay.encode_png(bytes(16), (4, 1))
        words, _ = self.compare({"native-0.png": whole[:20]}, bytes(16))
        self.assertRegex(words, r"cannot compare with .*native-0\.png")

    def test_percentiles_are_measured_samples(self):
        self.assertEqual(
            bench_replay.distribution([4000, 1000, 3000, 2000]),
            {"p50": 2.0, "p95": 4.0, "p99": 4.0, "mean": 2.5, "max": 4.0},
        )

    def test_keyframes_span_the_window_from_its_first_to_its_last_frame(self):
        self.assertEqual(bench_replay.keyframe_indices(1800, 5), [0, 449, 899, 1349, 1799])
        self.assertEqual(bench_replay.keyframe_indices(1800, 1), [0])
        self.assertEqual(bench_replay.keyframe_indices(2, 5), [0, 1])

    def test_a_window_that_begins_before_the_match_is_refused(self):
        with tempfile.NamedTemporaryFile(suffix=".drp") as recording:
            args = ["--replay", recording.name, "--follow-slot", "2", "--start-sec", "1"]
            with contextlib.redirect_stderr(io.StringIO()) as said, self.assertRaises(SystemExit):
                bench_replay.parse_args(args)
            self.assertIn("the window and its warmup must lie inside the match", said.getvalue())
            self.assertEqual(bench_replay.parse_args([*args, "--warmup-sec", "0"]).keyframes, [])


if __name__ == "__main__":
    unittest.main()
