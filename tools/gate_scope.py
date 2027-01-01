"""Which crates tools/gate checks: those that a change touches, for `extended` also every crate that builds on them, and for
`full` or with `--all` every one. For `pregate` only those whose own files changed, whatever else did.

A change is what differs from the merge-base with another branch, committed or not. What a change in a repository beside this one
touches here is not known. So `extended` takes every crate when such a repository differs from its own `origin/main` (or has no
origin) until all crates have passed with it as it is.
"""

from collections.abc import Iterable
from dataclasses import dataclass
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess

import gate_machine
from gate_machine import ROOT, Refusal, git

# What every crate is built or checked with. A change of it touches them all.
SHARED = re.compile(r"Cargo\.(?:toml|lock)|\.cargo/.+|clippy\.toml|rust-toolchain(?:\.toml)?|tools/(?:gate[^/]*|run_scenarios\.py)")
LIBRARIES = {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}
FILE_NAME = re.compile(r'"([^"\s\\]+\.\w+)"')
IMPORT = re.compile(r"^\s*(?:from|import)\s+(.+)", re.MULTILINE)


@dataclass(frozen=True)
class Crate:
    name: str
    directory: str  # from the top of the checkout
    needs: frozenset[str]  # the crates of this workspace that it builds on, its tests and its build script included
    has_library: bool
    has_binaries: bool
    has_doc_tests: bool
    test_targets: tuple[str, ...]
    bin_targets: tuple[str, ...] = ()


@dataclass(frozen=True)
class Scope:
    """The crates that a gate checks, of all that there are."""

    crates: tuple[Crate, ...]
    workspace: tuple[Crate, ...]
    reason: str
    changed: frozenset[str] = frozenset()  # the files, where the scope follows them
    start: str = ""  # the commit that they changed since

    def __contains__(self, name: str) -> bool:
        return any(crate.name == name for crate in self.crates)

    @property
    def is_whole(self) -> bool:
        return len(self.crates) == len(self.workspace)

    def __str__(self) -> str:
        """How many crates that is."""
        count = len(self.crates)
        return f"all {count} crates" if self.is_whole else f"{count} crate{'' if count == 1 else 's'}"

    def packages(self, names: Iterable[str]) -> tuple[str, ...]:
        """How cargo is told to take these crates."""
        chosen = sorted(set(names))
        if chosen == sorted(crate.name for crate in self.workspace):
            return ("--workspace",)
        return tuple(word for name in chosen for word in ("-p", name))


def workspace(root: Path = ROOT) -> tuple[Crate, ...]:
    """The crates of the workspace, as cargo knows them."""
    command = ["cargo", "metadata", "--no-deps", "--format-version", "1"]
    done = subprocess.run(command, cwd=root, env=gate_machine.environment(), capture_output=True, text=True)
    if done.returncode != 0:
        raise Refusal(2, f"GATE-FAIL cargo metadata: {done.stderr.strip()}")
    packages = json.loads(done.stdout)["packages"]
    names = {package["name"] for package in packages}
    return tuple(sorted((crate_of(package, names, root) for package in packages), key=lambda crate: crate.name))


def crate_of(package: dict, names: set[str], root: Path) -> Crate:
    targets = package["targets"]
    tested_targets = [target for target in targets if target.get("test", True)]
    kinds = {kind for target in tested_targets for kind in target["kind"]}
    return Crate(
        name=package["name"],
        directory=Path(package["manifest_path"]).parent.relative_to(root.resolve()).as_posix(),
        needs=frozenset(need["name"] for need in package["dependencies"] if need.get("path") and need["name"] in names),
        has_library=bool(kinds & LIBRARIES),
        has_binaries="bin" in kinds,
        has_doc_tests=any(target["doctest"] for target in targets),
        test_targets=tuple(sorted(target["name"] for target in tested_targets if "test" in target["kind"])),
        bin_targets=tuple(sorted(target["name"] for target in tested_targets if "bin" in target["kind"])),
    )


def changed_files(base: str | None) -> tuple[str, str, set[str]]:
    """What the change is measured from, as it is told and as a commit, and its files. One that has moved counts at both its places."""
    itself = base is None and not git("for-each-ref", "refs/remotes/origin/main")
    base = base or ("main" if itself else "origin/main")
    try:
        start = git("merge-base", "HEAD", base)
    except Refusal:
        raise Refusal(2, f"GATE-FAIL HEAD has no merge-base with {base}: name another with --base, or check every crate with --all") from None
    edited = git("diff", "--name-only", "--no-renames", "-z", start)
    added = git("ls-files", "--others", "--exclude-standard", "-z")
    files = {name for name in (edited + "\0" + added).split("\0") if name}
    if itself and (git("branch", "--show-current") == base or not files and start == git("rev-parse", "HEAD")):
        # What was committed there would be no change.
        raise Refusal(2, f"GATE-FAIL HEAD is {base} itself, and there is no origin/{base} to tell what changed on it: name a commit with --base, or check "
                      "every crate with --all")
    return f"{base} ({start[:12]})", start, files


