#!/usr/bin/env python3
"""Fast source checks and resolved, target-specific graph checks."""
import collections
import json
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
CRATES = ROOT / "crates"
WASM = "wasm32-unknown-unknown"
PROBES = {
    "snapshot",
    "deterministic-render",
    "perf-count",
    "perf-scenes",
    "web-probe",
    "fixture",
    "match-data",
    "cook",
    "capture",
}
PRODUCT_DENY = {
    "resvg",
    "usvg",
    "tiny-skia",
    "ctt-astcenc",
    "ctt-etcpak",
    "zune-jpeg",
    "dotaoss_server",
    "tokio",
    "heatel_dota",
    "gemdota2_testkit",
    "gemdota2_e2e",
    "png",
    "texture2ddecoder",
    "meshoptimizer-rs",
    "serde_json",
}
PORTABLE_MATH_METHODS = (
    "powf",
    "powi",
    "exp",
    "exp2",
    "exp_m1",
    "ln",
    "ln_1p",
    "log",
    "log2",
    "log10",
    "sin",
    "cos",
    "tan",
    "sin_cos",
    "asin",
    "acos",
    "atan",
    "atan2",
    "sinh",
    "cosh",
    "tanh",
    "hypot",
    "cbrt",
)
REQUIRED_DISALLOWED_MATH = {
    f"{ty}::{fn}" for ty in ("f32", "f64") for fn in PORTABLE_MATH_METHODS
}
# Only standalone measurement workers read a JS clock. Count each call.
PROBE_CLOCKS = {
    "crates/gemdota2_web/audio/probe/worker.js": 6,
    "crates/gemdota2_assets/tools/worker.js": 6,
    "crates/gemdota2_render/examples/web_match.html": 2,
}
FRAME_PROBES = {
    "crates/gemdota2_render/examples/web_match.html",
    "crates/gemdota2_render/examples/web_probe.html",
}
ESCAPES = ROOT / "tools/gates/escapes.json"

# G39: Every WGSL shader under crates/gemdota2_render/src/shaders/ must trace to a
# reviewed Dota 2 7.42a (build 7029) .vcs shader or core render-pipeline stage.
ALLOWED_SHADERS = {
    "atmosphere.wgsl": "deferred_post_process_vulkan_50_ps.vcs + height_fog + FoW (pre-fog bloom, height fog, 5-tap FoW, distance fog)",
    "bloom.wgsl": "bloom_vulkan_50_ps.vcs (quarter-res HDR bloom downsample and separable Gaussian blur)",
    "blur.wgsl": "Panorama UI gaussian_blur offscreen panel backdrop blur pass",
    "cull.wgsl": "Render pipeline stage: GPU frustum/distance visibility cull compute",
    "motion.wgsl": "Render pipeline stage: GPU particle bracket motion sample compute",
    "overlay.wgsl": "Panorama UI textured/SDF quad and glyph compositor pass",
    "portraitbg.wgsl": "DOTAScenePanel portrait 4-corner gradient/texture backdrop pass",
    "post.wgsl": "deferred_post_process_vulkan_50_ps.vcs (Dota 7029 filmic tonemap, 3D .vcc LUT, selection outline, opaque fog void)",
    "probe.wgsl": "Render pipeline stage: deterministic GPU skinned-vertex probe compute",
    "skin.wgsl": "Render pipeline stage: GPU skeletal bone-palette skinning compute",
    "sky.wgsl": "sky_vulkan_50_ps.vcs (6-face dota_reflection_skybox cubemap pass)",
    "sprite.wgsl": "spritecard_vulkan_50_ps.vcs + projected_vulkan_50_ps.vcs (billboard and ground-projected .vpcf particles)",
    "surface.wgsl": "hero_vulkan_50_ps.vcs + global_lit_simple_vulkan_50_ps.vcs + crystal_vulkan_50_ps.vcs",
    "terrain.wgsl": "multiblend_vulkan_50_ps.vcs (4-layer F_WORLDSPACE_UVS triplanar terrain blend)",
    "types.wgsl": "Shared WGSL structs and deferred_global_light_vulkan_50_ps.vcs / dota_filmic functions",
    "water.wgsl": "water_dota_vulkan_50_ps.vcs (dual-flow planar reflection and refraction water)",
    "wearablemerge.wgsl": "Render pipeline stage: Q16.16 hero wearable bone-palette merge compute",
}

