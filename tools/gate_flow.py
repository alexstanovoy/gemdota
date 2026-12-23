"""How tools/gate runs its steps (tools/gate_steps.py): once for each content of the tree, side by side, stopping at the
first failure.

What passed is remembered for each step, for each crate that it checks (tools/gate_scope.py) and for each content of the tree, of
the repositories beside it that it builds on, and of what the step takes from the machine (tools/gate_machine.py). So a run after
a failure goes on where it stopped, `extended` runs only what `standard` did not, and `full` what neither did. Only one gate runs
in a worktree at a time.
"""

import argparse
from collections.abc import Callable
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

import gate_machine
from gate_machine import ROOT, Refusal, git
import gate_scope
import gate_steps
from gate_steps import LANES, MEASURED, STATIC, Step

SCRATCH = gate_steps.target_directory(ROOT) / "gate"
# Repositories beside this one that count even where no manifest here names them.
BESIDE = ("dotaoss", "heatel", "dotadem", "luagee", "radovid")
TREES_KEPT = 200
STATIC_AT_ONCE = 8
SHOWN_LINES = 40
STOP_SECONDS = 10
STEP_SECONDS = 3 * 3600  # a hang guard
QUEUE_SECONDS = 0.25  # how often a step that waits for the governor is looked at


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

    def is_worked_on(self) -> bool:
        """Whether it has what its own origin/main does not, committed or not. Where nothing tells, it counts as if it had."""
        try:
            start = git("merge-base", "HEAD", "refs/remotes/origin/main", cwd=self.root)
            return self.index is None or git("rev-parse", f"{start}^{{tree}}", cwd=self.root) != self.tree()
        except Refusal:
            return True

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


def trees() -> list[str]:
    """The content of each of the `sources`: of this repository first."""
    return [f"{source.name}\t{source.tree()}\n" for source in sources()]


def key_of(those: list[str]) -> str:
    return hashlib.sha256("".join(those).encode()).hexdigest()


def tree_key() -> str:
    """The name of all that is checked: of the content of this repository and of those that it builds on by path."""
    return key_of(trees())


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
    """The steps that passed with one content of the tree, or the tiers that passed for every crate with one of the repositories
    beside it. A file for each content, a line for each step or tier."""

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


# --- running -----------------------------------------------------------------------------------------------------------------


class Queue:
    """How long a step waits for the governor: from its start to the first line in its log that is not of the governor."""

    def __init__(self, log: Path, clock: Callable[[], float] = time.monotonic):
        self.log = log
        self.clock = clock
        self.began = clock()
        self.waited: float | None = None

    def said(self) -> str:
        """The log so far: nothing if somebody has cleaned the target directory. The step still has to be waited for."""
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
        """What part of the seconds of the step that was, and for what it waited last, if it had to."""
        reasons = re.findall(r"^heavy: queued \(#\S+\): (.+)", self.said(), re.MULTILINE)
        return f", of that {self.waited:.1f} s in the queue ({reasons[-1]})" if reasons and self.is_over() else ""


