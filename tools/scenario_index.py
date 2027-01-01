#!/usr/bin/env python3
"""Static zero-boilerplate indexer and showcase validator for `crates/gemdota_e2e/tests/scenarios/`.

Parses the scenario module tree and Rust `#[test]` functions in <0.5 s to support selective
execution by hero, entity kind, functional area, and curated showcase list (`tools/scenario_showcase.tsv`).
"""

from __future__ import annotations

import argparse
from collections import Counter
from collections.abc import Iterable, Sequence
import csv
from dataclasses import dataclass
import functools
from pathlib import Path, PurePosixPath
import posixpath
import re
import sys

sys.dont_write_bytecode = True

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SHOWCASE = ROOT / "tools" / "scenario_showcase.tsv"
SHOWCASE_COLUMNS = ["test_path", "category", "notes"]
SCENARIOS_ROOT_REL = "crates/gemdota_e2e/tests/scenarios.rs"

ENTITY_KINDS: tuple[str, ...] = (
    "creep",
    "building",
    "courier",
    "item",
    "ward",
    "rune",
    "roshan",
    "neutral",
    "illusion",
    "summon",
    "tree",
)

AREAS: tuple[str, ...] = (
    "hud",
    "ui",
    "render",
    "lighting",
    "fow",
    "camera",
    "fx",
    "particles",
    "bodies",
    "anim",
    "audio",
    "combat",
    "replay",
    "cooker",
    "menu",
    "minimap",
    "portrait",
    "shop",
    "tooltip",
)

# Friendly / internal aliases resolved onto canonical snake_case hero names.
HERO_ALIASES: dict[str, str] = {
    "anti_mage": "antimage",
    "centaur_warrunner": "centaur",
    "clockwerk": "rattletrap",
    "doom": "doom_bringer",
    "io": "wisp",
    "lifestealer": "life_stealer",
    "magnus": "magnataur",
    "natures_prophet": "furion",
    "necrolyte": "necrophos",
    "nevermore": "shadow_fiend",
    "outworld_destroyer": "obsidian_destroyer",
    "queenofpain": "queen_of_pain",
    "sf": "shadow_fiend",
    "skeleton_king": "wraith_king",
    "timbersaw": "shredder",
    "treant_protector": "treant",
    "underlord": "abyssal_underlord",
    "vengefulspirit": "vengeful_spirit",
    "windranger": "windrunner",
    "zuus": "zeus",
}

# Short hero tokens that appear in unrelated identifiers and must not match test function names alone.
_NO_NAME_TOKEN_HEROES = frozenset({"io"})

