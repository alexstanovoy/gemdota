"""What the steps of tools/gate take from the machine beside the tree: the environment, the toolchains, the installed game, the
browser, the pictures of the game and the resource governor.

Each of them is either kept from the steps or part of what a pass is remembered by. A pass with one of them says nothing about
another.
"""

from collections.abc import Callable
import functools
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

import browser
import gate_steps

ROOT = Path(__file__).resolve().parents[1]
# By which a git hook tells the git commands in it where their repository is.
GIT_PLACES = {"GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_PREFIX"}
PICTURES = ("GEMDOTA_BUILDING_PICTURES", "GEMDOTA_ATTACK_PICTURES", "GEMDOTA_SPELL_PICTURES", "GEMDOTA_FIGHT_PICTURES")
# What says where things are on this machine. Any other variable of this repository chooses what a test or a tool looks at: a
# page or a pack of another build, frames to write instead of compare.
PLACES = ("GEMDOTA_PACK_CACHE", "GEMDOTA_PACK_CACHE_MAX_BYTES", "GEMDOTA_PACK_CACHE_FULL_PACKS", "GEMDOTA_PACK_CACHE_FULL_MAX_BYTES",
          "GEMDOTA_WEB_PROFILE_DIR", "GEMDOTA_CHROMIUM", *PICTURES)
# Then there is what chooses the compiler, how cargo builds or starts the tests, which of them run and with how much stack, on
# which GPU and driver, with which switches of the browser, and whether Python keeps its assertions. What passes with any of it
# does not pass for anybody else, so none of it reaches a step.
SCRUBBED = re.compile(
    rf"(?!(?:{'|'.join(PLACES)})$)GEMDOTA_|DOTAOSS_|GATE_|RENDER_CAPTURE$|AUDIO_TARGET$|WASM_BINDGEN$|PYTHON|RUST_TEST_|RUST_MIN_STACK$"
    r"|(?:RUSTC|RUSTDOC|CARGO|RUSTC_BOOTSTRAP|RUSTC_WORKSPACE_WRAPPER)$"
    r"|CARGO_(?:PROFILE|BUILD|UNSTABLE)_|CARGO_TARGET_\w+_(?:RUNNER|LINKER)$"
    r"|(?:CARGO_(?:ENCODED|TARGET_\w+)_|HEAVY_EXTRA_)?RUST(?:DOC)?FLAGS$"
    r"|WGPU_|VK_|MESA_|LIBGL_|DRI_PRIME$|CHROM(?:E|IUM)_"
)


class Refusal(Exception):
    """A gate that cannot start or go on: the exit status and what is wrong."""

    def __init__(self, status: int, message: str):
        super().__init__(message)
        self.status = status


def git(*arguments: str, cwd: Path = ROOT, environment: dict[str, str] | None = None) -> str:
    """What git says about the repository `cwd` is in, whichever one a hook that runs the gate names. A name of a file in it need not be text."""
    around = {name: value for name, value in os.environ.items() if name not in GIT_PLACES}
    done = subprocess.run(["git", *arguments], cwd=cwd, env=around | (environment or {}), capture_output=True, text=True, errors="surrogateescape")
    if done.returncode != 0:
        raise Refusal(2, f"GATE-FAIL git {' '.join(arguments[:2])}: {done.stderr.strip()}")
    return done.stdout.strip()


def shader_cache_environment(root: Path = ROOT) -> dict[str, str]:
    """Per-build driver shader disk cache, kept out of the user's bounded cache and never pruned during a run."""
    return {
        "__GL_SHADER_DISK_CACHE_PATH": str(gate_steps.target_directory(root) / "shader-cache"),
        "__GL_SHADER_DISK_CACHE_SKIP_CLEANUP": "1",
    }


def environment() -> dict[str, str]:
    """What of the gate's environment reaches a step. Steps run in directories of their own, so where cargo builds is told by
    its whole path."""
    kept = {name: value for name, value in os.environ.items() if name not in GIT_PLACES and not SCRUBBED.match(name)}
    target = {"CARGO_TARGET_DIR": str(gate_steps.target_directory(ROOT))} if kept.get("CARGO_TARGET_DIR") else {}
    return kept | target | shader_cache_environment(ROOT)


# --- what a pass is remembered by ----------------------------------------------------------------------------------------------


def key() -> str:
    """What every step takes: the compiler, and the installed game that the packs are cooked from."""
    compiler = subprocess.run(["rustc", "--version", "--verbose"], cwd=ROOT, env=environment(), capture_output=True, text=True)
    if compiler.returncode != 0:
        raise Refusal(2, f"GATE-FAIL rustc --version: {compiler.stderr.strip()}")
    installed = Path(os.environ.get("DOTA_DIR", ""))
    game = [content(installed / name) for name in ("steam.inf", "pak01_dir.vpk", "../core/pak01_dir.vpk")]
    return digest(compiler.stdout, *game)