# G41: Every custom Panorama asset under crates/gemdota2_ui/assets/ must be explicitly
# reviewed. Stock VPK layouts/styles are preferred everywhere.
ALLOWED_CUSTOM_UI_ASSETS = {
    "crates/gemdota2_ui/assets/hud/hud.css": "Declarative DOTAHud overlay rules (shop tabs/combines layout, tooltips, replay transport, courier)",
    "crates/gemdota2_ui/assets/hud/world_bars.css": "Native Dota 7029 CDotaHealthBarsLayerRenderer overhead healthbar geometry & palette (plate_6997.tsv + dota_hud_new_healthbar_* + stock creep SVGs)",
    "crates/gemdota2_ui/assets/hud/world_bars.xml": "World-space overhead healthbar overlay root shell hosting pooled native Dota 7029 healthbar plates & stock selection_box marquee",
    "crates/gemdota2_ui/assets/menu/dock.css": "Declarative TopBar right-rail fill, Exit slot mask, and Active Match dock layout",
    "crates/gemdota2_ui/assets/menu/heroes.xml": "TEMPORARY (HeroShowcasePane pending playable-2 replacement by stock DOTAHeroPageV2)",
    "crates/gemdota2_ui/assets/menu/ladder.xml": "Radovid Glicko-2 leaderboard page shell (reuses stock dotastyles + battle stats CSS)",
    "crates/gemdota2_ui/assets/menu/local_lobbies.xml": "Local replays & demo/practice launcher page shell (reuses stock dotastyles + battle stats CSS)",
    "crates/gemdota2_ui/assets/menu/pages.css": "Shared dashboard sub-page geometry and modal backdrop CSS",
    "crates/gemdota2_ui/assets/menu/pregame.css": "Declarative Hero Pick / PreGame overlay rules for planar 2D Panorama rendering",
    "crates/gemdota2_ui/assets/menu/profile.xml": "Radovid account profile page shell (reuses stock dotastyles + battle stats CSS)",
    "crates/gemdota2_ui/assets/menu/queue.css": "Home matchmaking queue card layout CSS",
    "crates/gemdota2_ui/assets/menu/queue.xml": "Home matchmaking & Play queue card shell (uses stock Play button & dotastyles)",
    "crates/gemdota2_ui/assets/menu/queue_controls.css": "Stock dotastyles ButtonPrimary Green/Red gradient rules for queue controls",
    "crates/gemdota2_ui/assets/menu/settings.css": "Declarative PopupSettingsReborn overlay rules",
}

# G42: Universal game-rule ItemId constants permitted in product runtime code.
ALLOWED_ITEM_ID_RULES = {
    "AEGIS",
    "TOWN_PORTAL_SCROLL",
}

CONSTANTS_PATH = "crates/gemdota2_assets/src/dota_7029_constants.rs"


def exceptions(path, text):
    forbid(path, text, "G19 hidden exemption",
           r'cfg_attr\s*\([^]]*\b(?:allow|expect)\s*\(|\bescape\b(?!\s*::\s*\w+\s*\(\s*"[^"]+")')
    for match in re.finditer(r'#\s*!?\s*\[\s*(allow|expect)\s*\((.*?)\)\s*\]', text, re.S):
        name, body = match.groups()
        lint, _, reason = body.partition("reason")
        value = re.fullmatch(r'\s*=\s*"([^"]+)"\s*,?\s*', reason)
        if not value or not value[1].strip():
            raise SystemExit(f"{path}: {name} needs a literal reason")
        yield path, name + ":" + "".join(lint.split()).rstrip(","), value[1]
    for match in re.finditer(r'\bescape\s*::\s*(\w+)\s*\(\s*"([^"]+)"', text):
        yield path, "escape::" + match[1], match[2]


def forbid(path, text, rule, pattern):
    match = re.search(pattern, text)
    if match:
        line = text.count("\n", 0, match.start()) + 1
        raise SystemExit(f"{path}:{line}: {rule}: {match[0]}")


def check_non_rust(path, text):
    if path.endswith(".wgsl"):
        forbid(path, text, "G18 unordered shader work", r"\batomic[A-Z]\w*|\bsubgroup\w+")
    elif path.endswith((".js", ".html")):
        if len(re.findall(r"\brequestAnimationFrame\b", text)) != int(path in FRAME_PROBES):
            raise SystemExit(f"{path}: G1 animation frame callback count changed")
        if path in PROBE_CLOCKS:
            clock = r"\bperformance\.now\s*\(\s*\)"
            if len(re.findall(clock, text)) != PROBE_CLOCKS[path]:
                raise SystemExit(f"{path}: G1 probe clock count changed")
            text = re.sub(clock, "", text)
        forbid(path, text, "G1 host time", r"\b(?:Date\.now|performance\.now|setInterval|setTimeout)\s*\(")
        if path.endswith(".js"):
            forbid(path, text, "G31 thin host JS key map", r"\bKEY_MAP\b|['\"]Key[A-Z]['\"]\s*:")
        if path.startswith("crates/gemdota2_web/"):
            no_host_transport_chrome_web(path, text)


def clock_access(name, path, text):
    if name in {"native", "web"} or path in {
        "crates/gemdota2_engine/src/clock.rs",
        "crates/gemdota2_engine/src/lib.rs",
        "crates/gemdota2_present/src/api.rs",
    }:
        return
    forbid(path, text, "G1 host time import", r"\bHostTime\b|::measured\b")