class Runner:
    """Runs the steps of one gate; the first failure stops the others."""

    def __init__(self, steps: list[Step], passed: Passed, tree: str, machine: str, logs: Path, again: bool, dry_run: bool = False,
                 governor: Path | None = None):
        self.steps = {step.name: step for step in steps}
        self.passed = passed
        self.tree = tree
        self.machine = machine
        self.logs = logs
        self.again = again
        self.dry_run = dry_run
        self.governor = governor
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

    def due(self, step: Step) -> Step | None:
        """What of `step` has still to run with this tree: a step for the crates that have not passed, or none."""
        if step.builds_for:
            return step if any(self.due(self.steps[name]) for name in step.builds_for) else None
        if self.again or not step.remembered:
            return step
        if not step.crates:
            return None if gate_machine.remembered_as(step) in self.passed else step
        left = tuple(crate for crate in step.crates if gate_machine.remembered_as(step, crate) not in self.passed)
        return step.for_only(left) if left else None

    def say(self, text: str) -> None:
        with self.lock:
            if self.failure is None:
                print(text, flush=True)

    def count(self, steps: list[str], step: Step) -> None:
        with self.lock:
            steps.append(step.name)

    def governed(self, step: Step) -> list[str]:
        """The command of a step that waits by itself for room on the machine, or for the processors that are for benchmarks."""
        if self.governor is None or step.lane == STATIC or gate_machine.is_governed():
            return [*step.command]
        alone = ["--bench"] if step.judges_time else []
        # `env -v` tells when the command starts: cargo itself says nothing while it compiles. The governor looks past it for what it has learned.
        return [str(self.governor), *alone, "--mem", step.memory, "--vram", step.gpu_memory, "--", "env", "-v", *step.command]

    def take(self, step: Step) -> None:
        if self.failure is not None or self.signalled is not None:
            return
        due = self.due(step)
        if due is None:
            self.count(self.tally.reused, step)
            self.say(f"  passed  {step.name}: earlier, with this very tree")
            return
        if done := sorted(set(step.crates) - set(due.crates)):
            self.say(f"  passed  {step.name} of {', '.join(done)}: earlier, with this very tree")
        step = due
        if self.dry_run:
            self.count(self.tally.ran, step)
            self.say(f"  would   {step.name}: {shlex.join(step.command)}")
            return
        queue, began = Queue(self.log(step)), time.monotonic()
        problem = self.execute(step, queue)
        seconds = time.monotonic() - began
        self.time_step(step, seconds, problem)
        if problem is not None:
            if self.signalled is not None:
                return  # that stopped it, and `outcome` tells
            self.fail(f"GATE-FAIL {step.name} after {seconds:.0f} s ({problem}; full output: {self.log(step)})", self.log(step))
            return
        self.count(self.tally.ran, step)
        if step.remembered and not step.builds_for:
            for crate in step.crates or ("",):
                self.passed.add(gate_machine.remembered_as(step, crate))
        self.say(f"  ok      {step.name} {seconds:.1f} s{self.counted(step)}{queue}")

    def execute(self, step: Step, queue: Queue) -> str | None:
        """Runs one step to its end; what is wrong, if anything."""
        environment = gate_machine.environment() | ({"HEAVY": str(self.governor)} if self.governor else {}) | step.environment
        with open(self.log(step), "wb") as log:
            try:
                process = subprocess.Popen(self.governed(step), cwd=ROOT, env=environment, stdin=subprocess.DEVNULL, stdout=log,
                                           stderr=subprocess.STDOUT, start_new_session=True)
            except OSError as error:
                return str(error)
            status = self.wait(process, queue)
        if status is None:
            return "stopped" if self.failure is not None or self.signalled is not None else f"no end after {STEP_SECONDS} s"
        if status != 0 and not (status == 2 and self.was_idle(step)):
            return f"exit status {status}"
        if tree_key() != self.tree:
            others = ", ".join(source.name for source in sources()[1:])
            return f"the tree changed while it ran, so what it checked is not known (git status --short{f', here and in {others}' if others else ''})"
        if not gate_machine.is_the_same_for(step, self.machine):
            return f"{', '.join(('the compiler', 'the game', *step.takes))}: one of them changed while it ran, so what it checked is not known"
        return None

    def wait(self, process: subprocess.Popen, queue: Queue | None = None) -> int | None:
        """The exit status of a step, or none when it was stopped: by a failure elsewhere or after STEP_SECONDS. Nothing of
        its process group outlives it. The group is signalled before its leader is reaped: until then its number is its own."""
        ending, last, ready = os.pidfd_open(process.pid), time.monotonic() + STEP_SECONDS, []
        try:
            while not ready and (left := last - time.monotonic()) > 0:
                started = queue is None or queue.is_over()
                ready, _, _ = select.select([ending, self.stopped], [], [], left if started else min(left, QUEUE_SECONDS))
            ended = ending in ready
            if queue is not None:
                queue.is_over()  # as of now: what follows is not of the step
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
    """The governor's check that every build of this gate went through the shared cache with the flags of the configuration."""

    def __init__(self, governor: Path | None, scratch: Path):
        tool = governor and governor.with_name("build_audit.py")
        self.tool = tool if tool and tool.is_file() else None
        self.baseline = scratch / "builds"

    def command(self, *arguments: str) -> list[str]:
        return [sys.executable, "-B", str(self.tool), *arguments]

    def begin(self) -> str | None:
        if self.tool is None:
            return "no build_audit.py beside the resource governor"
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
    parser.add_argument("tier", nargs="?", choices=gate_steps.TIERS, default="standard", help="standard (default): the crates that changed; "
                        "extended before a merge: also those that build on them, and what needs a browser; full before a release: every crate, and "
                        "the products, built and measured")
    parser.add_argument("--wasm", action="store_true", help="also check the types of the web client for wasm32; full always does")
    crates = parser.add_mutually_exclusive_group()
    crates.add_argument("--base", metavar="REV", help="standard checks the crates that changed since the merge-base with REV (default: origin/main, "
                        "or main where there is no origin), extended also those that build on them")
    crates.add_argument("--all", action="store_true", help="check every crate, as full does")
    parser.add_argument("--again", "--no-cache", action="store_true", help="run what passed already with this very tree as well")
    parser.add_argument("--dry-run", action="store_true", help="say what would run and run nothing")
    parser.add_argument("--only", action="append", default=[], metavar="STEP", help="run this step, and the builds it needs, to iterate on it; may be "
                        "given again; never a pass")
    options = parser.parse_args(argv)
    if options.base and options.tier == "full":
        parser.error("argument --base: not allowed with full, which checks every crate")
    return options