# Module-level area tags keyed by top-level module name under `scenarios::`.
MODULE_AREAS: dict[str, tuple[str, ...]] = {
    "ability_and_fx": ("fx", "particles", "anim", "audio"),
    "aims": ("fx", "camera"),
    "airborne": ("anim", "bodies"),
    "ambient": ("lighting", "fow", "camera"),
    "ambient_residency": ("render", "cooker"),
    "animation": ("anim", "bodies"),
    "appearance": ("render", "cooker", "bodies"),
    "assets": ("cooker", "render"),
    "attack_projectiles": ("fx", "particles", "combat"),
    "audio": ("audio",),
    "audio_announcer": ("audio",),
    "audio_casts": ("audio",),
    "audio_draft": ("audio", "menu"),
    "audio_effects": ("audio",),
    "audio_last_words": ("audio",),
    "audio_loops": ("audio",),
    "audio_sessions": ("audio", "replay"),
    "audio_stages": ("audio",),
    "audio_streams": ("audio", "cooker"),
    "bodies": ("bodies", "anim"),
    "buildings": ("bodies", "fow", "combat"),
    "buyback": ("hud", "combat"),
    "camera": ("camera",),
    "casts": ("anim", "fx", "bodies"),
    "clock": ("replay",),
    "combat": ("combat", "fx", "particles"),
    "combat_feel": ("combat",),
    "courier": ("hud", "combat"),
    "deterministic_capture": ("render", "lighting", "fow", "minimap", "camera"),
    "device": ("render", "anim"),
    "effect_texts": ("hud", "tooltip"),
    "effects": ("fx", "particles"),
    "feed": ("replay",),
    "frame_determinism": ("render", "replay", "anim"),
    "fx_et_ring_smoke": ("fx", "particles"),
    "fx_facts": ("fx", "particles"),
    "fx_mechanisms": ("fx", "particles"),
    "fx_rows": ("fx", "particles"),
    "glyphs": ("ui", "render"),
    "gpu_scene": ("render", "fow"),
    "hero_page": ("menu", "portrait"),
    "hero_turn": ("bodies", "anim"),
    "hidden_and_forms": ("bodies", "portrait"),
    "hosted_lobby": ("menu",),
    "hotkeys": ("hud",),
    "hud_choices": ("hud", "ui", "tooltip"),
    "hud_demo": ("hud", "menu"),
    "hud_facts": ("hud",),
    "hud_gameplay": ("hud", "combat"),
    "hud_hands": ("hud", "ui", "tooltip"),
    "hud_heroes": ("hud", "tooltip"),
    "hud_interactions": ("hud", "shop"),
    "hud_match": ("hud", "ui"),
    "hud_roster": ("hud", "cooker", "tooltip"),
    "hud_shop": ("hud", "ui", "shop", "tooltip"),
    "hud_states": ("hud", "ui", "shop"),
    "hud_watchers": ("hud", "replay"),
    "input": ("camera",),
    "inspection": ("hud", "camera"),
    "journey": ("replay", "combat"),
    "keys": ("hud",),
    "loader_barrier": ("render", "cooker"),
    "lobbies": ("menu",),
    "local_demo": ("hud", "replay"),
    "local_lobby": ("menu", "combat"),
    "looks": ("bodies", "render", "portrait"),
    "marks": ("hud", "minimap"),
    "match_hud": ("hud", "ui", "minimap", "shop", "tooltip", "fow"),
    "menu": ("menu", "ui"),
    "menu_accounts": ("menu",),
    "menu_coordinator": ("menu",),
    "menu_hands": ("menu", "ui"),
    "menu_ladder": ("menu",),
    "menu_lifecycle": ("menu",),
    "menu_pages": ("menu", "ui"),
    "menu_queue": ("menu",),
    "menu_screens": ("menu", "ui"),
    "network": ("replay",),
    "news": ("hud", "combat"),
    "open_replay": ("replay", "menu"),
    "order_marks": ("fx",),
    "outcries": ("hud", "combat"),
    "panorama_hud": ("hud", "ui", "tooltip"),
    "picking": ("camera", "combat", "cooker"),
    "playout": ("replay",),
    "pointer": ("hud", "ui"),
    "portrait_fx": ("portrait", "fx", "particles"),
    "portraits_and_states": ("portrait", "hud"),
    "presentation_streams": ("replay", "audio"),
    "queue": ("replay",),
    "radovid_e2e": ("menu",),
    "reconnect": ("replay", "menu"),
    "recorded_match": ("replay", "combat"),
    "rematches": ("menu",),
    "replay": ("replay", "camera"),
    "residency": ("render", "cooker"),
    "roster_sweep": ("cooker", "portrait"),
    "rts_playability": ("hud", "camera", "combat"),
    "scene": ("render", "replay"),
    "service_lobbies": ("menu",),
    "settings": ("menu", "camera"),
    "settings_frames": ("menu", "ui", "render"),
    "shop": ("shop", "hud"),
    "sight": ("lighting", "fow", "fx"),
    "sounds": ("audio", "fow"),
    "spells": ("fx", "particles", "combat"),
    "squads": ("hud", "portrait"),
    "summons": ("bodies", "combat", "cooker"),
    "team": ("hud",),
    "transitions": ("fow", "lighting", "replay"),
    "ui": ("ui", "hud"),
    "voices": ("audio",),
    "wards_and_channelbar": ("hud", "fx"),
    "windowed": ("ui", "render"),
    "world": ("render", "replay"),
    "world_actors": ("bodies", "render", "lighting"),
    "world_parity": ("render", "lighting", "fow", "cooker"),
}

# Lowercased identifier tokens that enrich fine-grained areas beyond module defaults (O(1) set lookup).
_AREA_TOKEN_MAP: dict[str, str] = {}
for _area, _words in (
    ("minimap", ("minimap",)),
    ("portrait", ("portrait", "portraits", "portrait_fx", "portrait_bg")),
    ("shop", ("shop", "quickbuy", "stash", "buy_item", "purchase")),
    ("tooltip", ("tooltip", "tooltips", "hover_tooltip", "effect_text", "spell_card")),
    ("fow", ("fow", "fog_of_war", "fogged", "concealment", "sight", "day_night", "night_falls")),
    ("lighting", ("lighting", "shadow", "shadows", "light_up", "day_night", "night", "bright")),
    ("camera", ("camera", "edge_pan", "zoom", "ground_picking", "ray_depth")),
    ("particles", ("vpcf", "particle", "particles", "effectsnapshot")),
    ("cooker", ("gemdota_cooker", "cookoptions", "ensure_dual_pack", "cook_keymap")),
):
    for _w in _words:
        _AREA_TOKEN_MAP[_w] = _area

# Entity-kind matching via module names, test-name tokens, and O(1) body token sets.
_KIND_MODULES: dict[str, tuple[str, ...]] = {
    "buildings": ("building",),
    "courier": ("courier",),
    "hud_shop": ("item",),
    "shop": ("item",),
    "hud_states": ("item",),
    "wards_and_channelbar": ("ward",),
    "summons": ("summon",),
}
_KIND_NAME_TOKENS: dict[str, str] = {}
for _kind, _words in (
    ("creep", ("creep", "creeps", "flagbearer", "siege")),
    ("building", ("building", "buildings", "tower", "towers", "ancient", "ancients", "barracks", "fountain", "shrine", "shrines", "watcher", "watchers", "objective", "objectives")),
    ("courier", ("courier", "couriers")),
    ("item", ("item", "items", "shop", "stash", "scepter", "shard", "bottle", "armlet", "radiance", "treads", "blink", "aegis", "euls", "gleipnir")),
    ("ward", ("ward", "wards", "tombstone")),
    ("rune", ("rune", "runes")),
    ("roshan", ("roshan",)),
    ("neutral", ("neutral", "neutrals", "tormentor")),
    ("illusion", ("illusion", "illusions")),
    ("summon", ("summon", "summons", "eidolon", "golem", "treant", "spiderling")),
    ("tree", ("tree", "trees", "stump")),
):
    for _w in _words:
        _KIND_NAME_TOKENS[_w] = _kind

