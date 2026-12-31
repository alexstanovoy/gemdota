#!/usr/bin/env python3
"""Fast source checks and resolved, target-specific graph checks."""
import collections
import json
import math
from pathlib import Path
import re
import struct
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
    "fixture",
    "match-data",
    "cook",
    "capture",
}
# Normal-edge product deny list (G29). Note: tree() checks --edges normal;
# blake3 (native & wasm32) and wayland-backend (native) still pull cc via
# [build-dependencies] for native/WASM SIMD assembly and C bindings.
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
    "gemdota_cooker",
    "gemdota_testkit",
    "gemdota_e2e",
    "gemdota_scratch",
    "rayon",
    "png",
    "texture2ddecoder",
    "meshoptimizer-rs",
    "serde_json",
    "zstd",
    "zstd-safe",
    "zstd-sys",
}
PRODUCT_DENY_PREFIXES = ("ctt-",)
ASSETS_FORBIDDEN_FEATURES = {"cook", "match-data"}
# G43: strict direct dependency allowlist for runtime gemdota_assets/Cargo.toml.
ASSETS_ALLOWED_DEPS = {
    "blake3",
    "bytemuck",
    "gemdota_wire",
    "libm",
    "lz4_flex",
    "ruzstd",
    "thiserror",
    "wasm-bindgen",
}
ASSETS_LAYER_DENY = {
    "gemdota_cooker",
    "heatel",
    "heatel_dota",
    "miniz_oxide",
    "png",
    "texture2ddecoder",
    "zune-jpeg",
    "resvg",
    "zstd",
    "zstd-safe",
    "zstd-sys",
    "ctt-astcenc",
    "ctt-etcpak",
    "dotaoss_core",
    "dotaoss_proto",
    "dotaoss_replay",
    "gemdota_audio",
    "gemdota_anim",
    "gemdota_ui",
    "gemdota_particles",
    "gemdota_video",
    "serde_json",
    "dotadem",
    "wgpu",
    "radovid_proto",
    "gemdota_radovid",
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
# Only standalone measurement pages read a JS clock. Count each call.
PROBE_CLOCKS = {
    "crates/gemdota_web/audio/probe/index.html": 1,
    "crates/gemdota_render/examples/web_match.html": 2,
}
# Reviewed I/O timeout/watchdog deadlines in the Web pack loader (G1 exception:
# wall-clock network stall/retry deadlines only; never fed into deterministic simulation).
LOADER_IO_DEADLINES = {
    "crates/gemdota_web/client.js": 2,
    "crates/gemdota_web/pack_worker.js": 3,
}
FRAME_PROBES = {
    "crates/gemdota_web/audio/probe/index.html",
    "crates/gemdota_render/examples/web_match.html",
    "crates/gemdota_render/examples/web_probe.html",
}
ESCAPES = ROOT / "tools/gates/escapes.json"
UNEXPLAINED_CONSTANTS = ROOT / "tools/gates/unexplained_constants.tsv"
PARTICLE_COVERAGE_PATH = "crates/gemdota_cooker/coverage/particles.tsv"
EFFECTS_TABLE_PATH = "crates/gemdota_cooker/data/effects.tsv"
DOTAOSS_PROTO_SRC = ROOT.parent / "dotaoss" / "crates" / "dotaoss_proto" / "src"

# Permanent game/audio/coverage data TSVs under `crates/*/data/*.tsv` (NOT client workarounds).
# Every TSV under `crates/*/data/*.tsv` MUST appear in either `PERMANENT_DATA_TABLES` or
# `WORKAROUND_TABLES` so new or renamed tables never slip past `workarounds_end`.
PERMANENT_DATA_TABLES = frozenset({
    "crates/gemdota_audio/data/bindings.tsv",
    "crates/gemdota_audio/data/criteria.tsv",
    "crates/gemdota_audio/data/edges_disclosed.tsv",
    "crates/gemdota_audio/data/edges.tsv",
    "crates/gemdota_audio/data/replay_events.tsv",
    "crates/gemdota_audio/data/talker.tsv",
    "crates/gemdota_client/data/unreachable_cues_baseline.tsv",
    "crates/gemdota_cooker/data/bodies.tsv",
    "crates/gemdota_cooker/data/effects.tsv",
    "crates/gemdota_cooker/data/forms.tsv",
    "crates/gemdota_cooker/data/gestures.tsv",
    "crates/gemdota_engine/data/aims.tsv",
})

# Client workaround TSV tables that must carry `# until: <dotaoss_proto symbol>` and be removed
# once that protocol field/variant/flag lands and is populated by `dotaoss_sim`.
# Optional second tuple element scopes the check to rows containing that cell marker.
WORKAROUND_TABLES = {
    "crates/gemdota_engine/data/latches.tsv": ("UnitView.latch", None),
    "crates/gemdota_client/data/hero_mimic.tsv": ("UnitView.visual_template", None),
    "crates/gemdota_client/data/hidden_body.tsv": ("StatusFlags::HIDDEN_BODY", None),
    "crates/gemdota_client/data/airborne_poses.tsv": ("ActivityFlags::LEAPING", None),
    "crates/gemdota_client/data/opaque_invis.tsv": ("StatusFlags::OPAQUE_INVISIBLE", None),
    "crates/gemdota_engine/data/lifetime_effects.tsv": ("UnitView.lifetime", None),
    "crates/gemdota_cooker/data/measured.tsv": ("EventKind::EffectEnded", None),
    "crates/gemdota_engine/data/visual_lift.tsv": ("ForcedView.height", "arc"),
}

# Protocol v2 symbols that ALREADY exist in `dotaoss_proto` wire structs/flags, but are not yet
# populated for every case by `dotaoss_sim`. Any other symbol appearing in `dotaoss_proto` turns
# `workarounds_end` RED immediately until the workaround table is deleted.
PARTIALLY_POPULATED_PROTOCOL_FACTS = {
    "StatusFlags::HIDDEN_BODY": (
        "dotaoss_sim omits HIDDEN_BODY on the remaining 4 dash/split modifiers in hidden_body.tsv"
    ),
    "ForcedView.height": (
        "dotaoss_sim omits ForcedView parabolic arc elevation for modifier_mirana_leap"
    ),
}

# G39: Every WGSL shader anywhere under crates/ must trace to a reviewed
# Dota 2 7.42a (build 7029) .vcs shader (verified in shaders_vulkan_dir.vpk) or
# core GPU compute/pipeline stage.
ALLOWED_SHADERS = {
    "crates/gemdota_anim/src/gpu/morph.wgsl": "Animation pipeline stage: GPU vertex morph-target blend compute",
    "crates/gemdota_anim/src/gpu/palette.wgsl": "Animation pipeline stage: GPU Q16.16 bone-palette matrix assembly compute",
    "crates/gemdota_anim/src/gpu/pose.wgsl": "Animation pipeline stage: GPU skeletal keyframe pose evaluation compute",
    "crates/gemdota_anim/src/gpu/timing.wgsl": "Animation pipeline stage: GPU animation cycle timing evaluation compute",
    "crates/gemdota_anim/src/gpu/wide.wgsl": "Animation pipeline stage: GPU wide-clip blend evaluation compute",
    "crates/gemdota_particles/src/gpu/compute/evaluate.wgsl": "Particle pipeline stage: GPU .vpcf operator simulation compute",
    "crates/gemdota_render/src/shaders/atmosphere.wgsl": "shaders/vfx/deferred_post_process_vulkan_50_ps.vcs (pre-fog bloom, height fog, 5-tap FoW, distance fog)",
    "crates/gemdota_render/src/shaders/bloom.wgsl": "shaders/vfx/bloom_dota_vulkan_50_ps.vcs (quarter-res HDR bloom downsample and separable Gaussian blur)",
    "crates/gemdota_render/src/shaders/blur.wgsl": "shaders/vfx/blur_vulkan_50_ps.vcs (Panorama UI gaussian_blur offscreen panel backdrop blur pass)",
    "crates/gemdota_render/src/shaders/cull.wgsl": "Render pipeline stage: GPU frustum/distance visibility cull compute",
    "crates/gemdota_render/src/shaders/gauge.wgsl": "Render pipeline stage: GPU particle rope length and proxy visibility compute, once a draw",
    "crates/gemdota_render/src/shaders/motion.wgsl": "Render pipeline stage: GPU particle bracket motion sample compute",
    "crates/gemdota_render/src/shaders/overlay.wgsl": "shaders/vfx/panorama_vulkan_50_ps.vcs + shaders/vfx/panorama_fancyquad_vulkan_50_ps.vcs (Panorama UI quad/glyph compositor)",
    "crates/gemdota_render/src/shaders/portraitbg.wgsl": "Render pipeline stage: DOTAScenePanel portrait 4-corner gradient/texture backdrop pass",
    "crates/gemdota_render/src/shaders/post.wgsl": "shaders/vfx/deferred_post_process_vulkan_50_ps.vcs (Dota 7029 filmic tonemap, 3D .vcc LUT, selection outline, opaque fog void)",
    "crates/gemdota_render/src/shaders/probe.wgsl": "Render pipeline stage: deterministic GPU skinned-vertex probe compute",
    "crates/gemdota_render/src/shaders/skin.wgsl": "Render pipeline stage: GPU skeletal bone-palette skinning compute",
    "crates/gemdota_render/src/shaders/sky.wgsl": "shaders/vfx/sky_vulkan_50_ps.vcs (6-face dota_reflection_skybox cubemap pass)",
    "crates/gemdota_render/src/shaders/sprite.wgsl": "shaders/vfx/spritecard_vulkan_50_ps.vcs + shaders/vfx/projected_dota_vulkan_50_ps.vcs (billboard, ribbon, and ground-projected .vpcf particles)",
    "crates/gemdota_render/src/shaders/status.wgsl": "Render pipeline stage: lays the pictures of status effects out side by side for surface.wgsl to paint bodies with",
    "crates/gemdota_render/src/shaders/surface.wgsl": "shaders/vfx/hero_vulkan_50_ps.vcs + shaders/vfx/global_lit_simple_vulkan_50_ps.vcs + shaders/vfx/crystal_vulkan_50_ps.vcs",
    "crates/gemdota_render/src/shaders/terrain.wgsl": "shaders/vfx/multiblend_vulkan_50_ps.vcs (4-layer F_WORLDSPACE_UVS triplanar terrain blend)",
    "crates/gemdota_render/src/shaders/types.wgsl": "shaders/vfx/deferred_global_light_vulkan_50_ps.vcs (shared WGSL structs and dota_filmic lighting functions)",
    "crates/gemdota_render/src/shaders/water.wgsl": "shaders/vfx/water_dota_vulkan_50_ps.vcs (dual-flow planar reflection and refraction water)",
    "crates/gemdota_render/src/shaders/wearablemerge.wgsl": "Render pipeline stage: Q16.16 hero wearable bone-palette merge compute",
}

# G41: Every custom Panorama asset under crates/gemdota_ui/assets/ must be explicitly
# reviewed. Stock VPK layouts/styles are preferred everywhere.
ALLOWED_CUSTOM_UI_ASSETS = {
    "crates/gemdota_ui/assets/hud/floaters.css": "Floating damage, gold, heal & mana numbers over units: Radiance with four dark edge copies and the colour of each kind",
    "crates/gemdota_ui/assets/hud/hud.css": "Declarative DOTAHud overlay rules (shop tabs/combines layout, shelves of the shop in the place of its pinned items, tooltips, replay transport, courier and item menus, carried item, gold in the feed, empty top bar places)",
    "crates/gemdota_ui/assets/hud/world_bars.css": "Native Dota 7029 CDotaHealthBarsLayerRenderer overhead healthbar geometry & palette (plate_6997.tsv + dota_hud_new_healthbar_* + stock creep SVGs), the green marquee that build 7029 draws without a sheet, and the blue bars of friends in Colorblind Mode",
    "crates/gemdota_ui/assets/hud/world_bars.xml": "World-space overhead healthbar overlay root shell hosting pooled native Dota 7029 healthbar plates & the marquee of a drag",
    "crates/gemdota_ui/assets/menu/boot_loading.css": "Loading overlay & progress bar CSS, for shader precompilation at boot and for the files of a match the client starts with",
    "crates/gemdota_ui/assets/menu/boot_loading.xml": "Boot-time shader precompilation loading screen overlay shell (blocking Main Menu until 100% compiled), and that of a match the client starts with",
    "crates/gemdota_ui/assets/menu/dock.css": "Declarative TopBar right-rail fill, Exit slot mask, the width of the tab of the replays, and Active Match dock layout",
    "crates/gemdota_ui/assets/menu/ladder.xml": "Ladder page shell: a row of filters over one list of the best hundred (reuses stock dotastyles + battle stats CSS)",
    "crates/gemdota_ui/assets/menu/local_lobbies.xml": "Lobbies page: the stock lobby list of the arcade, and the drawer around the stock room",
    "crates/gemdota_ui/assets/menu/pages.css": "Shared dashboard sub-page geometry, the turn from one page to the next, the forms of the services and the accounts, the strip of filters over the stock list of lobbies, and the lobby drawer with the numbers of the stock play tab",
    "crates/gemdota_ui/assets/menu/pregame.css": "Declarative Hero Pick / PreGame overlay rules for planar 2D Panorama rendering",
    "crates/gemdota_ui/assets/menu/profile.xml": "Lists and forms of the services and the accounts, in the stock page of the match history",
    "crates/gemdota_ui/assets/menu/queue.css": "Home matchmaking queue card layout CSS",
    "crates/gemdota_ui/assets/menu/queue.xml": "Home matchmaking & Play queue card shell (uses stock Play button & dotastyles)",
    "crates/gemdota_ui/assets/menu/queue_controls.css": "Stock dotastyles ButtonPrimary Green/Red gradient rules for queue controls",
    "crates/gemdota_ui/assets/menu/settings.css": "Declarative PopupSettingsReborn overlay rules, and a still in place of the film beside the keys of abilities",
}

# G41: Exact reviewed CSS selector-block (`{`) counts for custom stylesheets under
# crates/gemdota_ui/assets/. Prevents silently sneaking new style overrides into
# existing allowlisted files (such as hud.css).
ALLOWED_CUSTOM_CSS_RULE_COUNTS = {
    "crates/gemdota_ui/assets/hud/floaters.css": 17,
    "crates/gemdota_ui/assets/hud/hud.css": 23,
    "crates/gemdota_ui/assets/hud/world_bars.css": 111,
    "crates/gemdota_ui/assets/menu/boot_loading.css": 7,
    "crates/gemdota_ui/assets/menu/dock.css": 15,
    "crates/gemdota_ui/assets/menu/pages.css": 81,
    "crates/gemdota_ui/assets/menu/pregame.css": 3,
    "crates/gemdota_ui/assets/menu/queue.css": 43,
    "crates/gemdota_ui/assets/menu/queue_controls.css": 3,
    "crates/gemdota_ui/assets/menu/settings.css": 5,
}

# G42: Universal game-rule ItemId constants permitted in product runtime code.
ALLOWED_ITEM_ID_RULES = {
    "AEGIS",
    "TOWN_PORTAL_SCROLL",
}

CONSTANTS_PATH = "crates/gemdota_assets/src/constants.rs"
MAX_UNVERIFIED_CONSTANTS = 9
VALID_SOURCE_KINDS = {"convar", "vpk", "vpk_payload", "shader", "kv", "binary", "derived", "UNVERIFIED"}

# Fallback Dota hero ability / item keys used when the sibling dotaoss registry is absent.
FALLBACK_ENTITY_KEYS = {
    "nevermore_shadowraze1",
    "nevermore_shadowraze2",
    "nevermore_shadowraze3",
    "nevermore_necromastery",
    "nevermore_dark_lord",
    "nevermore_requiem",
    "axe_berserkers_call",
    "axe_battle_hunger",
    "axe_counter_helix",
    "axe_culling_blade",
    "pudge_meat_hook",
    "pudge_rot",
    "pudge_dismember",
    "lina_dragon_slave",
    "lina_light_strike_array",
    "lina_laguna_blade",
    "invoker_quas",
    "invoker_wex",
    "invoker_exort",
    "invoker_invoke",
    "antimage_blink",
    "juggernaut_blade_fury",
    "item_blink",
    "item_black_king_bar",
    "item_magic_wand",
}
_ENTITY_KEYS_CACHE = None


def load_entity_keys():
    """Load live Dota ability and item internal keys from sibling dotaoss registry + fallback set."""
    global _ENTITY_KEYS_CACHE
    if _ENTITY_KEYS_CACHE is not None:
        return _ENTITY_KEYS_CACHE
    keys = set(FALLBACK_ENTITY_KEYS)
    ids_path = ROOT.parent / "dotaoss/crates/dotaoss_proto/registry/ids.txt"
    if ids_path.is_file():
        for line in ids_path.read_text().splitlines():
            parts = line.split()
            if len(parts) == 4 and parts[2] == "live":
                space, _, _, key = parts
                if space == "ability" and "_" in key and not key.startswith(
                    ("generic_", "special_bonus_", "attribute_")
                ):
                    keys.add(key)
                elif space == "item" and key.startswith("item_"):
                    keys.add(key)
    _ENTITY_KEYS_CACHE = frozenset(keys)
    return _ENTITY_KEYS_CACHE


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
        if path in LOADER_IO_DEADLINES:
            deadline = r"\b(?:setTimeout|AbortSignal\.timeout)\s*\("
            if len(re.findall(deadline, text)) > LOADER_IO_DEADLINES[path]:
                raise SystemExit(f"{path}: G1 loader I/O deadline count changed")
            text = re.sub(deadline, "", text)
        forbid(
            path,
            text,
            "G1 host time",
            r"\b(?:Date\.now|performance\.now|setInterval|setTimeout|AbortSignal\.timeout)\s*\(",
        )
        if path.endswith(".js"):
            forbid(path, text, "G31 thin host JS key map", r"\bKEY_MAP\b|['\"]Key[A-Z]['\"]\s*:")
        if path.startswith("crates/gemdota_web/"):
            no_host_transport_chrome_web(path, text)


def clock_access(name, path, text):
    if name in {"native", "web"} or path in {
        "crates/gemdota_engine/src/clock.rs",
        "crates/gemdota_engine/src/lib.rs",
        "crates/gemdota_present/src/api.rs",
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
        and not path.startswith("crates/gemdota_client/src/hydrate/")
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
        and path not in ("crates/gemdota_present/src/gpu.rs", "crates/gemdota_render/src/device.rs")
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
        if name == "cooker":
            if "/src/" in path:
                forbid(
                    path,
                    strip_cfg_test(text),
                    "G24 single pack residency",
                    r"\bAssets\s*::\s*new\b",
                )
        elif not (name == "render" and "/src/" not in path):
            forbid(path, text, "G24 single pack residency", r"\bAssets\s*::\s*new\b")


def thin_hosts(name, path, text):
    if name in ("native", "web") and "/src/" in path:
        forbid(
            path,
            text,
            "G31 thin host import",
            r"\bgemdota_(?:engine|feed|render|ui|audio|anim|particles|client|draw)\s*::",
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
    "admits_recording",
    "on_recording_error",
    "play_recording",
    "watch_player",
    "incoming",
    "outgoing",
    "phase",
    "is_screen_ready",
    "on_disconnect",
    "redials",
    "restore_seat",
    "restore_accounts",
    "wants_avatar",
    "on_avatar_chosen",
    "farewell",
    "is_over",
    "take_host_commands",
    "cursor_side",
    "cursor_picture",
    "begin_connect",
    "disconnect",
    "on_connect_error",
    "select_keymap",
    "resize",
    "key_event",
    "pointer_event",
    "wheel_event",
    "select_pack_root",
    "mount_pack_manifest",
    "pack_work_dirty",
    "desired_pack_jobs",
    "push_decoded_bundle",
    "pack_bundle_failed",
    "worker_decode_bundle",
    "worker_transcode_bundle_lz4",
    "hydrate_pack",
    "has_pack_error",
    "pack_status",
    "attach_canvas",
    "present",
    "attach_audio",
}

ALLOWED_WEB_AUDIO_EXPORTS = {
    "played",
    "play",
}


def no_host_transport_chrome_web(path, text):
    forbid(
        path,
        text,
        "G33 no host replay transport chrome",
        r"\b(?:transport_pause|transport_resume|transport_speed|transport_seek|set_perspective|transport_status|center_hero|playPause|seekBack|seekFwd|centerHero|updateControls|fmtClock)\b|data-side\b|<input\b[^>]*type\s*=\s*[\"']?range\b|\bdocument\.title\b",
    )


def no_host_transport_chrome(name, path, text):
    if name in ("native", "web") and "/src/" in path and path != "crates/gemdota_web/src/capture.rs":
        forbid(
            path,
            text,
            "G33 no host replay transport chrome",
            r"\b(?:transport_pause|transport_resume|transport_speed|transport_seek|set_perspective|transport_status|set_transport_speed|center_hero|update_title|set_title|TransportStatus|SessionMode)\b",
        )
    if (
        name == "web"
        and path.startswith("crates/gemdota_web/src/")
        and path != "crates/gemdota_web/src/capture.rs"
    ):
        allowed = {
            "crates/gemdota_web/src/lib.rs": ALLOWED_WEB_EXPORTS,
            "crates/gemdota_web/src/audio.rs": ALLOWED_WEB_AUDIO_EXPORTS,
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
        if path != "crates/gemdota_present/src/gpu.rs" and not path.startswith(
            "crates/gemdota_testkit/src/capture/"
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
    if path == "crates/gemdota_engine/src/world.rs":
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
        path in ("crates/gemdota_ui/src/menu/dashboard.rs", "crates/gemdota_client/src/menu.rs")
        or path.startswith("crates/gemdota_ui/assets/menu/")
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
        path in ("crates/gemdota_ui/src/hud.rs", "crates/gemdota_ui/src/menu/pick.rs")
        or path.startswith("crates/gemdota_ui/src/hud/")
    ):
        forbid(
            path,
            text,
            "G35 no HUD/draft XML pruning or silent loaders",
            r"\.retain\s*\(|\bkeep\s*\(|\bremove\s*\(|\bchildren\.clear\s*\(|\.\s*children\s*=(?!=)|\bclasses\.retain\s*\(|\battributes\.retain\s*\(|\bif\s+let\s+Ok\s*\([^)]*\)\s*=\s*stock\.layout\b|\bstock\.layout\s*\([^)]*\)\s*\.ok\s*\(|\bset_optional_(?:class|var)\b",
        )


ALLOWED_RENDER_DEVICE_NEW = {
    "crates/gemdota_present/src/lib.rs": 1,
    "crates/gemdota_present/src/capture.rs": 1,
}
TEST_ONLY_RENDER_DEVICE_NEW = {
    "crates/gemdota_render/src/renderer.rs": 1,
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
    """G38: forbid raw `.placements` or `iter_placements` traversal outside `gemdota_assets` and audio soundscapes."""
    if name in ("render", "client", "present", "draw", "engine", "native", "web") and "/src/" in path:
        forbid(
            path,
            text,
            "G38 cooked WorldChunks boundary (no runtime placements traversal)",
            r"\.placements\b|\biter_placements\b",
        )


def _skip_rust_string(text, i):
    """Advance past a Rust normal or raw string literal starting at `i`, returning index after closing quote."""
    n = len(text)
    if text[i] == '"':
        i += 1
        while i < n:
            ch = text[i]
            if ch == "\\":
                i += 2
                continue
            if ch == '"':
                return i + 1
            i += 1
        return n
    if text[i] == "r":
        j = i + 1
        hashes = 0
        while j < n and text[j] == "#":
            hashes += 1
            j += 1
        if j < n and text[j] == '"':
            end_seq = '"' + ("#" * hashes)
            pos = text.find(end_seq, j + 1)
            return n if pos == -1 else pos + len(end_seq)
    return None


def strip_cfg_test(text):
    """Mask only items attributed with `#[cfg(test)]` (preserving line numbers and any production code after them)."""
    chars = list(text)
    n = len(text)
    for m in re.finditer(r"(?m)^[ \t]*#\[cfg\(test\)\]", text):
        i = m.end()
        # Skip whitespace and any chained attributes (`#[...]`) on the same item.
        while i < n:
            while i < n and text[i] in " \t\r\n":
                i += 1
            if i + 1 < n and text[i : i + 2] == "#[":
                depth = 1
                i += 2
                while i < n and depth > 0:
                    if text[i] == "[":
                        depth += 1
                    elif text[i] == "]":
                        depth -= 1
                    elif text[i] == '"':
                        i = _skip_rust_string(text, i)
                        continue
                    i += 1
                continue
            break
        # Advance across the single attributed item (balanced `{ ... }` or terminating `;`).
        depth = 0
        saw_brace = False
        while i < n:
            ch = text[i]
            if ch == '"':
                i = _skip_rust_string(text, i)
                continue
            if ch == "r" and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                end_raw = _skip_rust_string(text, i)
                if end_raw is not None:
                    i = end_raw
                    continue
            if ch == "'" and i + 2 < n:
                if text[i + 1] == "\\" and i + 3 < n and text[i + 3] == "'":
                    i += 4
                    continue
                if text[i + 2] == "'":
                    i += 3
                    continue
            if ch == "{":
                depth += 1
                saw_brace = True
            elif ch == "}":
                depth = max(0, depth - 1)
                if saw_brace and depth == 0:
                    i += 1
                    break
            elif ch == ";" and depth == 0:
                i += 1
                break
            i += 1
        for k in range(m.start(), i):
            if chars[k] != "\n":
                chars[k] = " "
    return "".join(chars)


def strip_fn_body(text, fn_name):
    """Replace the balanced-brace body of `fn <fn_name>(...)` with spaces (preserving line numbers)."""
    m = re.search(rf"\bfn\s+{re.escape(fn_name)}\b[^{{]*\{{", text)
    if not m:
        return text
    depth = 1
    i = m.end()
    n = len(text)
    while i < n and depth > 0:
        ch = text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        i += 1
    body = text[m.end() : i - 1]
    masked = re.sub(r"[^\n]", " ", body)
    return text[: m.end()] + masked + text[i - 1 :]


def shader_provenance(shader_files):
    """G39: every `.wgsl` file across the entire workspace must be in ALLOWED_SHADERS."""
    actual = set(shader_files)
    allowed = set(ALLOWED_SHADERS)
    extra = sorted(actual - allowed)
    if extra:
        raise SystemExit(f"G39 unreviewed WGSL shader(s) not in ALLOWED_SHADERS: {extra}")
    stale = sorted(allowed - actual)
    if stale:
        raise SystemExit(f"G39 stale ALLOWED_SHADERS entries missing on disk: {stale}")


def no_inline_wgsl(name, path, text):
    """G39: forbid inline WGSL shader source (`@vertex`/`@fragment`/`@compute`) inside Rust files."""
    if name in ("testkit", "e2e") or "/src/" not in path or path.endswith("/tests.rs") or "/tests/" in path:
        return
    prod = strip_cfg_test(text)
    forbid(path, prod, "G39 inline WGSL shader in Rust source", r"@(?:vertex|fragment|compute)\b")


_IDENTITY_U8_4 = {
    (0, 0, 0, 0),
    (255, 255, 255, 255),
    (0, 0, 0, 255),
    (0, 1, 2, 3),
}
_IDENTITY_U8_3 = {
    (0, 0, 0),
    (255, 255, 255),
    (1, 0, 0),
    (0, 1, 0),
    (0, 0, 1),
    (0, 1, 2),
    (1, 2, 3),
}


def no_raw_ui_painters(name, path, text):
    """G40: forbid raw UI painters, raw color literals, and Rust inline-style injection."""
    if "/src/" not in path or path == CONSTANTS_PATH or path.endswith("/tests.rs") or "/tests/" in path:
        return
    if name not in ("client", "engine", "present", "draw", "render", "web", "native", "ui"):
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
        "G40 raw color constant or constructor outside constants.rs",
        r"\b(?:const|static)\s+(?:mut\s+)?[A-Z0-9_]+\s*:\s*\[(?:u8|f32)\s*;\s*[34]\]"
        r"|\bColor\s*::\s*(?:rgba|rgb|from_rgba)\b",
    )
    if name in ("ui", "client", "engine", "present", "web", "native"):
        forbid(
            path,
            prod,
            "G40 raw u32 hex color literal outside constants.rs",
            r"\b0x(?:_?[0-9A-Fa-f]){6,8}(?:_?u32)?\b",
        )
        forbid(
            path,
            prod,
            "G40 function returning raw float color literal",
            r"\bfn\s+\w+[^{]*->\s*\[f32\s*;\s*[34]\]\s*\{[^}]*\[\s*-?\d+\.\d+",
        )

    # Scan for non-identity [u8; 3] / [u8; 4] literals (decimal or hex bytes, including
    # 3 fixed RGB bytes paired with a variable alpha expression).
    scan = prod
    if path == "crates/gemdota_ui/src/style.rs":
        scan = strip_fn_body(scan, "color_base")
    elif path == "crates/gemdota_ui/src/motion.rs":
        scan = strip_fn_body(scan, "parse")
    byte_lit = r"(?:0[xX][0-9A-Fa-f]{1,2}|\d{1,3})"
    for match in re.finditer(
        rf"\[\s*({byte_lit})\s*(?:_?u8)?\s*,\s*({byte_lit})\s*(?:_?u8)?\s*,\s*({byte_lit})\s*(?:_?u8)?"
        rf"(?:\s*,\s*(?:({byte_lit})\s*(?:_?u8)?|([A-Za-z_]\w*(?:\.[A-Za-z_]\w*|\[\d+\])?)))?\s*\]",
        scan,
    ):
        rgb = tuple(int(g, 0) for g in match.groups()[:3])
        if any(v > 255 for v in rgb):
            continue
        fourth_lit, fourth_var = match.group(4), match.group(5)
        if fourth_lit is not None:
            a = int(fourth_lit, 0)
            if a > 255 or (*rgb, a) in _IDENTITY_U8_4:
                continue
        elif rgb in _IDENTITY_U8_3:
            continue
        line = scan.count("\n", 0, match.start()) + 1
        raise SystemExit(
            f"{path}:{line}: G40 raw RGB/RGBA byte literal outside constants.rs: {match[0]}"
        )


def count_css_rules(css_text):
    """Count selector rule blocks (`{`) in CSS text after stripping block comments."""
    cleaned = re.sub(r"/\*.*?\*/", "", css_text, flags=re.S)
    return cleaned.count("{")


def custom_ui_assets(asset_files, css_contents=None, xml_contents=None):
    """G41: every custom asset under crates/gemdota_ui/assets/ (and workspace .css/.xml) must be reviewed, match CSS rule counts, and contain zero inline styles or raw English text."""
    actual = set(asset_files)
    allowed = set(ALLOWED_CUSTOM_UI_ASSETS)
    extra = sorted(actual - allowed)
    if extra:
        raise SystemExit(f"G41 unreviewed custom Panorama asset(s) not in ALLOWED_CUSTOM_UI_ASSETS: {extra}")
    stale = sorted(allowed - actual)
    if stale:
        raise SystemExit(f"G41 stale ALLOWED_CUSTOM_UI_ASSETS entries missing on disk: {stale}")
    if css_contents is not None:
        for rel, text in sorted(css_contents.items()):
            expected = ALLOWED_CUSTOM_CSS_RULE_COUNTS.get(rel)
            if expected is None:
                raise SystemExit(f"G41 custom CSS file missing from ALLOWED_CUSTOM_CSS_RULE_COUNTS: {rel}")
            actual_rules = count_css_rules(text)
            if actual_rules != expected:
                raise SystemExit(
                    f"{rel}: G41 custom CSS rule count changed ({actual_rules} != reviewed {expected})"
                )
    if xml_contents is not None:
        for rel, text in sorted(xml_contents.items()):
            cleaned = re.sub(r"<!--.*?-->", lambda m: re.sub(r"[^\n]", " ", m[0]), text, flags=re.S)
            forbid(rel, cleaned, "G41 inline style= in custom Panorama XML", r"\bstyle\s*=")
            for match in re.finditer(r'\btext\s*=\s*"([^"]*)"', cleaned):
                val = match.group(1).strip()
                if val and not val.startswith(("#", "{")) and re.search(r"[A-Za-z]{2,}", val):
                    line = cleaned.count("\n", 0, match.start()) + 1
                    raise SystemExit(
                        f"{rel}:{line}: G41 hardcoded English text in custom Panorama XML (use #DOTA_* or #DotaOSS_* token): {match[0]}"
                    )


def _extract_impl_blocks(text, header_pattern):
    """Extract all balanced-brace `impl ... { ... }` blocks matching `header_pattern`."""
    blocks = []
    for match in re.finditer(header_pattern, text):
        start = match.end() - 1
        depth = 0
        end = len(text)
        for idx in range(start, len(text)):
            ch = text[idx]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    end = idx + 1
                    break
        blocks.append(text[start:end])
    return blocks


def no_frame_path_io(path, text):
    """G44: Strict allowlist preventing pack/file I/O on interactive frame/event paths.

    - `Cache` is allowed ONLY in `crates/gemdota_assets/` and `crates/gemdota_native/src/loader.rs`
      (plus offline `cooker`/`testkit`/`e2e`).
    - Direct filesystem I/O (`std::fs`, `fs::*`, `File::*`, `OpenOptions`, `read_dir`, `metadata`)
      is forbidden across all runtime product `/src/` files of `client`, `present`, `engine`,
      `render`, `draw`, `web`, and `crates/gemdota_native/src/main.rs` (native disk I/O lives
      strictly inside `crates/gemdota_native/src/loader.rs`).
    - `feed_needed_shards` and `.load(pack, req)` calls are forbidden outside `loader.rs`.
    - `feed_all_shards`, `NativePackLoader::open`, and `mount_pack_dir` are forbidden inside
      `impl ApplicationHandler` and `impl WindowHost` event-handler blocks.
    """
    runtime_no_io_crates = (
        "crates/gemdota_client/src/",
        "crates/gemdota_present/src/",
        "crates/gemdota_engine/src/",
        "crates/gemdota_render/src/",
        "crates/gemdota_draw/src/",
        "crates/gemdota_web/src/",
    )
    in_runtime_no_io = path.startswith(runtime_no_io_crates)
    in_native_main = path == "crates/gemdota_native/src/main.rs"
    if not (in_runtime_no_io or in_native_main):
        return
    prod = strip_cfg_test(text)
    forbid(
        path,
        prod,
        "G44 no Cache or pack shard I/O outside crates/gemdota_native/src/loader.rs",
        r"\bCache\b"
        r"|\bfeed_needed_shards\b"
        r"|\.load\s*\(\s*[^,\n)]+,\s*[^)\n]+\)",
    )
    prod_fs = (
        prod.replace("event.metadata()", "")
        if path == "crates/gemdota_web/src/log.rs"
        else prod
    )
    forbid(
        path,
        prod_fs,
        "G44 no direct filesystem I/O in runtime/frame code (native disk I/O lives strictly in crates/gemdota_native/src/loader.rs)",
        r"\bstd\s*::\s*fs\b"
        r"|\buse\s+(?:std\s*::\s*)?fs\b"
        r"|\buse\s+std\s*::\s*\{[^}]*\bfs\b"
        r"|\bfs\s*::\s*\w+"
        r"|\bFile\s*::\s*(?:open|create|options)\b"
        r"|\bOpenOptions\b"
        r"|\.(?:read_dir|metadata|is_dir|is_file|exists|canonicalize)\s*\("
        r"|(?<!\.)\b(?:read_dir|metadata)\s*\(",
    )
    if in_native_main:
        for block in _extract_impl_blocks(
            prod, r"\bimpl\s+(?:ApplicationHandler\s+for\s+WindowHost|WindowHost)\b[^{]*\{"
        ):
            forbid(
                path,
                block,
                "G44 no synchronous pack/recording I/O inside WindowHost or ApplicationHandler",
                r"\bfeed_all_shards\b"
                r"|\bNativePackLoader\s*::\s*open\b"
                r"|\bmount_pack_dir\b"
                r"|\bscan_recordings_dir\b"
                r"|\bread_recording_sync\b",
            )


def no_per_entity_literals(name, path, text):
    """G42: forbid per-entity literals, numeric IDs, live ability/item keys, and hardcoded English HUD text."""
    if (
        name in ("testkit", "e2e")
        or (name == "cooker" and not path.startswith("crates/gemdota_cooker/src/bin/"))
        or "/src/" not in path
        or path.endswith("/tests.rs")
        or "/tests/" in path
    ):
        return
    prod = strip_cfg_test(text)
    if path == "crates/gemdota_audio/src/bindings.rs":
        for edge, role in (("add", "Applied"), ("remove", "Removed")):
            prod = prod.replace(f'"modifier_{edge}" => Trigger::Modifier{role},', "", 1)
    forbid(
        path,
        prod,
        "G42 per-entity literal in production code",
        r'"(?:npc_dota_hero_[^"]*|modifier_[^"]*|particles/units/heroes/[^"]*)"'
        r'|\b(?:HeroId|AbilityId|EffectId)\s*::\s*[A-Z]\w*'
        r'|\b(?:HeroId|AbilityId|ItemId|EffectId)\s*\(\s*[1-9]\d*\b'
        r'|\b(?:HeroId|AbilityId|ItemId|EffectId)\s*::\s*new\s*\(\s*[1-9]\d*\b',
    )
    for match in re.finditer(r"\bItemId\s*::\s*([A-Z]\w*)", prod):
        if match.group(1) not in ALLOWED_ITEM_ID_RULES:
            line = prod.count("\n", 0, match.start()) + 1
            raise SystemExit(f"{path}:{line}: G42 unreviewed ItemId constant: {match[0]}")

    entity_keys = load_entity_keys()
    for match in re.finditer(r'"([a-z][a-z0-9_]{3,})"', prod):
        if match.group(1) in entity_keys:
            line = prod.count("\n", 0, match.start()) + 1
            raise SystemExit(
                f"{path}:{line}: G42 hardcoded Dota ability/item key in production code: {match[0]}"
            )

    # Forbid hardcoded English UI display text in HUD / engine / gameplay client / present / hosts.
    in_ui_text_scope = (
        name in ("engine", "present", "draw", "render", "web", "native")
        or (name == "client" and not path.endswith("/menu.rs"))
        or (
            name == "ui"
            and (path == "crates/gemdota_ui/src/hud.rs" or path.startswith("crates/gemdota_ui/src/hud/"))
        )
    )
    if in_ui_text_scope:
        forbid(
            path,
            prod,
            "G42 hardcoded English UI text (use stock #DOTA_* localization token)",
            r'\bPlayerText\s*::\s*new\s*\(\s*"[^"]*[A-Za-z]{2,}[^"]*"'
            r'|\b(?:set_text|set_label)\s*\([^;\n]*?"(?!#)[^"]*[A-Za-z]{2,}[^"]*"'
            r'|\bLocaleKey\s*::\s*new\s*\(\s*"[^"]*\s[^"]*"',
        )
        if not path.endswith(("/keys.rs", "/tooltip.rs")):
            forbid(
                path,
                prod,
                "G42 hardcoded English status/display phrase (use stock #DOTA_* token)",
                r'=>\s*"[A-Z]{4,}(?:\s+[A-Z]{2,})*"',
            )


def _check_constant_value_matches_source(line_no, name, ty, val, source_kind, source_spec):
    """Verify internal consistency between a Rust constant's value and its structured `[source: ...]` tag."""
    if source_kind == "convar":
        if "=" not in source_spec:
            raise SystemExit(
                f"{CONSTANTS_PATH}:{line_no}: G42 convar tag for {name} must specify `<name>=<default>`"
            )
        _, expected = source_spec.split("=", 1)
        expected = expected.strip()
        if ty == "[u8; 4]":
            m = re.fullmatch(r"\[\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\]", val)
            exp_parts = [int(x.strip()) for x in expected.split(",")]
            if not m or [int(g) for g in m.groups()] != exp_parts:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{line_no}: G42 {name} value {val} does not match convar default {expected}"
                )
        elif ty == "f32":
            if abs(float(val.replace("_", "")) - float(expected)) > 1e-4:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{line_no}: G42 {name} value {val} does not match convar default {expected}"
                )
        elif ty in ("i32", "u32") and "Q16" not in name and not name.endswith("_NUM"):
            if abs(float(val.replace("_", "")) - float(expected)) > 1e-4:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{line_no}: G42 {name} value {val} does not match convar default {expected}"
                )
        elif name.endswith("_Q16") and "* Q16" in val:
            num = float(val.split("*", 1)[0].strip().replace("_", ""))
            if abs(num - float(expected)) > 1e-4:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{line_no}: G42 {name} value {val} does not match convar default {expected}"
                )
        elif name.endswith("_NS"):
            ns = int(val.replace("_", ""))
            if abs(ns / 1e9 - float(expected)) > 1e-6:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{line_no}: G42 {name} value {val} does not match convar default {expected}s"
                )
        elif name.endswith("_BRADS"):
            brads = int(val.replace("_", ""))
            deg = float(expected)
            pos_brads = round(deg / 360.0 * 65536.0)
            neg_brads = round((360.0 - deg) / 360.0 * 65536.0)
            if brads not in (pos_brads, neg_brads):
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{line_no}: G42 {name} value {brads} does not match convar angle {deg} deg"
                )
    elif source_kind == "vpk" and ty == "&str":
        lit = val.strip().strip('"')
        if lit != source_spec and f"{lit}_c" != source_spec:
            raise SystemExit(
                f"{CONSTANTS_PATH}:{line_no}: G42 {name} literal {lit!r} does not match vpk tag {source_spec!r}"
            )
    elif source_kind == "vpk_payload":
        if "=" not in source_spec:
            raise SystemExit(
                f"{CONSTANTS_PATH}:{line_no}: G42 vpk_payload tag for {name} must specify `<asset>=<symbol>`"
            )
        _, needle = source_spec.split("=", 1)
        if ty == "&str" and val.strip().strip('"') != needle.strip():
            raise SystemExit(
                f"{CONSTANTS_PATH}:{line_no}: G42 {name} literal {val} does not match vpk_payload symbol {needle!r}"
            )
    elif source_kind == "shader":
        if not source_spec.endswith(".vcs"):
            raise SystemExit(
                f"{CONSTANTS_PATH}:{line_no}: G42 shader tag for {name} must name a `.vcs` shader: {source_spec!r}"
            )
    elif source_kind == "kv":
        asset_rel = source_spec.split("=", 1)[0].strip()
        if not asset_rel or "/" not in asset_rel:
            raise SystemExit(
                f"{CONSTANTS_PATH}:{line_no}: G42 kv tag for {name} must specify a VPK path (`<path>[=<key>]`): {source_spec!r}"
            )