def digest(*facts: str) -> str:
    return hashlib.sha256("\n".join(facts).encode(errors="surrogateescape")).hexdigest()


def content(path: Path) -> str:
    try:
        with open(path, "rb") as file:
            return hashlib.file_digest(file, "sha256").hexdigest()
    except OSError:
        return "none"


def program(path: Path) -> tuple[bool, str]:
    """Whether a program can tell its version, and what tells it from another one: a new build may keep the version."""
    try:
        told = subprocess.run([path, "--version"], env=environment(), stdin=subprocess.DEVNULL, capture_output=True, text=True)
    except OSError as error:
        return False, f"{path}\t{error.strerror}"
    file = path.resolve()
    return told.returncode == 0, f"{file}\t{told.stdout.strip()}\t{file.stat().st_size}\t{file.stat().st_mtime_ns}"


def browsers() -> str:
    """The Chromium that the tools start, and the one that the tests do: the first that works. It is mostly the same."""
    facts = []
    for candidate in browser.known_chromiums():
        works, fact = program(candidate)
        facts.append(fact)
        if works:
            break
    return digest("browsers", *facts)


def bindgens() -> str:
    """Every wasm-bindgen that a step may take: cargo's own, and the first in PATH."""
    cargo_homes = (os.environ.get("CARGO_HOME"), Path.home() / ".cargo")
    named = [*(Path(home) / "bin/wasm-bindgen" for home in cargo_homes if home), Path(shutil.which("wasm-bindgen") or "wasm-bindgen")]
    return digest("wasm-bindgen", *(program(path)[1] for path in dict.fromkeys(named) if path.is_file()))


def pictures() -> str:
    """The pictures of the game that the scenarios look for, if a variable tells where those are."""
    facts = []
    for name in PICTURES:
        place = os.environ.get(name)
        files = sorted(path for path in Path(place).rglob("*") if path.is_file()) if place else []
        facts += [f"{name}\t{place!r}", *(f"{path}\t{path.stat().st_size}\t{path.stat().st_mtime_ns}" for path in files)]
    return digest(*facts)


FACTS = {gate_steps.BROWSER: browsers, gate_steps.BINDGEN: bindgens, gate_steps.PICTURES: pictures}


@functools.cache
def fact(name: str) -> str:
    return FACTS[name]()


def is_the_same_for(step: gate_steps.Step, known: str) -> bool:
    """Whether the machine is still as it was when `key` gave `known` and `remembered_as` its name."""
    return key() == known and all(FACTS[name]() == fact(name) for name in step.takes)


def remembered_as(step: gate_steps.Step, crate: str = "") -> str:
    """The name a pass of `step` is remembered by, for one of its crates if it has any: with the part of the tests that it runs if
    those are not all, and with what it takes beside what every step does. So another browser runs only the steps again that start one."""
    return " ".join(filter(None, (step.name, step.part, crate, digest(*map(fact, step.takes))[:16] if step.takes else "")))


# --- the resource governor -----------------------------------------------------------------------------------------------------


def is_governed() -> bool:
    """Whether the gate itself runs under the governor, which lets the steps start as they are then."""
    return os.environ.get("HEAVY_ACTIVE") == "1"


def governor() -> Path | None:
    """What starts a step once the machine has room for it: `$HEAVY`, or heavy.py in `$HEAVY_HOME` or in ../heavy."""
    named = os.environ.get("HEAVY")
    if named:
        path = Path(shutil.which(named) or named)
        path = path / "heavy.py" if path.is_dir() else path
        if not path.is_file():
            raise Refusal(2, f"GATE-FAIL HEAVY names no resource governor: {named}")
        return path.absolute()
    homes = (os.environ.get("HEAVY_HOME"), ROOT.parent / "heavy")
    return next((path for home in homes if home and (path := Path(home).absolute() / "heavy.py").is_file()), None)


class Queue:
    """How long a governed process waits for the governor: from its start to the first line in its log that is not of the governor."""

    def __init__(self, log: Path, clock: Callable[[], float] = time.monotonic):
        self.log = log
        self.clock = clock
        self.began = clock()
        self.waited: float | None = None

    def said(self) -> str:
        """The log so far: nothing if somebody has cleaned the target directory. The process still has to be waited for."""
        try:
            return self.log.read_text(errors="replace")
        except FileNotFoundError:
            return ""

    def is_over(self) -> bool:
        if self.waited is None:
            lines = self.said().splitlines(keepends=True)
            if any(line.endswith("\n") and not line.startswith("heavy: ") for line in lines):
                self.waited = self.clock() - self.began
        return self.waited is not None

    def __str__(self) -> str:
        """What part of the seconds that was, and for what it waited last, if it had to."""
        reasons = re.findall(r"^heavy: queued \(#\S+\): (.+)", self.said(), re.MULTILINE)
        return f", of that {self.waited:.1f} s in the queue ({reasons[-1]})" if reasons and self.is_over() else ""