_UNIT_KIND_TO_ENTITY: dict[str, str] = {
    "CreepMelee": "creep",
    "CreepRanged": "creep",
    "CreepSiege": "creep",
    "CreepFlagbearer": "creep",
    "Tower": "building",
    "Ancient": "building",
    "Fountain": "building",
    "Barracks": "building",
    "Shrine": "building",
    "Watcher": "building",
    "LotusPool": "building",
    "Courier": "courier",
    "Ward": "ward",
    "Rune": "rune",
    "Roshan": "roshan",
    "CreepNeutral": "neutral",
    "Tormentor": "neutral",
    "Illusion": "illusion",
}
_DIRECT_KIND_TOKENS: dict[str, str] = {
    "ItemId": "item",
    "ItemSlot": "item",
    "RuneKind": "rune",
    "is_illusion": "illusion",
    "TreeId": "tree",
    "fell_tree": "tree",
    "cut_tree": "tree",
    "plant_tree": "tree",
    "tree_stump": "tree",
}
_SUMMON_PREFIXES = (
    "npc_dota_clinkz_skeleton",
    "npc_dota_warlock_golem",
    "npc_dota_furion_treant",
    "npc_dota_enigma_eidolon",
    "npc_dota_eidolon",
    "npc_dota_broodmother_spider",
    "npc_dota_lycan_wolf",
    "npc_dota_invoker_forged_spirit",
    "npc_dota_visage_familiar",
    "npc_dota_lone_druid_bear",
    "npc_dota_beastmaster_boar",
)
_BUILDING_PREFIXES = (
    "npc_dota_goodguys_tower",
    "npc_dota_badguys_tower",
    "npc_dota_goodguys_fort",
    "npc_dota_badguys_fort",
    "npc_dota_goodguys_rax",
    "npc_dota_badguys_rax",
    "npc_dota_goodguys_healers",
    "npc_dota_badguys_healers",
    "npc_dota_goodguys_fillers",
    "npc_dota_badguys_fillers",
)
_UNIT_KIND_RE = re.compile(r"\bUnitKind::([A-Za-z0-9_]+)\b")
_ITEM_STR_RE = re.compile(r'"item_[a-z0-9_]+"')
_HERO_ID_RE = re.compile(r"\bHeroId::([A-Z][A-Z0-9_]*)\b")
_IDENT_RE = re.compile(r"\b[A-Za-z_][A-Za-z0-9_]*\b")
_PACK_HELPER_TOKENS = frozenset({"CookOptions", "ensure_dual_pack", "HeroSelection"})

_COMMENT_STR_RE = re.compile(
    r"""
    (?P<comment>//[^\n]*|/\*(?:[^*]|\*(?!/))*\*/)
  | (?P<str>\bb?r(?P<hashes>\#*)".*?"(?P=hashes)|"(?:\\.|[^"\\])*"|'(?:\\u\{\w+\}|\\x..|\\.|[^'\\])')
    """,
    re.VERBOSE | re.DOTALL,
)
_BRACE_RE = re.compile(r"[{}]")
_BRACE_OR_SEMI_RE = re.compile(r"[{;]")

_DECL_SCAN_RE = re.compile(
    r"""
    \#\[\s*(?P<attr>(?:[^\[\]]|\[[^\]]*\])*)\s*\]
  | \bmod\s+(?P<module>\w+)\s*(?P<mod_end>[;{])
  | \b(?P<fn_kw>(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:unsafe\s+)?(?:async\s+)?fn)\s+(?P<fn_name>\w+)\b
  | \b(?P<val_kw>(?:pub(?:\([^)]*\))?\s+)?(?:const|static))\s+(?P<val_name>[A-Z][A-Z0-9_]*)\b
  | (?P<brace>[{}])
    """,
    re.VERBOSE | re.DOTALL,
)
_TEST_ATTR_RE = re.compile(r"(?:^|[,\s(])(?:\w+::)*test\b")
_IGNORE_ATTR_RE = re.compile(r'(?:^|[,\s(])ignore(?:\s*=\s*"((?:\\.|[^"\\])*)")?(?:\s*$|\s*[,)])')


@dataclass(frozen=True)
class HeroRegistry:
    canonical: frozenset[str]
    aliases: dict[str, str]

    def normalize(self, raw: str) -> str:
        key = raw.strip().lower().replace("-", "_").replace(" ", "_")
        for prefix in ("heroid::", "npc_dota_hero_"):
            if key.startswith(prefix):
                key = key[len(prefix):]
        return self.aliases.get(key, key)


@dataclass(frozen=True)
class ShowcaseRow:
    test_path: str
    category: str
    notes: str
    line: int


@dataclass(frozen=True)
class ScenarioTest:
    test_path: str
    module: str  # top-level `scenarios::<name>`
    file: str
    line: int
    is_browser: bool
    ignored: bool
    ignore_reason: str | None
    heroes: frozenset[str]
    kinds: frozenset[str]
    areas: frozenset[str]
    in_showcase: bool = False