def parse_constants(text):
    """Parse every `const` and `static` (any visibility) in constants.rs with structured `[source: ...]` validation."""
    entries = []
    unverified = []
    lines = text.splitlines()
    docs = []
    i = 0
    decl_start_re = re.compile(
        r"^(?:pub(?:\s*\([^)]*\))?\s+)?(?:const|static(?:\s+mut)?)\s+([A-Z0-9_]+)\s*:"
    )
    decl_full_re = re.compile(
        r"^(?:pub(?:\s*\([^)]*\))?\s+)?(?:const|static(?:\s+mut)?)\s+([A-Z0-9_]+)\s*:\s*([^=]+?)\s*=\s*(.+?);"
    )
    source_tag_re = re.compile(r"\[source:\s*([A-Za-z_]+)\s*:\s*([^\]]+?)\s*\]")
    while i < len(lines):
        stripped = lines[i].strip()
        if stripped.startswith("///"):
            docs.append(stripped.removeprefix("///").strip())
            i += 1
            continue
        if decl_start_re.match(stripped):
            start_line = i + 1
            decl = stripped
            while not decl.rstrip().endswith(";") and i + 1 < len(lines):
                i += 1
                decl += " " + lines[i].strip()
            match = decl_full_re.match(decl)
            if not match:
                raise SystemExit(f"{CONSTANTS_PATH}:{start_line}: G42 unparseable constant/static: {decl}")
            name, ty, val = match.group(1), match.group(2).strip(), match.group(3).strip()
            citation = " ".join(docs).strip()
            if not citation:
                raise SystemExit(f"{CONSTANTS_PATH}:{start_line}: G42 constant {name} missing /// provenance citation")
            tag = source_tag_re.search(citation)
            if not tag:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{start_line}: G42 constant {name} missing structured `[source: <kind>:<spec>]` tag"
                )
            source_kind, source_spec = tag.group(1), tag.group(2).strip()
            if source_kind not in VALID_SOURCE_KINDS or not source_spec:
                raise SystemExit(
                    f"{CONSTANTS_PATH}:{start_line}: G42 constant {name} has invalid source kind {source_kind!r}"
                )
            _check_constant_value_matches_source(start_line, name, ty, val, source_kind, source_spec)
            if source_kind == "UNVERIFIED":
                unverified.append(name)
            entries.append((name, ty, val, citation, source_kind, source_spec))
            docs = []
            i += 1
            continue
        if stripped and not stripped.startswith("#["):
            docs = []
        i += 1
    if len(unverified) > MAX_UNVERIFIED_CONSTANTS:
        raise SystemExit(
            f"{CONSTANTS_PATH}: G42 UNVERIFIED constant count {len(unverified)} exceeds cap {MAX_UNVERIFIED_CONSTANTS}: {unverified}"
        )
    return entries