def single_session_path(name, path, text):
    if name != "feed":
        forbid(
            path,
            text,
            "G21a mode split",
            r"\b(?:SessionMode|ReplayFeed|bind_spectator|pointer_spectator|build_actors_from_app)\b",
        )
    if name in ("client", "present", "native", "web"):
        forbid(
            path,
            text,
            "G21b mode-blind presenter/hosts",
            r"\bPlayout\b|\bTimeline\s*::|\breplay_\w+|\b(?:Presenter|Client)\s*::\s*(?:live|replay)\b",
        )


def decoder_boundary(name, path, text):
    if (
        name in ("draw", "client", "present", "render", "native", "web")
        and "/src/" in path
        and not path.startswith("crates/gemdota2_client/src/hydrate/")
    ):
        forbid(
            path,
            text,
            "G26 decoder boundary",
            r"\bheatel(?:_dota)?\s*::|\bread_layout\b|\bSequenceGraph\s*::\s*read\b",
        )


def no_device_limits(name, path, text):
    if (
        name in ("client", "present", "native", "web", "render")
        and "/src/" in path
        and path not in ("crates/gemdota2_present/src/gpu.rs", "crates/gemdota2_render/src/device.rs")
    ):
        forbid(
            path,
            text,
            "G28 device-dependent limits branching",
            r"\.limits\s*\(\s*\)|\bmax_buffer_size\b|\bLimits\s*::\s*from_device\b",
        )


def single_pack_residency(name, path, text):
    if name not in ("engine", "assets"):
        forbid(path, text, "G24 single pack residency", r"\bMountedPack\b")
        if not (name == "render" and "/src/" not in path):
            forbid(path, text, "G24 single pack residency", r"\bAssets\s*::\s*new\b")


def thin_hosts(name, path, text):
    if name in ("native", "web") and "/src/" in path:
        forbid(
            path,
            text,
            "G31 thin host import",
            r"\bgemdota2_(?:engine|feed|render|ui|audio|anim|particles|client|draw)\s*::",
        )
        forbid(
            path,
            text,
            "G31 thin host table",
            r'\bfn\s+(?:key_name|parse_perspective|format_replay_title)\b|\bKeyCode\s*::\s*KeyA\b|\bSPEED_STEPS\b|"(?:radiant|dire|spectator)"|\bSpeed\s*::',
        )


ALLOWED_WEB_EXPORTS = {
    "open_menu",
    "launch_demo",
    "launch_practice",
    "open_recording",
    "incoming",
    "outgoing",
    "phase",
    "on_disconnect",
    "take_host_commands",
    "begin_connect",
    "disconnect",
    "on_connect_error",
    "select_keymap",
    "resize",
    "key_event",
    "pointer_event",
    "wheel_event",
    "begin_pack",
    "mount_pack_index",
    "desired_pack_shards",
    "push_pack_shard",
    "pack_shard_failed",
    "hydrate_pack",
    "pack_status",
    "attach_canvas",
    "present",
    "attach_audio",
}

ALLOWED_WEB_AUDIO_EXPORTS = {
    "attach",
    "render",
    "close",
}


def no_host_transport_chrome_web(path, text):
    forbid(
        path,
        text,
        "G33 no host replay transport chrome",
        r"\b(?:transport_pause|transport_resume|transport_speed|transport_seek|set_perspective|transport_status|center_hero|playPause|seekBack|seekFwd|centerHero|updateControls|fmtClock)\b|data-side\b|<input\b[^>]*type\s*=\s*[\"']?range\b|\bdocument\.title\b",
    )


def no_host_transport_chrome(name, path, text):
    if name in ("native", "web") and "/src/" in path and path != "crates/gemdota2_web/src/capture.rs":
        forbid(
            path,
            text,
            "G33 no host replay transport chrome",
            r"\b(?:transport_pause|transport_resume|transport_speed|transport_seek|set_perspective|transport_status|set_transport_speed|center_hero|update_title|set_title|TransportStatus|SessionMode)\b",
        )
    if (
        name == "web"
        and path.startswith("crates/gemdota2_web/src/")
        and path != "crates/gemdota2_web/src/capture.rs"
    ):
        allowed = {
            "crates/gemdota2_web/src/lib.rs": ALLOWED_WEB_EXPORTS,
            "crates/gemdota2_web/src/audio.rs": ALLOWED_WEB_AUDIO_EXPORTS,
        }.get(path, set())
        fn_pat = (
            r"\bpub\s+(?!\()(?:(?:const|async|unsafe)\s+)*(?:extern\s+(?:\"[^\"]*\"\s+)?)?fn\s+([a-zA-Z0-9_]+)\b"
            r"|#\[[^\]]*wasm_bindgen[^\]]*\]\s*(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:const|async|unsafe)\s+)*(?:extern\s+(?:\"[^\"]*\"\s+)?)?fn\s+([a-zA-Z0-9_]+)\b"
        )
        for match in re.finditer(fn_pat, text):
            fn_name = match.group(1) or match.group(2)
            if fn_name not in allowed:
                line = text.count("\n", 0, match.start()) + 1
                raise SystemExit(
                    f"{path}:{line}: G33 unreviewed web export not in allowlist: {fn_name}"
                )
        for match in re.finditer(r"\bpub\s+(?!\()(?:const|static)\s+([a-zA-Z0-9_]+)\b", text):
            item_name = match.group(1)
            if item_name not in allowed:
                line = text.count("\n", 0, match.start()) + 1
                raise SystemExit(
                    f"{path}:{line}: G33 unreviewed web pub const/static not in allowlist: {item_name}"
                )
        for struct_match in re.finditer(
            r"#\[[^\]]*wasm_bindgen[^\]]*\]\s*pub\s+struct\s+[A-Za-z0-9_]+\s*\{([^}]*)\}",
            text,
        ):
            body = struct_match.group(1)
            body_offset = struct_match.start(1)
            for field_match in re.finditer(r"\bpub\s+(?!\()([a-zA-Z0-9_]+)\s*:", body):
                field_name = field_match.group(1)
                if field_name not in allowed:
                    line = text.count("\n", 0, body_offset + field_match.start()) + 1
                    raise SystemExit(
                        f"{path}:{line}: G33 unreviewed wasm_bindgen pub field not in allowlist: {field_name}"
                    )