@dataclass(frozen=True)
class ScenarioIndex:
    root: Path
    tests: tuple[ScenarioTest, ...]
    by_path: dict[str, ScenarioTest]
    registry: HeroRegistry

    def select(
        self,
        *,
        showcase: bool = False,
        heroes: Sequence[str] = (),
        kinds: Sequence[str] = (),
        areas: Sequence[str] = (),
        include_browser: bool = False,
        include_ignored: bool = False,
    ) -> list[ScenarioTest]:
        want_heroes = {self.registry.normalize(h) for h in heroes if h.strip()}
        want_kinds = {normalize_kind(k) for k in kinds if k.strip()}
        want_areas = {normalize_area(a) for a in areas if a.strip()}
        has_selector = showcase or bool(want_heroes) or bool(want_kinds) or bool(want_areas)
        selected: list[ScenarioTest] = []
        for test in self.tests:
            if not include_browser and test.is_browser:
                continue
            if not include_ignored and test.ignored:
                continue
            if not has_selector:
                selected.append(test)
                continue
            if (
                (showcase and test.in_showcase)
                or (want_heroes and bool(test.heroes & want_heroes))
                or (want_kinds and bool(test.kinds & want_kinds))
                or (want_areas and bool(test.areas & want_areas))
            ):
                selected.append(test)
        return selected


def normalize_kind(raw: str) -> str:
    value = raw.strip().lower().rstrip("s")
    aliases = {
        "creeps": "creep",
        "tower": "building",
        "structure": "building",
        "neutrals": "neutral",
        "wards": "ward",
        "runes": "rune",
        "items": "item",
        "couriers": "courier",
        "illusions": "illusion",
        "summons": "summon",
        "trees": "tree",
        "buildings": "building",
    }
    key = aliases.get(raw.strip().lower(), aliases.get(value, raw.strip().lower()))
    if key not in ENTITY_KINDS:
        raise ValueError(f"unknown entity kind {raw!r} (expected one of: {', '.join(ENTITY_KINDS)})")
    return key


def normalize_area(raw: str) -> str:
    key = raw.strip().lower()
    aliases = {
        "animation": "anim",
        "fog": "fow",
        "light": "lighting",
        "menus": "menu",
        "portraits": "portrait",
        "sound": "audio",
        "sounds": "audio",
        "tooltips": "tooltip",
        "vfx": "fx",
    }
    key = aliases.get(key, key)
    if key not in AREAS:
        raise ValueError(f"unknown area {raw!r} (expected one of: {', '.join(AREAS)})")
    return key


@functools.cache
def load_hero_registry(root: Path = ROOT) -> HeroRegistry:
    """Loads canonical hero names and internal->Rust aliases dynamically from sibling `dotaoss_proto`."""
    aliases = dict(HERO_ALIASES)
    canonical: set[str] = set()
    proto_dir = root.parent / "dotaoss" / "crates" / "dotaoss_proto" / "registry"
    if not proto_dir.is_dir():
        proto_dir = ROOT.parent / "dotaoss" / "crates" / "dotaoss_proto" / "registry"
    rust_names_file = proto_dir / "rust-names.txt"
    rust_overrides: dict[str, str] = {}
    if rust_names_file.is_file():
        for line in rust_names_file.read_text(encoding="utf-8").splitlines():
            parts = line.split()
            if len(parts) == 3 and parts[0] == "hero" and parts[1].startswith("npc_dota_hero_"):
                internal = parts[1].removeprefix("npc_dota_hero_").lower()
                rust_slug = parts[2].lower()
                rust_overrides[internal] = rust_slug
                aliases[internal] = rust_slug
                canonical.add(rust_slug)
    ids_file = proto_dir / "ids.txt"
    if ids_file.is_file():
        for line in ids_file.read_text(encoding="utf-8").splitlines():
            parts = line.split()
            if len(parts) == 4 and parts[0] == "hero" and parts[2] == "live" and parts[3].startswith("npc_dota_hero_"):
                internal = parts[3].removeprefix("npc_dota_hero_").lower()
                canon = rust_overrides.get(internal, internal)
                canonical.add(canon)
                aliases.setdefault(internal, canon)
    # Ensure alias targets are also present when dotaoss_proto is absent (e.g. isolated unit tests).
    canonical.update(aliases.values())
    return HeroRegistry(frozenset(canonical), aliases)


def load_showcase(path: Path = DEFAULT_SHOWCASE) -> list[ShowcaseRow]:
    if not path.is_file():
        return []
    rows: list[ShowcaseRow] = []
    with path.open("r", encoding="utf-8", newline="") as handle:
        reader = csv.DictReader(handle, delimiter="\t")
        if reader.fieldnames != SHOWCASE_COLUMNS:
            raise ValueError(f"{path}: unexpected header {reader.fieldnames!r}, expected {SHOWCASE_COLUMNS!r}")
        for line_no, row in enumerate(reader, start=2):
            rows.append(
                ShowcaseRow(
                    test_path=(row.get("test_path") or "").strip(),
                    category=(row.get("category") or "").strip(),
                    notes=(row.get("notes") or "").strip(),
                    line=line_no,
                )
            )
    return rows


