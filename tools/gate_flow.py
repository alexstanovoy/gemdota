"""How tools/gate runs its steps (tools/gate_steps.py): once for each content of the tree, side by side, stopping at the
first failure.

What passed is remembered for each step and each content of the tree, of the repositories beside it that it builds on, of the
compiler and of the installed game. So a run after a failure goes on where it stopped, `extended` runs only what `standard`
did not, and `full` what neither did. Only one gate runs in a worktree at a time.
"""

import argparse
import contextlib
from dataclasses import dataclass, field
import fcntl
import functools
import hashlib
import os
from pathlib import Path
import re
import select
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import tomllib

import gate_steps
from gate_steps import LANES, MEASURED, STATIC, Step

ROOT = Path(__file__).resolve().parents[1]
SCRATCH = gate_steps.target_directory(ROOT) / "gate"
# Repositories beside this one that count even where no manifest here names them.
BESIDE = ("dotaoss", "heatel", "dotadem", "luagee", "radovid")
TREES_KEPT = 200
STATIC_AT_ONCE = 8
SHOWN_LINES = 40
STOP_SECONDS = 10
STEP_SECONDS = 3 * 3600  # a hang guard
# By which a git hook tells the git commands in it where their repository is.
GIT_PLACES = {"GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_PREFIX"}
# What says where things are on this machine. Any other variable of this repository chooses what a test or a tool looks at: a
# page or a pack of another build, frames to write instead of compare.
PLACES = ("PACK_CACHE", "PACK_CACHE_MAX_BYTES", "PACK_CACHE_FULL_PACKS", "PACK_CACHE_FULL_MAX_BYTES", "WEB_PROFILE_DIR", "CHROMIUM",
          "BUILDING_PICTURES", "ATTACK_PICTURES", "GOLDENS")
# Then there is what changes how cargo builds or starts the tests, which of them run, and whether Python keeps its assertions:
# what passes with any of it does not pass for anybody else, so none of it reaches a step.
SCRUBBED = re.compile(
    rf"GEMDOTA2?_(?!(?:{'|'.join(PLACES)})$)|GATE_|RENDER_CAPTURE$|AUDIO_TARGET$|WASM_BINDGEN$|PYTHON|RUST_TEST_"
    r"|CARGO_PROFILE_|CARGO_BUILD_TARGET$|CARGO_TARGET_\w+_RUNNER$"
    r"|(?:CARGO_(?:ENCODED|BUILD|TARGET_\w+)_|HEAVY_EXTRA_)?RUST(?:DOC)?FLAGS$"
)


class Refusal(Exception):
    """A gate that cannot start or go on: the exit status and what is wrong."""

    def __init__(self, status: int, message: str):
        super().__init__(message)
        self.status = status


def git(*arguments: str, cwd: Path = ROOT, environment: dict[str, str] | None = None) -> str:
    """What git says about the repository `cwd` is in, whichever one a hook that runs the gate names."""
    around = {name: value for name, value in os.environ.items() if name not in GIT_PLACES}
    done = subprocess.run(["git", *arguments], cwd=cwd, env=around | (environment or {}), capture_output=True, text=True)
    if done.returncode != 0:
        raise Refusal(2, f"GATE-FAIL git {' '.join(arguments[:2])}: {done.stderr.strip()}")
    return done.stdout.strip()


def git_path(name: str, cwd: Path = ROOT) -> Path:
    return (cwd / git("rev-parse", "--git-path", name, cwd=cwd)).resolve()


# --- what is checked ---------------------------------------------------------------------------------------------------------


def repository_of(directory: Path) -> Path | None:
    """The top of the repository that has the files of `directory`: none if it is in no repository, or in one that ignores it."""
    try:
        top = Path(git("rev-parse", "--show-toplevel", cwd=directory)).resolve()
    except Refusal:
        return None
    with contextlib.suppress(Refusal):
        git("check-ignore", "-q", ".", cwd=directory)
        return None
    return top