def _vpk_read_payload(vpk_dir_path, target_rel):
    """Read a single file's bytes from a Source 2 `_dir.vpk` and its numbered archive chunks."""
    blob = vpk_dir_path.read_bytes()
    sig, ver, tree_size = struct.unpack_from("<III", blob, 0)
    if sig != 0x55AA1234:
        raise SystemExit(f"provenance: invalid VPK signature in {vpk_dir_path}")
    off = 12 if ver == 1 else 28
    end = off + tree_size
    prefix_stem = vpk_dir_path.name.removesuffix("_dir.vpk")
    while off < end:
        z = blob.find(b"\0", off)
        ext = blob[off:z].decode("utf-8", "replace")
        off = z + 1
        if not ext:
            break
        while True:
            z = blob.find(b"\0", off)
            directory = blob[off:z].decode("utf-8", "replace")
            off = z + 1
            if not directory:
                break
            while True:
                z = blob.find(b"\0", off)
                fname = blob[off:z].decode("utf-8", "replace")
                off = z + 1
                if not fname:
                    break
                _, preload, arch, eoff, elen, _ = struct.unpack_from("<IHHIIH", blob, off)
                off += 18
                preload_data = blob[off : off + preload]
                off += preload
                rel = ("" if directory == " " else directory + "/") + fname + "." + ext
                if rel == target_rel:
                    if arch == 0x7FFF:
                        return preload_data
                    arch_path = vpk_dir_path.with_name(f"{prefix_stem}_{arch:03d}.vpk")
                    with arch_path.open("rb") as fh:
                        fh.seek(eoff)
                        return preload_data + fh.read(elen)
    return None