def _blank_same_len(text: str) -> str:
    if "\n" not in text:
        return " " * len(text)
    return "".join("\n" if ch == "\n" else " " for ch in text)


def _mask_rust(text: str) -> tuple[str, str]:
    """Returns `(no_comments, code_only)` with identical character offsets and line breaks."""
    no_comments_parts: list[str] = []
    code_only_parts: list[str] = []
    last = 0
    for match in _COMMENT_STR_RE.finditer(text):
        start, end = match.span()
        if start > last:
            chunk = text[last:start]
            no_comments_parts.append(chunk)
            code_only_parts.append(chunk)
        token = match.group(0)
        blank = _blank_same_len(token)
        if match.group("comment") is not None:
            no_comments_parts.append(blank)
            code_only_parts.append(blank)
        else:
            no_comments_parts.append(token)
            code_only_parts.append(blank)
        last = end
    if last < len(text):
        tail = text[last:]
        no_comments_parts.append(tail)
        code_only_parts.append(tail)
    return "".join(no_comments_parts), "".join(code_only_parts)


def _find_balanced_end(code_only: str, open_idx: int) -> int:
    """Returns index of matching `}` for `{` at `open_idx` in string/comment-masked code."""
    depth = 0
    for match in _BRACE_RE.finditer(code_only, open_idx):
        if match.group(0) == "{":
            depth += 1
        else:
            depth -= 1
            if depth == 0:
                return match.start()
    return len(code_only) - 1


def _find_item_body(no_comments: str, code_only: str, after_name: int, is_fn: bool) -> tuple[str, int]:
    """Extracts the body text (with string literals intact) and ending index of a `fn`, `const`, or `static`."""
    pos = after_name
    while match := _BRACE_OR_SEMI_RE.search(code_only, pos):
        ch = match.group(0)
        if ch == "{":
            end = _find_balanced_end(code_only, match.start())
            if is_fn:
                return no_comments[after_name : end + 1], end + 1
            pos = end + 1
            continue
        return no_comments[after_name : match.end()], match.end()
    return no_comments[after_name:], len(no_comments)


_PATH_ATTR_RE = re.compile(r'^#\[\s*path\s*=\s*"([^"]+)"\s*\]$', re.DOTALL)


@dataclass(frozen=True)
class _RawTest:
    name: str
    inline_mods: tuple[str, ...]
    line: int
    ignored: bool
    ignore_reason: str | None
    body: str


@dataclass(frozen=True)
class _RawHelper:
    name: str
    is_const: bool
    body: str


def _parse_rust_file(text: str) -> tuple[list[_RawTest], list[_RawHelper], list[tuple[tuple[str, ...], str, str]]]:
    """Extracts test functions, local helpers/constants, and external `mod` declarations from one Rust file."""
    no_comments, code_only = _mask_rust(text)
    tests: list[_RawTest] = []
    helpers: list[_RawHelper] = []
    children: list[tuple[tuple[str, ...], str, str]] = []
    inline: list[tuple[str, int]] = []
    depth = 0
    pending_attrs: list[str] = []
    pending_path = ""
    pos = 0
    n = len(code_only)

    while pos < n:
        match = _DECL_SCAN_RE.search(code_only, pos)
        if match is None:
            break
        pos = match.end()

        if match["attr"] is not None:
            raw_attr = no_comments[match.start() : match.end()]
            if path_match := _PATH_ATTR_RE.match(raw_attr):
                pending_path = path_match.group(1)
            else:
                inner = raw_attr[raw_attr.find("[") + 1 : raw_attr.rfind("]")]
                pending_attrs.append(inner)
            continue
        if mod_name := match["module"]:
            if match["mod_end"] == "{":
                inline.append((mod_name, depth))
                depth += 1
            else:
                children.append((tuple(name for name, _ in inline), mod_name, pending_path))
            pending_attrs.clear()
            pending_path = ""
            continue
        if fn_name := match["fn_name"]:
            attrs = pending_attrs[:]
            pending_attrs.clear()
            pending_path = ""
            is_test = any(_TEST_ATTR_RE.search(attr) for attr in attrs)
            body, body_end = _find_item_body(no_comments, code_only, match.end(), is_fn=True)
            pos = max(pos, body_end)
            if is_test:
                ignored = False
                ignore_reason: str | None = None
                for attr in attrs:
                    if ig := _IGNORE_ATTR_RE.search(attr):
                        ignored = True
                        ignore_reason = ig.group(1) or ""
                line_no = code_only.count("\n", 0, match.start("fn_name")) + 1
                tests.append(
                    _RawTest(
                        name=fn_name,
                        inline_mods=tuple(name for name, _ in inline),
                        line=line_no,
                        ignored=ignored,
                        ignore_reason=ignore_reason,
                        body=body,
                    )
                )
            else:
                helpers.append(_RawHelper(name=fn_name, is_const=False, body=body))
            continue
        if val_name := match["val_name"]:
            pending_attrs.clear()
            pending_path = ""
            body, body_end = _find_item_body(no_comments, code_only, match.end(), is_fn=False)
            pos = max(pos, body_end)
            helpers.append(_RawHelper(name=val_name, is_const=True, body=body))
            continue
        if brace := match["brace"]:
            pending_attrs.clear()
            pending_path = ""
            if brace == "{":
                depth += 1
            else:
                depth = max(0, depth - 1)
                if inline and inline[-1][1] == depth:
                    inline.pop()
            continue

    return tests, helpers, children