def chosen_names(steps: list[Step], only: list[str], of_every_crate: list[Step]) -> set[str]:
    names = {step.name for step in steps}
    left_out = sorted(set(only) - names)
    if unknown := sorted(set(left_out) - {step.name for step in of_every_crate}):
        raise Refusal(2, f"GATE-FAIL no such step: {', '.join(unknown)} (steps: {', '.join(step.name for step in of_every_crate)})")
    if left_out:
        raise Refusal(2, f"GATE-FAIL {', '.join(left_out)}: for no crate that changed; --all checks every crate")
    return set(only) | {step.name for step in steps if set(step.builds_for) & set(only)} if only else names


def needs_an_ignored_target() -> None:
    """What cargo builds within the checkout must not count as a change of it."""
    target = gate_steps.target_directory(ROOT)
    if target.is_relative_to(ROOT):
        try:
            git("check-ignore", "-q", f"{target}/")
        except Refusal:
            raise Refusal(2, f"GATE-FAIL CARGO_TARGET_DIR is {target.relative_to(ROOT)}, which git does not ignore: take a name that begins with target") from None


def needs_an_install(steps: list[Step]) -> None:
    """Most tests cook what they show from an installed Dota 2."""
    named = os.environ.get("DOTA_DIR")
    waiting = [step.name for step in steps if step.needs_install]
    if waiting and not (named and Path(named).is_absolute() and (Path(named) / "pak01_dir.vpk").is_file()):
        raise Refusal(2, f"GATE-FAIL DOTA_DIR must be the absolute path of an installed game/dota, not {named or 'unset'}: {', '.join(waiting)} cannot run")


def needs_the_machine_alone(steps: list[Step], governor: Path | None) -> None:
    """The governor gives processors of its own only to what it starts itself."""
    measured = ", ".join(step.name for step in steps if step.judges_time)
    if measured and gate_machine.is_governed():
        raise Refusal(2, f"GATE-FAIL {measured} cannot be measured inside heavy.py: run tools/gate full directly, it asks heavy.py for each step")
    if measured and governor is None:
        print(f"  --      no resource governor (HEAVY, HEAVY_HOME, ../heavy): {measured} will be measured beside whatever else runs here", flush=True)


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
    needs_an_ignored_target()
    known = (ROOT / git("rev-parse", "--git-common-dir")).resolve()
    contents, machine = trees(), gate_machine.key()
    tree = key_of(contents)
    beside = Passed(known / "gate-passed-beside", key_of(contents[1:]))
    as_much = gate_steps.TIERS[gate_steps.TIERS.index(options.tier):]
    unproven = [] if any(tier in beside for tier in as_much) else [source for source in sources()[1:] if source.root.is_dir()]
    new_beside = [source.name for source in unproven]
    worked_beside = [source.name for source in unproven if source.is_worked_on()]
    scope = gate_scope.scope(options.tier, options.base, options.all, worked_beside)  # after the tree, so no later change goes unseen
    steps, of_every_crate = (gate_steps.steps(ROOT, options.tier, os.environ.get("DOTA_DIR", ""), crates, options.wasm)
                             for crates in (scope, gate_scope.Scope(scope.workspace, scope.workspace, "")))
    names = chosen_names(steps, options.only, of_every_crate)
    logs = SCRATCH / options.tier
    logs.mkdir(parents=True, exist_ok=True)
    passed = Passed(known / "gate-passed", hashlib.sha256((tree + machine).encode()).hexdigest())
    governor = None if options.dry_run else gate_machine.governor()
    with contextlib.closing(Runner(steps, passed, tree, machine, logs, options.again, options.dry_run, governor)) as runner:
        due = [step for step in steps if step.name in names and runner.due(step)]
        if due and not options.dry_run:
            needs_an_install(due)
            needs_the_machine_alone(due, governor)
        print(f"gate: {options.tier} of tree {tree[:12]}\n  crates  {scope.reason}", flush=True)
        if new_beside and not scope.is_whole:
            print(f"  --      no gate of every crate has passed yet with {', '.join(new_beside)} as they are here: --all checks what a change there can "
                  "break", flush=True)
        with stopped_by_signals(runner), tempfile.TemporaryDirectory(dir=SCRATCH) as scratch:
            audit = BuildAudit(governor, Path(scratch))
            missing = "nothing to build" if options.dry_run or not due else audit.begin()
            if runner.run(names) and missing is None:
                runner.take(audit.step())
            elif missing is not None and due and not options.dry_run:
                print(f"  --      build-audit: skipped ({missing})")
        status = conclude(options, runner, scope, time.monotonic() - began)
    if status == 0 and scope.is_whole and not options.dry_run:
        beside.add(options.tier)
    return status


def conclude(options: argparse.Namespace, runner: Runner, scope: gate_scope.Scope, seconds: float) -> int:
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
    print(f"GATE-OK {options.tier} ({scope}): {told}")
    return 0