def _vpk_list_entries(vpk_path):
    """Read the directory tree of a Source 2 `_dir.vpk` and return the set of relative paths."""
    blob = vpk_path.read_bytes()
    sig, ver, tree_size = struct.unpack_from("<III", blob, 0)
    if sig != 0x55AA1234:
        raise SystemExit(f"provenance: invalid VPK signature in {vpk_path}")
    off = 12 if ver == 1 else 28
    end = off + tree_size
    entries = set()
    while off < end:
        z = blob.find(b"\0", off)
        ext = blob[off:z].decode("utf-8", "replace")
        off = z + 1
        if not ext:
            break
        while True:
            z = blob.find(b"\0", off)
            directory = blob[off:z].decode("utf-8", "replace")
            off = z + 1
            if not directory:
                break
            while True:
                z = blob.find(b"\0", off)
                fname = blob[off:z].decode("utf-8", "replace")
                off = z + 1
                if not fname:
                    break
                preload_bytes = struct.unpack_from("<H", blob, off + 4)[0]
                off += 18 + preload_bytes
                prefix = "" if directory == " " else directory + "/"
                entries.add(f"{prefix}{fname}.{ext}")
    return entries


def _written_for_call(text, name_at, found):
    """Of the values `found` as (place, value) around the place where a ConVar's name is taken, the one
    that the call right after the name is given: the last to be written before that call. The nearest to
    the name may well be of the ConVar that was registered before it."""
    call_at = len(text)
    for call in re.finditer(rb"\xe8", text[name_at:]):
        at = name_at + call.start()
        if at + 5 <= len(text):
            target = at + 5 + struct.unpack_from("<i", text, at + 1)[0]
            if 0 <= target < len(text):
                call_at = at
                break
    before = [(place, value) for place, value in found if place < call_at]
    return max(before, default=(None, None))[1]


def _extract_libclient_convar_defaults(libclient_path, convar_specs, binary_strings):
    """Verify binary strings and extract ConVar defaults directly from Dota 7029 `libclient.so`."""
    data = libclient_path.read_bytes()
    e_shoff = struct.unpack_from("<Q", data, 40)[0]
    e_shentsize, e_shnum, e_shstrndx = struct.unpack_from("<HHH", data, 58)
    shstr_off = struct.unpack_from("<Q", data, e_shoff + e_shstrndx * e_shentsize + 24)[0]
    sections = {}
    for idx in range(e_shnum):
        off = e_shoff + idx * e_shentsize
        sh_name, _, _, sh_addr, sh_offset, sh_size = struct.unpack_from("<IIQQQQ", data, off)
        end = data.find(b"\0", shstr_off + sh_name)
        name = data[shstr_off + sh_name : end].decode("ascii", "replace")
        sections[name] = (sh_addr, sh_offset, sh_size)

    def va_to_off(va):
        for sname, (addr, soff, size) in sections.items():
            if addr <= va < addr + size:
                return soff + (va - addr), sname
        return None, None

    ro_sections = [
        (sname, sections[sname])
        for sname in (".rodata.str1.1", ".rodata.str1.8", ".rodata")
        if sname in sections
    ]
    missing_bin = []
    for needle in sorted(binary_strings):
        raw = b"\0" + needle.encode("utf-8") + b"\0"
        if not any(data[soff : soff + size].find(raw) != -1 for _, (_, soff, size) in ro_sections):
            missing_bin.append(needle)
    if missing_bin:
        raise SystemExit(f"provenance: binary string(s) not found in {libclient_path}: {missing_bin}")

    str_vas = {}
    for cv in convar_specs:
        raw = b"\0" + cv.encode("utf-8") + b"\0"
        for _, (addr, soff, size) in ro_sections:
            pos = data[soff : soff + size].find(raw)
            if pos != -1:
                str_vas[cv] = addr + pos + 1
                break
    missing_cv = sorted(set(convar_specs) - set(str_vas))
    if missing_cv:
        raise SystemExit(f"provenance: ConVar name(s) not found in {libclient_path}: {missing_cv}")

    text_va, text_off, text_size = sections[".text"]
    text_bytes = data[text_off : text_off + text_size]
    va_to_cv = {va: cv for cv, va in str_vas.items()}
    refs = {cv: [] for cv in convar_specs}
    lea_re = re.compile(rb"[\x48\x4c]\x8d[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]")
    for m in lea_re.finditer(text_bytes):
        pos = m.start()
        if pos + 7 > text_size:
            continue
        disp = struct.unpack_from("<i", text_bytes, pos + 3)[0]
        cv = va_to_cv.get(text_va + pos + 7 + disp)
        if cv is not None:
            refs[cv].append(pos)

    movss_re = re.compile(rb"\xf3\x0f\x10[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]")
    mov32_rip_re = re.compile(rb"(?:\x44)?\x8b[\x05\x0d\x15\x1d\x25\x2d\x35\x3d]")
    mov_edx_imm_re = re.compile(rb"\xba")
    mov_rbp_imm32_re = re.compile(rb"\xc7\x85.{4}(.{4})", re.S)

    extracted = {}
    for cv, kind in convar_specs.items():
        if not refs[cv]:
            raise SystemExit(f"provenance: no .text registration reference found for ConVar {cv}")
        cands = []
        colours = []
        for pos in refs[cv]:
            found = []
            win_start = max(0, pos - 80)
            win_end = min(text_size, pos + 160)
            chunk = text_bytes[win_start:win_end]
            if kind == "f32":
                for mm in movss_re.finditer(chunk):
                    p = win_start + mm.start()
                    if p + 8 > text_size:
                        continue
                    disp = struct.unpack_from("<i", text_bytes, p + 4)[0]
                    toff, sn = va_to_off(text_va + p + 8 + disp)
                    if toff is not None and sn.startswith(".rodata"):
                        val = struct.unpack_from("<f", data, toff)[0]
                        if math.isfinite(val):
                            cands.append((abs(p - pos), val))
            elif kind == "i32":
                for mm in mov_edx_imm_re.finditer(chunk):
                    p = win_start + mm.start()
                    if p + 5 > text_size:
                        continue
                    cands.append((abs(p - pos), struct.unpack_from("<i", text_bytes, p + 1)[0]))
            elif kind == "rgba":
                for mm in mov32_rip_re.finditer(chunk):
                    p = win_start + mm.start()
                    ilen = 7 if chunk[mm.start()] == 0x44 else 6
                    if p + ilen > text_size:
                        continue
                    disp = struct.unpack_from("<i", text_bytes, p + ilen - 4)[0]
                    toff, sn = va_to_off(text_va + p + ilen + disp)
                    if toff is not None and sn.startswith(".rodata"):
                        rgba = tuple(data[toff : toff + 4])
                        if rgba != (0, 0, 0, 0):
                            found.append((p, rgba))
                for mm in mov_rbp_imm32_re.finditer(chunk):
                    p = win_start + mm.start()
                    rgba = tuple(mm.group(1))
                    if rgba != (0, 0, 0, 0):
                        found.append((p, rgba))
                rgba = _written_for_call(text_bytes, pos, found)
                if rgba is not None:
                    colours.append((0, rgba))
        cands = colours or cands
        if not cands:
            raise SystemExit(f"provenance: could not extract {kind} default for ConVar {cv}")
        cands.sort(key=lambda item: item[0])
        extracted[cv] = cands[0][1]
    return extracted