def _heroes_in_text(text: str, idents: set[str], registry: HeroRegistry) -> set[str]:
    found: set[str] = set()
    if "HeroId" in idents:
        for ident in _HERO_ID_RE.findall(text):
            found.add(registry.normalize(ident))
    for tok in idents:
        if tok.startswith("npc_dota_hero_"):
            found.add(registry.normalize(tok))
    return found


def _heroes_in_path_and_name(module_parts: Sequence[str], fn_name: str, registry: HeroRegistry) -> set[str]:
    found: set[str] = set()
    known = registry.canonical | set(registry.aliases)
    for idx, part in enumerate(module_parts):
        low = part.lower()
        if idx > 0 and module_parts[idx - 1].lower() == "heroes" and low != "chromium":
            found.add(registry.normalize(low))
        elif low in known:
            found.add(registry.normalize(low))
    tokens = fn_name.lower().split("_")
    for width in (3, 2, 1):
        for idx in range(0, len(tokens) - width + 1):
            phrase = "_".join(tokens[idx : idx + width])
            if phrase in _NO_NAME_TOKEN_HEROES:
                continue
            if phrase in known and (width > 1 or len(phrase) >= 4 or idx == 0):
                found.add(registry.normalize(phrase))
    return found


def _kinds_in_body(text: str, idents: set[str]) -> frozenset[str]:
    found: set[str] = set()
    if "UnitKind" in idents:
        for variant in _UNIT_KIND_RE.findall(text):
            if kind := _UNIT_KIND_TO_ENTITY.get(variant):
                found.add(kind)
    for tok in idents:
        if kind := _DIRECT_KIND_TOKENS.get(tok):
            found.add(kind)
        elif tok.startswith("npc_dota_"):
            if tok.startswith("npc_dota_creep_"):
                found.add("creep")
            elif tok.startswith("npc_dota_courier"):
                found.add("courier")
            elif tok.startswith("npc_dota_neutral_"):
                found.add("neutral")
            elif tok.startswith("npc_dota_roshan"):
                found.add("roshan")
            elif tok.startswith("npc_dota_rune"):
                found.add("rune")
            elif tok.startswith(("npc_dota_observer_ward", "npc_dota_sentry_ward", "npc_dota_pugna_nether_ward")):
                found.add("ward")
            elif tok.startswith(_BUILDING_PREFIXES):
                found.add("building")
            elif tok.startswith(_SUMMON_PREFIXES):
                found.add("summon")
        elif tok.startswith("item_ward_"):
            found.add("ward")
            found.add("item")
        elif tok.startswith("item_") and '"item_' in text and _ITEM_STR_RE.search(text):
            found.add("item")
    return frozenset(found)


def _kinds_for_test(top_module: str, fn_name: str, direct_body_kinds: frozenset[str]) -> frozenset[str]:
    found = set(direct_body_kinds)
    found.update(_KIND_MODULES.get(top_module, ()))
    low = fn_name.lower()
    for word in low.split("_"):
        if kind := _KIND_NAME_TOKENS.get(word):
            found.add(kind)
    if "smoke_of_deceit" in low:
        found.add("item")
    if "tree_dance" in low or "felled_tree" in low:
        found.add("tree")
    if "lane_creep" in low:
        found.add("creep")
    if "observer_ward" in low or "sentry_ward" in low or "nether_ward" in low:
        found.add("ward")
    if "forged_spirit" in low or "skeleton_archer" in low:
        found.add("summon")
    if "jungle_camp" in low:
        found.add("neutral")
    return frozenset(found)


def _areas_in_idents(idents: set[str]) -> frozenset[str]:
    found: set[str] = set()
    for tok in idents:
        if area := _AREA_TOKEN_MAP.get(tok.lower()):
            found.add(area)
    return frozenset(found)


def _areas_for_test(top_module: str, fn_name: str, body_areas: frozenset[str]) -> frozenset[str]:
    found = set(MODULE_AREAS.get(top_module, ())) | set(body_areas)
    for word in f"{top_module}_{fn_name}".lower().split("_"):
        if area := _AREA_TOKEN_MAP.get(word):
            found.add(area)
    if not found:
        found.add("render")
    return frozenset(found)