def single_gpu_bootstrap(name, path, text):
    if name in ("draw", "client", "present", "native", "web", "testkit", "e2e") or (
        name in ("render", "particles") and "/src/" in path
    ):
        if path != "crates/gemdota2_present/src/gpu.rs" and not path.startswith(
            "crates/gemdota2_testkit/src/capture/"
        ):
            forbid(path, text, "G32 single GPU bootstrap", r"\brequest_(?:adapter|device)\b")


def world_ownership(name, path, text):
    if name != "engine":
        forbid(
            path,
            text,
            "G22 world owner",
            r"\bWorld\s*::\s*(?:new|start|live|replay)\b|\bingest_(?:seat|replay)\b",
        )
    if path == "crates/gemdota2_engine/src/world.rs":
        forbid(
            path,
            text,
            "G22 crate-private world",
            r"\bpub\s+fn\s+(?:new|start|live|replay|ingest\w*|control|set_perspective)\b",
        )


def single_host_clock(name, path, text):
    if name in ("feed", "draw", "client", "present") and "/src/" in path:
        forbid(path, text, "G23 single host clock", r"\bClock\s*(?:::\s*)?<|\bClock\s*::\s*new\b")


def no_empty_err_discard(path, text):
    if "/src/" in path:
        forbid(
            path,
            text,
            "L1 empty error discard",
            r"\.is_err\s*\(\s*\)\s*\{\s*\}|\bErr\s*\([^)]*\)\s*=>\s*(?:\{\s*\}|\(\s*\))",
        )


def feed_no_floats(name, path, text):
    if name == "feed" and "/src/" in path:
        forbid(path, text, "G27b no floats in feed", r"\b(?:f32|f64)\b")


def map_frame_constants(path, text):
    if "/src/" in path:
        forbid(
            path,
            text,
            "G25 hardcoded map frame constant",
            r"\bWORLD_OFFSET\b|\bMAP_SIZE\s*/\s*2\b|\bUNMOUNTED_FOG_BOUNDS\b",
        )


def dashboard_scope(path, text):
    if (
        path in ("crates/gemdota2_ui/src/menu/dashboard.rs", "crates/gemdota2_client/src/menu.rs")
        or path.startswith("crates/gemdota2_ui/assets/menu/")
    ):
        # `#TopBarBackground` toggles stock `.TopBarWatch` only as a CSS class to light up
        # physical slot 3 (where relabeled `#TopBarLearn` / LADDER sits); the `#TopBarWatch`
        # nav tab itself remains forbidden and unmounted.
        text = text.replace('(MenuPage::Ladder, "TopBarWatch"),', "", 1)
        forbid(
            path,
            text,
            "G34 out-of-scope dashboard widget",
            r"TopBarWatch|TopBarMods|TopBarArcade|TopBarArmory|TopBarPlus|RankedSection|DOTAPlus|RankTier|FriendList|Shards|PlaySlideOut",
        )


def no_hud_draft_pruning(path, text):
    if (
        path in ("crates/gemdota2_ui/src/hud.rs", "crates/gemdota2_ui/src/menu/pick.rs")
        or path.startswith("crates/gemdota2_ui/src/hud/")
    ):
        forbid(
            path,
            text,
            "G35 no HUD/draft XML pruning or silent loaders",
            r"\.retain\s*\(|\bkeep\s*\(|\bremove\s*\(|\bchildren\.clear\s*\(|\.\s*children\s*=(?!=)|\bclasses\.retain\s*\(|\battributes\.retain\s*\(|\bif\s+let\s+Ok\s*\([^)]*\)\s*=\s*stock\.layout\b|\bstock\.layout\s*\([^)]*\)\s*\.ok\s*\(|\bset_optional_(?:class|var)\b",
        )