def verify_provenance_against_install(dota_dir, constants_text=None, shaders_map=None):
    """Verify every shader `.vcs`, `vpk:`, `binary:`, and `convar:` entry directly against Dota 7029 on disk."""
    root = Path(dota_dir)
    if (root / "game/dota/pak01_dir.vpk").is_file():
        game_dir = root / "game"
    elif (root / "pak01_dir.vpk").is_file() and root.name == "dota":
        game_dir = root.parent
    else:
        raise SystemExit(f"provenance: --dota-dir does not point to a Dota 2 install: {dota_dir}")

    dota_game = game_dir / "dota"
    core_game = game_dir / "core"
    libclient = dota_game / "bin/linuxsteamrt64/libclient.so"
    if not libclient.is_file():
        raise SystemExit(f"provenance: missing {libclient}")

    if constants_text is None:
        constants_text = (ROOT / CONSTANTS_PATH).read_text()
    if shaders_map is None:
        shaders_map = ALLOWED_SHADERS
    entries = parse_constants(constants_text)

    # 1. Verify all cited `.vcs` shaders exist in `{dota,core}/shaders_vulkan_dir.vpk`.
    shader_vpk_entries = _vpk_list_entries(dota_game / "shaders_vulkan_dir.vpk") | _vpk_list_entries(
        core_game / "shaders_vulkan_dir.vpk"
    )
    cited_shaders = set()
    for wgsl, desc in shaders_map.items():
        for vcs in re.findall(r"(?:shaders/vfx/)?[a-z0-9_]+\.vcs", desc):
            full = vcs if vcs.startswith("shaders/") else f"shaders/vfx/{vcs}"
            cited_shaders.add(full)
            if full not in shader_vpk_entries:
                raise SystemExit(f"provenance: G39 {wgsl} cites nonexistent shader {full}")

    # 2. Verify all `vpk:` asset paths exist in `{dota,core}/pak01_dir.vpk`.
    pak_entries = _vpk_list_entries(dota_game / "pak01_dir.vpk") | _vpk_list_entries(core_game / "pak01_dir.vpk")
    vpk_checked = 0
    binary_strings = set()
    convar_specs = {}
    convar_expected = {}
    unverified_count = 0
    for name, _, _, _, kind, spec in entries:
        if kind == "vpk":
            if spec not in pak_entries:
                raise SystemExit(f"provenance: G42 {name} cites nonexistent VPK asset {spec}")
            vpk_checked += 1
        elif kind == "vpk_payload":
            asset_rel, needle = spec.split("=", 1)
            asset_rel, needle = asset_rel.strip(), needle.strip()
            payload = _vpk_read_payload(dota_game / "pak01_dir.vpk", asset_rel)
            if payload is None:
                payload = _vpk_read_payload(core_game / "pak01_dir.vpk", asset_rel)
            if payload is None or needle.encode("utf-8") not in payload:
                raise SystemExit(
                    f"provenance: G42 {name} cites {needle!r} inside {asset_rel}, not found on disk"
                )
            vpk_checked += 1
        elif kind == "kv":
            asset_rel, sep, key = spec.partition("=")
            asset_rel, key = asset_rel.strip(), key.strip()
            payload = None
            for cand in (asset_rel, f"{asset_rel}_c"):
                payload = _vpk_read_payload(dota_game / "pak01_dir.vpk", cand)
                if payload is None:
                    payload = _vpk_read_payload(core_game / "pak01_dir.vpk", cand)
                if payload is not None:
                    break
            if payload is None or (sep == "=" and (not key or key.encode("utf-8") not in payload)):
                raise SystemExit(
                    f"provenance: G42 {name} cites nonexistent KV asset/key {spec!r}"
                )
            vpk_checked += 1
        elif kind == "shader":
            full = spec if spec.startswith("shaders/") else f"shaders/vfx/{spec}"
            if full not in shader_vpk_entries:
                raise SystemExit(f"provenance: G42 {name} cites nonexistent shader {full}")
            cited_shaders.add(full)
        elif kind == "binary":
            binary_strings.add(spec)
        elif kind == "convar":
            cv, exp = spec.split("=", 1)
            cv, exp = cv.strip(), exp.strip()
            if "," in exp:
                convar_specs[cv] = "rgba"
                convar_expected[cv] = ("rgba", tuple(int(x.strip()) for x in exp.split(",")), name)
            elif "." in exp:
                convar_specs[cv] = "f32"
                convar_expected[cv] = ("f32", float(exp), name)
            else:
                convar_specs[cv] = "i32"
                convar_expected[cv] = ("i32", int(exp), name)
        elif kind == "UNVERIFIED":
            unverified_count += 1

    # 3. Verify all `binary:` strings and `convar:` default values directly against `libclient.so`.
    extracted = _extract_libclient_convar_defaults(libclient, convar_specs, binary_strings)
    for cv, (kind, expected, const_name) in sorted(convar_expected.items()):
        actual = extracted[cv]
        ok = abs(actual - expected) <= 1e-4 if kind == "f32" else actual == expected
        if not ok:
            raise SystemExit(
                f"provenance: G42 {const_name} claims {cv}={expected!r}, but libclient.so has {actual!r}"
            )
    return {
        "shaders": len(cited_shaders),
        "vpk": vpk_checked,
        "binary": len(binary_strings),
        "convars": len(convar_expected),
        "unverified": unverified_count,
    }


def print_provenance(dota_dir=None):
    """Print complete provenance audit table and optionally verify every entry against Dota 7029 on disk."""
    print("=== G39 Shaders (workspace crates/**/*.wgsl) ===")
    for name, source in sorted(ALLOWED_SHADERS.items()):
        print(f"  {name:54s} | {source}")
    print("\n=== G41 Custom Panorama Assets (crates/gemdota_ui/assets/**) ===")
    for rel, reason in sorted(ALLOWED_CUSTOM_UI_ASSETS.items()):
        rules = ALLOWED_CUSTOM_CSS_RULE_COUNTS.get(rel)
        suffix = f" [rules={rules}]" if rules is not None else ""
        print(f"  {rel:48s} | {reason}{suffix}")
    print(f"\n=== G42 Dota 7029 Constants ({CONSTANTS_PATH}) ===")
    entries = parse_constants((ROOT / CONSTANTS_PATH).read_text())
    unverified = 0
    for name, ty, val, citation, kind, _ in entries:
        if kind == "UNVERIFIED":
            unverified += 1
        print(f"  {name:36s} | {ty:10s} = {val:36s} | {citation}")
    print(f"\nUNVERIFIED constants: {unverified}/{MAX_UNVERIFIED_CONSTANTS}")
    if dota_dir:
        stats = verify_provenance_against_install(dota_dir)
        print(
            "provenance verified against install: "
            f"{stats['shaders']} shaders, {stats['vpk']} vpk assets, "
            f"{stats['binary']} binary strings, {stats['convars']} convars matched, "
            f"{stats['unverified']}/{MAX_UNVERIFIED_CONSTANTS} UNVERIFIED",
            flush=True,
        )


def portable_math(root_deps, clippy_cfg):
    glam = root_deps.get("glam")
    glam_features = glam.get("features", []) if isinstance(glam, dict) else []
    if "libm" not in glam_features or "scalar-math" not in glam_features:
        raise SystemExit("G27a workspace glam must enable the libm and scalar-math features")
    disallowed = set(clippy_cfg.get("disallowed-methods", []))
    missing = sorted(REQUIRED_DISALLOWED_MATH - disallowed)
    if missing:
        raise SystemExit(f"G27a clippy.toml missing portable math rules: {missing}")


# Product crates that must never enable test/fixture features in normal dependencies.
NON_PRODUCT_CRATES = frozenset({"e2e", "testkit", "scratch", "cooker"})

# Crates allowed to depend directly on `gemdota_radovid` (thin hosts and E2E tests).
# `radovid_proto` itself is permitted strictly inside `gemdota_radovid`.
RADOVID_ADAPTER_CONSUMERS = frozenset({"radovid", "native", "web", "e2e"})

# Crates whose direct dependencies are strictly allowlisted rather than denylisted (G30).
STRICT_DIRECT_DEP_ALLOWLIST = {
    "coordinator": frozenset(),
    "radovid": frozenset({"gemdota_coordinator", "radovid_proto"}),
}


def _resolved_dep_name(dep, spec, workspace_deps=None):
    """Return the actual Cargo package name of a manifest dependency entry."""
    if isinstance(spec, dict):
        if "package" in spec:
            return spec["package"]
        if spec.get("workspace") and workspace_deps is not None:
            ws_spec = workspace_deps.get(dep)
            if isinstance(ws_spec, dict) and "package" in ws_spec:
                return ws_spec["package"]
    return dep


def direct_layer_deps(name, package, workspace_deps=None):
    allowlist = STRICT_DIRECT_DEP_ALLOWLIST.get(name)
    if allowlist is not None:
        groups = (
            ("dependencies", "dev-dependencies", "build-dependencies")
            if name == "coordinator"
            else ("dependencies", "build-dependencies")
        )
        for section in [package, *package.get("target", {}).values()]:
            for group in groups:
                for dep, spec in section.get(group, {}).items():
                    resolved = _resolved_dep_name(dep, spec, workspace_deps)
                    if dep not in allowlist or resolved not in allowlist:
                        raise SystemExit(f"G30 {name} directly depends on {resolved}")
    for section in [package, *package.get("target", {}).values()]:
        for group in ("dependencies", "dev-dependencies", "build-dependencies"):
            for dep, spec in section.get(group, {}).items():
                resolved = _resolved_dep_name(dep, spec, workspace_deps)
                if name != "radovid" and (dep == "radovid_proto" or resolved == "radovid_proto"):
                    raise SystemExit(f"G30 {name} directly depends on radovid_proto")
                if name not in RADOVID_ADAPTER_CONSUMERS and (
                    dep == "gemdota_radovid" or resolved == "gemdota_radovid"
                ):
                    raise SystemExit(f"G30 {name} directly depends on gemdota_radovid")
    if name not in NON_PRODUCT_CRATES:
        for section in [package, *package.get("target", {}).values()]:
            for group in ("dependencies", "build-dependencies"):
                for dep, spec in section.get(group, {}).items():
                    if isinstance(spec, dict):
                        feats = set(spec.get("features", [])) & PROBES
                        if feats:
                            resolved = _resolved_dep_name(dep, spec, workspace_deps)
                            raise SystemExit(
                                f"G29 {name} enables test feature {sorted(feats)} on {resolved}"
                            )
    excluded = DIRECT_LAYER_RULES.get(name)
    if not excluded:
        return
    for section in [package, *package.get("target", {}).values()]:
        for group in ("dependencies", "build-dependencies"):
            for dep, spec in section.get(group, {}).items():
                resolved = _resolved_dep_name(dep, spec, workspace_deps)
                if dep in excluded or resolved in excluded:
                    raise SystemExit(f"G30 {name} directly depends on {resolved}")


def cooker_isolation_manifest(package, has_build_rs=False):
    """G43: statically enforce gemdota_assets/Cargo.toml dep allowlist, no cooker features, and no build script."""
    features = set(package.get("features", {}).keys())
    bad_features = sorted(features & ASSETS_FORBIDDEN_FEATURES)
    if bad_features:
        raise SystemExit(
            f"G43 gemdota_assets/Cargo.toml forbids cooker feature(s): {bad_features}"
        )
    pkg_build = package.get("package", {}).get("build")
    if has_build_rs or pkg_build not in (None, False):
        raise SystemExit(
            f"G43 gemdota_assets must not own a build script (has_build_rs={has_build_rs}, package.build={pkg_build!r})"
        )
    for section in [package, *package.get("target", {}).values()]:
        for dep in section.get("build-dependencies", {}):
            raise SystemExit(
                f"G43 gemdota_assets/Cargo.toml forbids build-dependencies: {dep}"
            )
        for group in ("dependencies", "dev-dependencies"):
            for dep in section.get(group, {}):
                if dep not in ASSETS_ALLOWED_DEPS:
                    raise SystemExit(
                        f"G43 gemdota_assets/Cargo.toml forbids unreviewed dependency in {group}: {dep}"
                    )


def _mask_rust_strings_and_comments(text):
    """Replace Rust comments and string/char literals with spaces while preserving newlines."""
    out = []
    i, n = 0, len(text)
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                out.append(" ")
                i += 1
        elif ch == "/" and nxt == "*":
            depth = 1
            out.append("  ")
            i += 2
            while i < n and depth > 0:
                if text[i] == "/" and i + 1 < n and text[i + 1] == "*":
                    depth += 1
                    out.append("  ")
                    i += 2
                elif text[i] == "*" and i + 1 < n and text[i + 1] == "/":
                    depth -= 1
                    out.append("  ")
                    i += 2
                else:
                    out.append("\n" if text[i] == "\n" else " ")
                    i += 1
        elif ch == '"' or (ch in ("b", "r") and nxt in ('"', "#")):
            end = _skip_rust_string(text, i)
            if end is not None and end > i:
                out.extend("\n" if c == "\n" else " " for c in text[i:end])
                i = end
                continue
            out.append(ch)
            i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _strip_impl_block(text, header_re):
    """Replace any matching `impl ... { ... }` block body with spaces (preserving line numbers)."""
    out = list(text)
    for m in re.finditer(header_re, text):
        brace = text.find("{", m.end() - 1)
        if brace < 0:
            continue
        depth = 0
        i = brace
        while i < len(text):
            if text[i] == "{":
                depth += 1
            elif text[i] == "}":
                depth -= 1
                if depth == 0:
                    for k in range(brace, i + 1):
                        if out[k] != "\n":
                            out[k] = " "
                    break
            i += 1
    return "".join(out)


def _prev_rust_expr(text, pos):
    """Return `(kind, name, start)` describing the expression immediately before `pos`."""
    i = pos - 1
    while i >= 0 and text[i].isspace():
        i -= 1
    if i < 0:
        return ("none", "", 0)
    if text[i] == "?":
        return ("try", "?", i)
    if text[i] == "]":
        depth = 0
        j = i
        while j >= 0:
            if text[j] == "]":
                depth += 1
            elif text[j] == "[":
                depth -= 1
                if depth == 0:
                    break
            j -= 1
        return ("bracket", "[]", max(0, j))
    if text[i] in ")}":
        close_ch = text[i]
        open_ch = "(" if close_ch == ")" else "{"
        depth = 0
        j = i
        while j >= 0:
            if text[j] == close_ch:
                depth += 1
            elif text[j] == open_ch:
                depth -= 1
                if depth == 0:
                    break
            j -= 1
        if close_ch == "}":
            return ("block", "{}", max(0, j))
        end = j - 1
        while end >= 0 and text[end].isspace():
            end -= 1
        if end >= 0 and text[end] == ">":
            d = 0
            while end >= 0:
                if text[end] == ">":
                    d += 1
                elif text[end] == "<":
                    d -= 1
                    if d == 0:
                        end -= 1
                        break
                end -= 1
            while end >= 0 and (text[end].isspace() or text[end] == ":"):
                end -= 1
        k = end
        while k >= 0 and (text[k].isalnum() or text[k] in "_:"):
            k -= 1
        ident = text[k + 1 : end + 1]
        if k >= 0 and text[k] == ".":
            return ("method", "." + ident, k)
        if "::" in ident:
            return ("assoc", ident, k + 1)
        return ("call", ident, k + 1)
    k = i
    while k >= 0 and (text[k].isalnum() or text[k] in "_:"):
        k -= 1
    ident = text[k + 1 : i + 1]
    if k >= 0 and text[k] == ".":
        return ("field", "." + ident, k)
    return ("ident", ident, k + 1)