def _discover_scenario_files(
    root: Path,
) -> list[tuple[str, str, list[_RawTest], list[_RawHelper]]]:
    """Walks `crates/gemdota_e2e/tests/scenarios.rs` following `mod` declarations like rustc (parsing each file once)."""
    entry = root / SCENARIOS_ROOT_REL
    if not entry.is_file():
        return []
    visited: set[str] = set()
    ordered: list[tuple[str, str, list[_RawTest], list[_RawHelper]]] = []
    stack: list[tuple[str, str, bool]] = [(SCENARIOS_ROOT_REL, "", True)]
    while stack:
        rel, module, is_dir = stack.pop()
        if rel in visited or not (root / rel).is_file():
            continue
        visited.add(rel)
        raw_tests, raw_helpers, children = _parse_rust_file(
            (root / rel).read_text(encoding="utf-8", errors="replace")
        )
        ordered.append((rel, module, raw_tests, raw_helpers))
        here = PurePosixPath(rel).parent
        for inline, name, explicit in reversed(children):
            within = (here if is_dir else here / PurePosixPath(rel).stem).joinpath(*inline)
            path_in = within if inline else here
            candidates = (
                [(path_in / explicit, True)]
                if explicit
                else [(within / f"{name}.rs", False), (within / name / "mod.rs", True)]
            )
            mod_path = "::".join(filter(None, (module, *inline, name)))
            for candidate, child_is_dir in candidates:
                norm = posixpath.normpath(candidate.as_posix())
                if (root / norm).is_file():
                    stack.append((norm, mod_path, child_is_dir))
                    break
    return ordered


def build_index(root: Path = ROOT, showcase_path: Path | None = None) -> ScenarioIndex:
    """Statically indexes all scenario tests under `crates/gemdota_e2e/tests/scenarios/`."""
    registry = load_hero_registry(root)
    showcase_file = showcase_path if showcase_path is not None else (root / "tools" / "scenario_showcase.tsv")
    showcase_set = {row.test_path for row in load_showcase(showcase_file)} if showcase_file.is_file() else set()

    indexed: list[ScenarioTest] = []
    for rel, base_mod, raw_tests, raw_helpers in _discover_scenario_files(root):
        if not raw_tests:
            continue

        # Precompute per-helper heroes, kinds, areas, and called identifiers once per helper.
        helper_heroes: dict[str, set[str]] = {}
        helper_kinds: dict[str, set[str]] = {}
        helper_areas: dict[str, set[str]] = {}
        helper_idents: dict[str, set[str]] = {}
        for helper in raw_helpers:
            idents = set(_IDENT_RE.findall(helper.body))
            if idents & _PACK_HELPER_TOKENS or ("OnceLock" in idents and "PathBuf" in idents):
                continue
            direct_heroes = _heroes_in_text(helper.body, idents, registry)
            if len(direct_heroes) >= 6:
                continue
            direct_kinds = set(_kinds_in_body(helper.body, idents))
            direct_areas = set(_areas_in_idents(idents))
            if helper.name in helper_idents:
                helper_heroes[helper.name] |= direct_heroes
                helper_kinds[helper.name] |= direct_kinds
                helper_areas[helper.name] |= direct_areas
                helper_idents[helper.name] |= idents
            else:
                helper_heroes[helper.name] = direct_heroes
                helper_kinds[helper.name] = direct_kinds
                helper_areas[helper.name] = direct_areas
                helper_idents[helper.name] = idents

        helper_names = set(helper_idents)
        test_idents_list: list[set[str]] = []
        reachable_per_test: list[set[str]] = []
        usage_counts: Counter[str] = Counter()
        for raw in raw_tests:
            t_idents = set(_IDENT_RE.findall(raw.body))
            test_idents_list.append(t_idents)
            visited_helpers: set[str] = set()
            frontier = t_idents & helper_names
            while frontier:
                visited_helpers |= frontier
                nxt: set[str] = set()
                for name in frontier:
                    nxt |= helper_idents[name] & helper_names
                frontier = nxt - visited_helpers
            reachable_per_test.append(visited_helpers)
            usage_counts.update(visited_helpers)

        total_in_file = len(raw_tests)
        # In large multi-test files, a shared harness helper/const called by >50% of tests uses a
        # default placeholder hero (commonly Axe) and should not tag unrelated tests with that hero.
        shared_harness = {
            name
            for name, count in usage_counts.items()
            if total_in_file >= 8 and count >= 6 and count * 2 > total_in_file
        }

        for raw, t_idents, reached in zip(raw_tests, test_idents_list, reachable_per_test):
            full_path = "::".join(filter(None, (base_mod, *raw.inline_mods, raw.name)))
            parts = full_path.split("::")
            top_mod = parts[1] if len(parts) >= 3 and parts[0] == "scenarios" else parts[0]
            module_key = f"{parts[0]}::{parts[1]}" if len(parts) >= 3 else full_path

            heroes = _heroes_in_text(raw.body, t_idents, registry)
            heroes |= _heroes_in_path_and_name(parts[:-1], raw.name, registry)
            for hname in reached - shared_harness:
                heroes |= helper_heroes[hname]

            body_kinds = set(_kinds_in_body(raw.body, t_idents))
            body_areas = set(_areas_in_idents(t_idents))
            for hname in reached:
                body_kinds |= helper_kinds[hname]
                body_areas |= helper_areas[hname]

            kinds = _kinds_for_test(top_mod, raw.name, frozenset(body_kinds))
            areas = _areas_for_test(top_mod, raw.name, frozenset(body_areas))

            indexed.append(
                ScenarioTest(
                    test_path=full_path,
                    module=module_key,
                    file=rel,
                    line=raw.line,
                    is_browser="::chromium::" in full_path,
                    ignored=raw.ignored,
                    ignore_reason=raw.ignore_reason,
                    heroes=frozenset(heroes),
                    kinds=kinds,
                    areas=areas,
                    in_showcase=full_path in showcase_set,
                )
            )

    indexed.sort(key=lambda item: item.test_path)
    by_path = {item.test_path: item for item in indexed}
    return ScenarioIndex(root=root, tests=tuple(indexed), by_path=by_path, registry=registry)