ALLOWED_RENDER_DEVICE_NEW = {
    "crates/gemdota2_present/src/lib.rs": 1,
    "crates/gemdota2_present/src/capture.rs": 1,
}
TEST_ONLY_RENDER_DEVICE_NEW = {
    "crates/gemdota2_render/src/renderer.rs": 1,
}


def incremental_residency(name, path, text):
    if name in ("present", "render") and "/src/" in path:
        forbid(
            path,
            text,
            "G36 no full scene rebuild",
            r"\bfn\s+rebuild(?:_gpu)?_scene\b",
        )
    if name in ("present", "render", "native", "web") and "/src/" in path:
        count = len(re.findall(r"\bRenderDevice\s*::\s*new\b", text))
        if path in TEST_ONLY_RENDER_DEVICE_NEW:
            gated = len(
                re.findall(
                    r'#\[cfg\(any\(test,\s*feature\s*=\s*"snapshot",\s*feature\s*=\s*"fixture"\)\)\]\s*fn\s+\w+[^{]*\{[^}]*\bRenderDevice\s*::\s*new\b',
                    text,
                    re.S,
                )
            )
            if count != TEST_ONLY_RENDER_DEVICE_NEW[path] or gated != count:
                raise SystemExit(
                    f"{path}: G36 RenderDevice::new must be strictly test/snapshot/fixture gated (found {count}, gated {gated})"
                )
            return
        expected = ALLOWED_RENDER_DEVICE_NEW.get(path, 0)
        if expected == 0:
            forbid(
                path,
                text,
                "G36 single RenderDevice owner",
                r"\bRenderDevice\s*::\s*new\b",
            )
        elif count != expected:
            raise SystemExit(
                f"{path}: G36 expected {expected} RenderDevice::new (found {count})"
            )


def no_sentinel_world_keys(name, path, text):
    """G37: forbid sentinel instance keys (`WORLD_*_KEY`, `WORLD_KEY`, `u32::MAX - N`, `slot: u32::MAX`)."""
    if name in ("client", "present", "render", "draw") and "/src/" in path:
        forbid(
            path,
            text,
            "G37 no sentinel instance keys",
            r"u32::MAX\s*-\s*\d|\bslot\s*:\s*u32::MAX\b|\bWORLD_(?:\w*_)?KEY\b",
        )


def no_runtime_world_placements(name, path, text):
    """G38: forbid raw `.placements` or `iter_placements` traversal outside `gemdota2_assets` and audio soundscapes."""
    if name in ("render", "client", "present", "draw", "engine", "native", "web") and "/src/" in path:
        forbid(
            path,
            text,
            "G38 cooked WorldChunks boundary (no runtime placements traversal)",
            r"\.placements\b|\biter_placements\b",
        )


def strip_cfg_test(text):
    """Return only non-test production source preceding an inline `#[cfg(test)]` module."""
    return re.split(r"(?m)^\s*#\[cfg\(test\)\]", text, maxsplit=1)[0]


def shader_provenance(shader_files):
    """G39: every `.wgsl` under crates/gemdota2_render/src/shaders/ must be in ALLOWED_SHADERS."""
    actual = set(shader_files)
    allowed = set(ALLOWED_SHADERS)
    extra = sorted(actual - allowed)
    if extra:
        raise SystemExit(f"G39 unreviewed WGSL shader(s) not in ALLOWED_SHADERS: {extra}")
    stale = sorted(allowed - actual)
    if stale:
        raise SystemExit(f"G39 stale ALLOWED_SHADERS entries missing on disk: {stale}")


def no_raw_ui_painters(name, path, text):
    """G40: forbid raw UI painters, raw RGBA color literals, and Rust inline-style injection in UI/client/engine/present."""
    if "/src/" not in path or path == CONSTANTS_PATH:
        return
    in_scope = name in ("client", "engine", "present") or (
        name == "ui"
        and (
            path in ("crates/gemdota2_ui/src/hud.rs", "crates/gemdota2_ui/src/menu.rs")
            or path.startswith("crates/gemdota2_ui/src/hud/")
            or path.startswith("crates/gemdota2_ui/src/menu/")
        )
    )
    if not in_scope:
        return
    prod = strip_cfg_test(text)
    forbid(
        path,
        prod,
        "G40 raw UI painter or inline-style injection",
        r'\bOverlayBuilder\b|\bpush_rect\b|\bset_inline_style\b|\bstyle\s*=\s*\\?"',
    )
    forbid(
        path,
        prod,
        "G40 raw RGBA/color literal in product UI/client/engine/present",
        r"\b[A-Z0-9_]*(?:RGBA|COLOR|SCRIM)[A-Z0-9_]*\s*:\s*\[(?:u8|f32)\s*;\s*[34]\]"
        r"|\b(?:rgba|color|tint|bg|fg|fill|border_color)\s*:\s*\[\s*(?:\d+(?:\.\d+)?(?:u8|f32)?\s*,\s*){3}\d+(?:\.\d+)?(?:u8|f32)?\s*\]"
        r"|\bColor\s*::\s*(?:rgba|rgb|from_rgba)\b",
    )