_COOK_TRANSPARENT_COMBINATORS = frozenset({
    ".map",
    ".and_then",
    ".map_err",
    ".inspect",
    ".inspect_err",
})


def _prev_origin_expr(text, pos):
    """Walk backwards through Result/Option combinators (`.map`, `.and_then`, `.map_err`,
    `.inspect`, `.inspect_err`) to inspect the underlying receiver expression before `pos`.
    """
    kind, name, start = _prev_rust_expr(text, pos)
    while kind == "method" and name in _COOK_TRANSPARENT_COMBINATORS:
        kind, name, start = _prev_rust_expr(text, start)
    return kind, name


# Reviewed `cook_is_loud` exceptions: pure scalar/slice conversions that return `Result`
# without reading or parsing assets, plus known `Option`-returning methods/helpers.
_COOK_SAFE_SCALAR_RESULTS = frozenset({
    ".parse",
    ".try_into",
    ".binary_search",
    ".binary_search_by_key",
    "u8::try_from",
    "u16::try_from",
    "u32::try_from",
    "u64::try_from",
    "usize::try_from",
    "i8::try_from",
    "i16::try_from",
    "i32::try_from",
    "i64::try_from",
    "isize::try_from",
    "fixed",
    "wide",
    "brads",
    "Scale::from_q16",
    "catalog::scale",
    "q16",
})
_COOK_SAFE_OPTION_METHODS = frozenset({
    ".as_deref",
    ".as_ref",
    ".body_mask",
    ".clone",
    ".cloned",
    ".copied",
    ".entry_raw_bytes",
    ".field",
    ".filter",
    ".find",
    ".find_map",
    ".first",
    ".flag",
    ".flatten",
    ".get",
    ".index",
    ".last",
    ".max",
    ".min",
    ".named",
    ".next",
    ".nonempty",
    ".or_else",
    ".parse",
    ".pop",
    ".position",
    ".reduce",
    ".remove",
    ".rsplit_once",
    ".scalar",
    ".split_once",
    ".strip_prefix",
    ".strip_suffix",
    ".text",
    ".trimmed",
})
_COOK_SAFE_OPTION_CALLS = frozenset({
    "dotaoss_core::hero_by_key",
    "entity_f64",
    "entity_vec3",
    "eye_bounds",
    "f64_zone_or_global",
    "find_entity",
    "of_class",
    "parse_entity_bool",
    "parse_entity_f32",
    "parse_entity_vec3",
})
# File-scoped reviewed exceptions for pure `Option`-returning local helpers and non-asset probes.
_COOK_FILE_SAFE_CALLS = frozenset({
    ("crates/gemdota_cooker/src/catalog.rs", "field"),
    ("crates/gemdota_cooker/src/install.rs", "fs::metadata"),
    ("crates/gemdota_cooker/src/install.rs", "validate_path"),
    ("crates/gemdota_cooker/src/materials.rs", "settled"),
    ("crates/gemdota_cooker/src/pings.rs", "size"),
    ("crates/gemdota_cooker/src/standing.rs", "whole"),
    ("crates/gemdota_cooker/src/textures.rs", "unpadded"),
    ("crates/gemdota_cooker/src/world.rs", ".validate"),
    ("crates/gemdota_cooker/src/world.rs", "min_x"),
    ("crates/gemdota_cooker/src/world.rs", "min_y"),
    ("crates/gemdota_cooker/src/world.rs", "max_x"),
    ("crates/gemdota_cooker/src/world.rs", "max_y"),
})


_COOK_SAFE_FLATTEN_RECEIVERS = frozenset({
    ".get",
    "of_class",
    "sheets",
    "times",
})


def cook_is_loud(name, path, text):
    """Inverted fail-closed rule: forbid discarding ANY `Result` across `gemdota_cooker/src`
    except an explicit, minimal reviewed list of scalar conversions and format/cache probes.
    """
    if name != "cooker" or "/src/" not in path or path.endswith("_tests.rs"):
        return
    # Best-effort pack cache lock/GC housekeeping is not asset cooking.
    if path == "crates/gemdota_cooker/src/pack_cache.rs":
        return

    prod = strip_cfg_test(text)
    if path == "crates/gemdota_cooker/src/models.rs":
        # Optimization-only byte stripper that falls back to unmodified original bytes on mismatch.
        prod = strip_fn_body(prod, "strip_source_model")
    if path == "crates/gemdota_cooker/src/panorama.rs":
        # Optimization-only tool-data stripper that falls back to unmodified original bytes.
        prod = strip_fn_body(prod, "without_tool_data")
    if path == "crates/gemdota_cooker/src/textures.rs":
        # Format probe: tries embedded JPEG and VSVG, then falls through to mandatory `VTex::parse?`.
        prod = strip_fn_body(prod, "texture_with_svg_size")
    if path == "crates/gemdota_cooker/src/install.rs":
        # Layered VPK precedence probe falling through overlays to main archive.
        prod = _strip_impl_block(prod, r"\bimpl\s+Source\s+for\s+MountSource\b")

    masked = _mask_rust_strings_and_comments(prod)

    def fail(pos, detail):
        lineno = masked.count("\n", 0, pos) + 1
        raise SystemExit(f"{path}:{lineno}: cook_is_loud: {detail}")

    # 1. Forbid `.ok()`, `.is_ok()`, `.is_ok_and()`, `.is_err()`, `.is_err_and()` on non-scalar Results.
    for m in re.finditer(r"\.\s*(ok|is_ok|is_ok_and|is_err|is_err_and)\s*\(", masked):
        op = m.group(1)
        kind, recv = _prev_origin_expr(masked, m.start())
        if recv in _COOK_SAFE_SCALAR_RESULTS or (path, recv) in _COOK_FILE_SAFE_CALLS:
            continue
        fail(m.start(), f"silent Result discard via `.{op}()` on `{recv or kind}`")

    # 1b. Forbid `Result::ok` function items (e.g. `.filter_map(Result::ok)`).
    for m in re.finditer(r"\bResult\s*::\s*ok\b", masked):
        fail(m.start(), "silent Result discard via `Result::ok`")

    # 2. Forbid `let Ok(...) =` and `let Err(...) =` (multi-line & nested parens) on non-scalar Results.
    for m in re.finditer(r"\blet\s+(Ok|Err)\s*\(", masked):
        variant = m.group(1)
        depth = 0
        i = m.end() - 1
        while i < len(masked):
            if masked[i] == "(":
                depth += 1
            elif masked[i] == ")":
                depth -= 1
                if depth == 0:
                    i += 1
                    break
            i += 1
        while i < len(masked) and masked[i].isspace():
            i += 1
        if i >= len(masked) or masked[i] != "=":
            continue
        rhs = masked[i + 1 : i + 160].lstrip()
        if variant == "Ok" and re.match(
            r"(?:[iu](?:8|16|32|64|size)::try_from\s*\(|\w+\.binary_search(?:_by_key)?\s*\()",
            rhs,
        ):
            continue
        fail(m.start(), f"silent Result discard via `let {variant}(...) =`")

    # 3. Forbid `Err(...) =>` match arms that swallow errors instead of propagating `Err` or handling NotFound.
    for m in re.finditer(r"\bErr\s*\(([^)]*)\)(?:\s+if\s+([^=]+?))?\s*=>", masked):
        guard = (m.group(2) or "").strip()
        if "ErrorKind::NotFound" in guard:
            continue
        if path == "crates/gemdota_cooker/src/cosmetics.rs" and "heroes.is_empty()" in guard:
            continue
        # Scan arm expression until `,` or `}` at depth 0 (or closing `}` of block arm).
        i = m.end()
        while i < len(masked) and masked[i].isspace():
            i += 1
        arm_start = i
        if i < len(masked) and masked[i] == "{":
            depth = 0
            while i < len(masked):
                if masked[i] == "{":
                    depth += 1
                elif masked[i] == "}":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
        else:
            depth = 0
            while i < len(masked):
                ch = masked[i]
                if ch in "([{":
                    depth += 1
                elif ch in ")]}":
                    if depth == 0:
                        break
                    depth -= 1
                elif ch == "," and depth == 0:
                    break
                i += 1
        arm = masked[arm_start:i]
        if not re.search(r"\b(?:Err\s*\(|panic!|unreachable!|ExitCode::(?:FAILURE|from))", arm):
            if path == "crates/gemdota_cooker/src/plan.rs" and re.search(
                r"\bSome\s*\(\s*e\.to_string\s*\(\s*\)\s*\)", arm
            ):
                continue
            fail(m.start(), "silent Result discard in `Err(...) =>` match arm")

    # 3b. Forbid `match ... { Ok(..) => .., _ => .. }` wildcard arms that swallow `Err`.
    for m in re.finditer(r"\bmatch\b", masked):
        # Find the match block `{` at paren/bracket depth 0.
        i = m.end()
        depth = 0
        while i < len(masked):
            ch = masked[i]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth = max(0, depth - 1)
            elif ch == "{" and depth == 0:
                break
            elif ch == ";" and depth == 0:
                i = len(masked)
                break
            i += 1
        if i >= len(masked) or masked[i] != "{":
            continue
        block_start = i + 1
        depth = 1
        i += 1
        while i < len(masked) and depth > 0:
            if masked[i] == "{":
                depth += 1
            elif masked[i] == "}":
                depth -= 1
            i += 1
        block_end = i - 1
        # Collect top-level `(pattern_start, pattern, arm_body)` tuples inside the match block.
        arms = []
        cur = block_start
        while cur < block_end:
            while cur < block_end and (masked[cur].isspace() or masked[cur] == ","):
                cur += 1
            if cur >= block_end:
                break
            pat_start = cur
            d = 0
            arrow = -1
            while cur < block_end:
                ch = masked[cur]
                if ch in "([{":
                    d += 1
                elif ch in ")]}":
                    d = max(0, d - 1)
                elif d == 0 and masked[cur : cur + 2] == "=>":
                    arrow = cur
                    break
                cur += 1
            if arrow < 0:
                break
            pat = masked[pat_start:arrow].strip()
            body_cur = arrow + 2
            while body_cur < block_end and masked[body_cur].isspace():
                body_cur += 1
            body_start = body_cur
            if body_cur < block_end and masked[body_cur] == "{":
                bd = 0
                while body_cur < block_end:
                    if masked[body_cur] == "{":
                        bd += 1
                    elif masked[body_cur] == "}":
                        bd -= 1
                        if bd == 0:
                            body_cur += 1
                            break
                    body_cur += 1
            else:
                bd = 0
                while body_cur < block_end:
                    ch = masked[body_cur]
                    if ch in "([{":
                        bd += 1
                    elif ch in ")]}":
                        if bd == 0:
                            break
                        bd -= 1
                    elif ch == "," and bd == 0:
                        break
                    body_cur += 1
            arms.append((pat_start, pat, masked[body_start:body_cur]))
            cur = body_cur
        if not any(re.search(r"\bOk\s*\(", pat) for _, pat, _ in arms):
            continue
        for pat_start, pat, arm_body in arms:
            pat_head, _, guard = pat.partition(" if ")
            pat_head = pat_head.strip()
            if "ErrorKind::NotFound" in guard:
                continue
            is_wildcard = bool(re.fullmatch(r"_\w*", pat_head)) or (
                not re.search(r"\b(?:Ok|Err)\s*\(", pat_head)
                and bool(re.search(r"(?<![A-Za-z0-9_])_(?![A-Za-z0-9_])", pat_head))
            )
            if not is_wildcard:
                continue
            if not re.search(
                r"\b(?:Err\s*\(|panic!|unreachable!|ExitCode::(?:FAILURE|from))", arm_body
            ):
                fail(pat_start, "silent Result discard in `match` wildcard arm")

    # 4. Forbid `let _ = <expr>;` and bare `_ = <expr>;` that discard a fallible expression without `?`.
    for m in re.finditer(r"(?:\blet\s+|(?:^|[;{}\n]|=>)\s*)_\s*=(?![=>])\s*([^;]+);", masked):
        expr = m.group(1).strip()
        if expr.endswith("?"):
            continue
        if path == "crates/gemdota_cooker/src/grass.rs" and expr.startswith("["):
            continue
        fail(m.start(), f"silent discard via `_ = {expr[:60]};`")

    # 5. Forbid `.unwrap_or*()`, `.map_or*()`, `.or_else(.. Ok(..))`, and `.into_iter().flatten()` on fallible calls.
    for m in re.finditer(
        r"\.\s*(unwrap_or_default|unwrap_or_else|unwrap_or|map_or_else|map_or)\s*\(",
        masked,
    ):
        op = m.group(1)
        kind, recv = _prev_origin_expr(masked, m.start())
        if kind in ("try", "ident", "field", "block"):
            continue
        if kind == "method" and recv in _COOK_SAFE_OPTION_METHODS:
            continue
        if kind == "assoc" and (
            recv in _COOK_SAFE_SCALAR_RESULTS or recv in _COOK_SAFE_OPTION_CALLS
        ):
            continue
        if kind == "call" and (
            recv in _COOK_SAFE_OPTION_CALLS or (path, recv) in _COOK_FILE_SAFE_CALLS
        ):
            continue
        fail(m.start(), f"silent Result discard via `.{op}()` on `{recv or kind}`")

    for m in re.finditer(r"\.\s*(or_else|or)\s*\(", masked):
        op = m.group(1)
        depth = 0
        i = m.end() - 1
        while i < len(masked):
            if masked[i] == "(":
                depth += 1
            elif masked[i] == ")":
                depth -= 1
                if depth == 0:
                    i += 1
                    break
            i += 1
        arg = masked[m.end() : i - 1]
        if re.search(r"\bOk\s*\(", arg) and "ErrorKind::NotFound" not in arg:
            fail(m.start(), f"silent Result discard via `.{op}(.. Ok(..))`")

    for m in re.finditer(r"\.\s*into_iter\s*\(\s*\)\s*\.\s*flatten\s*\(", masked):
        kind, recv = _prev_origin_expr(masked, m.start())
        if kind == "bracket" or recv in _COOK_SAFE_FLATTEN_RECEIVERS:
            continue
        fail(m.start(), f"silent Result discard via `.into_iter().flatten()` on `{recv or kind}`")