def validate_showcase(root: Path = ROOT, showcase_path: Path | None = None) -> list[str]:
    """Validates `tools/scenario_showcase.tsv` against live scenario sources."""
    path = showcase_path if showcase_path is not None else (root / "tools" / "scenario_showcase.tsv")
    if not path.is_file():
        return [f"missing showcase table: {path}"]
    try:
        rows = load_showcase(path)
    except ValueError as error:
        return [str(error)]
    if not rows:
        return [f"{path}: showcase table has no scenario rows"]

    index = build_index(root=root, showcase_path=path)
    errors: list[str] = []
    seen: dict[str, int] = {}
    for row in rows:
        if not row.test_path:
            errors.append(f"{path}:{row.line}: empty test_path")
            continue
        if not row.category:
            errors.append(f"{path}:{row.line}: empty category for {row.test_path}")
        if not row.notes:
            errors.append(f"{path}:{row.line}: empty notes for {row.test_path}")
        if row.test_path in seen:
            errors.append(f"{path}:{row.line}: duplicate showcase row {row.test_path} (first on line {seen[row.test_path]})")
            continue
        seen[row.test_path] = row.line
        found = index.by_path.get(row.test_path)
        if found is None:
            errors.append(f"{path}:{row.line}: stale or missing scenario test {row.test_path}")
            continue
        if found.is_browser:
            errors.append(f"{path}:{row.line}: showcase must contain native scenarios only, not browser test {row.test_path}")
        if found.ignored:
            errors.append(
                f"{path}:{row.line}: showcase scenario {row.test_path} is #[ignore] ({found.ignore_reason or 'no reason'})"
            )
    return errors


def _split_csv_args(values: Iterable[str]) -> list[str]:
    return [part.strip() for item in values for part in item.split(",") if part.strip()]


def _print_summary(index: ScenarioIndex) -> None:
    native = [t for t in index.tests if not t.is_browser]
    browser = [t for t in index.tests if t.is_browser]
    ignored = [t for t in index.tests if t.ignored]
    showcase = [t for t in native if t.in_showcase]
    area_counts = Counter(a for t in native for a in t.areas)
    kind_counts = Counter(k for t in native for k in t.kinds)
    hero_counts = Counter(h for t in native for h in t.heroes)
    print(f"scenarios: {len(native)} native, {len(browser)} browser, {len(ignored)} ignored, {len(showcase)} showcase")
    print("areas: " + ", ".join(f"{area}={area_counts[area]}" for area in AREAS))
    print("kinds: " + ", ".join(f"{kind}={kind_counts[kind]}" for kind in ENTITY_KINDS))
    top_heroes = ", ".join(f"{hero}={count}" for hero, count in hero_counts.most_common(15))
    print(f"heroes ({len(hero_counts)} matched): {top_heroes}")


def parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="tools/scenario_index.py", description="Static scenario index and showcase validator.")
    parser.add_argument("--summary", action="store_true", help="print summary counts by area, kind, and hero")
    parser.add_argument("--validate-showcase", action="store_true", help="validate tools/scenario_showcase.tsv against scenario sources")
    parser.add_argument("--showcase", action="store_true", help="select curated showcase scenarios")
    parser.add_argument("--hero", action="append", default=[], help="select scenarios referencing this hero (repeatable)")
    parser.add_argument("--kind", action="append", default=[], help="select scenarios involving this entity kind (repeatable)")
    parser.add_argument("--area", action="append", default=[], help="select scenarios in this functional area (repeatable)")
    parser.add_argument("--include-browser", action="store_true", help="include ::chromium:: browser tests in selection output")
    parser.add_argument("--include-ignored", action="store_true", help="include #[ignore] tests in selection output")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    options = parse_args(sys.argv[1:] if argv is None else argv)
    if options.validate_showcase:
        errors = validate_showcase(ROOT)
        if errors:
            for err in errors:
                print(f"showcase-valid: {err}", file=sys.stderr)
            return 1
        rows = load_showcase(DEFAULT_SHOWCASE)
        categories = len({row.category for row in rows})
        print(f"showcase-valid: ok ({len(rows)} scenarios across {categories} categories)")
        return 0

    index = build_index(ROOT)
    if options.summary:
        _print_summary(index)
        return 0

    try:
        selected = index.select(
            showcase=options.showcase,
            heroes=_split_csv_args(options.hero),
            kinds=_split_csv_args(options.kind),
            areas=_split_csv_args(options.area),
            include_browser=options.include_browser,
            include_ignored=options.include_ignored,
        )
    except ValueError as error:
        print(f"scenario-index: {error}", file=sys.stderr)
        return 2

    for test in selected:
        print(test.test_path)
    print(f"# {len(selected)} scenario{'s' if len(selected) != 1 else ''}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
