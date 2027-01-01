"""Semantic `pregate` scenario rules and miss-ratchet table for `gemdota2`.

Maps changed paths under `crates/gemdota_*/src/`, `crates/gemdota_ui/assets/`, and
`crates/gemdota_cooker/data/` to targeted scenario selections (`showcase`, `area`, `kind`, `hero`)
so `tools/gate pregate` catches real render/UI/HUD/FX/audio/cooker regressions in ~1-3 minutes.

When `tools/gate standard` catches a regression that `pregate` missed:
  1. Inspect `tools/gate pregate --plan --base <rev>` to see what `pregate` selected and why.
  2. Add a one-liner `Rule(...)` to `MISS_RATCHET_RULES` (or refine `SCENARIO_RULES`) covering the
     seam that let the regression through.
  3. Add a regression test case to `tools/test_gate_rules.py`.
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
import re
import subprocess

import scenario_index

ROOT = Path(__file__).resolve().parent.parent

# Entity-kind hints detected from changed source filenames or edited data TSV lines.
_PATH_KIND_HINTS: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"(?:^|[/_])couriers?(?:[/_.]|$)", re.I), "courier"),
    (re.compile(r"(?:^|[/_])trees?(?:[/_.]|$)", re.I), "tree"),
    (re.compile(r"(?:^|[/_])wards?(?:[/_.]|$)", re.I), "ward"),
    (re.compile(r"(?:^|[/_])runes?(?:[/_.]|$)", re.I), "rune"),
    (re.compile(r"(?:^|[/_])roshan(?:[/_.]|$)", re.I), "roshan"),
    (re.compile(r"(?:^|[/_])neutrals?(?:[/_.]|$)", re.I), "neutral"),
    (re.compile(r"(?:^|[/_])creeps?(?:[/_.]|$)", re.I), "creep"),
    (re.compile(r"(?:^|[/_])(?:buildings?|towers?)(?:[/_.]|$)", re.I), "building"),
    (re.compile(r"(?:^|[/_])items?(?:[/_.]|$)", re.I), "item"),
    (re.compile(r"(?:^|[/_])illusions?(?:[/_.]|$)", re.I), "illusion"),
    (re.compile(r"(?:^|[/_])summons?(?:[/_.]|$)", re.I), "summon"),
)
_HERO_PATH_RE = re.compile(r"(?:^|/)heroes/([a-z0-9_]+)(?:/|\.rs$)")
_NPC_HERO_RE = re.compile(r"\bnpc_dota_hero_([a-z0-9_]+)\b")
_TSV_KIND_RE: tuple[tuple[re.Pattern[str], str], ...] = (
    (re.compile(r"npc_dota_creep_"), "creep"),
    (re.compile(r"npc_dota_(?:goodguys|badguys)_(?:tower|fort|rax)"), "building"),
    (re.compile(r"npc_dota_courier"), "courier"),
    (re.compile(r"\bitem_[a-z0-9_]+\b"), "item"),
    (re.compile(r"npc_dota_(?:observer|sentry)_ward|nether_ward"), "ward"),
    (re.compile(r"npc_dota_rune"), "rune"),
    (re.compile(r"npc_dota_roshan"), "roshan"),
    (re.compile(r"npc_dota_neutral_"), "neutral"),
)
_MAX_DIFF_HEROES = 5


@dataclass(frozen=True)
class Rule:
    """One semantic mapping from a changed file regex to scenario selectors and/or extra checks."""

    name: str
    files: str  # full-match regex on repo-relative POSIX path
    showcase: bool = False
    areas: tuple[str, ...] = ()
    kinds: tuple[str, ...] = ()
    heroes: tuple[str, ...] = ()
    extra_binaries: tuple[str, ...] = ()
    extra_scripts: tuple[str, ...] = ()
    reason: str = ""

    def matches(self, path: str) -> bool:
        return re.fullmatch(self.files, path) is not None

    def selector_summary(self) -> str:
        parts: list[str] = []
        if self.showcase:
            parts.append("showcase")
        if self.areas:
            parts.append("area:" + ",".join(self.areas))
        if self.kinds:
            parts.append("kind:" + ",".join(self.kinds))
        if self.heroes:
            parts.append("hero:" + ",".join(self.heroes))
        return " + ".join(parts) or "scripts"


# Ordered from most specific to broadest fallback (first matching rule applies per changed file).
SCENARIO_RULES: tuple[Rule, ...] = (
    # --- Pure tool data tables (fast Python tests + static checks; no GPU build) ---
    Rule("showcase-table", r"tools/scenario_showcase\.tsv", extra_scripts=("test-scenario-index",),
         reason="showcase table changed"),
    Rule("red-ledger-table", r"tools/red_ledger\.tsv", extra_scripts=("test-red-ledger",),
         reason="red ledger table changed"),

    # --- UI & HUD ---
    Rule("ui-hud-minimap", r"crates/gemdota_(?:ui|client)/src/hud/.*minimap.*\.rs",
         showcase=True, areas=("hud", "minimap"), reason="minimap HUD code changed"),
    Rule("ui-hud-shop", r"crates/gemdota_(?:ui|client)/src/hud/.*shop.*\.rs",
         showcase=True, areas=("hud", "shop"), reason="shop HUD code changed"),
    Rule("ui-hud-tooltip", r"crates/gemdota_(?:ui|client)/src/hud/(?:tooltip|spell_card)\.rs",
         showcase=True, areas=("hud", "tooltip"), reason="tooltip HUD code changed"),
    Rule("ui-menu", r"crates/gemdota_(?:ui|client)/src/menu(?:/.*|\.rs)|crates/gemdota_ui/assets/menu/.*",
         showcase=True, areas=("menu", "ui"), reason="menu UI code or asset changed"),
    Rule("ui-hud", r"crates/gemdota_ui/(?:src|assets)/.*|crates/gemdota_client/src/hud(?:/.*|\.rs)",
         showcase=True, areas=("hud", "ui"), reason="HUD or UI code changed"),
    Rule("client-overlays", r"crates/gemdota_client/src/(?:alt_overlay|world_overlay|overlay_pages)\.rs",
         showcase=True, areas=("hud", "ui"), reason="HUD/world overlay code changed"),
    Rule("client-portraits", r"crates/gemdota_client/src/(?:portrait_effects|frame/portraits)\.rs",
         showcase=True, areas=("portrait", "fx"), reason="portrait presentation code changed"),
    Rule("client-combat-floaters", r"crates/gemdota_client/src/combat_floaters(?:/.*|\.rs)",
         showcase=True, areas=("combat", "hud"), reason="combat floaters changed"),

    # --- FX & Particles ---
    Rule("fx-effects-particles",
         r"crates/gemdota_client/src/effects(?:/.*|\.rs)|crates/gemdota_particles/src/.*|crates/gemdota_cooker/data/effects\.tsv",
         showcase=True, areas=("fx", "particles"), reason="effects or particle simulation changed"),

    # --- Audio ---
    Rule("audio-subsystem",
         r"crates/gemdota_audio/src/.*|crates/gemdota_client/src/audio(?:/.*|\.rs)|crates/gemdota_cooker/data/sounds.*\.tsv",
         showcase=True, areas=("audio",), reason="audio subsystem or sound table changed"),

    # --- Bodies & Animation ---
    Rule("bodies-anim",
         r"crates/gemdota_anim/src/.*|crates/gemdota_client/src/(?:cast|forms)(?:/.*|\.rs)"
         r"|crates/gemdota_client/src/(?:face|expression)\.rs|crates/gemdota_cooker/data/(?:bodies|gestures|forms)\.tsv",
         showcase=True, areas=("bodies", "anim"), reason="animation, body, or gesture data changed"),

    # --- Fog, Lighting, Camera, Trees ---
    Rule("client-fog", r"crates/gemdota_client/src/fog\.rs",
         showcase=True, areas=("fow", "lighting"), reason="fog-of-war code changed"),
    Rule("client-ambient", r"crates/gemdota_client/src/ambient\.rs",
         showcase=True, areas=("lighting", "render"), reason="ambient world code changed"),
    Rule("client-camera-input", r"crates/gemdota_client/src/(?:view|input)\.rs",
         showcase=True, areas=("camera", "hud"), reason="camera or input code changed"),
    Rule("client-trees", r"crates/gemdota_client/src/trees\.rs",
         showcase=True, kinds=("tree",), reason="tree presentation code changed"),

    # --- Cooker ---
    Rule("cooker-audio", r"crates/gemdota_cooker/src/audio(?:/.*|\.rs)",
         showcase=True, areas=("cooker", "audio"), extra_binaries=("gemdota_cooker/lib:gemdota_cooker",),
         reason="audio cooker changed"),
    Rule("cooker-bodies", r"crates/gemdota_cooker/src/(?:bodies|gestures|forms|models|mesh|deform|expression)\.rs",
         showcase=True, areas=("cooker", "bodies", "anim"), extra_binaries=("gemdota_cooker/lib:gemdota_cooker",),
         reason="body/model/animation cooker changed"),
    Rule("cooker-particles", r"crates/gemdota_cooker/src/particle\.rs",
         showcase=True, areas=("cooker", "fx", "particles"), extra_binaries=("gemdota_cooker/lib:gemdota_cooker",),
         reason="particle cooker changed"),
    Rule("cooker-ui", r"crates/gemdota_cooker/src/(?:hud|panorama|cursors|pings|item_faces|hero_demo)\.rs",
         showcase=True, areas=("cooker", "hud", "ui"), extra_binaries=("gemdota_cooker/lib:gemdota_cooker",),
         reason="UI/HUD cooker changed"),
    Rule("cooker-core", r"crates/gemdota_cooker/src/.*|crates/gemdota_cooker/data/measured\.tsv",
         showcase=True, areas=("cooker",), extra_binaries=("gemdota_cooker/lib:gemdota_cooker",),
         reason="cooker source or measured data changed"),

    # --- Rendering & Shaders ---
    Rule("render-lighting-shaders", r"crates/gemdota_render/src/shaders/(?:atmosphere|sky|surface|water|terrain|bloom|post)\.wgsl",
         showcase=True, areas=("render", "lighting"), reason="lighting/world shader changed"),
    Rule("render-particles", r"crates/gemdota_render/src/particles\.rs",
         showcase=True, areas=("render", "particles"), reason="particle renderer changed"),
    Rule("render-skin", r"crates/gemdota_render/src/(?:animation\.rs|shaders/skin\.wgsl)",
         showcase=True, areas=("render", "anim"), reason="skinning/animation renderer changed"),
    Rule("render-overlay", r"crates/gemdota_render/src/(?:overlay\.rs|shaders/(?:overlay|gauge|status|portraitbg)\.wgsl)",
         showcase=True, areas=("render", "hud", "portrait"), reason="overlay/portrait shader changed"),
    Rule("render-core", r"crates/gemdota_(?:render|gpu_types)/src/.*",
         showcase=True, areas=("render",), reason="core renderer changed"),

    # --- Shared Core Crates (client, engine, present, feed, draw, assets) ---
    Rule("client-core", r"crates/gemdota_client/src/lib\.rs",
         showcase=True, areas=("render",), reason="client root library changed"),
    Rule("client-other", r"crates/gemdota_client/src/.*",
         showcase=True, areas=("render",), reason="client presentation code changed"),
    Rule("engine-ui", r"crates/gemdota_engine/src/ui(?:/.*|\.rs)",
         showcase=True, areas=("hud", "ui"), reason="engine UI logic changed"),
    Rule("engine-sound", r"crates/gemdota_engine/src/sound(?:/.*|\.rs)",
         showcase=True, areas=("audio",), reason="engine audio logic changed"),
    Rule("engine-courier", r"crates/gemdota_engine/src/world/courier\.rs",
         showcase=True, kinds=("courier",), reason="engine courier projection changed"),
    Rule("engine-world", r"crates/gemdota_engine/src/world(?:/.*|\.rs)",
         showcase=True, areas=("render", "combat"), reason="engine world projection changed"),
    Rule("engine-core", r"crates/gemdota_engine/src/.*",
         showcase=True, areas=("replay",), reason="engine core logic changed"),
    Rule("present-core", r"crates/gemdota_present/src/.*",
         showcase=True, areas=("render",), reason="presenter core changed"),
    Rule("feed-core", r"crates/gemdota_feed/src/.*",
         showcase=True, areas=("replay",), reason="session/replay feed changed"),
    Rule("draw-core", r"crates/gemdota_draw/src/.*",
         showcase=True, areas=("ui", "hud"), reason="UI draw list changed"),
    Rule("assets-core", r"crates/gemdota_assets/src/.*",
         showcase=True, areas=("render", "cooker"), reason="shared assets/constants changed"),
    Rule("coordinator-menu", r"crates/gemdota_(?:coordinator|radovid)/src/.*",
         showcase=True, areas=("menu",), reason="coordinator protocol or menu service changed"),
    Rule("host-shell", r"crates/gemdota_(?:native|web)/src/.*",
         showcase=True, areas=("render",), reason="host entrypoint changed"),
)

# Append one-liner miss-ratchet rules here whenever `standard` catches a regression `pregate` missed.
# Unlike SCENARIO_RULES (first-match), every matching rule here layers on top of SCENARIO_RULES.
MISS_RATCHET_RULES: tuple[Rule, ...] = (
    # Example format:
    # Rule("miss-example", r"crates/gemdota_foo/src/bar\.rs", showcase=True, areas=("render",), reason="..."),
)


@dataclass(frozen=True)
class RuleMatch:
    path: str
    rule: str
    selectors: str
    reason: str
    extra_scripts: tuple[str, ...] = ()


@dataclass(frozen=True)
class SelectionPlan:
    showcase: bool = False
    areas: tuple[str, ...] = ()
    kinds: tuple[str, ...] = ()
    heroes: tuple[str, ...] = ()
    extra_binaries: tuple[str, ...] = ()
    extra_scripts: tuple[str, ...] = ()
    matches: tuple[RuleMatch, ...] = ()
    scenarios: tuple[str, ...] = ()

    @property
    def has_selectors(self) -> bool:
        return self.showcase or bool(self.areas or self.kinds or self.heroes)

    def selector_label(self) -> str:
        parts: list[str] = []
        if self.showcase:
            parts.append("showcase")
        if self.areas:
            parts.append("area:" + ",".join(self.areas))
        if self.kinds:
            parts.append("kind:" + ",".join(self.kinds))
        if self.heroes:
            parts.append("hero:" + ",".join(self.heroes))
        return " + ".join(parts)


def _git_diff_lines(root: Path, rel_path: str, base: str | None) -> str:
    """Returns added/removed lines for a data TSV file when a git base is available (best effort)."""
    if not base:
        return ""
    try:
        done = subprocess.run(
            ["git", "diff", "-U0", "--no-color", base, "--", rel_path],
            cwd=root,
            capture_output=True,
            text=True,
            timeout=5,
        )
    except (OSError, subprocess.SubprocessError):
        return ""
    if done.returncode != 0:
        return ""
    return "\n".join(
        line[1:]
        for line in done.stdout.splitlines()
        if line.startswith(("+", "-")) and not line.startswith(("+++", "---"))
    )


def _extract_path_entities(path: str, registry: scenario_index.HeroRegistry) -> tuple[set[str], set[str]]:
    """Extracts specific hero or entity-kind hints implied by a changed file path."""
    heroes: set[str] = set()
    kinds: set[str] = set()
    if hero_match := _HERO_PATH_RE.search(path):
        heroes.add(registry.normalize(hero_match.group(1)))
    else:
        stem = PurePosixPath(path).stem.lower()
        if stem in registry.canonical and stem not in ("world", "scene", "menu", "shop", "hud", "ui", "audio"):
            heroes.add(registry.normalize(stem))
    for pattern, kind in _PATH_KIND_HINTS:
        if pattern.search(path):
            kinds.add(kind)
    return heroes, kinds


def _extract_tsv_entities(text: str, registry: scenario_index.HeroRegistry) -> tuple[set[str], set[str]]:
    """Extracts bounded hero and entity-kind references from changed lines of a cooker data TSV."""
    heroes = {registry.normalize(slug) for slug in _NPC_HERO_RE.findall(text)}
    if len(heroes) > _MAX_DIFF_HEROES:
        heroes.clear()
    kinds = {kind for pattern, kind in _TSV_KIND_RE if pattern.search(text)}
    return heroes, kinds


def evaluate(
    files: Iterable[str],
    root: Path = ROOT,
    *,
    base: str | None = None,
    diff_text: Mapping[str, str] | None = None,
    index: scenario_index.ScenarioIndex | None = None,
) -> SelectionPlan:
    """Evaluates semantic `pregate` rules against `files` and resolves the exact native scenario list."""
    registry = index.registry if index is not None else scenario_index.load_hero_registry(root)
    showcase = False
    areas: set[str] = set()
    kinds: set[str] = set()
    heroes: set[str] = set()
    extra_binaries: set[str] = set()
    extra_scripts: set[str] = set()
    matches: list[RuleMatch] = []

    for path in sorted(set(files)):
        if path.endswith(".md"):
            continue

        matched_rules: list[Rule] = []
        for rule in SCENARIO_RULES:
            if rule.matches(path):
                matched_rules.append(rule)
                break
        for rule in MISS_RATCHET_RULES:
            if rule.matches(path):
                matched_rules.append(rule)

        for rule in matched_rules:
            showcase |= rule.showcase
            areas.update(rule.areas)
            kinds.update(rule.kinds)
            heroes.update(registry.normalize(h) for h in rule.heroes)
            extra_binaries.update(rule.extra_binaries)
            extra_scripts.update(rule.extra_scripts)
            matches.append(RuleMatch(path, rule.name, rule.selector_summary(), rule.reason, rule.extra_scripts))

        # Enrich with hero/entity-specific selectors on production crate sources and cooker data TSVs.
        if path.startswith("crates/") and ("/src/" in path or "/data/" in path):
            path_heroes, path_kinds = _extract_path_entities(path, registry)
            tsv_heroes: set[str] = set()
            tsv_kinds: set[str] = set()
            if path.startswith("crates/gemdota_cooker/data/") and path.endswith(".tsv"):
                changed_body = diff_text[path] if (diff_text is not None and path in diff_text) else _git_diff_lines(root, path, base)
                if changed_body:
                    tsv_heroes, tsv_kinds = _extract_tsv_entities(changed_body, registry)
            found_heroes = path_heroes | tsv_heroes
            found_kinds = path_kinds | tsv_kinds
            if found_heroes or found_kinds:
                showcase = True
                heroes.update(found_heroes)
                kinds.update(found_kinds)
                extra_sel: list[str] = []
                if found_heroes:
                    extra_sel.append("hero:" + ",".join(sorted(found_heroes)))
                if found_kinds:
                    extra_sel.append("kind:" + ",".join(sorted(found_kinds)))
                matches.append(RuleMatch(path, "entity-hint", " + ".join(extra_sel), "hero/entity-specific source or data edit"))

    resolved: tuple[str, ...] = ()
    if showcase or areas or kinds or heroes:
        idx = index if index is not None else scenario_index.build_index(root)
        selected = idx.select(
            showcase=showcase,
            heroes=sorted(heroes),
            kinds=sorted(kinds),
            areas=sorted(areas),
            include_browser=False,
            include_ignored=False,
        )
        resolved = tuple(t.test_path for t in selected)

    return SelectionPlan(
        showcase=showcase,
        areas=tuple(sorted(areas)),
        kinds=tuple(sorted(kinds)),
        heroes=tuple(sorted(heroes)),
        extra_binaries=tuple(sorted(extra_binaries)),
        extra_scripts=tuple(sorted(extra_scripts)),
        matches=tuple(matches),
        scenarios=resolved,
    )