def _has_explanation_comment(line):
    """True when `line` carries a `//` comment with actual explanatory text (not empty `//`)."""
    idx = line.find("//")
    if idx < 0:
        return False
    body = line[idx + 2 :].lstrip("/!").strip()
    return bool(re.search(r"[A-Za-z0-9]", body))


def find_unexplained_constants(path, raw_text):
    """Find production numeric `const`/`static` definitions lacking a source or rationale comment.

    A constant must carry its own non-empty explanation comment directly above it (ignoring
    attributes) or inline on its definition line; it never inherits a comment from an earlier
    constant, and an empty `//` does not count.
    """
    if (
        "/src/" not in path
        or re.search(r"gemdota_(testkit|e2e|scratch)/", path)
        or "/tests/" in path
        or path.endswith("tests.rs")
    ):
        return []
    prod = strip_cfg_test(raw_text)
    lines = prod.split("\n")
    unexplained = []
    for i, line in enumerate(lines):
        match = re.match(
            r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+([A-Z][A-Z0-9_]+)\s*:\s*([^=]+?)\s*=\s*(.*)$",
            line,
        )
        if not match:
            continue
        val = match.group(3)
        j = i
        while ";" not in val and j + 1 < len(lines) and j - i < 12:
            j += 1
            val += " " + lines[j].strip()
        if not re.search(
            r"(?<![A-Za-z_])\d",
            re.sub(r"\b[iuf](?:8|16|32|64|128|size)\b", "", val),
        ):
            continue
        if re.search(r'include_|"[^"]*"', val) and not re.search(r"\d+\s*(?:<<|\*|\+)", val):
            continue
        above = i - 1
        while above >= 0 and lines[above].strip().startswith("#["):
            above -= 1
        above_ok = (
            above >= 0
            and lines[above].strip().startswith("//")
            and _has_explanation_comment(lines[above])
        )
        inline_ok = _has_explanation_comment(line)
        if not (above_ok or inline_ok):
            unexplained.append((path, match.group(1)))
    return unexplained


def parse_unexplained_baseline(text):
    counts = collections.Counter()
    for lineno, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) != 2 or not cols[0] or not cols[1]:
            raise SystemExit(
                f"unexplained_constants.tsv:{lineno}: numbers_have_reasons expected `file\\tname`"
            )
        counts[(cols[0], cols[1])] += 1
    return counts


def numbers_have_reasons(actual_counts, baseline_text):
    """Fail-closed monotonic ratchet for unexplained numeric constants in production code."""
    baseline = parse_unexplained_baseline(baseline_text)
    added = actual_counts - baseline
    if added:
        sample = sorted(added.elements())[:10]
        raise SystemExit(
            "numbers_have_reasons: new numeric constant(s) without a source/rationale comment "
            f"({added.total()} added): {sample}"
        )
    removed = baseline - actual_counts
    if removed:
        sample = sorted(removed.elements())[:10]
        raise SystemExit(
            "numbers_have_reasons: baseline has stale entries that are now documented or removed "
            f"({removed.total()} stale; shrink tools/gates/unexplained_constants.tsv): {sample}"
        )


def load_dotaoss_proto_symbols(proto_src_dir=DOTAOSS_PROTO_SRC):
    """Parse `dotaoss_proto/src/*.rs` and return all public struct fields (`Struct.field`),
    enum variants (`Enum::Variant`), and associated constants (`Type::CONST`).
    """
    proto_dir = Path(proto_src_dir)
    if not proto_dir.is_dir():
        raise SystemExit(
            f"workarounds_end: missing dotaoss_proto source directory at {proto_dir}"
        )
    symbols = set()
    for rs in sorted(proto_dir.glob("*.rs")):
        text = _mask_rust_strings_and_comments(strip_cfg_test(rs.read_text(encoding="utf-8")))

        def body_slice(start_brace):
            depth = 0
            i = start_brace
            while i < len(text):
                if text[i] == "{":
                    depth += 1
                elif text[i] == "}":
                    depth -= 1
                    if depth == 0:
                        return text[start_brace + 1 : i]
                i += 1
            return ""

        for m in re.finditer(r"\bpub\s+struct\s+([A-Z][A-Za-z0-9_]*)\s*\{", text):
            struct_name = m.group(1)
            body = body_slice(m.end() - 1)
            for fm in re.finditer(r"\bpub\s+([a-z][a-z0-9_]*)\s*:", body):
                symbols.add(f"{struct_name}.{fm.group(1)}")

        for m in re.finditer(r"\bpub\s+enum\s+([A-Z][A-Za-z0-9_]*)\s*\{", text):
            enum_name = m.group(1)
            body = body_slice(m.end() - 1)
            # Only top-level variants inside the enum body (brace depth 0).
            depth = 0
            top = []
            for ch in body:
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                elif depth == 0:
                    top.append(ch)
            for vm in re.finditer(r"(?:^|,)\s*(?:#\[[^\]]*\]\s*)*([A-Z][A-Za-z0-9_]*)", "".join(top)):
                symbols.add(f"{enum_name}::{vm.group(1)}")

        for m in re.finditer(r"\bimpl\s+([A-Z][A-Za-z0-9_]*)\s*\{", text):
            type_name = m.group(1)
            body = body_slice(m.end() - 1)
            for cm in re.finditer(r"\bpub\s+const\s+([A-Z][A-Z0-9_]*)\s*:", body):
                symbols.add(f"{type_name}::{cm.group(1)}")

    return frozenset(symbols)


def workarounds_end(
    tables_by_path,
    proto_symbols=None,
    partially_populated=PARTIALLY_POPULATED_PROTOCOL_FACTS,
):
    """Require every `crates/*/data/*.tsv` to be explicitly classified, require `# until: <symbol>`
    on every active workaround table, and fail closed as soon as `<symbol>` lands in `dotaoss_proto`
    (unless explicitly documented in `partially_populated`).
    """
    if proto_symbols is None:
        proto_symbols = load_dotaoss_proto_symbols()

    until_re = re.compile(
        r"(?m)^#\s*until:\s*([A-Z][A-Za-z0-9_]*(?:\.[a-z][a-z0-9_]*|::[A-Za-z][A-Za-z0-9_]*))(?:\s.*)?$"
    )

    def active_data_lines(text, marker):
        rows = [
            line.strip()
            for line in text.splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
        if marker is None:
            return rows
        return [row for row in rows if marker in [cell.strip() for cell in row.split("\t")]]

    # 1. Every TSV under crates/*/data/*.tsv must be explicitly classified as data or workaround.
    known_tables = PERMANENT_DATA_TABLES | set(WORKAROUND_TABLES)
    unclassified = sorted(p for p in tables_by_path if p not in known_tables)
    if unclassified:
        raise SystemExit(
            f"workarounds_end: unclassified data table(s) — register in PERMANENT_DATA_TABLES or "
            f"WORKAROUND_TABLES with `# until:`: {unclassified}"
        )

    # 2. Every partially-populated exception must exist in dotaoss_proto and have a reason.
    for sym, reason in sorted(partially_populated.items()):
        if not reason or not reason.strip():
            raise SystemExit(
                f"workarounds_end: PARTIALLY_POPULATED_PROTOCOL_FACTS[{sym!r}] missing reason"
            )
        if sym not in proto_symbols:
            raise SystemExit(
                f"workarounds_end: PARTIALLY_POPULATED_PROTOCOL_FACTS symbol `{sym}` does not "
                "exist in dotaoss_proto"
            )

    # 3. Enforce `# until: <symbol>` headers and fail when a symbol lands in `dotaoss_proto`.
    for rel_path, (expected_sym, marker) in WORKAROUND_TABLES.items():
        text = tables_by_path.get(rel_path)
        active = active_data_lines(text, marker) if text is not None else []
        if not active:
            continue
        declared = until_re.findall(text)
        if expected_sym not in declared:
            raise SystemExit(
                f"{rel_path}: workarounds_end requires `# until: {expected_sym}` header"
            )
        if expected_sym in proto_symbols and expected_sym not in partially_populated:
            raise SystemExit(
                f"{rel_path}: workarounds_end protocol symbol `{expected_sym}` now exists in "
                "dotaoss_proto; retire the workaround rows"
            )

    for rel_path, text in sorted(tables_by_path.items()):
        if text is None:
            continue
        declared = until_re.findall(text)
        if not declared:
            continue
        marker = WORKAROUND_TABLES.get(rel_path, (None, None))[1]
        active = active_data_lines(text, marker)
        if not active:
            continue
        for sym in declared:
            if sym in proto_symbols and sym not in partially_populated:
                raise SystemExit(
                    f"{rel_path}: workarounds_end protocol symbol `{sym}` now exists in "
                    "dotaoss_proto; retire the workaround table"
                )


def particle_coverage_table(report_text, effects_text, constants_text):
    """Validate `coverage/particles.tsv` against runtime bindings and monotonic ceilings."""
    ceiling_keys = (
        "tracked_systems",
        "max_unbound_needed",
        "max_unbound_open",
        "max_deprecated",
        "max_seasonal",
        "max_missing_ops",
    )
    ceilings = {}
    for line in report_text.splitlines():
        trimmed = line.strip()
        for key in ceiling_keys:
            prefix = f"# {key}:"
            if trimmed.startswith(prefix):
                try:
                    ceilings[key] = int(trimmed[len(prefix) :].strip())
                except ValueError as err:
                    raise SystemExit(
                        f"{PARTICLE_COVERAGE_PATH}: particle_coverage invalid {key} header"
                    ) from err
    for key in ceiling_keys:
        if key not in ceilings:
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}: particle_coverage missing `# {key}:` header"
            )

    valid_statuses = {"bound", "unbound_needed", "unbound_open", "deprecated", "seasonal"}
    rows = {}
    prev_path = None
    counts = collections.Counter()
    missing_ops_count = 0
    for lineno, raw in enumerate(report_text.splitlines(), 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        cols = raw.split("\t")
        if len(cols) != 4:
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}:{lineno}: particle_coverage expected 4 tab columns"
            )
        system, status, support, reason = cols
        if not system.startswith("particles/") or not system.endswith(".vpcf") or system != system.lower():
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}:{lineno}: particle_coverage invalid system path `{system}`"
            )
        if prev_path is not None and system <= prev_path:
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}:{lineno}: particle_coverage must be strictly sorted and unique"
            )
        prev_path = system
        if status not in valid_statuses:
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}:{lineno}: particle_coverage invalid status `{status}`"
            )
        if support != "playable":
            if not support.startswith("missing_ops:") or not support[len("missing_ops:") :].strip():
                raise SystemExit(
                    f"{PARTICLE_COVERAGE_PATH}:{lineno}: particle_coverage invalid support `{support}`"
                )
            missing_ops_count += 1
        if not reason.strip() or reason.strip() == "needs_triage":
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}:{lineno}: particle_coverage empty or placeholder owner_or_reason"
            )
        rows[system] = status
        counts[status] += 1

    if not rows:
        raise SystemExit(f"{PARTICLE_COVERAGE_PATH}: particle_coverage table is empty")
    if len(rows) != ceilings["tracked_systems"]:
        raise SystemExit(
            f"{PARTICLE_COVERAGE_PATH}: particle_coverage tracked_systems mismatch "
            f"({len(rows)} != {ceilings['tracked_systems']})"
        )

    bound_runtime = set()
    for raw in effects_text.splitlines():
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        cols = stripped.split("\t")
        if len(cols) >= 4:
            bound_runtime.add(cols[3])
    for match in re.findall(r'"(particles/[^"]+\.vpcf)"', constants_text):
        bound_runtime.add(match)

    untracked_bound = sorted(p for p in bound_runtime if rows.get(p) != "bound")
    if untracked_bound:
        raise SystemExit(
            f"{PARTICLE_COVERAGE_PATH}: particle_coverage runtime-bound system(s) not marked `bound`: "
            f"{untracked_bound[:10]}"
        )
    stale_bound = sorted(p for p, st in rows.items() if st == "bound" and p not in bound_runtime)
    if stale_bound:
        raise SystemExit(
            f"{PARTICLE_COVERAGE_PATH}: particle_coverage `bound` system(s) not found in runtime tables: "
            f"{stale_bound[:10]}"
        )

    for key, actual_val in (
        ("max_unbound_needed", counts["unbound_needed"]),
        ("max_unbound_open", counts["unbound_open"]),
        ("max_deprecated", counts["deprecated"]),
        ("max_seasonal", counts["seasonal"]),
        ("max_missing_ops", missing_ops_count),
    ):
        if actual_val > ceilings[key]:
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}: particle_coverage {key} exceeded ({actual_val} > {ceilings[key]})"
            )
        if actual_val < ceilings[key]:
            raise SystemExit(
                f"{PARTICLE_COVERAGE_PATH}: particle_coverage tighten {key} ceiling from "
                f"{ceilings[key]} to {actual_val}"
            )