class Source:
    """A directory whose files decide what the steps find: this repository, or one beside it that a manifest names by its
    path. What is read of it changes no file there."""

    def __init__(self, directory: Path):
        top = repository_of(directory) if directory.is_dir() else None
        self.root = top or directory
        self.name = "." if self.root == ROOT else self.root.name
        self.index = top and git_path("index", top)
        self.objects = top and git_path("objects", top)

    @contextlib.contextmanager
    def scratch_index(self):
        """The environment of a git that keeps its index and new objects to itself."""
        SCRATCH.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=SCRATCH) as scratch:
            index, objects = Path(scratch) / "index", Path(scratch) / "objects"
            objects.mkdir()
            own = {"GIT_INDEX_FILE": str(index), "GIT_OBJECT_DIRECTORY": str(objects)}
            if self.index is None:  # in no repository: git lists it as a worktree of this one
                yield own | {"GIT_DIR": git("rev-parse", "--absolute-git-dir"), "GIT_WORK_TREE": str(self.root)}
                return
            with contextlib.suppress(FileNotFoundError):
                shutil.copy2(self.index, index)  # with its date: git reads a file again that is not older than the index
            yield own | {"GIT_ALTERNATE_OBJECT_DIRECTORIES": str(self.objects)}

    def tree(self) -> str:
        """git's own hash of the tracked and the not ignored new files. A file kept different from the commit on purpose
        (skip-worktree) counts as the commit has it."""
        if not self.root.is_dir():
            return "absent"
        with self.scratch_index() as environment:
            git("add", "--all", "--", ".", cwd=self.root, environment=environment)
            return git("write-tree", cwd=self.root, environment=environment)

    def named_outside(self) -> set[Path]:
        """The directories outside this one that its manifests name by their paths."""
        if not self.root.is_dir():
            return set()
        with self.scratch_index() as environment:
            listed = git("ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", "Cargo.toml", "*/Cargo.toml", cwd=self.root, environment=environment)
        found = set()
        for manifest in (self.root / name for name in listed.split("\0") if name and (self.root / name).is_file()):
            try:
                named = [(manifest.parent / path).resolve() for path in paths_in(tomllib.loads(manifest.read_text()))]
            except (OSError, ValueError) as error:
                raise Refusal(2, f"GATE-FAIL {os.path.relpath(manifest, ROOT)}: {error}") from None
            found |= {path.parent if path.is_file() else path for path in named if not path.is_relative_to(self.root)}
        return found


def paths_in(table: object) -> list[str]:
    """Every `path` in a manifest: of a dependency of any kind, of a patch, of a target's source."""
    if isinstance(table, dict):
        return [path for key, value in table.items() for path in ([value] if key == "path" and isinstance(value, str) else paths_in(value))]
    return [path for each in table for path in paths_in(each)] if isinstance(table, list) else []


@functools.cache
def sources() -> tuple[Source, ...]:
    """This repository, then by name those in BESIDE and every one that it builds on by path, or that those build on. A gate
    asks once: for another answer a manifest in one of them has to change, and that is a change of what is checked."""
    own = Source(ROOT)
    pending = [own, *(Source(ROOT.parent / name) for name in BESIDE)]
    found = {source.root: source for source in pending}
    while pending:
        for directory in pending.pop().named_outside():
            source = Source(directory)
            if source.root not in found:
                found[source.root] = source
                pending.append(source)
    return own, *sorted((source for source in found.values() if source is not own), key=lambda source: (source.name, source.root))


def tree_key() -> str:
    """The name of all that is checked: of the content of this repository and of those that it builds on by path."""
    return hashlib.sha256("".join(f"{source.name}\t{source.tree()}\n" for source in sources()).encode()).hexdigest()


def host_key() -> str:
    """What the steps take from this machine: the compiler, and the installed game that the packs are cooked from."""
    compiler = subprocess.run(["rustc", "--version", "--verbose"], cwd=ROOT, capture_output=True, text=True)
    if compiler.returncode != 0:
        raise Refusal(2, f"GATE-FAIL rustc --version: {compiler.stderr.strip()}")
    try:
        game = (Path(os.environ.get("DOTA_DIR", "")) / "steam.inf").read_text()
    except OSError:
        game = "none"
    return hashlib.sha256(f"{compiler.stdout}\n{game}".encode()).hexdigest()


