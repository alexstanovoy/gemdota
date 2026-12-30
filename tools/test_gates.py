"""Negative controls for escape accounting and feature unification."""
import collections
import os
from pathlib import Path
import tempfile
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
                yield "gemdota_particles", set()
        with patch.object(gates, "tree", graph), self.assertRaisesRegex(SystemExit, "engine reaches gemdota_particles"):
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

    def test_abort_signal_timeout_and_extra_loader_io_deadlines_fail(self):
        with self.assertRaisesRegex(SystemExit, "G1 host time"):
            gates.check_non_rust("unreviewed.js", "AbortSignal.timeout(1000);")
        for path, count in gates.LOADER_IO_DEADLINES.items():
            source = "setTimeout(cb, 100);"
            gates.check_non_rust(path, source * count)
            with self.assertRaisesRegex(SystemExit, "loader I/O deadline count changed"):
                gates.check_non_rust(path, source * (count + 1))
            with self.assertRaisesRegex(SystemExit, "G1 host time"):
                gates.check_non_rust(path, source * count + "Date.now();")

    def test_modifier_edge_labels_are_not_registry_keys(self):
        path = "crates/gemdota_audio/src/bindings.rs"
        for edge, role in (("add", "Applied"), ("remove", "Removed")):
            label = f'"modifier_{edge}" => Trigger::Modifier{role},'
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
            yield "gemdota_audio", {"deterministic-render"}
        with patch.object(gates, "tree", graph), self.assertRaisesRegex(SystemExit, "product reaches gemdota_audio"):
            gates.graphs()

    def test_g21a_forbids_session_mode_and_replay_feed_outside_feed(self):
        for symbol in (
            "enum SessionMode {}",
            "let r = ReplayFeed::open();",
            "hud.bind_spectator(at, &frame, focus);",
            "hud.pointer_spectator(at, src, ev, &frame);",
            "build_actors_from_app(&mut upload, app, frame, 64);",
        ):
            gates.single_session_path("feed", "crates/gemdota_feed/src/lib.rs", symbol)
            for crate in ("present", "native", "web", "e2e", "engine"):
                with self.subTest(crate=crate, symbol=symbol), self.assertRaisesRegex(SystemExit, "G21a"):
                    gates.single_session_path(crate, f"crates/gemdota_{crate}/src/lib.rs", symbol)

    def test_g21b_forbids_mode_symbols_in_present_native_and_web(self):
        for bad in (
            "struct Playout;",
            "Timeline::recording();",
            "fn replay_status(&self) {}",
            "Presenter::live();",
            "Client::replay();",
        ):
            gates.single_session_path("engine", "crates/gemdota_engine/src/lib.rs", bad)
            for crate in ("client", "present", "native", "web"):
                with self.subTest(crate=crate, bad=bad), self.assertRaisesRegex(SystemExit, "G21b"):
                    gates.single_session_path(crate, f"crates/gemdota_{crate}/src/lib.rs", bad)

    def test_g26_enforces_decoder_boundary_outside_client_hydrate(self):
        for symbol in (
            "let r = heatel::Resource::parse(bytes);",
            "let _ = heatel_dota::foo();",
            "let l = read_layout(bytes);",
            "let g = SequenceGraph::read(&res);",
        ):
            gates.decoder_boundary("client", "crates/gemdota_client/src/hydrate/mod.rs", symbol)
            gates.decoder_boundary("render", "crates/gemdota_render/tests/render.rs", symbol)
            for crate, path in (
                ("draw", "crates/gemdota_draw/src/digest.rs"),
                ("client", "crates/gemdota_client/src/cast.rs"),
                ("present", "crates/gemdota_present/src/lib.rs"),
                ("render", "crates/gemdota_render/src/upload.rs"),
                ("native", "crates/gemdota_native/src/main.rs"),
                ("web", "crates/gemdota_web/src/lib.rs"),
            ):
                with self.subTest(path=path, symbol=symbol), self.assertRaisesRegex(SystemExit, "G26"):
                    gates.decoder_boundary(crate, path, symbol)

    def test_g28_forbids_device_limits_outside_gpu_and_render_device(self):
        for bad in (
            "let l = device.limits();",
            "let cap = limits.max_buffer_size;",
            "let lim = Limits::from_device(&device);",
        ):
            gates.no_device_limits("present", "crates/gemdota_present/src/gpu.rs", bad)
            gates.no_device_limits("render", "crates/gemdota_render/src/device.rs", bad)
            gates.no_device_limits("render", "crates/gemdota_render/examples/web_probe.rs", bad)
            for crate, path in (
                ("client", "crates/gemdota_client/src/lib.rs"),
                ("present", "crates/gemdota_present/src/lib.rs"),
                ("render", "crates/gemdota_render/src/renderer.rs"),
                ("native", "crates/gemdota_native/src/main.rs"),
                ("web", "crates/gemdota_web/src/lib.rs"),
            ):
                with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G28"):
                    gates.no_device_limits(crate, path, bad)

    def test_g24_enforces_single_pack_residency_owner(self):
        gates.single_pack_residency("engine", "crates/gemdota_engine/src/assets.rs", "Assets::new(&pack, e);")
        gates.single_pack_residency("assets", "crates/gemdota_assets/src/assets.rs", "Assets::new(&pack, e);")
        gates.single_pack_residency("render", "crates/gemdota_render/tests/render.rs", "Assets::new(&pack, e);")
        for crate, path, bad in (
            ("present", "crates/gemdota_present/src/pack.rs", "struct MountedPack;"),
            ("present", "crates/gemdota_present/src/pack.rs", "Assets::new(&pack, epoch);"),
            ("e2e", "crates/gemdota_e2e/tests/scenarios/world_parity.rs", "Assets::new(&pack, epoch);"),
            ("render", "crates/gemdota_render/src/upload.rs", "Assets::new(&pack, epoch);"),
        ):
            with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G24"):
                gates.single_pack_residency(crate, path, bad)

    def test_g29_rejects_cook_capture_and_dev_crates_in_product(self):
        for host, target in (("native", None), ("web", None), ("web", gates.WASM)):
            for bad_pkg, bad_feat in (
                ("resvg", set()),
                ("dotaoss_server", set()),
                ("tokio", set()),
                ("heatel_dota", set()),
                ("gemdota_cooker", set()),
                ("ctt-astcenc", set()),
                ("ctt-future", set()),
                ("gemdota_assets", {"cook"}),
                ("gemdota_testkit", {"capture"}),
            ):
                def graph(crate, t, want_host=host, want_target=target, pkg=bad_pkg, feat=bad_feat):
                    if crate == want_host and t == want_target:
                        yield pkg, feat

                with (
                    self.subTest(host=host, target=target, pkg=bad_pkg, feat=bad_feat),
                    patch.object(gates, "tree", graph),
                    self.assertRaisesRegex(SystemExit, "G29"),
                ):
                    gates.graphs()

    def test_g31_enforces_thin_hosts_and_no_js_key_map(self):
        gates.thin_hosts("native", "crates/gemdota_native/src/main.rs", "use gemdota_present::api::Presenter;")
        gates.thin_hosts("web", "crates/gemdota_web/src/lib.rs", "use gemdota_present::api::Keys;")
        for bad in (
            "use gemdota_engine::api::Keys;",
            "use gemdota_feed::Match;",
            "use gemdota_render::Tier;",
            "use gemdota_ui::Pointer;",
            "use gemdota_audio::DeviceReader;",
            "use gemdota_client::Client;",
            "use gemdota_draw::DrawFrame;",
            "fn key_name(c: KeyCode) {}",
            "fn parse_perspective(s: &str) {}",
            "fn format_replay_title() {}",
            "KeyCode::KeyA => \"A\",",
            "const SPEED_STEPS: [u8; 6] = [1,2,4,8,16,32];",
            'match s { "radiant" => 1, _ => 0 }',
            'match s { "dire" => 1, _ => 0 }',
            'match s { "spectator" => 1, _ => 0 }',
            "let s = Speed::from_quarters(4);",
        ):
            with self.subTest(bad=bad), self.assertRaisesRegex(SystemExit, "G31"):
                gates.thin_hosts("native", "crates/gemdota_native/src/main.rs", bad)
        for bad_js in ("const KEY_MAP = { ArrowLeft: 'LEFT' };", "const t = { 'KeyA': 'A' };"):
            with self.subTest(bad_js=bad_js), self.assertRaisesRegex(SystemExit, "G31"):
                gates.check_non_rust("crates/gemdota_web/client.js", bad_js)

    def test_g32_enforces_single_gpu_bootstrap(self):
        gates.single_gpu_bootstrap("present", "crates/gemdota_present/src/gpu.rs", "instance.request_adapter(&o);")
        gates.single_gpu_bootstrap("testkit", "crates/gemdota_testkit/src/capture/native.rs", "adapter.request_device(&d);")
        gates.single_gpu_bootstrap("render", "crates/gemdota_render/tests/support/gpu.rs", "adapter.request_device(&d);")
        gates.single_gpu_bootstrap("particles", "crates/gemdota_particles/tests/support/device.rs", "instance.request_adapter(&o);")
        for crate, path, bad in (
            ("native", "crates/gemdota_native/src/main.rs", "instance.request_adapter(&o);"),
            ("web", "crates/gemdota_web/src/lib.rs", "adapter.request_device(&d);"),
            ("web", "crates/gemdota_web/src/capture.rs", "instance.request_adapter(&o);"),
            ("e2e", "crates/gemdota_e2e/tests/scenarios/device.rs", "adapter.request_device(&d);"),
            ("present", "crates/gemdota_present/src/lib.rs", "instance.request_adapter(&o);"),
            ("render", "crates/gemdota_render/src/device.rs", "adapter.request_device(&d);"),
            ("particles", "crates/gemdota_particles/src/compute.rs", "instance.request_adapter(&o);"),
        ):
            with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G32"):
                gates.single_gpu_bootstrap(crate, path, bad)

    def test_g22_enforces_crate_private_world_ownership(self):
        gates.world_ownership("engine", "crates/gemdota_engine/src/app.rs", "World::start(&start, at);")
        gates.world_ownership(
            "engine",
            "crates/gemdota_engine/src/world.rs",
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
                gates.world_ownership("e2e", "crates/gemdota_e2e/tests/world.rs", bad)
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
                gates.world_ownership("engine", "crates/gemdota_engine/src/world.rs", bad_pub)

    def test_g23_forbids_clocks_in_feed_and_present_src(self):
        for source in (
            "struct Foo<P>(Clock<P>);",
            "let c = Clock::new(Manual::default());",
            "let c = Clock::<Manual>::new(Manual::default());",
        ):
            gates.single_host_clock("native", "crates/gemdota_native/src/main.rs", source)
            gates.single_host_clock("web", "crates/gemdota_web/src/capture.rs", source)
            gates.single_host_clock("testkit", "crates/gemdota_testkit/src/capture/native.rs", source)
            for crate, path in (
                ("feed", "crates/gemdota_feed/src/lib.rs"),
                ("present", "crates/gemdota_present/src/lib.rs"),
                ("present", "crates/gemdota_present/src/capture.rs"),
            ):
                with self.subTest(path=path, source=source), self.assertRaisesRegex(SystemExit, "G23"):
                    gates.single_host_clock(crate, path, source)

    def test_l1_forbids_empty_error_discards_in_src(self):
        for bad in (
            "if foo().is_err() {}",
            "if foo().is_err() {\n    \n}",
            "match bar() { Ok(v) => v, Err(_) => {} }",
            "match bar() { Ok(_) => (), Err(_err) => () }",
        ):
            gates.no_empty_err_discard("crates/gemdota_e2e/tests/scenarios/frame_determinism.rs", bad)
            with self.subTest(bad=bad), self.assertRaisesRegex(SystemExit, "L1"):
                gates.no_empty_err_discard("crates/gemdota_client/src/lib.rs", bad)
        gates.no_empty_err_discard(
            "crates/gemdota_client/src/lib.rs",
            "if foo().is_err() { self.errors += 1; }",
        )

    def test_g27b_forbids_floats_in_feed_src(self):
        for source in ("let x: f32 = 1.0;", "let y: f64 = 2.0;", "fn step(dt: f64) {}"):
            gates.feed_no_floats("present", "crates/gemdota_present/src/lib.rs", source)
            with self.subTest(source=source), self.assertRaisesRegex(SystemExit, "G27b"):
                gates.feed_no_floats("feed", "crates/gemdota_feed/src/replay.rs", source)
        gates.feed_no_floats("feed", "crates/gemdota_feed/src/replay.rs", "let tick: u32 = 1;")

    def test_g25_forbids_hardcoded_map_frame_constants_in_src(self):
        for bad in (
            "const WORLD_OFFSET: i32 = 9216;",
            "let shift = dotaoss_core::rules::MAP_SIZE / 2;",
            "const UNMOUNTED_FOG_BOUNDS: [f32; 4] = [0.0, 0.0, 1.0, 1.0];",
        ):
            gates.map_frame_constants("crates/gemdota_e2e/tests/scenarios/camera.rs", bad)
            with self.subTest(bad=bad), self.assertRaisesRegex(SystemExit, "G25"):
                gates.map_frame_constants("crates/gemdota_present/src/pack.rs", bad)
        gates.map_frame_constants(
            "crates/gemdota_present/src/lib.rs",
            "let offset = map_frame.sim_offset_q16();",
        )

    def test_g27a_requires_glam_libm_and_clippy_portable_math_rules(self):
        good_deps = {
            "glam": {
                "version": "0.33.12",
                "default-features": False,
                "features": ["libm", "scalar-math"],
            }
        }
        good_clippy = {"disallowed-methods": sorted(gates.REQUIRED_DISALLOWED_MATH)}
        gates.portable_math(good_deps, good_clippy)

        no_libm = {"glam": {"version": "0.33.12", "default-features": False, "features": ["scalar-math"]}}
        with self.assertRaisesRegex(SystemExit, "G27a.*libm"):
            gates.portable_math(no_libm, good_clippy)

        no_scalar = {"glam": {"version": "0.33.12", "default-features": False, "features": ["libm"]}}
        with self.assertRaisesRegex(SystemExit, "G27a.*scalar-math"):
            gates.portable_math(no_scalar, good_clippy)

        missing_one = {"disallowed-methods": sorted(gates.REQUIRED_DISALLOWED_MATH - {"f32::sin"})}
        with self.assertRaisesRegex(SystemExit, "G27a.*f32::sin"):
            gates.portable_math(good_deps, missing_one)

    def test_g30_enforces_layer_boundaries(self):
        for crate, bad in (
            ("draw", "wgpu"),
            ("draw", "gemdota_engine"),
            ("draw", "gemdota_feed"),
            ("draw", "gemdota_client"),
            ("draw", "gemdota_render"),
            ("draw", "heatel"),
            ("draw", "heatel_dota"),
            ("client", "wgpu"),
            ("client", "winit"),
            ("client", "web-sys"),
            ("client", "js-sys"),
            ("client", "cpal"),
            ("client", "gemdota_render"),
            ("client", "gemdota_present"),
            ("client", "dotaoss_server"),
            ("client", "tokio"),
            ("client", "heatel_dota"),
            ("render", "gemdota_client"),
            ("render", "heatel_dota"),
            ("ui", "wgpu"),
            ("ui", "gemdota_render"),
            ("ui", "gemdota_draw"),
            ("ui", "gemdota_client"),
            ("ui", "heatel_dota"),
            ("feed", "wgpu"),
            ("feed", "gemdota_client"),
            ("feed", "gemdota_render"),
            ("feed", "socket2"),
            ("feed", "getrandom"),
            ("feed", "dotaoss_wire"),
            ("feed", "heatel_dota"),
            ("engine", "dotaoss_replay"),
            ("engine", "dotaoss_wire"),
            ("engine", "gemdota_client"),
            ("engine", "gemdota_feed"),
            ("engine", "heatel_dota"),
        ):
            def graph(c, target, target_crate=crate, dep=bad):
                if c == target_crate:
                    yield dep, set()

            with (
                self.subTest(crate=crate, bad=bad),
                patch.object(gates, "tree", graph),
                self.assertRaisesRegex(SystemExit, f"G30 {crate} reaches {bad}"),
            ):
                gates.graphs()

        for crate, dep in (
            ("draw", "wgpu"),
            ("draw", "heatel"),
            ("client", "wgpu"),
            ("client", "gemdota_render"),
            ("client", "gemdota_present"),
            ("present", "heatel"),
            ("present", "gemdota_anim"),
            ("present", "gemdota_particles"),
            ("engine", "heatel"),
            ("engine", "heatel_dota"),
            ("feed", "heatel"),
            ("feed", "gemdota_ui"),
            ("render", "heatel"),
            ("ui", "wgpu"),
            ("ui", "gemdota_render"),
            ("ui", "gemdota_draw"),
        ):
            with self.subTest(direct=(crate, dep)), self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on {dep}"):
                gates.direct_layer_deps(crate, {"dependencies": {dep: {"workspace": True}}})
        gates.direct_layer_deps("engine", {"dependencies": {"gemdota_assets": {"workspace": True}}})
        gates.direct_layer_deps("draw", {"dependencies": {"blake3": {"workspace": True}}})
        gates.direct_layer_deps("client", {"dependencies": {"gemdota_draw": {"workspace": True}}})

    def test_g30_coordinator_zero_deps_and_radovid_isolation_and_fixture_guard(self):
        # gemdota_coordinator must have zero direct dependencies of any kind.
        gates.direct_layer_deps("coordinator", {"dependencies": {}})
        for group in ("dependencies", "dev-dependencies", "build-dependencies"):
            with self.subTest(coord_group=group), self.assertRaisesRegex(SystemExit, "G30 coordinator directly depends on serde"):
                gates.direct_layer_deps("coordinator", {group: {"serde": {"workspace": True}}})
        with self.assertRaisesRegex(SystemExit, "G30 coordinator directly depends on radovid_proto"):
            gates.direct_layer_deps(
                "coordinator",
                {"target": {'cfg(unix)': {"dependencies": {"radovid_proto": {"workspace": True}}}}},
            )

        # gemdota_coordinator must also have zero transitive dependencies in graphs().
        def coord_graph(crate, target):
            if crate == "coordinator":
                yield "gemdota_coordinator", set()
                yield "serde", set()

        with (
            patch.object(gates, "tree", coord_graph),
            self.assertRaisesRegex(SystemExit, "G30 coordinator reaches serde"),
        ):
            gates.graphs()

        # gemdota_radovid may depend only on gemdota_coordinator and radovid_proto.
        gates.direct_layer_deps(
            "radovid",
            {"dependencies": {"gemdota_coordinator": {"workspace": True}, "radovid_proto": {"workspace": True}}},
        )
        for bad in ("dotaoss_core", "gemdota_client", "tokio", "png", "web-sys"):
            with self.subTest(radovid_bad=bad), self.assertRaisesRegex(SystemExit, f"G30 radovid directly depends on {bad}"):
                gates.direct_layer_deps("radovid", {"dependencies": {bad: {"workspace": True}}})
        with self.assertRaisesRegex(SystemExit, "G30 radovid directly depends on dotaoss_core"):
            gates.direct_layer_deps(
                "radovid",
                {"dependencies": {"sneaky": {"package": "dotaoss_core", "path": "../x"}}},
            )
        with self.assertRaisesRegex(SystemExit, "G30 coordinator directly depends on serde"):
            gates.direct_layer_deps(
                "coordinator",
                {"dependencies": {"sneaky": {"package": "serde", "version": "1"}}},
            )

        # gemdota_radovid must also respect transitive isolation in graphs().
        with tempfile.TemporaryDirectory() as tmp:
            crates_dir = Path(tmp)
            (crates_dir / "gemdota_radovid").mkdir()

            def ok_radovid_graph(crate, target):
                if crate == "radovid":
                    for pkg in ("gemdota_radovid", "gemdota_coordinator", "radovid_proto", "postcard", "serde"):
                        yield pkg, set()

            with patch.object(gates, "CRATES", crates_dir), patch.object(gates, "tree", ok_radovid_graph):
                gates.graphs()

            for forbidden in ("gemdota_client", "dotaoss_proto", "tokio", "png", "web-sys"):
                def bad_radovid_graph(crate, target, dep=forbidden):
                    if crate == "radovid":
                        yield "gemdota_radovid", set()
                        yield dep, set()

                with (
                    self.subTest(radovid_trans=forbidden),
                    patch.object(gates, "CRATES", crates_dir),
                    patch.object(gates, "tree", bad_radovid_graph),
                    self.assertRaisesRegex(SystemExit, f"G30 radovid reaches {forbidden}"),
                ):
                    gates.graphs()

        # radovid_proto is forbidden in EVERY workspace crate except gemdota_radovid (including
        # anim, audio, native, web, e2e, cooker, etc.) across all dependency groups and targets.
        for crate in ("anim", "audio", "particles", "cooker", "native", "web", "e2e", "testkit"):
            for group in ("dependencies", "dev-dependencies", "build-dependencies"):
                with (
                    self.subTest(every_crate_radovid_proto=(crate, group)),
                    self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on radovid_proto"),
                ):
                    gates.direct_layer_deps(crate, {group: {"radovid_proto": {"workspace": True}}})
                with (
                    self.subTest(every_crate_windows_radovid_proto=(crate, group)),
                    self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on radovid_proto"),
                ):
                    gates.direct_layer_deps(
                        crate,
                        {"target": {"cfg(windows)": {group: {"radovid_proto": {"workspace": True}}}}},
                    )
            with (
                self.subTest(every_crate_alias_radovid_proto=crate),
                self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on radovid_proto"),
            ):
                gates.direct_layer_deps(
                    crate,
                    {"target": {"cfg(windows)": {"dependencies": {"rp": {"workspace": True}}}}},
                    workspace_deps={"rp": {"package": "radovid_proto", "path": "../radovid_proto"}},
                )

        # gemdota_radovid is allowed only in thin hosts and E2E, and forbidden in all other crates.
        for consumer in ("native", "web", "e2e"):
            gates.direct_layer_deps(consumer, {"dependencies": {"gemdota_radovid": {"workspace": True}}})
        for crate in ("anim", "audio", "particles", "cooker", "testkit", "scratch"):
            with (
                self.subTest(non_host_radovid_adapter=crate),
                self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on gemdota_radovid"),
            ):
                gates.direct_layer_deps(
                    crate,
                    {"target": {"cfg(windows)": {"dev-dependencies": {"gemdota_radovid": {"workspace": True}}}}},
                )

        # radovid_proto and gemdota_radovid are forbidden from client, present, ui, engine, feed, draw, render, assets
        # across dependencies, dev-dependencies, build-dependencies, target cfg(...) tables, and renamed packages.
        for crate in ("assets", "draw", "client", "present", "render", "ui", "feed", "engine"):
            for bad in ("radovid_proto", "gemdota_radovid"):
                for group in ("dependencies", "dev-dependencies", "build-dependencies"):
                    with (
                        self.subTest(direct_radovid=(crate, bad, group)),
                        self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on {bad}"),
                    ):
                        gates.direct_layer_deps(crate, {group: {bad: {"workspace": True}}})
                    with (
                        self.subTest(renamed_target_radovid=(crate, bad, group)),
                        self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on {bad}"),
                    ):
                        gates.direct_layer_deps(
                            crate,
                            {"target": {"cfg(windows)": {group: {"alias": {"package": bad, "path": "../x"}}}}},
                        )
                with (
                    self.subTest(workspace_alias_radovid=(crate, bad)),
                    self.assertRaisesRegex(SystemExit, f"G30 {crate} directly depends on {bad}"),
                ):
                    gates.direct_layer_deps(
                        crate,
                        {"dependencies": {"alias": {"workspace": True}}},
                        workspace_deps={"alias": {"package": bad, "path": "../x"}},
                    )

                def radovid_graph(c, target, target_crate=crate, dep=bad):
                    if c == target_crate:
                        yield dep, set()

                with (
                    self.subTest(trans_radovid=(crate, bad)),
                    patch.object(gates, "tree", radovid_graph),
                    self.assertRaisesRegex(SystemExit, f"G30 {crate} reaches {bad}"),
                ):
                    gates.graphs()

        # Product crates must never enable the `fixture` feature on gemdota_coordinator.
        for crate in ("client", "present", "native", "web"):
            with (
                self.subTest(fixture_manifest=crate),
                self.assertRaisesRegex(SystemExit, f"G29 {crate} enables test feature \\['fixture'\\] on gemdota_coordinator"),
            ):
                gates.direct_layer_deps(
                    crate,
                    {"dependencies": {"gemdota_coordinator": {"workspace": True, "features": ["fixture"]}}},
                )
        gates.direct_layer_deps(
            "e2e",
            {"dependencies": {"gemdota_coordinator": {"workspace": True, "features": ["fixture"]}}},
        )
        for host in ("native", "web"):
            def fixture_graph(c, target, target_host=host):
                if c == target_host:
                    yield "gemdota_coordinator", {"fixture"}

            with (
                self.subTest(fixture_graph=host),
                patch.object(gates, "tree", fixture_graph),
                self.assertRaisesRegex(SystemExit, f"G29 {host}.*gemdota_coordinator.*fixture"),
            ):
                gates.graphs()

    def test_g33_forbids_host_transport_chrome_and_titlebars(self):
        gates.no_host_transport_chrome(
            "native",
            "crates/gemdota_native/src/main.rs",
            'Window::default_attributes().with_title("DotaOSS");',
        )
        gates.no_host_transport_chrome(
            "web",
            "crates/gemdota_web/src/lib.rs",
            "pub fn pointer_event(&mut self, micros: u64) {}",
        )
        gates.no_host_transport_chrome(
            "web",
            "crates/gemdota_web/src/capture.rs",
            "let _ = presenter.transport_status(at);",
        )
        gates.no_host_transport_chrome(
            "web",
            "crates/gemdota_web/src/audio.rs",
            "pub fn play(&mut self) {} pub(crate) fn helper() {}",
        )
        gates.no_host_transport_chrome(
            "web",
            "crates/gemdota_web/src/extra.rs",
            "pub(crate) fn internal_helper() {}",
        )
        gates.check_non_rust(
            "crates/gemdota_web/index.html",
            '<canvas id="canvas"></canvas><button id="loadBtn">Load</button>',
        )
        for crate, path, bad in (
            ("native", "crates/gemdota_native/src/main.rs", "fn update_title(&mut self) {}"),
            ("native", "crates/gemdota_native/src/main.rs", "window.set_title(&title);"),
            ("native", "crates/gemdota_native/src/main.rs", "let s = self.presenter.transport_status(at);"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn transport_pause(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn transport_resume(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn transport_speed(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn transport_seek(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn set_perspective(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn transport_status(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn center_hero(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub fn secret_chrome_button(&mut self) {}"),
            ("web", "crates/gemdota_web/src/lib.rs", "pub unsafe fn secret_unsafe() {}"),
            ("web", "crates/gemdota_web/src/lib.rs", 'pub extern "C" fn secret_extern() {}'),
            ("web", "crates/gemdota_web/src/lib.rs", "pub const SECRET_FLAG: u32 = 1;"),
            ("web", "crates/gemdota_web/src/extra.rs", "pub fn sneaked_export() {}"),
            ("web", "crates/gemdota_web/src/audio.rs", "pub fn sneaked_audio_export() {}"),
            (
                "web",
                "crates/gemdota_web/src/audio.rs",
                "#[wasm_bindgen(method)]\nfn sneaked_call(this: &BrowserOutlet);",
            ),
            (
                "web",
                "crates/gemdota_web/src/lib.rs",
                "#[wasm_bindgen]\npub struct Sneaky { pub leaked_getter: u32 }",
            ),
            (
                "web",
                "crates/gemdota_web/src/extra.rs",
                "#[wasm_bindgen(getter)]\nfn private_getter() -> u32 { 0 }",
            ),
        ):
            with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G33"):
                gates.no_host_transport_chrome(crate, path, bad)
        for path, bad in (
            ("crates/gemdota_web/index.html", '<button id="playPause">Pause</button>'),
            ("crates/gemdota_web/index.html", '<button id="seekBack">-5s</button>'),
            ("crates/gemdota_web/index.html", '<button data-side="radiant">Radiant</button>'),
            ("crates/gemdota_web/index.html", '<input id="scrubber" type="range">'),
            ("crates/gemdota_web/index.html", "client.transport_seek(t, 10);"),
            ("crates/gemdota_web/client.js", "client.set_perspective(t, side);"),
            ("crates/gemdota_web/client.js", "function fmtClock(ms) { return ''; }"),
            ("crates/gemdota_web/client.js", "document.title = 'Paused';"),
        ):
            with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G33"):
                gates.check_non_rust(path, bad)

    def test_g34_enforces_dashboard_scope(self):
        good = (
            'keep(element(top, "TopBarMainNav")?, &["TopBarHome", "TopBarHeroes", '
            '"TopBarCollection", "TopBarLearn"]); '
            'keep(element(top, "TopBarRightButtons")?, &["DOTAQuitButton"]); '
            'let _ = (MenuPage::Ladder, "TopBarWatch"),;'
        )
        gates.dashboard_scope("crates/gemdota_ui/src/menu/dashboard.rs", good)
        for bad in (
            '"TopBarWatch"',
            '"TopBarMods"',
            '"TopBarArcade"',
            '"TopBarArmory"',
            '"TopBarPlus"',
            '"RankedSection"',
            '"DOTAPlus"',
            '"RankTier"',
            '"FriendList"',
            '"Shards"',
            '"PlaySlideOut"',
        ):
            # Other files are unaffected by G34.
            gates.dashboard_scope("crates/gemdota_ui/src/menu/pick.rs", bad)
            for scoped in (
                "crates/gemdota_ui/src/menu/dashboard.rs",
                "crates/gemdota_client/src/menu.rs",
                "crates/gemdota_ui/assets/menu/queue.xml",
            ):
                with self.subTest(scoped=scoped, bad=bad), self.assertRaisesRegex(SystemExit, "G34"):
                    gates.dashboard_scope(scoped, bad)

    def test_g35_forbids_hud_and_draft_pruning_and_silent_loaders(self):
        good = (
            "contents.children.extend(content.children);\n"
            "let children = &mut element(&mut group, \"HeroList\")?.children;\n"
            "let sheet = stock.layout(\"DOTAHUDShop\")?;\n"
        )
        for path in (
            "crates/gemdota_ui/src/hud.rs",
            "crates/gemdota_ui/src/hud/shop.rs",
            "crates/gemdota_ui/src/menu/pick.rs",
        ):
            gates.no_hud_draft_pruning(path, good)
        for bad in (
            'shop.children.retain(|c| c.id.as_deref() == Some("Main"));',
            'keep(root, &["Main"]);',
            'remove(root, "Stash");',
            "node.children.clear();",
            "contents.children = content.children;",
            'node.classes.retain(|c| c != "Foo");',
            'node.attributes.retain(|a| a.name != "style");',
            'if let Ok(mut combines) = stock.layout("DOTAShopItemCombines") {}',
            'let _ = stock.layout("DOTAHUDShop").ok();',
            'set_optional_class(ui.toggle(id, "Foo", true))?;',
            'set_optional_var(ui.number(id, "x", 1))?;',
        ):
            # Dashboard scope pruning under G34 stays outside G35.
            gates.no_hud_draft_pruning("crates/gemdota_ui/src/menu/dashboard.rs", bad)
            for path in (
                "crates/gemdota_ui/src/hud.rs",
                "crates/gemdota_ui/src/hud/status.rs",
                "crates/gemdota_ui/src/menu/pick.rs",
            ):
                with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G35"):
                    gates.no_hud_draft_pruning(path, bad)

    def test_g36_enforces_incremental_residency_and_single_render_device(self):
        good_present = "fn attach_gpu() { let rd = RenderDevice::new(device, queue); }\nfn sync_residency() {}"
        good_renderer = '#[cfg(any(test, feature = "snapshot", feature = "fixture"))]\nfn standalone_device() { RenderDevice::new(d, q) }'
        gates.incremental_residency("present", "crates/gemdota_present/src/lib.rs", good_present)
        gates.incremental_residency("present", "crates/gemdota_present/src/capture.rs", "let rd = RenderDevice::new(d, q);")
        gates.incremental_residency("render", "crates/gemdota_render/src/renderer.rs", good_renderer)
        gates.incremental_residency("render", "crates/gemdota_render/src/resident.rs", "fn admit_model() {}")
        gates.incremental_residency("native", "crates/gemdota_native/src/main.rs", "presenter.attach_gpu(d, q, f, s, b);")
        gates.incremental_residency("web", "crates/gemdota_web/src/lib.rs", "presenter.attach_gpu(d, q, f, s, b);")

        for crate, path, bad in (
            ("present", "crates/gemdota_present/src/lib.rs", "fn rebuild_scene(&mut self) {} let rd = RenderDevice::new(d, q);"),
            ("present", "crates/gemdota_present/src/lib.rs", "fn rebuild_gpu_scene(&mut self) {} let rd = RenderDevice::new(d, q);"),
            ("render", "crates/gemdota_render/src/renderer.rs", "pub fn rebuild_scene(&mut self) {} " + good_renderer),
            ("render", "crates/gemdota_render/src/renderer.rs", "fn ungated() { RenderDevice::new(d, q) }"),
            ("present", "crates/gemdota_present/src/lib.rs", "fn no_device_construction() {}"),
            ("present", "crates/gemdota_present/src/lib.rs", "let a = RenderDevice::new(d, q); let b = RenderDevice::new(d, q);"),
            ("present", "crates/gemdota_present/src/gpu.rs", "let rd = RenderDevice::new(d, q);"),
            ("present", "crates/gemdota_present/src/capture.rs", "let a = RenderDevice::new(d, q); let b = RenderDevice::new(d, q);"),
            ("render", "crates/gemdota_render/src/offscreen.rs", "let rd = RenderDevice::new(d, q);"),
            ("render", "crates/gemdota_render/src/renderer.rs", good_renderer + "\nfn extra() { RenderDevice::new(d, q) }"),
            ("native", "crates/gemdota_native/src/main.rs", "let rd = RenderDevice::new(d, q);"),
            ("web", "crates/gemdota_web/src/lib.rs", "let rd = RenderDevice::new(d, q);"),
        ):
            with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G36"):
                gates.incremental_residency(crate, path, bad)

    def test_g37_forbids_sentinel_world_instance_keys(self):
        good = "let handle = upload.admit_world(&mut renderer, world, b\"world.\", None, [0, 0], false)?;"
        for crate in ("client", "present", "render", "draw"):
            gates.no_sentinel_world_keys(crate, f"crates/gemdota_{crate}/src/lib.rs", good)
        for bad in (
            "const WORLD_KEY: InstanceKey = InstanceKey { slot: 0, generation: 0 };",
            "const WORLD_PROP_KEY: InstanceKey = InstanceKey { slot: 1, generation: 0 };",
            "const WORLD_INSTANCE_KEY: InstanceKey = InstanceKey { slot: 2, generation: 0 };",
            "InstanceKey { slot: u32::MAX - 1, generation: 0 }",
            "InstanceKey { slot: u32::MAX, generation: 0 }",
        ):
            gates.no_sentinel_world_keys("assets", "crates/gemdota_assets/src/world.rs", bad)
            for crate in ("client", "present", "render", "draw"):
                with self.subTest(crate=crate, bad=bad), self.assertRaisesRegex(SystemExit, "G37"):
                    gates.no_sentinel_world_keys(crate, f"crates/gemdota_{crate}/src/lib.rs", bad)

    def test_g38_forbids_runtime_placements_traversal(self):
        good = "for chunk in &world.chunks { admit(chunk); }"
        for crate in ("render", "client", "present", "draw", "engine", "native", "web"):
            gates.no_runtime_world_placements(crate, f"crates/gemdota_{crate}/src/lib.rs", good)
        for bad in (
            "for p in &world.placements { visit(p); }",
            "for p in world.iter_placements() { visit(p); }",
        ):
            # Assets/cooker world and audio soundscape placements remain allowed.
            gates.no_runtime_world_placements("assets", "crates/gemdota_assets/src/world.rs", bad)
            gates.no_runtime_world_placements("cooker", "crates/gemdota_cooker/src/world.rs", bad)
            gates.no_runtime_world_placements("audio", "crates/gemdota_audio/src/engine/ambient.rs", bad)
            for crate in ("render", "client", "present", "draw", "engine", "native", "web"):
                with self.subTest(crate=crate, bad=bad), self.assertRaisesRegex(SystemExit, "G38"):
                    gates.no_runtime_world_placements(crate, f"crates/gemdota_{crate}/src/lib.rs", bad)

    def test_g39_enforces_shader_provenance_allowlist(self):
        allowed = sorted(gates.ALLOWED_SHADERS)
        gates.shader_provenance(allowed)
        self.assertNotIn("crates/gemdota_render/src/shaders/groundring.wgsl", gates.ALLOWED_SHADERS)
        # Probe 8: shader in render/shaders OR anywhere else in the workspace is caught.
        for extra in (
            "crates/gemdota_render/src/shaders/groundring.wgsl",
            "crates/gemdota_anim/src/gpu/extra.wgsl",
            "crates/gemdota_ui/src/custom.wgsl",
        ):
            with self.subTest(extra=extra), self.assertRaisesRegex(SystemExit, "G39"):
                gates.shader_provenance(allowed + [extra])
        with self.assertRaisesRegex(SystemExit, "G39.*stale"):
            gates.shader_provenance(allowed[:-1])
        # Probe 9: inline WGSL inside Rust source is caught.
        gates.no_inline_wgsl("render", "crates/gemdota_render/src/lib.rs", "let src = include_str!(\"shaders/post.wgsl\");")
        for inline in (
            'const WGSL: &str = "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4(1.0); }";',
            'const VS: &str = "@vertex fn vs_main() {}";',
            'const CS: &str = "@compute @workgroup_size(64) fn cs_main() {}";',
        ):
            with self.subTest(inline=inline), self.assertRaisesRegex(SystemExit, "G39"):
                gates.no_inline_wgsl("render", "crates/gemdota_render/src/lib.rs", inline)

    def test_g40_forbids_raw_ui_painters_rgba_literals_and_inline_styles(self):
        good = (
            "let _ = ui.toggle(panel, \"Visible\", true);\n"
            "let identity: [u8; 4] = [255, 255, 255, 255];\n"
            "let axis = [1, 0, 0];\n"
            "#[cfg(test)]\nmod tests { const TEST_RGBA: [u8; 4] = [1, 2, 3, 4]; }"
        )
        for crate, path in (
            ("client", "crates/gemdota_client/src/lib.rs"),
            ("engine", "crates/gemdota_engine/src/ui.rs"),
            ("present", "crates/gemdota_present/src/lib.rs"),
            ("draw", "crates/gemdota_draw/src/lib.rs"),
            ("render", "crates/gemdota_render/src/lib.rs"),
            ("web", "crates/gemdota_web/src/lib.rs"),
            ("native", "crates/gemdota_native/src/main.rs"),
            ("ui", "crates/gemdota_ui/src/draw.rs"),
            ("ui", "crates/gemdota_ui/src/hud/shop.rs"),
            ("ui", "crates/gemdota_ui/src/menu/dashboard.rs"),
        ):
            gates.no_raw_ui_painters(crate, path, good)
        # Canonical constants file and CSS named-color parser function stay outside G40.
        gates.no_raw_ui_painters("assets", gates.CONSTANTS_PATH, "pub const MINIMAP_RADIANT_RGBA: [u8; 4] = [0, 255, 0, 255];")
        gates.no_raw_ui_painters("ui", "crates/gemdota_ui/src/style.rs", 'fn color_base(s: &str) -> Option<[u8; 4]> { Some([255, 0, 0, 255]) }')
        # Probes 1-5: _TINT: [f32; 3], unnamed [u8; 4], u32 hex, helper-returned color, and raw painters in ALL crates incl. ui/draw.rs.
        for bad in (
            "let mut b = OverlayBuilder::new();",
            "builder.push_rect(r, c);",
            'ui.set_inline_style(p, "background-color: red;");',
            'let xml = "<Panel style=\\"width: 10px;\\"/>";',
            "const MY_TINT: [f32; 3] = [0.2, 0.8, 0.3];",
            "const BAR_FILL: [u8; 4] = [10, 20, 30, 255];",
            "const BAR_HEX: u32 = 0xFF00AAFF;",
            "fn bar_bg() -> [u8; 4] { [10, 20, 30, 255] }",
            "fn bar_tint() -> [f32; 3] { [0.2, 0.8, 0.3] }",
            "let tick = [0, 0, 0, 210];",
            "let hex_bytes = [0xE1, 0x38, 0x00, 0xFF];",
            "fn var_alpha(a: u8) -> [u8; 4] { [225, 56, 0, a] }",
            "const GROUPED_HEX: u32 = 0xE1_38_00_FF;",
            "#[cfg(test)]\nuse std::collections::BTreeSet as _T;\n\nconst AFTER_CFG_TEST: [u8; 4] = [225, 56, 0, 255];",
            "#[cfg(test)]\nmod early_tests { const OK: [u8; 4] = [1, 2, 3, 4]; }\n\nconst PROD_AFTER_MOD: [u8; 4] = [225, 56, 0, 255];",
            "let c = Color::rgba(1.0, 0.0, 0.0, 1.0);",
        ):
            for crate, path in (
                ("client", "crates/gemdota_client/src/world_overlay.rs"),
                ("engine", "crates/gemdota_engine/src/ui.rs"),
                ("present", "crates/gemdota_present/src/lib.rs"),
                ("web", "crates/gemdota_web/src/lib.rs"),
                ("native", "crates/gemdota_native/src/main.rs"),
                ("ui", "crates/gemdota_ui/src/draw.rs"),
                ("ui", "crates/gemdota_ui/src/cascade.rs"),
                ("ui", "crates/gemdota_ui/src/native.rs"),
                ("ui", "crates/gemdota_ui/src/style.rs"),
                ("ui", "crates/gemdota_ui/src/text.rs"),
                ("ui", "crates/gemdota_ui/src/hud/shop.rs"),
            ):
                with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G40"):
                    gates.no_raw_ui_painters(crate, path, bad)
        # Also verify raw painters / unnamed colors fail in `render` and `draw`.
        for crate, path in (("render", "crates/gemdota_render/src/lib.rs"), ("draw", "crates/gemdota_draw/src/lib.rs")):
            for bad in (
                "builder.push_rect(r, c);",
                "const MY_TINT: [f32; 3] = [0.2, 0.8, 0.3];",
                "fn bar_bg() -> [u8; 4] { [10, 20, 30, 255] }",
            ):
                with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G40"):
                    gates.no_raw_ui_painters(crate, path, bad)

    def test_g41_enforces_custom_panorama_asset_allowlist(self):
        allowed = sorted(gates.ALLOWED_CUSTOM_UI_ASSETS)
        css_ok = {
            rel: ("a { color: red; }\n" * count)
            for rel, count in gates.ALLOWED_CUSTOM_CSS_RULE_COUNTS.items()
        }
        xml_ok = {
            "crates/gemdota_ui/assets/hud/world_bars.xml": '<root><Panel class="WorldOverlayRoot" /></root>',
            "crates/gemdota_ui/assets/menu/queue.xml": '<root><Label text="#DOTA_FindMatch" /><Label text="--" /></root>',
        }
        gates.custom_ui_assets(allowed, css_ok, xml_ok)
        self.assertNotIn(
            "crates/gemdota_ui/assets/menu/heroes.xml",
            gates.ALLOWED_CUSTOM_UI_ASSETS,
        )
        with self.assertRaisesRegex(SystemExit, "G41.*unreviewed"):
            gates.custom_ui_assets(allowed + ["crates/gemdota_ui/assets/hud/custom_bars.xml"])
        # n07: custom CSS file anywhere outside crates/gemdota_ui/assets/ fails G41.
        with self.assertRaisesRegex(SystemExit, "G41.*unreviewed"):
            gates.custom_ui_assets(allowed + ["crates/gemdota_client/assets/bars.css"])
        with self.assertRaisesRegex(SystemExit, "G41.*stale"):
            gates.custom_ui_assets(allowed[:-1])
        # Probe 13: adding a new CSS rule to hud.css fails G41.
        css_extra = dict(css_ok)
        css_extra["crates/gemdota_ui/assets/hud/hud.css"] += "\n#SneakyRule { width: 100px; }\n"
        with self.assertRaisesRegex(SystemExit, "G41.*rule count"):
            gates.custom_ui_assets(allowed, css_extra, xml_ok)
        # n04: inline style= in custom Panorama XML fails G41.
        xml_inline = dict(xml_ok)
        xml_inline["crates/gemdota_ui/assets/hud/world_bars.xml"] = (
            '<root><Panel style="width: 40px; background-color: #ff00ff;" /></root>'
        )
        with self.assertRaisesRegex(SystemExit, "G41.*inline style"):
            gates.custom_ui_assets(allowed, css_ok, xml_inline)
        # n05: raw hardcoded English text= in custom Panorama XML fails G41.
        xml_text = dict(xml_ok)
        xml_text["crates/gemdota_ui/assets/menu/queue.xml"] = (
            '<root><Label text="Smuggled English text" /></root>'
        )
        with self.assertRaisesRegex(SystemExit, "G41.*hardcoded English text"):
            gates.custom_ui_assets(allowed, css_ok, xml_text)

    def test_g42_forbids_per_entity_literals_and_validates_constants_citations(self):
        good = (
            "let aegis = ItemId::AEGIS;\n"
            "let tp = ItemId::TOWN_PORTAL_SCROLL;\n"
            "let h = hud::HeroId::new(raw_id);\n"
            "let zero = HeroId(0);\n"
            'let probe = PlayerText::new("X");\n'
            'let tok = LocaleKey::new("#DOTA_HealthBar_Status_Stunned");\n'
            "#[cfg(test)]\nuse std::collections::BTreeSet as _T;\n"
            "#[cfg(test)]\nmod tests { const X: &str = \"npc_dota_hero_nevermore\"; }"
        )
        gates.no_per_entity_literals("engine", "crates/gemdota_engine/src/ui.rs", good)
        gates.no_per_entity_literals("cooker", "crates/gemdota_cooker/src/scoped.rs", 'let k = "npc_dota_hero_nevermore";')
        gates.no_per_entity_literals("testkit", "crates/gemdota_testkit/src/capture/cases.rs", "let h = HeroId::SHADOW_FIEND;")
        with self.assertRaisesRegex(SystemExit, "G42"):
            gates.no_per_entity_literals(
                "cooker",
                "crates/gemdota_cooker/src/bin/gemdota_cooker.rs",
                'let k = "npc_dota_hero_nevermore";',
            )
        # Probes 10-12: per-entity strings, ability/item keys, numeric IDs, and hardcoded English UI text.
        for bad in (
            'let h = "npc_dota_hero_nevermore";',
            'let m = "modifier_black_king_bar_immune";',
            'let p = "particles/units/heroes/hero_nevermore/nevermore_base_attack.vpcf";',
            'let ab = "nevermore_shadowraze1";',
            'let it = "item_blink";',
            "let h = HeroId::SHADOW_FIEND;",
            "let h = HeroId(11);",
            "let h = HeroId::new(11);",
            "let a = AbilityId::SHADOWRAZE1;",
            "let a = AbilityId(5061);",
            "let a = AbilityId::new(5061);",
            "let e = EffectId::STUNNED;",
            "let e = EffectId(7);",
            "let e = EffectId::new(7);",
            "let i = ItemId::BLINK;",
            "let i = ItemId(1);",
            "let i = ItemId::new(1);",
            "#[cfg(test)]\nuse std::collections::BTreeSet as _T;\nfn is_sf(h: HeroId) -> bool { h == HeroId::new(11) }",
            'let t = PlayerText::new("Stunned");',
            'ui.set_text(panel, "Paused");',
            'let bad_tok = LocaleKey::new("Game Paused");',
            'let s = match kind { StatusKind::Stunned => "STUNNED" };',
        ):
            for crate, path in (
                ("client", "crates/gemdota_client/src/effects.rs"),
                ("engine", "crates/gemdota_engine/src/ui.rs"),
                ("render", "crates/gemdota_render/src/material.rs"),
                ("ui", "crates/gemdota_ui/src/hud.rs"),
            ):
                with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G42"):
                    gates.no_per_entity_literals(crate, path, bad)
        # Structured provenance tags + visibility coverage (Probes 6-7).
        parsed = gates.parse_constants(
            "/// Speed (`3000.0`). [source: convar:dota_camera_speed=3000.0]\n"
            "pub const CAMERA_SPEED_Q16: i64 = 3000 * Q16;\n"
        )
        self.assertEqual(len(parsed), 1)
        for bad_const in (
            "pub const UNDOCUMENTED: i64 = 42;\n",
            "pub(crate) const HIDDEN_CONST: i64 = 42;\n",
            "pub static HIDDEN_STATIC: i64 = 42;\n",
            "const PRIVATE_CONST: i64 = 42;\n",
            "/// Invented prose citation without structured tag.\npub const PROSE_ONLY: i64 = 42;\n",
            "/// Mismatched default. [source: convar:dota_friendly_color=0,255,0,255]\npub const MINIMAP_RADIANT_RGBA: [u8; 4] = [102, 230, 102, 255];\n",
            "/// Bad kind. [source: madeup:foo]\npub const BAD_KIND: i64 = 1;\n",
        ):
            with self.subTest(bad_const=bad_const), self.assertRaisesRegex(SystemExit, "G42"):
                gates.parse_constants(bad_const)
        # Exceeding MAX_UNVERIFIED_CONSTANTS fails G42.
        too_many_unverified = "".join(
            f"/// X. [source: UNVERIFIED:test]\npub const U_{idx}: u32 = {idx};\n"
            for idx in range(gates.MAX_UNVERIFIED_CONSTANTS + 1)
        )
        with self.assertRaisesRegex(SystemExit, "G42.*UNVERIFIED"):
            gates.parse_constants(too_many_unverified)

        # Install provenance verification rejects wrong values & nonexistent shaders when DOTA_DIR is set.
        dota_env = os.environ.get("DOTA_DIR")
        if dota_env:
            dota_install = Path(dota_env)
            with self.assertRaisesRegex(SystemExit, "provenance:.*dota_friendly_color"):
                gates.verify_provenance_against_install(
                    dota_install,
                    constants_text=(
                        "/// Wrong default. [source: convar:dota_friendly_color=102,230,102,255]\n"
                        "pub const MINIMAP_RADIANT_RGBA: [u8; 4] = [102, 230, 102, 255];\n"
                    ),
                )
            with self.assertRaisesRegex(SystemExit, "provenance:.*nonexistent shader"):
                gates.verify_provenance_against_install(
                    dota_install,
                    constants_text="",
                    shaders_map={"crates/gemdota_render/src/shaders/bloom.wgsl": "bloom_vulkan_50_ps.vcs"},
                )
            with self.assertRaisesRegex(SystemExit, "provenance:.*nonexistent VPK asset"):
                gates.verify_provenance_against_install(
                    dota_install,
                    constants_text=(
                        '/// Missing. [source: vpk:particles/does_not_exist.vpcf_c]\n'
                        'pub const MISSING: &str = "particles/does_not_exist.vpcf";\n'
                    ),
                )
            with self.assertRaisesRegex(SystemExit, "provenance:.*binary string"):
                gates.verify_provenance_against_install(
                    dota_install,
                    constants_text=(
                        "/// Fake symbol. [source: binary:C_DOTA_BaseNPC::UpdateSelectionRing]\n"
                        "pub const FAKE_SYM: f32 = 1.0;\n"
                    ),
                )
            # n23: nonexistent kv: VPK path or key fails install provenance verification.
            with self.assertRaisesRegex(SystemExit, "provenance:.*nonexistent KV"):
                gates.verify_provenance_against_install(
                    dota_install,
                    constants_text=(
                        "/// Missing KV. [source: kv:scripts/no_such_file.txt=ring_width]\n"
                        "pub const FAKE_KV: f32 = 7.0;\n"
                    ),
                )
            # n24: nonexistent shader: tag in constants.rs fails install provenance verification.
            with self.assertRaisesRegex(SystemExit, "provenance:.*nonexistent shader"):
                gates.verify_provenance_against_install(
                    dota_install,
                    constants_text=(
                        "/// Missing shader. [source: shader:no_such_shader.vcs]\n"
                        "pub const FAKE_SHADER: f32 = 7.0;\n"
                    ),
                )

    def test_g43_enforces_cooker_isolation(self):
        # Runtime gemdota_assets/Cargo.toml must obey strict dependency allowlist, zero
        # cooker features, and zero build scripts (including [package] build and target sections).
        clean_manifest = {
            "package": {"name": "gemdota_assets"},
            "features": {"default": [], "cache": []},
            "dependencies": {
                "blake3": {"workspace": True},
                "bytemuck": {"workspace": True},
                "gemdota_wire": {"workspace": True},
                "libm": {"workspace": True},
                "lz4_flex": {"workspace": True},
                "ruzstd": {"workspace": True},
                "thiserror": {"workspace": True},
            },
            "target": {
                'cfg(target_arch = "wasm32")': {
                    "dependencies": {"blake3": {"workspace": True}},
                    "dev-dependencies": {"wasm-bindgen": {"workspace": True}},
                },
            },
        }
        gates.cooker_isolation_manifest(clean_manifest, has_build_rs=False)
        gates.cooker_isolation_manifest(
            dict(clean_manifest, package={"name": "gemdota_assets", "build": False}),
            has_build_rs=False,
        )
        with self.assertRaisesRegex(SystemExit, "G43.*build script"):
            gates.cooker_isolation_manifest(clean_manifest, has_build_rs=True)
        for bad_build in ("custom_build.rs", True):
            bad_pkg = dict(clean_manifest, package={"name": "gemdota_assets", "build": bad_build})
            with self.subTest(build=bad_build), self.assertRaisesRegex(SystemExit, "G43.*build script"):
                gates.cooker_isolation_manifest(bad_pkg)
        for bad_feat in ("cook", "match-data"):
            bad_manifest = dict(clean_manifest, features={bad_feat: []})
            with self.subTest(feat=bad_feat), self.assertRaisesRegex(SystemExit, "G43.*feature"):
                gates.cooker_isolation_manifest(bad_manifest)
        for bad_dep in (
            "gemdota_cooker",
            "gemdota_anim",
            "gemdota_ui",
            "image",
            "heatel",
            "heatel_dota",
            "miniz_oxide",
            "png",
            "resvg",
            "ctt-astcenc",
            "ctt-etcpak",
            "zune-jpeg",
            "texture2ddecoder",
            "zstd",
            "zstd-safe",
            "zstd-sys",
            "dotaoss_core",
            "serde_json",
        ):
            for group in ("dependencies", "dev-dependencies", "build-dependencies"):
                bad_manifest = dict(clean_manifest, **{group: {bad_dep: {"workspace": True}}})
                with (
                    self.subTest(scope="top", group=group, dep=bad_dep),
                    self.assertRaisesRegex(SystemExit, "G43"),
                ):
                    gates.cooker_isolation_manifest(bad_manifest)
            bad_target = dict(
                clean_manifest,
                target={
                    'cfg(not(target_arch = "wasm32"))': {
                        "dependencies": {bad_dep: {"workspace": True}},
                    },
                },
            )
            with self.subTest(scope="target", dep=bad_dep), self.assertRaisesRegex(SystemExit, "G43"):
                gates.cooker_isolation_manifest(bad_target)
        # Transitive assets layer rule rejects cooker, miniz_oxide, C zstd, and indirect heavy deps.
        for bad in ("gemdota_cooker", "heatel", "heatel_dota", "miniz_oxide", "zstd", "zstd-sys", "resvg", "ctt-astcenc", "wgpu"):
            def assets_graph(c, _t, dep=bad):
                if c == "assets":
                    yield dep, set()

            with (
                self.subTest(assets_transitive=bad),
                patch.object(gates, "tree", assets_graph),
                self.assertRaisesRegex(SystemExit, f"G30 assets reaches {bad}"),
            ):
                gates.graphs()
        # Direct and transitive layer rules forbid gemdota_cooker across all runtime crates.
        for crate in ("draw", "client", "present", "render", "ui", "feed", "engine"):
            with self.subTest(direct_cooker=crate), self.assertRaisesRegex(SystemExit, "G30"):
                gates.direct_layer_deps(crate, {"dependencies": {"gemdota_cooker": {"workspace": True}}})
        for crate in ("assets", "draw", "client", "render", "ui", "feed", "engine"):
            def layer_graph(c, _t, target_crate=crate):
                if c == target_crate:
                    yield "gemdota_cooker", set()

            with (
                self.subTest(transitive_cooker=crate),
                patch.object(gates, "tree", layer_graph),
                self.assertRaisesRegex(SystemExit, f"G30 {crate} reaches gemdota_cooker"),
            ):
                gates.graphs()

    def test_g44_forbids_frame_path_io(self):
        # Clean native main.rs using NativePackLoader and clean present/src/lib.rs pass.
        clean_native = (
            "use gemdota_native::loader::NativePackLoader;\n"
            "impl ApplicationHandler for WindowHost {\n"
            "    fn window_event(&mut self, event: WindowEvent) {\n"
            "        self.pump_pack_loader();\n"
            "    }\n"
            "}\n"
        )
        gates.no_frame_path_io("crates/gemdota_native/src/main.rs", clean_native)
        gates.no_frame_path_io(
            "crates/gemdota_present/src/lib.rs",
            "pub fn desired_shard_requests(&self) -> Vec<Request> { self.client.desired_shard_requests() }\n",
        )
        # Native loader.rs itself is explicitly allowed to use Cache::load.
        gates.no_frame_path_io(
            "crates/gemdota_native/src/loader.rs",
            "use gemdota_assets::Cache;\nfn f(c: &Cache, p: &Pack, req: Request) { let _ = c.load(p, req); }\n",
        )
        # Negative controls: Cache::*, feed_needed_shards, and frame-path File::open/fs::read fail G44.
        for bad in (
            "use gemdota_assets::{Cache, Pack};\n",
            "let cache = Cache::new(dir);\n",
            "let _ = Cache::load(&cache, &pack, req);\n",
            "let _ = presenter.feed_needed_shards(at, &pack, f);\n",
            "let _ = cache.load(&pack, req);\n",
            'let _ = fs::read("pack.bin");\n',
            'let _ = File::open("pack.desc");\n',
            "impl ApplicationHandler for WindowHost { fn window_event(&mut self) { let _ = fs::read(p); } }\n",
            "impl ApplicationHandler for WindowHost { fn window_event(&mut self) { let _ = File::open(p); } }\n",
        ):
            with self.subTest(native_bad=bad), self.assertRaisesRegex(SystemExit, "G44"):
                gates.no_frame_path_io("crates/gemdota_native/src/main.rs", bad)
        for bad in (
            "pub fn feed_needed_shards(&mut self) {}\n",
            "let _ = Cache::load(&c, &p, req);\n",
            "let _ = std::fs::read(path);\n",
            "let _ = File::open(path);\n",
        ):
            with self.subTest(present_bad=bad), self.assertRaisesRegex(SystemExit, "G44"):
                gates.no_frame_path_io("crates/gemdota_present/src/lib.rs", bad)

    def test_g44_blocks_all_13_allowlist_bypass_probes(self):
        # All 13 known bypass probes must fail G44.
        probes = [
            # 1. .load(&pack, request) with non-'req' variable name
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(cache: &C, pack: &Pack, request: Request) { let _ = cache.load(pack, request); }\n",
            ),
            # 2. feed_all_shards(.., |p, r| c.load(p, r))
            (
                "crates/gemdota_native/src/main.rs",
                "impl WindowHost { fn h(&mut self) { let _ = self.presenter.feed_all_shards(at, &p, |p, r| c.load(p, r)); } }\n",
            ),
            # 3. getter bypass loader.cache().load(..)
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(loader: &L, p: &Pack, r: Request) { let _ = loader.cache().load(p, r); }\n",
            ),
            # 4. fs::read inside impl WindowHost
            (
                "crates/gemdota_native/src/main.rs",
                "impl WindowHost { fn open_rec(&mut self, p: &str) { let _ = fs::read(p); } }\n",
            ),
            # 5. NativePackLoader::open reached from an event/WindowHost handler
            (
                "crates/gemdota_native/src/main.rs",
                "impl WindowHost { fn open_rec(&mut self, d: &str) { let _ = NativePackLoader::open(d); } }\n",
            ),
            # 6. fs::read_dir / fs::metadata / OpenOptions in main.rs
            (
                "crates/gemdota_native/src/main.rs",
                "fn scan(d: &Path) { let _ = fs::read_dir(d); let _ = fs::metadata(d); let _ = OpenOptions::new().read(true).open(d); }\n",
            ),
            # 7. bare read(...) after use std::fs::read
            (
                "crates/gemdota_native/src/main.rs",
                "use std::fs::read;\nfn f(p: &Path) { let _ = read(p); }\n",
            ),
            # 8. fs::read(dir.join(name))
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(dir: &Path, name: &str) { let _ = std::fs::read(dir.join(name)); }\n",
            ),
            # 9. type alias PackCache = gemdota_assets::Cache
            (
                "crates/gemdota_native/src/main.rs",
                "type PackCache = gemdota_assets::Cache;\n",
            ),
            # 10. Frame-path I/O in present/src/*.rs other than lib.rs
            (
                "crates/gemdota_present/src/gpu.rs",
                "fn f(p: &std::path::Path) { let _ = std::fs::read(p); }\n",
            ),
            # 11. Frame-path I/O in gemdota_client/src/**
            (
                "crates/gemdota_client/src/lib.rs",
                "fn f(p: &std::path::Path) { let _ = std::fs::File::open(p); }\n",
            ),
            # 12. Frame-path I/O in gemdota_web/src/**
            (
                "crates/gemdota_web/src/lib.rs",
                "type C = gemdota_assets::Cache;\n",
            ),
            # 13. mount_pack_dir in WindowHost / ApplicationHandler handler path
            (
                "crates/gemdota_native/src/main.rs",
                "impl WindowHost { fn h(&mut self, dir: &str) { let _ = mount_pack_dir(&mut self.presenter, dir, at); } }\n",
            ),
        ]
        for idx, (path, snippet) in enumerate(probes, 1):
            with self.subTest(probe=idx, path=path), self.assertRaisesRegex(SystemExit, "G44"):
                gates.no_frame_path_io(path, snippet)

    def test_g44_blocks_r2_method_braced_and_sync_loader_probes(self):
        probes = [
            # 1. Method-form Path::read_dir()
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(p: &std::path::Path) { let _ = p.read_dir(); }\n",
            ),
            # 2. Method-form Path::metadata()
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(p: &std::path::Path) { let _ = p.metadata(); }\n",
            ),
            # 3. Method-form Path::is_dir()
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(p: &std::path::Path) { let _ = p.is_dir(); }\n",
            ),
            # 4. Braced import `use std::{fs as x};`
            (
                "crates/gemdota_native/src/main.rs",
                "use std::{fs as x, path::Path};\nfn f(p: &Path) { let _ = x::read(p); }\n",
            ),
            # 5. Sync loader helper `scan_recordings_dir` called inside WindowHost
            (
                "crates/gemdota_native/src/main.rs",
                "impl WindowHost { fn refresh(&mut self, d: &Path) { let _ = scan_recordings_dir(d); } }\n",
            ),
            # 6. Sync loader helper `read_recording_sync` called inside ApplicationHandler
            (
                "crates/gemdota_native/src/main.rs",
                "impl ApplicationHandler for WindowHost { fn open(&mut self, p: &str) { let _ = read_recording_sync(p); } }\n",
            ),
            # 7. Method-form Path::exists()
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(p: &std::path::Path) -> bool { p.exists() }\n",
            ),
            # 8. Method-form Path::is_file()
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(p: &std::path::Path) -> bool { p.is_file() }\n",
            ),
            # 9. Method-form Path::canonicalize()
            (
                "crates/gemdota_native/src/main.rs",
                "fn f(p: &std::path::Path) { let _ = p.canonicalize(); }\n",
            ),
        ]
        for idx, (path, snippet) in enumerate(probes, 1):
            with self.subTest(probe=idx, path=path), self.assertRaisesRegex(SystemExit, "G44"):
                gates.no_frame_path_io(path, snippet)

    def test_g48_forbids_cooker_and_assets_gameplay_kv_parsing(self):
        good = (
            'let model = node.trimmed("Model");\n'
            'let radius = node.trimmed("RingRadius");\n'
            'let hbo = node.trimmed("HealthBarOffset");\n'
            'let anim = node.trimmed("AbilityCastAnimation");\n'
            '#[cfg(test)]\nmod tests { const OK: &str = "AbilityValues"; }\n'
        )
        gates.no_cooker_gameplay_stats("cooker", "crates/gemdota_cooker/src/catalog.rs", good)
        gates.no_cooker_gameplay_stats("assets", "crates/gemdota_assets/src/descriptor.rs", good)
        gates.no_cooker_gameplay_stats(
            "cooker",
            "crates/gemdota_cooker/tests/scenarios/world.rs",
            'let _ = "AbilityValues";',
        )
        for crate, path in (
            ("cooker", "crates/gemdota_cooker/src/hud.rs"),
            ("cooker", "crates/gemdota_cooker/src/scoped.rs"),
            ("assets", "crates/gemdota_assets/src/descriptor.rs"),
            ("assets", "crates/gemdota_assets/src/hud.rs"),
        ):
            for bad in (
                'use heatel_dota::tooltips::TooltipData;\n',
                'use heatel_dota::{shops, tooltips};\n',
                'let parsed = TooltipData::read(&[], &[], scripts);\n',
                'pub struct AbilitySpecials {}\n',
                'pub struct AbilityFxParams {}\n',
                'let v = node.get("AbilityValues");\n',
                'let v = node.get("abilityvalues");\n',
                'let v = node.get("AbilitySpecial");\n',
                'let v = node.get("AbilityCooldown");\n',
                'let v = node.get("AbilityManaCost");\n',
                'let v = node.get("abilitymanacost");\n',
                'let dmg = node.trimmed("AttackDamageMin");\n',
                'let armor = node.trimmed("ArmorPhysical");\n',
                'let hp = node.trimmed("StatusHealth");\n',
                'let ms = node.trimmed("MovementSpeed");\n',
                'let str_base = node.trimmed("AttributeBaseStrength");\n',
                'let bat = node.trimmed("AttackRate");\n',
            ):
                with self.subTest(path=path, bad=bad), self.assertRaisesRegex(SystemExit, "G48"):
                    gates.no_cooker_gameplay_stats(crate, path, bad)

    def test_g50_keeps_review_notes_tool_names_and_private_paths_out_of_public_text(self):
        # Literals are split so that this file passes the gate itself.
        for rule, bad in (
            ("review ID", "// P" "2-1: skip cancelled jobs"),
            ("review ID", "/// Released in place (N-P" "0-3)."),
            ("review ID", "// R1-P" "0 and R2-P" "1"),
            ("review ID", "/// Skipped on idle frames (P" "2)."),
            ("review ID", "P" "4_BUDGETS = {}"),
            ("review ID", "// never wipes the atlas (R" "3-1)"),
            ("review ID", "// see S" "62"),
            ("review ID", "fn p" "0_2_transient_failure_recovers() {}"),
            ("review ID", "fn p" "4_late_spawn_renders() {}"),
            ("review ID", "fn n_p" "0_1_boot_reports_the_error() {}"),
            ("review ID", "fn r" "3_1_prefetch_keeps_the_error() {}"),
            ("wave name", "mod wave" "_a2;"),
            ("wave name", "//! Wave" " B3 menu tests"),
            ("wave name", "/// for Phase" " B1 blur passes"),
            ("AI tool", "// Op" "us asked for this"),
            ("AI tool", "// found by Ne" "on"),
            ("AI tool", "# written with clau" "de"),
            ("AI tool", "# ChatG" "PT, Anthro" "pic"),
            ("AI tool", "# Open" "AI"),
            ("AI tool", "# GEMI" "NI review"),
            ("private path", "cd /ho" "me/someone/project"),
        ):
            with self.subTest(bad=bad), self.assertRaisesRegex(SystemExit, f"docs/a.md:2: G50 {rule}"):
                gates.public_notes("docs/a.md", f"first line\n{bad}\n")
        with self.assertRaisesRegex(SystemExit, "G50 wave name"):
            gates.public_notes("tests/scenarios/wave" "_a2.rs", "")

    def test_g50_allows_domain_names_that_look_like_tags(self):
        for good in (
            "G44 frame path", "creep wave 1", "phase_q16", "Phase 2: release the rest",
            "let p0 = p1.lerp(p2, t);", "R8, BC1 and ETC2 textures", "S16 samples at 48 kHz",
            "Q26.6 pixels", "Radiant T1 tower", "P2P link", "fn r8_to_rgba8() {}",
            "libopus and opus voice", 'target_feature = "neon"', "fearless_simd::Neon",
            "point DOTA_DIR at game/dota",
        ):
            with self.subTest(good=good):
                gates.public_notes("docs/a.md", good)

    def test_g50_runs_on_docs_tools_scripts_and_crates(self):
        unseen = {"README.md", "tools/gates.py", "tools/precheck", "crates/gemdota_web/client.js",
                  "crates/gemdota_e2e/tests/scenarios.rs"}

        def scan(path, text):
            if text:
                unseen.discard(path)
            if not unseen:
                raise SystemExit("scanned them all")

        with patch.object(gates, "public_notes", scan), self.assertRaisesRegex(SystemExit, "scanned them all"):
            gates.sources()

    def test_cook_is_loud_rejects_silent_asset_drops_in_cooker(self):
        good = (
            "let bytes = install.read(path)?;\n"
            "let resource = Resource::parse(&bytes)?;\n"
            "let set = AnimationSet::read(&resource)?;\n"
            "let rig = heatel::model::ModelRig::read(&resource)?;\n"
            "let appearance = cosmetics.assemble(&install, template, &[], &mut plan)?;\n"
            "let overview = parse_ordered(raw)?;\n"
            "let n = text.parse::<u32>().ok();\n"
            "let mapped_opt = map.get(k).map(|v| v.len()).unwrap_or_default();\n"
            "let chained_opt = node.trimmed(\"k\").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);\n"
            "let matched = match install.read(path) { Ok(b) => b, Err(e) => return Err(e) };\n"
            "#[cfg(test)]\nmod tests { fn ok() { let _ = install.read(p).ok(); } }\n"
        )
        gates.cook_is_loud("cooker", "crates/gemdota_cooker/src/scoped.rs", good)
        gates.cook_is_loud("client", "crates/gemdota_client/src/lib.rs", "let _ = install.read(p).ok();")
        for bad in (
            "if let Ok(app) = cosmetics.assemble(&install, tpl, &[], &mut plan) {}",
            "let Ok(set) = AnimationSet::read(&res) else { return Ok(default); };",
            "let bytes = install.read(path).ok()?;",
            "let bytes = fs::read(&path).ok();",
            "if install.push_fallback_overlay(&vpk).is_err() { continue; }",
            "let Ok(world_link) = plan.world(&world_path) else { continue; };",
            "let Ok(lumps) = entity_lumps(install, world_path) else { return Ok(None); };",
            "if let Ok(tree) = parse_ordered(raw) {}",
            "let Ok(layout) = read_layout_in(&bytes, &mut budget) else { continue; };",
            "let Ok(resource) = Resource::parse(&bytes) else { return Default::default(); };",
            "let has = model_has_animations(install, path).unwrap_or(false);",
            "install.resource(raw, |r| Ok(SequenceGraph::read_lazy(r).is_ok_and(|g| g.sequences().count() > 1))).unwrap_or(false);",
            "let bytes = install.read(path).unwrap_or_else(|_| Vec::new());",
            "let n = install.read(path).map_or(0, |b| b.len());",
            "if install.read(path).is_ok() {}",
            "if let Err(_) = plan.model(&name, class) { continue; }",
            "let _ = plan.model(&name, class);",
            "_ = plan.model(&name, class);",
            "let b = match install.read(path) { Ok(b) => b, Err(_) => return Ok(()) };",
            "let b = match install.read(path) { Ok(b) => b, _ => Vec::new() };",
            "let b = install.read(\n    &format!(\"{x}\"),\n).ok();",
            "let Ok((a, b)) = plan.world(path) else { continue; };",
            "for lump in entity_lumps(install, p).into_iter().flatten() {}",
            "let cooked = transcode_vsnd_wav(&raw).ok().flatten().unwrap_or(raw);",
            "let imgs = source_from_resource(&res, SourceKind::Layout, &mut b).map(|s| s.images).unwrap_or_default();",
            "let parsed = install.read(p).and_then(|b| Resource::parse(&b)).unwrap_or_default();",
            "let ok_only: Vec<_> = paths.iter().map(|p| install.read(p)).filter_map(Result::ok).collect();",
            "let bytes = install.read(path).or_else(|_| Ok(Vec::new()))?;",
            "let bytes = install.read(path).or(Ok(Vec::new()))?;",
        ):
            with self.subTest(bad=bad), self.assertRaisesRegex(SystemExit, "cook_is_loud"):
                gates.cook_is_loud("cooker", "crates/gemdota_cooker/src/scoped.rs", bad)

    def test_numbers_have_reasons_ratchets_unexplained_constants(self):
        src = (
            "// Documented first\n"
            "const EXPLAINED_A: u32 = 10;\n"
            "const INHERITED_NOT_EXPLAINED: u32 = 20;\n"
            "//\n"
            "const EMPTY_COMMENT: u32 = 30;\n"
            "const INLINE: f32 = 3.5; // inline explanation\n"
            "const STR_ONLY: &str = \"v1\";\n"
            "\n"
            "const MYSTERY: u32 = 42;\n"
            "#[cfg(test)]\n"
            "mod tests { const TEST_ONLY: u32 = 99; }\n"
        )
        found = gates.find_unexplained_constants("crates/gemdota_client/src/lib.rs", src)
        self.assertEqual(
            found,
            [
                ("crates/gemdota_client/src/lib.rs", "INHERITED_NOT_EXPLAINED"),
                ("crates/gemdota_client/src/lib.rs", "EMPTY_COMMENT"),
                ("crates/gemdota_client/src/lib.rs", "MYSTERY"),
            ],
        )
        # Test/bench crates and tests are excluded.
        self.assertEqual(
            gates.find_unexplained_constants("crates/gemdota_testkit/src/lib.rs", src),
            [],
        )
        baseline = (
            "# file\tname\n"
            "crates/gemdota_client/src/lib.rs\tINHERITED_NOT_EXPLAINED\n"
            "crates/gemdota_client/src/lib.rs\tEMPTY_COMMENT\n"
            "crates/gemdota_client/src/lib.rs\tMYSTERY\n"
        )
        gates.numbers_have_reasons(gates.collections.Counter(found), baseline)
        # Adding a new unexplained constant fails closed.
        with self.assertRaisesRegex(SystemExit, "numbers_have_reasons.*new numeric"):
            gates.numbers_have_reasons(
                gates.collections.Counter(
                    found + [("crates/gemdota_client/src/lib.rs", "NEW_MAGIC")]
                ),
                baseline,
            )
        # Documenting an existing constant requires shrinking the baseline.
        with self.assertRaisesRegex(SystemExit, "numbers_have_reasons.*stale"):
            gates.numbers_have_reasons(gates.collections.Counter(), baseline)

    def test_workarounds_end_requires_until_headers_and_binds_to_dotaoss_proto(self):
        proto_syms = frozenset({
            "StatusFlags::HIDDEN_BODY",
            "ForcedView.height",
        })
        tables = {
            rel: (
                f"# until: {sym}\n"
                + ("row\t187\tarc\n" if marker == "arc" else "row\t1\n")
            )
            for rel, (sym, marker) in gates.WORKAROUND_TABLES.items()
        }
        gates.workarounds_end(tables, proto_symbols=proto_syms)

        # Removing `# until:` from any workaround table fails closed.
        missing_header = dict(tables)
        missing_header["crates/gemdota_engine/data/latches.tsv"] = "row\t1\n"
        with self.assertRaisesRegex(SystemExit, "workarounds_end.*requires"):
            gates.workarounds_end(missing_header, proto_symbols=proto_syms)

        # Adding an unclassified table or renaming a workaround table fails closed.
        renamed = dict(tables)
        renamed["crates/gemdota_engine/data/latches_extra.tsv"] = renamed.pop(
            "crates/gemdota_engine/data/latches.tsv"
        )
        with self.assertRaisesRegex(SystemExit, "workarounds_end.*unclassified"):
            gates.workarounds_end(renamed, proto_symbols=proto_syms)

        # Trailing whitespace on the `arc` cell must NOT bypass header enforcement.
        trailing_arc = dict(tables)
        trailing_arc["crates/gemdota_engine/data/visual_lift.tsv"] = "row\t187\tarc \n"
        with self.assertRaisesRegex(SystemExit, "workarounds_end.*requires"):
            gates.workarounds_end(trailing_arc, proto_symbols=proto_syms)

        # Landing a new protocol symbol in `dotaoss_proto` immediately turns the gate RED.
        with self.assertRaisesRegex(SystemExit, "workarounds_end.*now exists in dotaoss_proto"):
            gates.workarounds_end(
                tables,
                proto_symbols=proto_syms | {"UnitView.visual_template"},
            )

        # Once the workaround table is emptied/removed, the landed symbol passes cleanly.
        cleaned = dict(tables)
        cleaned.pop("crates/gemdota_client/data/hero_mimic.tsv")
        gates.workarounds_end(
            cleaned,
            proto_symbols=proto_syms | {"UnitView.visual_template"},
        )

        # Removing a symbol from PARTIALLY_POPULATED_PROTOCOL_FACTS fails while rows remain.
        fewer_partial = {
            k: v for k, v in gates.PARTIALLY_POPULATED_PROTOCOL_FACTS.items()
            if k != "ForcedView.height"
        }
        with self.assertRaisesRegex(SystemExit, "workarounds_end.*now exists in dotaoss_proto"):
            gates.workarounds_end(tables, proto_symbols=proto_syms, partially_populated=fewer_partial)
        no_arc = dict(tables)
        no_arc["crates/gemdota_engine/data/visual_lift.tsv"] = "perch\t192\t350\n"
        gates.workarounds_end(no_arc, proto_symbols=proto_syms, partially_populated=fewer_partial)

    def test_particle_coverage_table_enforces_bindings_and_ratchet(self):
        effects = "cast\ta\ta\tparticles/a.vpcf\tout\t0=caster\t1\n"
        constants = 'pub const RING: &str = "particles/ring.vpcf";\n'
        good = (
            "# tracked_systems: 3\n"
            "# max_unbound_needed: 1\n"
            "# max_unbound_open: 0\n"
            "# max_deprecated: 0\n"
            "# max_seasonal: 0\n"
            "# max_missing_ops: 1\n"
            "particles/a.vpcf\tbound\tplayable\teffects: a cast\n"
            "particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast\n"
            "particles/ring.vpcf\tbound\tplayable\tclient_constant\n"
        )
        gates.particle_coverage_table(good, effects, constants)

        # Runtime-bound system still marked unbound_needed fails closed.
        effects_plus_b = effects + "cast\tb\tb\tparticles/b.vpcf\tout\t0=caster\t1\n"
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*not marked `bound`"):
            gates.particle_coverage_table(good, effects_plus_b, constants)

        # Exceeding ceiling fails closed.
        too_many = good.replace("# max_unbound_needed: 1", "# max_unbound_needed: 0")
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*exceeded"):
            gates.particle_coverage_table(too_many, effects, constants)

        # Deleting a row while lowering max_unbound_needed fails tracked_systems.
        deleted = good.replace("# max_unbound_needed: 1", "# max_unbound_needed: 0").replace(
            "# max_missing_ops: 1", "# max_missing_ops: 0"
        ).replace("particles/b.vpcf\tunbound_needed\tmissing_ops:Ropes\tb cast\n", "")
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*tracked_systems"):
            gates.particle_coverage_table(deleted, effects, constants)

        # Relabeling unbound_needed to deprecated fails max_deprecated.
        relabelled = good.replace("# max_unbound_needed: 1", "# max_unbound_needed: 0").replace(
            "\tunbound_needed\t", "\tdeprecated\t"
        )
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*max_deprecated exceeded"):
            gates.particle_coverage_table(relabelled, effects, constants)

        # Loose ceiling after binding forces tightening.
        loose = good.replace("# max_unbound_open: 0", "# max_unbound_open: 1")
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*tighten"):
            gates.particle_coverage_table(loose, effects, constants)

        # Empty or placeholder reason fails closed.
        empty_reason = good.replace("\tb cast\n", "\t\n")
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*empty or placeholder"):
            gates.particle_coverage_table(empty_reason, effects, constants)
        placeholder_reason = good.replace("\tb cast\n", "\tneeds_triage\n")
        with self.assertRaisesRegex(SystemExit, "particle_coverage.*empty or placeholder"):
            gates.particle_coverage_table(placeholder_reason, effects, constants)

    def test_a_colour_is_that_of_the_call_after_the_name_and_not_the_nearest_to_it(self):
        write = lambda rgba: b"\xc7\x85\x4c\xff\xff\xff" + bytes(rgba)
        name = b"\x48\x8d\x35\x00\x00\x00\x00"
        call = lambda at: b"\xe8" + (-at - 5).to_bytes(4, "little", signed=True)
        green, blue = (0, 255, 0, 255), (33, 161, 255, 255)
        text = write(green)
        text += call(len(text))
        name_at = len(text)
        text += name + b"\x90" * 40
        blue_at = len(text)
        text += write(blue)
        text += call(len(text))
        red_at = len(text)
        text += write((255, 0, 0, 255))
        found = [(0, green), (blue_at, blue), (red_at, (255, 0, 0, 255))]
        self.assertEqual(gates._written_for_call(text, name_at, found), blue)
        self.assertIsNone(gates._written_for_call(text, name_at, []))


if __name__ == "__main__":
    unittest.main()