def custom_ui_assets(asset_files):
    """G41: every custom asset under crates/gemdota2_ui/assets/ must be in ALLOWED_CUSTOM_UI_ASSETS."""
    actual = set(asset_files)
    allowed = set(ALLOWED_CUSTOM_UI_ASSETS)
    extra = sorted(actual - allowed)
    if extra:
        raise SystemExit(f"G41 unreviewed custom Panorama asset(s) not in ALLOWED_CUSTOM_UI_ASSETS: {extra}")
    stale = sorted(allowed - actual)
    if stale:
        raise SystemExit(f"G41 stale ALLOWED_CUSTOM_UI_ASSETS entries missing on disk: {stale}")


def no_per_entity_literals(name, path, text):
    """G42: forbid per-hero/ability/item/modifier/hero-particle literals in non-test production code."""
    if name in ("testkit", "e2e") or "/src/" not in path or path.startswith("crates/gemdota2_assets/src/cook/"):
        return
    prod = strip_cfg_test(text)
    if path == "crates/gemdota2_audio/src/bindings.rs":
        for edge, role in (("add", "Applied"), ("remove", "Removed")):
            prod = prod.replace(f'Some("modifier_{edge}") => Trigger::Modifier{role},', "", 1)
    forbid(
        path,
        prod,
        "G42 per-entity literal in production code",
        r'"(?:npc_dota_hero_[^"]*|modifier_[^"]*|particles/units/heroes/[^"]*)"'
        r'|\b(?:HeroId|AbilityId|EffectId)\s*::\s*[A-Z]\w*',
    )
    for match in re.finditer(r"\bItemId\s*::\s*([A-Z]\w*)", prod):
        if match.group(1) not in ALLOWED_ITEM_ID_RULES:
            line = prod.count("\n", 0, match.start()) + 1
            raise SystemExit(f"{path}:{line}: G42 unreviewed ItemId constant: {match[0]}")


def parse_dota_7029_constants(text):
    """Parse every `pub const` in dota_7029_constants.rs along with its `///` provenance citation."""
    entries = []
    lines = text.splitlines()
    docs = []
    i = 0
    while i < len(lines):
        stripped = lines[i].strip()
        if stripped.startswith("///"):
            docs.append(stripped.removeprefix("///").strip())
            i += 1
            continue
        if stripped.startswith("pub const "):
            decl = stripped
            while ";" not in decl and i + 1 < len(lines):
                i += 1
                decl += " " + lines[i].strip()
            match = re.match(r"pub\s+const\s+([A-Z0-9_]+)\s*:\s*([^=]+?)\s*=\s*(.+?);", decl)
            if match:
                name, ty, val = match.group(1), match.group(2).strip(), match.group(3).strip()
                citation = " ".join(docs).strip()
                if not citation:
                    raise SystemExit(f"{CONSTANTS_PATH}:{i + 1}: G42 constant {name} missing /// provenance citation")
                entries.append((name, ty, val, citation))
            docs = []
            i += 1
            continue
        if stripped and not stripped.startswith("#["):
            docs = []
        i += 1
    return entries


def print_provenance():
    """Print complete provenance audit table for all non-VPK shaders, custom UI assets, and binary constants."""
    print("=== G39 Shaders (crates/gemdota2_render/src/shaders/*.wgsl) ===")
    for name, source in sorted(ALLOWED_SHADERS.items()):
        print(f"  {name:22s} | {source}")
    print("\n=== G41 Custom Panorama Assets (crates/gemdota2_ui/assets/**) ===")
    for rel, reason in sorted(ALLOWED_CUSTOM_UI_ASSETS.items()):
        print(f"  {rel:48s} | {reason}")
    print(f"\n=== G42 Binary-Verified Dota 7029 Constants ({CONSTANTS_PATH}) ===")
    for name, ty, val, citation in parse_dota_7029_constants((ROOT / CONSTANTS_PATH).read_text()):
        print(f"  {name:36s} | {ty:10s} = {val:36s} | {citation}")


def portable_math(root_deps, clippy_cfg):
    glam = root_deps.get("glam")
    glam_features = glam.get("features", []) if isinstance(glam, dict) else []
    if "libm" not in glam_features or "scalar-math" not in glam_features:
        raise SystemExit("G27a workspace glam must enable the libm and scalar-math features")
    disallowed = set(clippy_cfg.get("disallowed-methods", []))
    missing = sorted(REQUIRED_DISALLOWED_MATH - disallowed)
    if missing:
        raise SystemExit(f"G27a clippy.toml missing portable math rules: {missing}")


def direct_layer_deps(name, package):
    excluded = DIRECT_LAYER_RULES.get(name)
    if not excluded:
        return
    for section in [package, *package.get("target", {}).values()]:
        for dep in section.get("dependencies", {}):
            if dep in excluded:
                raise SystemExit(f"G30 {name} directly depends on {dep}")