def no_cooker_gameplay_stats(name, path, text):
    """G48: forbid gemdota_cooker and gemdota_assets from reading gameplay KV values or unit stats.

    Gameplay numbers (AbilityValues, AbilitySpecial, unit stats, cooldowns, mana costs, etc.)
    live exclusively in `dotaoss_core`. The cooker and pack format own strictly media,
    localization strings, and presentation-only KV metadata.
    """
    if name not in ("cooker", "assets") or "/src/" not in path:
        return
    prod = strip_cfg_test(text)
    forbid(
        path,
        prod,
        "G48 cooker/assets must not parse gameplay stats or AbilityValues (use dotaoss_core)",
        r'(?:heatel_dota\s*::\s*(?:tooltips|\{[^}]*\btooltips\b)|\bTooltipData\b|\bAbilitySpecials\b|\bAbilityFxParams\b'
        r'|"(?i:AbilityValues|AbilitySpecial|AbilityCooldown|AbilityManaCost|AttackDamageMin|AttackDamageMax|ArmorPhysical'
        r'|StatusHealth|StatusMana|MovementSpeed|AttributeBaseStrength|AttributeStrengthGain'
        r'|AttributeBaseAgility|AttributeAgilityGain|AttributeBaseIntelligence'
        r'|AttributeIntelligenceGain|MagicalResistance|AttackRate)")',
    )


def public_notes(path, text):
    """G50: keep review IDs, wave names, AI tool names and home directories out of the public tree.

    They mean nothing to a reader of this repository, so say what the code does instead. File names
    count too. Every pattern is spelled so that it does not match its own source.
    """
    for rule, pattern in (
        ("review ID", r"(?<![A-Za-z0-9])(?:P\d|[RNS]\d-\d+|S(?!16|24|32)\d\d)(?![A-Za-z0-9])"
                      r"|\bfn (?:p\d_|(?:n_)?[pr]\d_\d)"),
        ("wave name", r"(?<![A-Za-z0-9])(?:[Ww]ave[ _-]?[A-Za-z]|Phase [A-Z])\d(?![A-Za-z0-9])"),
        # The audio codec and the SIMD set of the same names pass in lower case or behind a `::`.
        ("AI tool", r"(?<![A-Za-z0-9])(?i:[c]laude|chat[g]pt|[a]nthropic|[o]penai|[g]emini)(?![A-Za-z0-9])"
                    r"|(?<![A-Za-z0-9:])(?:[O]pus|[N]eon)(?![A-Za-z0-9])"),
        ("private path", r"/(?:home|Users)/\w+"),
    ):
        for source in (path, text):
            forbid(path, source, f"G50 {rule} in public text", pattern)


def tracked_text(path):
    """Text of a tracked file. Empty for binary files and for files deleted from the worktree."""
    try:
        return path.read_text(encoding="utf-8")
    except (FileNotFoundError, IsADirectoryError, UnicodeDecodeError):
        return ""


def runtime_keys(path, text):
    # Two fields name transitions in the replay evidence schema. They never
    # name a concrete modifier. Keep registration and lookup sites covered.
    if path == "crates/gemdota_audio/src/bindings.rs":
        for edge, role in (("add", "Applied"), ("remove", "Removed")):
            text = text.replace(f'"modifier_{edge}" => Trigger::Modifier{role},', "", 1)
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
        public_notes(filename, tracked_text(ROOT / filename))
        if filename.endswith((".wgsl", ".js", ".html")):
            check_non_rust(filename, (ROOT / filename).read_text())
        if filename.startswith("crates/gemdota_ui/assets/menu/"):
            dashboard_scope(filename, (ROOT / filename).read_text())

    shader_provenance([p.relative_to(ROOT).as_posix() for p in sorted(CRATES.rglob("*.wgsl"))])
    ui_assets_dir = ROOT / "crates/gemdota_ui/assets"
    ui_asset_paths = sorted(
        {p.relative_to(ROOT).as_posix() for p in ui_assets_dir.rglob("*") if p.is_file()}
        | {p.relative_to(ROOT).as_posix() for p in CRATES.rglob("*.css")}
        | {p.relative_to(ROOT).as_posix() for p in CRATES.rglob("*.xml")}
    )
    css_contents = {
        rel: (ROOT / rel).read_text()
        for rel in ui_asset_paths
        if rel.endswith(".css")
    }
    xml_contents = {
        rel: (ROOT / rel).read_text()
        for rel in ui_asset_paths
        if rel.endswith(".xml")
    }
    custom_ui_assets(ui_asset_paths, css_contents, xml_contents)
    constants_text = (ROOT / CONSTANTS_PATH).read_text()
    parse_constants(constants_text)
    particle_coverage_table(
        (ROOT / PARTICLE_COVERAGE_PATH).read_text(encoding="utf-8"),
        (ROOT / EFFECTS_TABLE_PATH).read_text(encoding="utf-8"),
        constants_text,
    )
    workaround_data = {
        p.relative_to(ROOT).as_posix(): p.read_text(encoding="utf-8")
        for p in sorted(CRATES.glob("*/data/*.tsv"))
    }
    workarounds_end(workaround_data)

    actual = collections.Counter()
    unexplained_consts = collections.Counter()
    for manifest in sorted(CRATES.glob("*/Cargo.toml")):
        package = tomllib.loads(manifest.read_text())
        inherited(manifest, package)
        if package.get("lints") != {"workspace": True} or "workspace" in package:
            raise SystemExit(f"{manifest}: inherit workspace lints and membership")
        name = manifest.parent.name.removeprefix("gemdota_")
        direct_layer_deps(name, package, workspace_deps=root["dependencies"])
        if name == "assets":
            cooker_isolation_manifest(
                package, has_build_rs=(manifest.parent / "build.rs").exists()
            )
        if name in ("draw", "engine", "client", "present", "native", "web"):
            entry = "main.rs" if name == "native" else "lib.rs"
            if 'include!("../../../tools/product_guard.rs");' not in (manifest.parent / "src" / entry).read_text():
                raise SystemExit(f"{name}: missing product guard")
        if name in ("engine", "gpu_types", "feed") and "#![deny(clippy::float_arithmetic)]" not in (manifest.parent / "src/lib.rs").read_text():
            raise SystemExit(f"{name}: fixed logic must deny floating-point arithmetic")
        for file in sorted(manifest.parent.rglob("*.rs")):
            path = file.relative_to(ROOT).as_posix()
            raw_text = file.read_text()
            unexplained_consts.update(find_unexplained_constants(path, raw_text))
            text = re.sub(r"(?m)^[ \t]*//.*", "", raw_text)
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
            no_inline_wgsl(name, path, text)
            no_raw_ui_painters(name, path, text)
            no_per_entity_literals(name, path, text)
            no_frame_path_io(path, text)
            cook_is_loud(name, path, text)
            no_cooker_gameplay_stats(name, path, text)
            if name != "feed":
                forbid(path, text, "session adapter", r'\bimpl\b[^{};]*\bSessionPort\s+for\b')
            if name in ("engine", "gpu_types"):
                forbid(path, text, "G14 pure logic", r'\b(?:std|rayon|f32|f64|getrandom|rand|thread_local)\b')
                forbid(path, text, "G16 frame step", r'\b(?:dt|frame_dt|dt_secs)\b|\bdelta\s*:\s*Duration')
            if name in ("native", "web"):
                forbid(path, text, "G7 public surface", r'gemdota_engine\s*::\s*(?!api\b)\w+')
            if name not in ("testkit", "e2e") and "/src/" in path:
                forbid(path, text, "G20 match rate", r'\bTICKS_PER_SECOND\b|(?:\*|/)\s*30\b')
                runtime_keys(path, text)
    numbers_have_reasons(
        unexplained_consts, UNEXPLAINED_CONSTANTS.read_text(encoding="utf-8")
    )
    reviewed = collections.Counter((row["file"], row["id"], row["reason"]) for row in json.loads(ESCAPES.read_text()))
    if actual != reviewed:
        raise SystemExit(f"G19 escapes changed\nadded {actual-reviewed}\nremoved {reviewed-actual}")
    print(f"source checks passed, {actual.total()} reviewed exceptions", flush=True)


def tree(crate, target):
    args = ["cargo", "tree", "--locked", "-p", "gemdota_" + crate,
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
RADOVID_FORBIDDEN = {
    "radovid_proto",
    "gemdota_radovid",
}

RADOVID_TRANSITIVE_DENY = frozenset({
    "wgpu",
    "winit",
    "web-sys",
    "js-sys",
    "cpal",
    "tokio",
    "socket2",
    "getrandom",
    "rand",
    "png",
    "image",
    "miniz_oxide",
    "heatel",
    "heatel_dota",
})

DIRECT_LAYER_RULES = {
    "assets": ASSETS_LAYER_DENY,
    "draw": {
        "wgpu",
        "gemdota_engine",
        "gemdota_feed",
        "gemdota_client",
        "gemdota_render",
        "gemdota_present",
        "gemdota_cooker",
        "heatel",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "client": {
        "wgpu",
        "winit",
        "web-sys",
        "js-sys",
        "cpal",
        "gemdota_render",
        "gemdota_present",
        "gemdota_cooker",
        "dotaoss_server",
        "tokio",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "present": {
        "heatel",
        "heatel_dota",
        "gemdota_anim",
        "gemdota_particles",
        "gemdota_cooker",
    } | RADOVID_FORBIDDEN,
    "render": {"gemdota_client", "gemdota_cooker", "heatel", "heatel_dota"} | RADOVID_FORBIDDEN,
    "ui": {
        "wgpu",
        "gemdota_render",
        "gemdota_draw",
        "gemdota_client",
        "gemdota_engine",
        "gemdota_cooker",
        "dotaoss_proto",
        "dotaoss_core",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "feed": {"gemdota_client", "gemdota_ui", "gemdota_cooker", "heatel", "heatel_dota"} | RADOVID_FORBIDDEN,
    "engine": {"gemdota_client", "gemdota_cooker", "heatel", "heatel_dota"} | RADOVID_FORBIDDEN,
}

LAYER_RULES = {
    "assets": ASSETS_LAYER_DENY,
    "draw": {
        "wgpu",
        "gemdota_engine",
        "gemdota_feed",
        "gemdota_client",
        "gemdota_render",
        "gemdota_present",
        "gemdota_cooker",
        "heatel",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "client": {
        "wgpu",
        "winit",
        "web-sys",
        "js-sys",
        "cpal",
        "gemdota_render",
        "gemdota_present",
        "gemdota_cooker",
        "dotaoss_server",
        "tokio",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "present": {
        "gemdota_cooker",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "render": {
        "gemdota_client",
        "gemdota_engine",
        "gemdota_feed",
        "gemdota_ui",
        "gemdota_cooker",
        "dotaoss_proto",
        "dotaoss_core",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "ui": {
        "wgpu",
        "gemdota_render",
        "gemdota_draw",
        "gemdota_client",
        "gemdota_engine",
        "gemdota_cooker",
        "dotaoss_proto",
        "dotaoss_core",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "feed": {
        "wgpu",
        "gemdota_client",
        "gemdota_render",
        "gemdota_particles",
        "gemdota_cooker",
        "tokio",
        "socket2",
        "getrandom",
        "dotaoss_wire",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
    "engine": {
        "wgpu",
        "winit",
        "web-sys",
        "js-sys",
        "cpal",
        "getrandom",
        "socket2",
        "tokio",
        "dotaoss_client_sdk",
        "dotaoss_replay",
        "dotaoss_server",
        "dotaoss_wire",
        "gemdota_client",
        "gemdota_render",
        "gemdota_particles",
        "gemdota_feed",
        "gemdota_cooker",
        "heatel_dota",
    } | RADOVID_FORBIDDEN,
}


def graphs():
    for host, target in [("native", None), ("web", None), ("web", WASM)]:
        label = target or "native"
        for name, features in tree(host, target):
            if (
                name in PRODUCT_DENY
                or name.startswith(PRODUCT_DENY_PREFIXES)
                or features & PROBES
            ):
                raise SystemExit(
                    f"G29 {host} ({label}) product reaches {name} {features & PROBES}"
                )
    for host, target in [("native", None), ("web", WASM)]:
        if (CRATES / "gemdota_coordinator").is_dir():
            for name, _ in tree("coordinator", target):
                if name != "gemdota_coordinator":
                    raise SystemExit(f"G30 coordinator reaches {name} for {host}")
        if (CRATES / "gemdota_radovid").is_dir():
            for name, _ in tree("radovid", target):
                if (
                    (
                        name.startswith("gemdota_")
                        and name not in ("gemdota_radovid", "gemdota_coordinator")
                    )
                    or name.startswith("dotaoss_")
                    or name in RADOVID_TRANSITIVE_DENY
                ):
                    raise SystemExit(f"G30 radovid reaches {name} for {host}")
        for crate, excluded in LAYER_RULES.items():
            if (CRATES / ("gemdota_" + crate)).is_dir():
                for name, _ in tree(crate, target):
                    if name in excluded:
                        raise SystemExit(f"G30 {crate} reaches {name} for {host}")


def _parse_dota_dir_arg(argv):
    for idx, arg in enumerate(argv):
        if arg == "--dota-dir" and idx + 1 < len(argv):
            return argv[idx + 1]
        if arg.startswith("--dota-dir="):
            return arg.split("=", 1)[1]
    return None


if __name__ == "__main__":
    sources()
    dota_dir = _parse_dota_dir_arg(sys.argv[1:])
    if "--provenance" in sys.argv:
        print_provenance(dota_dir=dota_dir)
    elif "--source-only" not in sys.argv:
        if dota_dir:
            verify_provenance_against_install(dota_dir)
        graphs()
