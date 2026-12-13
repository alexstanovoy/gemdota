"""Negative controls for escape accounting and feature unification."""
import collections
import unittest
from unittest.mock import patch

import gates


class Gates(unittest.TestCase):
    def test_a_second_call_needs_a_second_reviewed_occurrence(self):
        source = 'escape::unit("test reason", n);'
        hits = collections.Counter(gates.exceptions("sample", source * 2))
        self.assertEqual(hits, {("sample", "escape::unit", "test reason"): 2})

    def test_hidden_or_unexplained_exemptions_are_refused(self):
        for source in ('#[allow(dead_code)]', '#![expect(dead_code)]',
                       '#[cfg_attr(unix, allow(dead_code))]', 'use crate::escape as bypass;',
                       'escape::unit(reason, value)', 'use crate::escape::{unit};'):
            with self.subTest(source=source), self.assertRaisesRegex(SystemExit, "reason|hidden"):
                list(gates.exceptions("sample", source))

    def test_only_hosts_can_stamp_measurements(self):
        source = "let t = HostTime::measured(raw);"
        for target in ("native", "web"):
            gates.clock_access(target, "port.rs", source)
        for target in ("engine", "feed", "audio", "testkit"):
            with self.assertRaisesRegex(SystemExit, "G1"):
                gates.clock_access(target, "logic.rs", source)

    def test_indirect_target_dependencies_are_checked(self):
        def graph(crate, target):
            if crate == "engine" and target == gates.WASM:
                yield "web-sys", set()
        with patch.object(gates, "tree", graph), self.assertRaisesRegex(SystemExit, "engine reaches web-sys"):
            gates.graphs()

    def test_particle_compute_cannot_reach_the_engine_through_unified_features(self):
        def graph(crate, target):
            if crate == "engine":
                yield "gemdota2_particles", set()
        with patch.object(gates, "tree", graph), self.assertRaisesRegex(SystemExit, "engine reaches gemdota2_particles"):
            gates.graphs()

    def test_unordered_shader_operations_and_ambient_js_clocks_are_rejected(self):
        for name, source in [("test.wgsl", "atomicAdd(&count, 1u);"),
                             ("test.wgsl", "subgroupBroadcast(v, 0u)"),
                             ("test.js", "setInterval(draw, 4)"),
                             ("test.html", "<script>performance.now()</script>"),
                             ("test.js", "const t = performance.now()")]:
            with self.subTest(name=name), self.assertRaises(SystemExit):
                gates.check_non_rust(name, source)

    def test_an_extra_probe_clock_fails(self):
        for path, count in gates.PROBE_CLOCKS.items():
            prefix = "new Promise(requestAnimationFrame);" if path in gates.FRAME_PROBES else ""
            source = "performance.now();"
            gates.check_non_rust(path, prefix + source * count)
            with self.assertRaisesRegex(SystemExit, "probe clock count changed"):
                gates.check_non_rust(path, prefix + source * (count + 1))

    def test_modifier_edge_labels_are_not_registry_keys(self):
        path = "crates/gemdota2_audio/src/bindings.rs"
        for edge, role in (("add", "Applied"), ("remove", "Removed")):
            label = f'Some("modifier_{edge}") => Trigger::Modifier{role},'
            gates.runtime_keys(path, label)
            for name, text in [(path, label + ' "modifier_silence"'),
                               ("engine.rs", label), (path, '"modifier_add"')]:
                with self.assertRaisesRegex(SystemExit, "G2"):
                    gates.runtime_keys(name, text)

    def test_unreviewed_animation_frame_callbacks_fail(self):
        with self.assertRaisesRegex(SystemExit, "G1"):
            gates.check_non_rust("unreviewed.html", "new Promise(requestAnimationFrame)")
        for path in gates.FRAME_PROBES:
            source = "performance.now();" * gates.PROBE_CLOCKS.get(path, 0)
            gates.check_non_rust(path, source + "new Promise(requestAnimationFrame)")
            with self.assertRaisesRegex(SystemExit, "G1"):
                gates.check_non_rust(path, source + "requestAnimationFrame(f);requestAnimationFrame(g)")

    def test_only_inherited_pinned_dependencies_are_allowed(self):
        with self.assertRaisesRegex(SystemExit, "workspace dependency"):
            gates.inherited("local", {"target": {"cfg(unix)": {"dependencies": {"x": "1"}}}})
        gates.inherited("local", {"dependencies": {"x": {"workspace": True, "features": ["std"]}}})

    def test_product_rejects_dependency_features(self):
        def graph(crate, target):
            yield "gemdota2_audio", {"deterministic-render"}
        with patch.object(gates, "tree", graph), self.assertRaisesRegex(SystemExit, "product reaches gemdota2_audio"):
            gates.graphs()

    def test_g21a_forbids_session_mode_and_replay_feed_outside_feed(self):
        for symbol in ("enum SessionMode {}", "let r = ReplayFeed::open();"):
            gates.single_session_path("feed", "crates/gemdota2_feed/src/lib.rs", symbol)
            for crate in ("present", "native", "web", "e2e", "engine"):
                with self.subTest(crate=crate, symbol=symbol), self.assertRaisesRegex(SystemExit, "G21a"):
                    gates.single_session_path(crate, f"crates/gemdota2_{crate}/src/lib.rs", symbol)

    def test_g22_enforces_crate_private_world_ownership(self):
        gates.world_ownership("engine", "crates/gemdota2_engine/src/app.rs", "World::start(&start, at);")
        gates.world_ownership(
            "engine",
            "crates/gemdota2_engine/src/world.rs",
            "pub(crate) fn start() {} pub(crate) fn ingest() {} pub(crate) fn control() {} pub(crate) fn set_perspective() {}",
        )
        for bad in (
            "World::new(rate, team, 0)",
            "World::start(&s, at)",
            "World::live(rate, team, 0)",
            "World::replay(rate, p, 0)",
            "world.ingest_seat(x)",
            "world.ingest_replay(x)",
        ):
            with self.subTest(bad=bad), self.assertRaisesRegex(SystemExit, "G22"):
                gates.world_ownership("e2e", "crates/gemdota2_e2e/tests/world.rs", bad)
        for bad_pub in (
            "pub fn new() {}",
            "pub fn start() {}",
            "pub fn live() {}",
            "pub fn replay() {}",
            "pub fn ingest() {}",
            "pub fn ingest_replay() {}",
            "pub fn control() {}",
            "pub fn set_perspective() {}",
        ):
            with self.subTest(bad_pub=bad_pub), self.assertRaisesRegex(SystemExit, "G22"):
                gates.world_ownership("engine", "crates/gemdota2_engine/src/world.rs", bad_pub)

    def test_g23_forbids_clocks_in_feed_and_present_src(self):
        for source in ("struct Foo<P>(Clock<P>);", "let c = Clock::new(Manual::default());"):
            gates.single_host_clock("native", "crates/gemdota2_native/src/main.rs", source)
            gates.single_host_clock("web", "crates/gemdota2_web/src/capture.rs", source)
            gates.single_host_clock("testkit", "crates/gemdota2_testkit/src/capture/native.rs", source)
            for crate, path in (
                ("feed", "crates/gemdota2_feed/src/lib.rs"),
                ("present", "crates/gemdota2_present/src/lib.rs"),
                ("present", "crates/gemdota2_present/src/capture.rs"),
            ):
                with self.subTest(path=path, source=source), self.assertRaisesRegex(SystemExit, "G23"):
                    gates.single_host_clock(crate, path, source)

    def test_g27b_forbids_floats_in_feed_src(self):
        for source in ("let x: f32 = 1.0;", "let y: f64 = 2.0;", "fn step(dt: f64) {}"):
            gates.feed_no_floats("present", "crates/gemdota2_present/src/lib.rs", source)
            with self.subTest(source=source), self.assertRaisesRegex(SystemExit, "G27b"):
                gates.feed_no_floats("feed", "crates/gemdota2_feed/src/replay.rs", source)
        gates.feed_no_floats("feed", "crates/gemdota2_feed/src/replay.rs", "let tick: u32 = 1;")


if __name__ == "__main__":
    unittest.main()