def touched_by(files: set[str], crates: tuple[Crate, ...], root: Path = ROOT) -> set[str]:
    """The crates that these files are part of: of the one whose directory they are in, and of those that name them."""
    owned = {crate.name for crate in crates if any(is_in(file, crate) for file in files)}
    return owned | {crate.name for crate in crates if crate.name not in owned and files & named_outside(crate, root)}


def changed_themselves(files: set[str], crates: tuple[Crate, ...], root: Path = ROOT) -> set[str]:
    """The crates that have a changed file, and those that compile one that is in no crate. No script is compiled."""
    outside = {file for file in files if not file.endswith(".py") and not any(is_in(file, crate) for crate in crates)}
    owned = {crate.name for crate in crates if any(is_in(file, crate) for file in files)}
    return owned | (touched_by(outside, crates, root) if outside else set())


def is_in(file: str, crate: Crate) -> bool:
    return PurePosixPath(file).is_relative_to(crate.directory)


def named_outside(crate: Crate, root: Path) -> set[str]:
    """The files outside a crate that its sources name: to compile them (`#[path]`, `include_str!`), which cargo tells nobody, or
    to start them in a test, with what such a script imports. They name them from the file they are in, from the manifest of the
    crate, from the top of the checkout or from tools/."""
    found = set()
    for source in (root / crate.directory).rglob("*.rs"):
        here = source.relative_to(root).parent
        for name in FILE_NAME.findall(source.read_text(errors="replace")):
            places = (here, Path(crate.directory), Path(), Path("tools")) if "/" in name else (here, Path("tools"))
            found |= {os.path.normpath(place / name.lstrip("/")) for place in places}
    own = {source.relative_to(root).as_posix() for source in (root / crate.directory).rglob("*.py")}
    found |= imported_by(own | {file for file in found if file.endswith(".py")}, root)
    return {file for file in found if not is_in(file, crate)}


def imported_by(scripts: set[str], root: Path) -> set[str]:
    """The modules of tools/ that these scripts import, however far. Any word of an import may be the name of one."""
    found, left = set(), [*scripts]
    while left:
        source = root / left.pop()
        lines = IMPORT.findall(source.read_text(errors="replace")) if source.is_file() else []
        more = {f"tools/{word}.py" for line in lines for word in re.findall(r"\w+", line)} - found
        found |= more
        left += more
    return found


def with_consumers(names: set[str], crates: tuple[Crate, ...]) -> set[str]:
    """These crates and every one that builds on them, however far."""
    found = set(names)
    while more := {crate.name for crate in crates if crate.needs & found} - found:
        found |= more
    return found


def scope(tier: str, base: str | None, every_crate: bool, new_beside: Iterable[str] = (), root: Path = ROOT) -> Scope:
    """`new_beside`: the repositories beside this one that differ from their own origin/main (or have none), if no gate of this tier has passed for every crate with them."""
    crates = workspace(root)
    if every_crate or tier == "full":
        return Scope(crates, crates, "every crate")
    since, start, files = changed_files(base)
    changed = frozenset(files)
    if tier != "pregate" and (shared := sorted(file for file in files if SHARED.fullmatch(file))):
        name = os.fsencode(shared[0]).decode(errors="backslashreplace")
        return Scope(crates, crates, f"every crate: {name} changed since {since}", changed, start)
    if new_beside and tier == "extended":
        return Scope(crates, crates, f"every crate: no gate of them all has passed yet with {', '.join(new_beside)} as they are here", changed, start)
    names = touched = (changed_themselves if tier == "pregate" else touched_by)(files, crates, root)
    if tier == "extended":
        names = with_consumers(touched, crates)
    chosen = tuple(crate for crate in crates if crate.name in names)
    if not chosen:
        return Scope((), crates, f"no crate: none changed since {since}", changed, start)
    told = f"{', '.join(sorted(touched))} changed since {since}"
    consumers = ", ".join(sorted(names - touched))
    return Scope(chosen, crates, f"{told}; built on that: {consumers}" if consumers else told, changed, start)