def runtime_keys(path, text):
    # Two fields name transitions in the replay evidence schema. They never
    # name a concrete modifier. Keep registration and lookup sites covered.
    if path == "crates/gemdota2_audio/src/bindings.rs":
        for edge, role in (("add", "Applied"), ("remove", "Removed")):
            text = text.replace(f'Some("modifier_{edge}") => Trigger::Modifier{role},', "", 1)
    forbid(path, text, "G2 runtime special case",
           r'"(?:npc_dota_|modifier_|particles/units/)|\b(?:AbilityId|EffectId)::[A-Z]')


def inherited(path, package):
    for section in [package, *package.get("target", {}).values()]:
        for group in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, spec in section.get(group, {}).items():
                if not isinstance(spec, dict) or spec.get("workspace") is not True:
                    raise SystemExit(f"{path}: expected a workspace dependency for {name}")


def sources():
    root = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]
    clippy_cfg = tomllib.loads((ROOT / "clippy.toml").read_text())
    portable_math(root["dependencies"], clippy_cfg)
    for name, spec in root["dependencies"].items():
        if spec.get("default-features") is not False:
            raise SystemExit(f"workspace: default features enabled on {name}")
    for filename in subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0"):
        if re.search(r"\.(?:vpk|dem(?:\.zst)?|drp|v[a-z0-9]+_c|gempack)$", filename, re.I):
            raise SystemExit(f"local content cannot be shipped: {filename}")
        if filename.endswith((".wgsl", ".js", ".html")):
            check_non_rust(filename, (ROOT / filename).read_text())
        if filename.startswith("crates/gemdota2_ui/assets/menu/"):
            dashboard_scope(filename, (ROOT / filename).read_text())

    shader_dir = ROOT / "crates/gemdota2_render/src/shaders"
    shader_provenance([p.name for p in sorted(shader_dir.glob("*.wgsl"))])
    ui_assets_dir = ROOT / "crates/gemdota2_ui/assets"
    custom_ui_assets([p.relative_to(ROOT).as_posix() for p in sorted(ui_assets_dir.rglob("*")) if p.is_file()])
    parse_dota_7029_constants((ROOT / CONSTANTS_PATH).read_text())

    actual = collections.Counter()
    for manifest in sorted(CRATES.glob("*/Cargo.toml")):
        package = tomllib.loads(manifest.read_text())
        inherited(manifest, package)
        if package.get("lints") != {"workspace": True} or "workspace" in package:
            raise SystemExit(f"{manifest}: inherit workspace lints and membership")
        name = manifest.parent.name.removeprefix("gemdota2_")
        direct_layer_deps(name, package)
        if name in ("draw", "engine", "client", "present", "native", "web"):
            entry = "main.rs" if name == "native" else "lib.rs"
            if 'include!("../../../tools/product_guard.rs");' not in (manifest.parent / "src" / entry).read_text():
                raise SystemExit(f"{name}: missing product guard")
        if name in ("engine", "gpu_types", "feed") and "#![deny(clippy::float_arithmetic)]" not in (manifest.parent / "src/lib.rs").read_text():
            raise SystemExit(f"{name}: fixed logic must deny floating-point arithmetic")
        for file in sorted(manifest.parent.rglob("*.rs")):
            path = file.relative_to(ROOT).as_posix()
            text = re.sub(r"(?m)^[ \t]*//.*", "", file.read_text())
            actual.update(exceptions(path, text))
            if name == "e2e":
                forbid(path, text, "ambient test input", r"\b(?:Instant|SystemTime)::now|\b(?:rand|getrandom)\s*::")
                forbid(path, text, "unsourced assertion", r'\b(?:debug_)?assert(?:_eq|_ne)?\s*!')
            clock_access(name, path, text)
            single_session_path(name, path, text)
            decoder_boundary(name, path, text)
            no_device_limits(name, path, text)
            single_pack_residency(name, path, text)
            thin_hosts(name, path, text)
            no_host_transport_chrome(name, path, text)
            single_gpu_bootstrap(name, path, text)
            world_ownership(name, path, text)
            single_host_clock(name, path, text)
            no_empty_err_discard(path, text)
            feed_no_floats(name, path, text)
            map_frame_constants(path, text)
            dashboard_scope(path, text)
            no_hud_draft_pruning(path, text)
            incremental_residency(name, path, text)
            no_sentinel_world_keys(name, path, text)
            no_runtime_world_placements(name, path, text)
            no_raw_ui_painters(name, path, text)
            no_per_entity_literals(name, path, text)
            if name != "feed":
                forbid(path, text, "session adapter", r'\bimpl\b[^{};]*\bSessionPort\s+for\b')
            if name in ("engine", "gpu_types"):
                forbid(path, text, "G14 pure logic", r'\b(?:std|rayon|f32|f64|getrandom|rand|thread_local)\b')
                forbid(path, text, "G16 frame step", r'\b(?:dt|frame_dt|dt_secs)\b|\bdelta\s*:\s*Duration')
            if name in ("native", "web"):
                forbid(path, text, "G7 public surface", r'gemdota2_engine\s*::\s*(?!api\b)\w+')
            if name not in ("testkit", "e2e") and "/src/" in path:
                forbid(path, text, "G20 match rate", r'\bTICKS_PER_SECOND\b|(?:\*|/)\s*30\b')
                runtime_keys(path, text)
    reviewed = collections.Counter((row["file"], row["id"], row["reason"]) for row in json.loads(ESCAPES.read_text()))
    if actual != reviewed:
        raise SystemExit(f"G19 escapes changed\nadded {actual-reviewed}\nremoved {reviewed-actual}")
    print(f"source checks passed, {actual.total()} reviewed exceptions", flush=True)