# --- one gate at a time ------------------------------------------------------------------------------------------------------


@contextlib.contextmanager
def only_gate_of_this_worktree(tier: str):
    """Holds the worktree's gate lock, or says at once which gate does. A step that calls the gate ends here too."""
    path = git_path("gate.lock")
    handle = os.open(path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            holder = os.pread(handle, 4096, 0).decode(errors="replace").strip() or "PID unknown"
            raise Refusal(75, f"GATE-REFUSED: a gate already runs in this worktree ({holder}); wait for it, or stop it") from None
        os.ftruncate(handle, 0)
        os.pwrite(handle, f"PID {os.getpid()}, tier {tier}\n".encode(), 0)
        yield
    finally:
        os.close(handle)


# --- what passed -------------------------------------------------------------------------------------------------------------


def age_key(path: Path) -> int:
    """When a file was last written: before any other, if a gate of another worktree has pruned it meanwhile."""
    try:
        return path.stat().st_mtime_ns
    except FileNotFoundError:
        return 0


class Passed:
    """The steps that passed with one content of the tree. A file for each content, a line for each step."""

    def __init__(self, directory: Path, tree: str):
        self.directory = directory
        self.path = directory / tree
        self.lock = threading.Lock()
        with contextlib.suppress(FileNotFoundError):
            os.utime(self.path)
        try:
            self.steps = {line.split("\t")[0] for line in self.path.read_text().splitlines() if line.endswith("\tok")}
        except FileNotFoundError:
            self.steps = set()

    def __contains__(self, step: str) -> bool:
        with self.lock:  # other threads go on adding
            return step in self.steps

    def add(self, step: str) -> None:
        with self.lock:
            self.directory.mkdir(parents=True, exist_ok=True)
            with open(self.path, "a") as file:  # one write of a whole line: another worktree may add to the same content
                file.write(f"{step}\t{time.strftime('%FT%T')}\tok\n")
            self.steps.add(step)
            by_age = sorted(self.directory.iterdir(), key=age_key, reverse=True)
            for old in by_age[TREES_KEPT:]:
                old.unlink(missing_ok=True)


@dataclass
class Tally:
    ran: list[str] = field(default_factory=list)
    reused: list[str] = field(default_factory=list)


def governor(step: Step) -> list[str]:
    """What starts a step once the machine has room for it, where $HEAVY names the resource governor and this gate does not run
    under it already. Each step waits for itself. What is measured gets processors of its own."""
    heavy = os.environ.get("HEAVY")
    if not heavy or os.environ.get("HEAVY_ACTIVE") == "1" or step.lane == STATIC:
        return []
    alone = ["--bench"] if step.lane == MEASURED else []
    return [heavy, *alone, "--mem", step.memory, "--vram", step.gpu_memory, "--"]


# --- running -----------------------------------------------------------------------------------------------------------------


class Runner:
    """Runs the steps of one gate; the first failure stops the others."""

    def __init__(self, steps: list[Step], passed: Passed, tree: str, logs: Path, again: bool, dry_run: bool = False):
        self.steps = {step.name: step for step in steps}
        self.passed = passed
        self.tree = tree
        self.logs = logs
        self.again = again
        self.dry_run = dry_run
        self.tally = Tally()
        self.lock = threading.Lock()
        self.failure: str | None = None
        self.signalled: int | None = None
        self.stopped, self.stop = os.pipe()  # a byte that nobody takes out makes `stopped` readable for every step at once
        os.set_blocking(self.stop, False)

    def close(self) -> None:
        os.close(self.stopped)
        os.close(self.stop)

    def stop_steps(self) -> None:
        with contextlib.suppress(BlockingIOError):  # full: readable as well
            os.write(self.stop, b"\0")

    def interrupt(self, number: int, _frame: object = None) -> None:
        """Handles a signal. It comes in the middle of whatever the main thread does, which may hold the lock or be printing,
        so it takes no lock and prints nothing: `outcome` tells."""
        self.signalled = self.signalled or number
        self.stop_steps()

    def outcome(self) -> str | None:
        """What stopped the gate, if anything did."""
        if self.signalled is not None:
            self.fail(f"GATE-FAIL interrupted by {signal.Signals(self.signalled).name}")
        return self.failure

    def is_due(self, step: Step) -> bool:
        """Whether `step` has still to run with this tree."""
        if step.builds_for:
            return any(self.is_due(self.steps[name]) for name in step.builds_for)
        return self.again or not step.remembered or step.name not in self.passed

    def say(self, text: str) -> None:
        with self.lock:
            if self.failure is None:
                print(text, flush=True)

    def take(self, step: Step) -> None:
        if self.failure is not None or self.signalled is not None:
            return
        if not self.is_due(step):
            self.tally.reused.append(step.name)
            self.say(f"  passed  {step.name}: earlier, with this very tree")
            return
        if self.dry_run:
            self.tally.ran.append(step.name)
            self.say(f"  would   {step.name}: {shlex.join(step.command)}")
            return
        began = time.monotonic()
        problem = self.execute(step)
        seconds = time.monotonic() - began
        self.time_step(step, seconds, problem)
        if problem is not None:
            if self.signalled is not None:
                return  # that stopped it, and `outcome` tells
            self.fail(f"GATE-FAIL {step.name} after {seconds:.0f} s ({problem}; full output: {self.log(step)})", self.log(step))
            return
        self.tally.ran.append(step.name)
        if step.remembered and not step.builds_for:
            self.passed.add(step.name)
        self.say(f"  ok      {step.name} {seconds:.1f} s{self.counted(step)}")

    def execute(self, step: Step) -> str | None:
        """Runs one step to its end; what is wrong, if anything."""
        kept = {name: value for name, value in os.environ.items() if name not in GIT_PLACES and not SCRUBBED.match(name)}
        command = [*governor(step), *step.command]
        with open(self.log(step), "wb") as log:
            try:
                process = subprocess.Popen(command, cwd=ROOT, env=kept | step.environment, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                                           start_new_session=True)
            except OSError as error:
                return str(error)
            status = self.wait(process)
        if status is None:
            return "stopped" if self.failure is not None or self.signalled is not None else f"no end after {STEP_SECONDS} s"
        if status != 0 and not (status == 2 and self.was_idle(step)):
            return f"exit status {status}"
        if tree_key() == self.tree:
            return None
        others = ", ".join(source.name for source in sources()[1:])
        return f"the tree changed while it ran, so what it checked is not known (git status --short{f', here and in {others}' if others else ''})"

    def wait(self, process: subprocess.Popen) -> int | None:
        """The exit status of a step, or none when it was stopped: by a failure elsewhere or after STEP_SECONDS. Nothing of
        its process group outlives it. The group is signalled before its leader is reaped: until then its number is its own."""
        ending = os.pidfd_open(process.pid)
        try:
            ready, _, _ = select.select([ending, self.stopped], [], [], STEP_SECONDS)
            ended = ending in ready
            if not ended:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGTERM)
                select.select([ending], [], [], STOP_SECONDS)
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
        finally:
            os.close(ending)
        status = process.wait()
        return status if ended else None

    def log(self, step: Step) -> Path:
        return self.logs / f"{step.name}.log"

    def was_idle(self, step: Step) -> bool:
        return bool(step.idle) and step.idle in self.log(step).read_text(errors="replace")

    def counted(self, step: Step) -> str:
        if self.was_idle(step):
            return f" ({step.idle})"
        output = self.log(step).read_text(errors="replace")
        if step.summary and (said := re.search(step.summary, output)):
            return f" ({said[1]})"
        results = re.findall(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", output, re.MULTILINE)
        passed, failed, ignored = (sum(int(row[column]) for row in results) for column in range(3))
        return f" ({passed} passed, {failed} failed, {ignored} ignored)" if results else ""

    def time_step(self, step: Step, seconds: float, problem: str | None) -> None:
        with self.lock, open(self.logs / "steps.tsv", "a") as file:
            file.write(f"{time.strftime('%FT%T')}\t{step.name}\t{seconds:.1f}\t{'ok' if problem is None else problem}\n")

    def fail(self, summary: str, log: Path | None = None) -> None:
        with self.lock:
            if self.failure is not None:
                return
            self.failure = summary
            if log is not None:
                print("\n".join(log.read_text(errors="replace").splitlines()[-SHOWN_LINES:]))
            print(summary, flush=True)
            self.stop_steps()

    def run(self, names: set[str]) -> bool:
        """Runs the named steps: the static ones at once and the lanes side by side, then what is measured, one by one."""
        steps = [step for step in self.steps.values() if step.name in names]
        lanes = [[step for step in steps if step.lane == lane] for lane in LANES]
        alone = [step for step in steps if step.lane == MEASURED]
        self.side_by_side([([[step] for step in steps if step.lane == STATIC], STATIC_AT_ONCE), (lanes, 1 if self.dry_run else len(LANES))])
        self.side_by_side([([alone], 1)])
        return self.outcome() is None

    def side_by_side(self, pools: list[tuple[list[list[Step]], int]]) -> None:
        threads = []
        for work, at_once in pools:
            queue = iter(work)
            shared = threading.Lock()
            threads += [threading.Thread(target=self.drain, args=(queue, shared)) for _ in range(min(at_once, len(work)))]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()

    def drain(self, queue, shared: threading.Lock) -> None:
        while True:
            with shared:
                work = next(queue, None)
            if work is None:
                return
            for step in work:
                try:
                    self.take(step)
                except BaseException as error:  # the gate itself failed: never a pass
                    self.fail(f"GATE-FAIL {step.name} (the gate: {error!r})")


@contextlib.contextmanager
def stopped_by_signals(runner: Runner):
    earlier = {number: signal.signal(number, runner.interrupt) for number in (signal.SIGINT, signal.SIGTERM)}
    try:
        yield
    finally:
        for number, handler in earlier.items():
            signal.signal(number, handler)


# --- the audit of the builds -------------------------------------------------------------------------------------------------


class BuildAudit:
    """`heavy`'s check that every build of this gate went through the shared cache with the flags of the configuration, where
    `heavy` is there."""

    def __init__(self, scratch: Path):
        homes = [Path(os.environ[name]) for name in ("HEAVY_HOME", "HEAVY") if os.environ.get(name)]
        tools = (home / "build_audit.py" if home.is_dir() else home.with_name("build_audit.py") for home in (*homes, ROOT.parent / "heavy"))
        self.tool = next((tool for tool in tools if tool.is_file()), None)
        self.baseline = scratch / "builds"

    def command(self, *arguments: str) -> list[str]:
        return [sys.executable, "-B", str(self.tool), *arguments]

    def begin(self) -> str | None:
        if self.tool is None:
            return "no build_audit.py beside $HEAVY or in ../heavy"
        done = subprocess.run(self.command("snapshot", "--out", str(self.baseline)), cwd=ROOT, capture_output=True, text=True)
        return None if done.returncode == 0 else f"its snapshot failed: {(done.stderr or done.stdout).strip()[-300:]}"

    def step(self) -> Step:
        # A build that went past the cache is a problem. One that found little there is not: what changed has to be compiled.
        command = self.command("check", "--baseline", str(self.baseline), "--workspace", str(ROOT), "--target-dir",
                               str(gate_steps.target_directory(ROOT)), "--allow-rustflag=--cfg=gemdota_product", "--min-hit-rate", "0")
        return Step("build-audit", STATIC, tuple(command), remembered=False, idle="nothing was built",
                    summary=r"build audit: (\d+ units in .*); no problem")


# --- the command line --------------------------------------------------------------------------------------------------------


def parse(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(prog="tools/gate", description="The checks a change must pass before it is merged or released.")
    parser.add_argument("tier", nargs="?", choices=gate_steps.TIERS, default="standard", help="standard (default) before a merge; extended also "
                        "runs what needs a browser; full before a release: also builds the products and measures them")
    parser.add_argument("--again", "--no-cache", action="store_true", help="run what passed already with this very tree as well")
    parser.add_argument("--dry-run", action="store_true", help="say what would run and run nothing")
    parser.add_argument("--only", action="append", default=[], metavar="STEP", help="run this step, and the builds it needs, to iterate on it; may be "
                        "given again; never a pass")
    return parser.parse_args(argv)


def chosen_names(steps: list[Step], only: list[str]) -> set[str]:
    names = {step.name for step in steps}
    unknown = sorted(set(only) - names)
    if unknown:
        raise Refusal(2, f"GATE-FAIL no such step: {', '.join(unknown)} (steps: {', '.join(step.name for step in steps)})")
    return set(only) | {step.name for step in steps if set(step.builds_for) & set(only)} if only else names


def needs_an_install(steps: list[Step]) -> None:
    """Most tests cook what they show from an installed Dota 2."""
    named = os.environ.get("DOTA_DIR")
    waiting = [step.name for step in steps if step.needs_install]
    if waiting and not (named and Path(named).is_absolute() and (Path(named) / "pak01_dir.vpk").is_file()):
        raise Refusal(2, f"GATE-FAIL DOTA_DIR must be the absolute path of an installed game/dota, not {named or 'unset'}: {', '.join(waiting)} cannot run")


def main(argv: list[str]) -> int:
    options = parse(argv)
    try:
        with only_gate_of_this_worktree(options.tier):
            return gate(options)
    except Refusal as refusal:
        print(refusal, file=sys.stderr)
        return refusal.status


def gate(options: argparse.Namespace) -> int:
    began = time.monotonic()
    steps = gate_steps.steps(ROOT, options.tier, os.environ.get("DOTA_DIR", ""))
    names = chosen_names(steps, options.only)
    tree = tree_key()
    logs = SCRATCH / options.tier
    logs.mkdir(parents=True, exist_ok=True)
    passed = Passed((ROOT / git("rev-parse", "--git-common-dir")).resolve() / "gate-passed", hashlib.sha256((tree + host_key()).encode()).hexdigest())
    with contextlib.closing(Runner(steps, passed, tree, logs, options.again, options.dry_run)) as runner:
        due = [step for step in steps if step.name in names and runner.is_due(step)]
        if due and not options.dry_run:
            needs_an_install(due)
        print(f"gate: {options.tier} of tree {tree[:12]}", flush=True)
        with stopped_by_signals(runner), tempfile.TemporaryDirectory(dir=SCRATCH) as scratch:
            audit = BuildAudit(Path(scratch))
            missing = "nothing to build" if options.dry_run or not due else audit.begin()
            if runner.run(names) and missing is None:
                runner.take(audit.step())
            elif missing is not None and due and not options.dry_run:
                print(f"  --      build-audit: skipped ({missing})")
        return conclude(options, runner, time.monotonic() - began)


def conclude(options: argparse.Namespace, runner: Runner, seconds: float) -> int:
    tally = runner.tally
    told = f"{len(tally.ran)} steps ran, {len(tally.reused)} had passed; {seconds:.0f} s"
    failure = runner.outcome()  # asked once no signal is left to its handler
    if failure is not None:
        print(f"{failure.splitlines()[0]}\ngate: what passed is remembered: the next run goes on from here ({told})")
        return 1
    if options.dry_run:
        print(f"gate: a dry run of {options.tier}: {len(tally.ran)} steps would run, {len(tally.reused)} had passed")
        return 0
    if options.only:
        print(f"GATE-PARTIAL {options.tier}: only {', '.join(options.only)} ({told}): that is not a pass")
        return 3
    print(f"GATE-OK {options.tier} ({told})")
    return 0