def tree(crate, target):
    args = ["cargo", "tree", "--locked", "-p", "gemdota2_" + crate,
            "--edges", "normal", "--prefix", "none", "--format", "{p}|{f}"]
    if target:
        args += ["--target", target]
    for line in subprocess.check_output(args, text=True).splitlines():
        package, features = line.removesuffix(" (*)").split("|")
        yield package.split()[0], set(features.split(","))


# Direct normal-dependency forbids enforced per crate Cargo.toml (G30).
# Note: `heatel` remains an intentional permanent dependency of `anim`, `audio`, `ui`,
# and `particles`, so it still appears transitively below crates that depend on them;
# `DIRECT_LAYER_RULES` guarantees `render`, `feed`, and `engine` never re-add it directly.
DIRECT_LAYER_RULES = {
    "draw": {
        "wgpu",
        "gemdota2_engine",
        "gemdota2_feed",
        "gemdota2_client",
        "gemdota2_render",
        "gemdota2_present",
        "heatel",
        "heatel_dota",
    },
    "client": {
        "wgpu",
        "winit",
        "web-sys",
        "js-sys",
        "cpal",
        "gemdota2_render",
        "gemdota2_present",
        "dotaoss_server",
        "tokio",
        "heatel_dota",
    },
    "present": {
        "heatel",
        "heatel_dota",
        "gemdota2_anim",
        "gemdota2_particles",
    },
    "render": {"gemdota2_client", "heatel", "heatel_dota"},
    "ui": {
        "wgpu",
        "gemdota2_render",
        "gemdota2_draw",
        "gemdota2_client",
        "gemdota2_engine",
        "dotaoss_proto",
        "dotaoss_core",
        "heatel_dota",
    },
    "feed": {"gemdota2_client", "gemdota2_ui", "heatel", "heatel_dota"},
    "engine": {"gemdota2_client", "heatel", "heatel_dota"},
}

LAYER_RULES = {
    "draw": {
        "wgpu",
        "gemdota2_engine",
        "gemdota2_feed",
        "gemdota2_client",
        "gemdota2_render",
        "gemdota2_present",
        "heatel",
        "heatel_dota",
    },
    "client": {
        "wgpu",
        "winit",
        "web-sys",
        "js-sys",
        "cpal",
        "gemdota2_render",
        "gemdota2_present",
        "dotaoss_server",
        "tokio",
        "heatel_dota",
    },
    "render": {
        "gemdota2_client",
        "gemdota2_engine",
        "gemdota2_feed",
        "gemdota2_ui",
        "dotaoss_proto",
        "dotaoss_core",
        "heatel_dota",
    },
    "ui": {
        "wgpu",
        "gemdota2_render",
        "gemdota2_draw",
        "gemdota2_client",
        "gemdota2_engine",
        "dotaoss_proto",
        "dotaoss_core",
        "heatel_dota",
    },
    "feed": {
        "wgpu",
        "gemdota2_client",
        "gemdota2_render",
        "gemdota2_particles",
        "tokio",
        "socket2",
        "getrandom",
        "dotaoss_wire",
        "heatel_dota",
    },
    "engine": {
        "wgpu",
        "winit",
        "web-sys",
        "js-sys",
        "cpal",
        "getrandom",
        "socket2",
        "tokio",
        "dotaoss_client",
        "dotaoss_replay",
        "dotaoss_server",
        "dotaoss_wire",
        "gemdota2_client",
        "gemdota2_render",
        "gemdota2_particles",
        "gemdota2_feed",
        "heatel_dota",
    },
}


def graphs():
    for host, target in [("native", None), ("web", WASM)]:
        for name, features in tree(host, target):
            if name in PRODUCT_DENY or features & PROBES:
                raise SystemExit(f"G29 {host} product reaches {name} {features & PROBES}")
        for crate, excluded in LAYER_RULES.items():
            if (CRATES / ("gemdota2_" + crate)).is_dir():
                for name, _ in tree(crate, target):
                    if name in excluded:
                        raise SystemExit(f"G30 {crate} reaches {name} for {host}")


if __name__ == "__main__":
    sources()
    if "--provenance" in sys.argv:
        print_provenance()
    elif "--source-only" not in sys.argv:
        graphs()
