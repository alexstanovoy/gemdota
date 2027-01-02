#!/usr/bin/env python3
"""Run scenarios and crate test binaries as individual processes with per-unit `heavy.py` leases.

Compiles the test target(s) once with Cargo's unified features (`--no-run --message-format=json-render-diagnostics`),
then executes each unit in its own OS process (and its own resource-governor lease when available):

  - `browser`:  one process per `::chromium::` test (`--exact <test> --test-threads=1 --include-ignored`)
  - `native`:   one process per top-level `scenarios::<module>::` module (`--test-threads=4`, omitting `--skip ::chromium::`
                for pure-native modules so pure-CPU modules never match the governor's `gpu_capture` family)
  - `tests`:    one process per compiled crate unit/integration test binary (skipping `::chromium::` / `SOUND_COST` only
                when present in that binary)
  - `all`:      native scenario modules followed by browser scenarios from one `scenarios` build

Used both by `tools/gate` (`scenarios`, `browser-tests`, `tests`) and directly from the command line:

    python3 tools/run_scenarios.py [--mode browser|native|all|tests] [filter...]
"""

from __future__ import annotations

import argparse
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
import contextlib
from dataclasses import dataclass, replace
import fcntl
import hashlib
import json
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

sys.dont_write_bytecode = True

TOOLS = Path(__file__).resolve().parent
if str(TOOLS) not in sys.path:
    sys.path.insert(0, str(TOOLS))

import gate_machine  # noqa: E402
from gate_machine import Queue, ROOT, Refusal  # noqa: E402
import gate_scope  # noqa: E402
import gate_steps  # noqa: E402
import red_ledger  # noqa: E402
import scenario_index  # noqa: E402

MODES = ("browser", "native", "all", "tests")
BUILD_MEMORY = "4G"
# (governed_slots, ungoverned_or_nested_slots). Browser defaults to 2 matching chromium.rs `MOST_AT_ONCE = 2`.
DEFAULT_JOBS: dict[str, tuple[int, int]] = {"browser": (2, 2), "native": (6, 3), "tests": (6, 4), "wanted": (6, 4)}
# Which builds the OPEN rows of the RED ledger need that `--red-open` runs, by `--mode`: without one it runs every row.
RED_PARTS: dict[str | None, tuple[str, ...]] = {
    None: ("native", "browser", "tests"), "all": ("native", "browser"), "native": ("native",), "browser": ("browser",), "tests": ("tests",),
}
LIB_KINDS = frozenset({"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"})
SHOWN_LINES = 40
STOP_SECONDS = 10
STEP_SECONDS = 3 * 3600  # a hang guard
QUEUE_SECONDS = 0.25  # how often a process waiting for the governor is polled
_UNSET = object()


class _Interrupted(Exception):
    """Raised internally by the standalone CLI when a termination signal arrives."""


@dataclass(frozen=True)
class TestBinary:
    """One compiled Rust test executable emitted by `cargo test --no-run --message-format=json*`."""

    crate: str
    target_kind: str  # "lib", "bin", or "test"
    target_name: str
    path: Path
    manifest_dir: Path | None = None

    @property
    def key(self) -> str:
        return f"{self.crate}/{self.target_kind}:{self.target_name}"


@dataclass(frozen=True)
class Unit:
    """One child test process with its own pass-cache key, manifest directory, and resource-governor priors."""

    key: str
    command: tuple[str, ...]
    memory: str
    gpu_memory: str | None = None
    crate: str = ""
    manifest_dir: Path | None = None
    tests: tuple[str, ...] = ()  # what it has to run: a process that ends well but told of fewer has failed


@dataclass(frozen=True)
class UnitFailure:
    unit: str
    seconds: float
    problem: str
    log: Path


@dataclass(frozen=True)
class RunResult:
    ran: tuple[str, ...]
    reused: tuple[str, ...]
    failures: tuple[UnitFailure, ...] = ()
    stopped: bool = False
    tests: int = 0  # how many the units in `ran` have run

    @property
    def failure(self) -> UnitFailure | None:
        return self.failures[0] if self.failures else None


def use_governor(governor: Path | None, env: Mapping[str, str] | None = None) -> bool:
    """Whether an individual child command should wrap itself in `heavy.py`."""
    active = os.environ.get("HEAVY_ACTIVE") if env is None else env.get("HEAVY_ACTIVE")
    return governor is not None and active != "1"


def default_jobs(mode: str, governor: Path | None, env: Mapping[str, str] | None = None) -> int:
    """Bounded worker concurrency: higher when `heavy.py` governs real headroom, conservative otherwise."""
    governed_slots, capped_slots = DEFAULT_JOBS.get(mode, DEFAULT_JOBS["browser"])
    return governed_slots if use_governor(governor, env) else capped_slots


def governed_command(command: Sequence[str], *, governor: Path | None = None, memory: str = BUILD_MEMORY,
                     gpu_memory: str | None = "0", env: Mapping[str, str] | None = None,
                     extra_env: Sequence[tuple[str, str]] = ()) -> list[str]:
    """Wraps `command` in `heavy.py` when the governor is available and not already active.

    Passing `gpu_memory=None` omits `--vram` so the governor uses its family cold prior on run #1
    and exact measured peak VRAM on subsequent runs. `extra_env` is passed through `env -v` so
    `CARGO_MANIFEST_DIR` survives `heavy.py`'s `CARGO_*` scrubbing and gets translated inside canonical mounts.
    """
    words = [*command]
    if not use_governor(governor, env):
        return words
    vram = ["--vram", gpu_memory] if gpu_memory is not None else []
    assignments = [f"{name}={value}" for name, value in extra_env]
    return [str(governor), "--mem", memory, *vram, "--", "env", "-v", *assignments, *words]


def read_tail(path: Path, lines: int = SHOWN_LINES) -> str:
    """Reads up to the last `lines` lines of `path`, returning empty text if missing or unreadable."""
    try:
        if not path.is_file():
            return ""
        return "\n".join(path.read_text(errors="replace").splitlines()[-lines:])
    except OSError:
        return ""


def _crate_name(message: Mapping[str, object]) -> str:
    package_id = message.get("package_id")
    if isinstance(package_id, str) and "#" in package_id:
        after = package_id.rsplit("#", 1)[1]
        if "@" in after and (name := after.split("@", 1)[0]):
            return name
    manifest = message.get("manifest_path")
    if isinstance(manifest, str) and manifest:
        return Path(manifest).parent.name
    target = message.get("target")
    return target["name"] if isinstance(target, dict) and isinstance(target.get("name"), str) else ""


def _target_kind(kinds: Sequence[str]) -> str | None:
    kind_set = set(kinds)
    if "test" in kind_set:
        return "test"
    if "bin" in kind_set:
        return "bin"
    return "lib" if kind_set & LIB_KINDS else None


def parse_test_binaries(output: str, *, root: Path = ROOT, crates: set[str] | None = None,
                        exclude_targets: Sequence[str] = ()) -> list[TestBinary]:
    """Extracts compiled test-harness executables (`profile.test == true`) from pure Cargo JSON stdout.

    Raises `RuntimeError` if any non-empty line is not valid JSON so truncated or interleaved output
    never silently drops a test binary.
    """
    excluded = set(exclude_targets)
    found: dict[tuple[str, str, str], TestBinary] = {}
    for line_no, raw in enumerate(output.splitlines(), start=1):
        text = raw.strip()
        if not text:
            continue
        try:
            message = json.loads(text)
        except json.JSONDecodeError as error:
            raise RuntimeError(f"corrupted JSON on line {line_no} of cargo output ({error.msg}): {text[:120]}") from None
        if not isinstance(message, dict):
            raise RuntimeError(f"unexpected non-object JSON on line {line_no} of cargo output: {text[:120]}")
        if message.get("reason") != "compiler-artifact":
            continue
        profile = message.get("profile")
        if not isinstance(profile, dict) or profile.get("test") is not True:
            continue
        executable, target = message.get("executable"), message.get("target")
        if not isinstance(executable, str) or not executable or not isinstance(target, dict):
            continue
        kinds, target_name = target.get("kind"), target.get("name")
        if not isinstance(kinds, list) or not isinstance(target_name, str) or not target_name:
            continue
        kind = _target_kind(kinds)
        if kind is None or target_name in excluded:
            continue
        crate = _crate_name(message)
        if crates is not None and crate not in crates:
            continue
        path = Path(executable)
        manifest = message.get("manifest_path")
        manifest_dir = Path(manifest).parent if isinstance(manifest, str) and manifest else None
        if manifest_dir is not None and not manifest_dir.is_absolute():
            manifest_dir = root / manifest_dir
        found[(crate, kind, target_name)] = TestBinary(
            crate, kind, target_name, path if path.is_absolute() else (root / path), manifest_dir,
        )
    return [found[key] for key in sorted(found)]


def parse_scenarios_artifact(output: str, *, target_name: str = gate_steps.SCENARIOS,
                             package: str = gate_steps.END_TO_END, root: Path = ROOT) -> TestBinary:
    """Extracts the compiled `scenarios` test artifact (path + manifest directory) from Cargo JSON stdout."""
    binaries = parse_test_binaries(output, root=root, crates={package} if package else None)
    matches = [tb for tb in binaries if tb.target_kind == "test" and tb.target_name == target_name]
    if not matches:
        raise RuntimeError(f"no compiled `{target_name}` test binary in cargo output")
    return matches[-1]


def parse_scenarios_binary(output: str, *, target_name: str = gate_steps.SCENARIOS,
                           package: str = gate_steps.END_TO_END, root: Path = ROOT) -> Path:
    return parse_scenarios_artifact(output, target_name=target_name, package=package, root=root).path


def default_scenarios_manifest_dir(root: Path = ROOT) -> Path | None:
    candidate = root / "crates" / gate_steps.END_TO_END
    return candidate if candidate.is_dir() else None


def parse_test_list(output: str, *, required: str = "") -> list[str]:
    """Parses `libtest --list` output into a deterministically sorted list of matching test names."""
    found = [name for line in output.splitlines() if line.endswith(": test")
             and (name := line.removesuffix(": test").strip()) and (not required or required in name)]
    return sorted(set(found))


_TEST_RESULT_RE = re.compile(r"^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored", re.MULTILINE)


def test_results(output: str) -> list[tuple[int, int, int]]:
    """How many tests passed, failed and were ignored, as each test binary tells at its end."""
    return [(int(passed), int(failed), int(ignored)) for passed, failed, ignored in _TEST_RESULT_RE.findall(output)]


def shortfall(unit: Unit, log: Path) -> str | None:
    """What is wrong with a process that ended well, if it did not run all of its tests."""
    if not unit.tests:
        return None
    results = test_results(log.read_text(errors="replace"))
    passed = results[-1][0] if results else 0  # the last is its own: a test may start a test binary as well
    return None if passed == len(unit.tests) else f"ran {passed} of its {counted(len(unit.tests), 'test')}"


def unit_log_name(unit_key: str) -> str:
    """Collision-free log filename for one scenario/test unit key."""
    normalized = unit_key.replace("::", ".").replace("/", ".").replace(":", ".")
    safe = re.sub(r"[^A-Za-z0-9._-]+", ".", normalized).strip(".")
    if len(safe) > 180 or safe != normalized.strip("."):
        safe = f"{safe[:160]}.{hashlib.sha256(unit_key.encode()).hexdigest()[:8]}"
    return f"{safe or 'unit'}.log"


def is_stopped(stop_fds: Sequence[int]) -> bool:
    return bool(stop_fds and select.select(list(stop_fds), [], [], 0)[0])


def _reap_process_group(process: subprocess.Popen, stop_seconds: float, ending: int | None = None) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGTERM)
    if ending is not None and stop_seconds > 0:
        select.select([ending], [], [], stop_seconds)
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGKILL)


def wait_process(process: subprocess.Popen, stop_fds: Sequence[int] = (), queue: Queue | None = None, *,
                 step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> int | None:
    """Exit status of `process`, or None when stopped by `stop_fds` or after `step_seconds`.

    Nothing of `process`'s process group outlives this call, even if `os.pidfd_open` or `select` raises:
    the group is signalled before the leader is reaped while its zombie still pins its PID.
    """
    ending: int | None = None
    try:
        ending = os.pidfd_open(process.pid)
        last = time.monotonic() + step_seconds
        ready: list[int] = []
        watched = [ending, *stop_fds]
        while not ready and (left := last - time.monotonic()) > 0:
            started = queue is None or queue.is_over()
            ready, _, _ = select.select(watched, [], [], left if started else min(left, QUEUE_SECONDS))
        ended = ending in ready
        if queue is not None:
            queue.is_over()
        if not ended:
            _reap_process_group(process, stop_seconds, ending)
        else:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
    except BaseException:
        _reap_process_group(process, 0)
        process.wait()
        raise
    finally:
        if ending is not None:
            os.close(ending)
    status = process.wait()
    return status if ended else None


def find_wasm_bindgen(env: Mapping[str, str]) -> Path | None:
    """Locates `wasm-bindgen` in the same order as `gemdota_testkit`'s capture harness."""
    candidates: list[Path] = []
    if named := env.get("WASM_BINDGEN"):
        candidates.append(Path(named))
    if cargo_home := env.get("CARGO_HOME"):
        candidates.append(Path(cargo_home) / "bin/wasm-bindgen")
    if on_path := shutil.which("wasm-bindgen", path=env.get("PATH")):
        candidates.append(Path(on_path))
    if home := env.get("HOME"):
        candidates.append(Path(home) / ".cargo/bin/wasm-bindgen")
    return next((path for path in candidates if path.is_file()), None)


def _capture_pkg_is_fresh(pkg_dir: Path, wasm_mtime_ns: int) -> bool:
    js_file, bg_file = pkg_dir / "gemdota_web.js", pkg_dir / "gemdota_web_bg.wasm"
    if not (js_file.is_file() and bg_file.is_file()):
        return False
    js_stat, bg_stat = js_file.stat(), bg_file.stat()
    return js_stat.st_size > 0 and bg_stat.st_size > 0 and wasm_mtime_ns <= bg_stat.st_mtime_ns and wasm_mtime_ns <= js_stat.st_mtime_ns


def _swap_directory(stage_dir: Path, target_dir: Path, parent: Path) -> None:
    if not target_dir.exists():
        stage_dir.rename(target_dir)
        return
    old_dir = parent / f".web-pkg-capture.old.{os.getpid()}"
    if old_dir.exists():
        shutil.rmtree(old_dir, ignore_errors=True)
    target_dir.rename(old_dir)
    try:
        stage_dir.rename(target_dir)
    except BaseException:
        with contextlib.suppress(OSError):
            old_dir.rename(target_dir)
        raise
    shutil.rmtree(old_dir, ignore_errors=True)


def ensure_capture_pkg(root: Path, env: Mapping[str, str], *, stop_fds: Sequence[int] = (),
                       step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> str | None:
    """Atomically refreshes `web-pkg-capture` under an exclusive file lock before fanning out browser processes.

    Stages `wasm-bindgen` output in a sibling temp directory and verifies both non-empty outputs before swapping into
    `web-pkg-capture`, so neither concurrent runs nor a mid-write crash can leave a half-written directory that looks fresh.
    """
    if env.get("GEMDOTA_WEB_CAPTURE_PKG"):
        return None
    target_dir = root / (env.get("CARGO_TARGET_DIR") or "target")
    wasm_candidates = (
        target_dir / "wasm32-unknown-unknown/test-release/gemdota_web.wasm",
        target_dir / "wasm32-unknown-unknown/release/gemdota_web.wasm",
        target_dir / "wasm32-unknown-unknown/debug/gemdota_web.wasm",
    )
    wasm = next((path for path in wasm_candidates if path.is_file()), None)
    if wasm is None:
        return None
    target_dir.mkdir(parents=True, exist_ok=True)
    lock_fd = os.open(target_dir / "web-pkg-capture.lock", os.O_RDWR | os.O_CREAT | os.O_CLOEXEC, 0o644)
    stage_dir: Path | None = None
    try:
        fcntl.flock(lock_fd, fcntl.LOCK_EX)
        for stale in target_dir.glob(".web-pkg-capture.*"):
            shutil.rmtree(stale, ignore_errors=True)
        wasm_mtime_ns = wasm.stat().st_mtime_ns
        pkg_dir = target_dir / "web-pkg-capture"
        if _capture_pkg_is_fresh(pkg_dir, wasm_mtime_ns):
            return None
        bindgen = find_wasm_bindgen(env)
        if bindgen is None:
            return "wasm-bindgen not found on PATH or CARGO_HOME/bin"
        stage_dir = Path(tempfile.mkdtemp(prefix=".web-pkg-capture.tmp.", dir=target_dir))
        command = [str(bindgen), "--target", "web", "--out-dir", str(stage_dir), str(wasm)]
        try:
            process = subprocess.Popen(
                command, cwd=root, env=dict(env), stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
            )
        except OSError as error:
            return f"run {bindgen}: {error}"
        output_chunks: list[bytes] = []
        assert process.stdout is not None
        reader = threading.Thread(target=lambda: output_chunks.append(process.stdout.read()), daemon=True)
        reader.start()
        status = wait_process(process, stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds)
        reader.join()
        process.stdout.close()
        if status is None:
            return "stopped" if is_stopped(stop_fds) else f"wasm-bindgen timed out after {step_seconds:g} s"
        if status != 0:
            detail = b"".join(output_chunks).decode(errors="replace").strip()
            return f"wasm-bindgen failed (exit status {status}){f': {detail}' if detail else ''}"
        if not ((stage_dir / "gemdota_web.js").is_file() and (stage_dir / "gemdota_web_bg.wasm").is_file()
                and (stage_dir / "gemdota_web.js").stat().st_size > 0 and (stage_dir / "gemdota_web_bg.wasm").stat().st_size > 0):
            return "wasm-bindgen produced incomplete web-pkg-capture output (missing or empty gemdota_web.js / gemdota_web_bg.wasm)"
        _swap_directory(stage_dir, pkg_dir, target_dir)
        stage_dir = None
        return None
    finally:
        if stage_dir is not None and stage_dir.exists():
            shutil.rmtree(stage_dir, ignore_errors=True)
        os.close(lock_fd)


def list_tests(binary: Path, *, required: str = "", cwd: Path = ROOT, env: Mapping[str, str] | None = None,
               stop_fds: Sequence[int] = (), step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> list[str]:
    """Runs `<binary> --list --include-ignored [required]` and returns sorted matching test names."""
    command = [str(binary), "--list", "--include-ignored", *([required] if required else ())]
    try:
        process = subprocess.Popen(
            command, cwd=cwd, env=None if env is None else dict(env), stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True,
        )
    except OSError as error:
        raise RuntimeError(f"failed to list tests from {binary}: {error}") from None
    stdout_chunks: list[bytes] = []
    stderr_chunks: list[bytes] = []
    assert process.stdout is not None and process.stderr is not None
    out_thread = threading.Thread(target=lambda: stdout_chunks.append(process.stdout.read()), daemon=True)
    err_thread = threading.Thread(target=lambda: stderr_chunks.append(process.stderr.read()), daemon=True)
    out_thread.start()
    err_thread.start()
    status = wait_process(process, stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds)
    out_thread.join()
    err_thread.join()
    process.stdout.close()
    process.stderr.close()
    stdout_text = b"".join(stdout_chunks).decode(errors="replace")
    stderr_text = b"".join(stderr_chunks).decode(errors="replace").strip()
    if status is None:
        raise RuntimeError("stopped" if is_stopped(stop_fds) else f"listing tests from {binary} timed out")
    if status != 0:
        detail = stderr_text or stdout_text.strip()
        raise RuntimeError(f"{binary} --list failed with exit status {status}{f': {detail}' if detail else ''}")
    return parse_test_list(stdout_text, required=required)


def module_group(test_name: str) -> tuple[str, bool]:
    """Maps a Rust test path to `(group_key, is_exact)`.

    Tests under `scenarios::<module>::...` (3+ segments) group by `scenarios::<module>::` (trailing `::` prevents
    prefix overlap like `menu::` vs `menu_screens::`). Shorter paths run individually with `--exact`.
    """
    parts = test_name.split("::")
    return (f"{parts[0]}::{parts[1]}::", False) if len(parts) >= 3 else (test_name, True)


def _file_group(test_name: str) -> str:
    """Child module/file key inside a top-level scenario module (`scenarios::<mod>::<file>::...`), or `""` for `<mod>.rs`."""
    parts = test_name.split("::")
    return parts[2] if len(parts) >= 4 else ""


def split_module_tests(tests: Sequence[str], max_tests: int = gate_steps.MAX_NATIVE_UNIT_TESTS) -> list[tuple[str, ...]]:
    """Splits a module's tests into chunks of at most `max_tests`, cutting cleanly between child files when possible.

    Files with at most `max_tests` tests stay intact and are greedily packed in sorted order up to `max_tests`.
    A single file with more than `max_tests` tests is split into balanced chunks of at most `max_tests` on its own.
    """
    ordered = list(tests)
    if not ordered:
        return []
    if len(ordered) <= max_tests:
        return [tuple(ordered)]
    by_file: dict[str, list[str]] = {}
    for name in ordered:
        by_file.setdefault(_file_group(name), []).append(name)
    chunks: list[tuple[str, ...]] = []
    current: list[str] = []
    for _, members in sorted(by_file.items()):
        if len(members) > max_tests:
            if current:
                chunks.append(tuple(current))
                current = []
            parts = (len(members) + max_tests - 1) // max_tests
            base, extra = divmod(len(members), parts)
            offset = 0
            for index in range(parts):
                size = base + (1 if index < extra else 0)
                chunks.append(tuple(members[offset:offset + size]))
                offset += size
            continue
        if current and len(current) + len(members) > max_tests:
            chunks.append(tuple(current))
            current = []
        current.extend(members)
    if current:
        chunks.append(tuple(current))
    return chunks


def _chunk_key(group_key: str, index: int, total: int) -> str:
    return group_key if total == 1 else f"{group_key}{index}-of-{total}"


def require_listed(selected: Iterable[str], listed: Iterable[str], where: object) -> None:
    """Refuses a selection that the binary has not all of: libtest runs what it knows of `--exact` names and passes."""
    if missing := sorted(set(selected) - set(listed)):
        raise RuntimeError(f"{where} is missing {len(missing)} selected test(s): {named(missing)}")


def named(names: Sequence[str], most: int = 5) -> str:
    return ", ".join(names[:most]) + (f" and {len(names) - most} more" if len(names) > most else "")


def counted(count: int, what: str) -> str:
    return f"{count} {what}{'' if count == 1 else 's'}"


def browser_units_from_list(binary: Path, all_tests: Sequence[str], filters: Sequence[str] = (), *,
                            exact_tests: Collection[str] | None = None,
                            skip_tests: Collection[str] = (),
                            memory: str = gate_steps.BROWSER_SCENE_MEMORY,
                            gpu_memory: str | None = gate_steps.BROWSER_SCENE_GPU_MEMORY,
                            manifest_dir: Path | None = None) -> list[Unit]:
    """Builds one `Unit` per `::chromium::` test."""
    require_listed(exact_tests or (), all_tests, binary.name)
    skipped = set(skip_tests)
    exact_set = set(exact_tests) if exact_tests is not None else None
    scenes = sorted({name for name in all_tests if gate_steps.IN_A_BROWSER in name and name not in skipped})
    if exact_set is not None:
        scenes = [name for name in scenes if name in exact_set]
    if filters:
        scenes = [name for name in scenes if any(part in name for part in filters)]
    return [Unit(name, (str(binary), "--exact", name, "--test-threads=1", "--include-ignored"),
                 memory, gpu_memory, gate_steps.END_TO_END, manifest_dir, (name,)) for name in scenes]


def native_units_from_list(binary: Path, all_tests: Sequence[str], filters: Sequence[str] = (), *,
                           exact_tests: Collection[str] | None = None,
                           skip_tests: Collection[str] = (),
                           memory: str = gate_steps.NATIVE_SCENE_MEMORY,
                           gpu_memory: str | None = gate_steps.NATIVE_SCENE_GPU_MEMORY,
                           test_threads: int = gate_steps.NATIVE_SCENARIO_THREADS,
                           max_tests: int = gate_steps.MAX_NATIVE_UNIT_TESTS,
                           manifest_dir: Path | None = None) -> list[Unit]:
    """Builds `Unit`s per top-level native scenario module, capping each process at `max_tests` cut cleanly between files.

    Omits `--skip ::chromium::` for modules with no `::chromium::` tests so pure-CPU modules never carry `chromium`
    in argv and never match the resource governor's `gpu_capture` rule.
    """
    require_listed(exact_tests or (), all_tests, binary.name)
    unique = sorted(set(all_tests))
    skipped = set(skip_tests)
    exact_set = set(exact_tests) if exact_tests is not None else None
    chromium_tests = [name for name in unique if gate_steps.IN_A_BROWSER in name]
    grouped: dict[tuple[str, bool], list[str]] = {}
    for name in unique:
        if gate_steps.IN_A_BROWSER not in name:
            grouped.setdefault(module_group(name), []).append(name)

    def exact_chunks(group_key: str, is_exact: bool, selected: Sequence[str]) -> list[Unit]:
        chunks = split_module_tests(selected, max_tests)
        built: list[Unit] = []
        for index, chunk in enumerate(chunks, start=1):
            threads = test_threads if len(chunk) > 1 else 1
            key = chunk[0] if is_exact else _chunk_key(group_key, index, len(chunks))
            built.append(Unit(key, (str(binary), "--exact", *chunk, "--include-ignored", f"--test-threads={threads}"),
                              memory, gpu_memory, gate_steps.END_TO_END, manifest_dir, chunk))
        return built

    units: list[Unit] = []
    for (group_key, is_exact), all_members in sorted(grouped.items()):
        runnable = [name for name in all_members if name not in skipped]
        if not runnable:
            continue
        has_skipped = len(runnable) < len(all_members)

        if exact_set is not None:
            matched = [name for name in runnable if name in exact_set]
            if filters:
                matched = [name for name in matched if any(part in name for part in filters)]
            if not matched:
                continue
            if not is_exact and not has_skipped and len(matched) == len(all_members) and len(matched) <= max_tests:
                skip = ("--skip", gate_steps.IN_A_BROWSER) if any(group_key in name for name in chromium_tests) else ()
                units.append(Unit(group_key, (str(binary), group_key, "--include-ignored", *skip, f"--test-threads={test_threads}"),
                                  memory, gpu_memory, gate_steps.END_TO_END, manifest_dir, tuple(matched)))
            else:
                units.extend(exact_chunks(group_key, is_exact, matched))
            continue

        if filters:
            matched = [name for name in runnable if any(part in name for part in filters)]
            if not matched:
                continue
            if not is_exact and (len(matched) < len(all_members) or has_skipped):
                units.extend(Unit(name, (str(binary), "--exact", name, "--include-ignored", "--test-threads=1"),
                                  memory, gpu_memory, gate_steps.END_TO_END, manifest_dir, (name,)) for name in matched)
                continue
        if is_exact:
            units.append(Unit(group_key, (str(binary), "--exact", group_key, "--include-ignored", "--test-threads=1"),
                              memory, gpu_memory, gate_steps.END_TO_END, manifest_dir, (group_key,)))
        elif has_skipped or len(runnable) > max_tests:
            units.extend(exact_chunks(group_key, False, runnable))
        else:
            skip = ("--skip", gate_steps.IN_A_BROWSER) if any(group_key in name for name in chromium_tests) else ()
            units.append(Unit(group_key, (str(binary), group_key, "--include-ignored", *skip, f"--test-threads={test_threads}"),
                              memory, gpu_memory, gate_steps.END_TO_END, manifest_dir, tuple(runnable)))
    return units


def red_part(entry: red_ledger.RedEntry) -> str:
    """Which of `RED_PARTS` the test of a row belongs to."""
    if entry.crate != gate_steps.END_TO_END:
        return "tests"
    return "browser" if gate_steps.IN_A_BROWSER in entry.test else "native"


def red_rows(parts: Collection[str], filters: Sequence[str] = (), *, root: Path = ROOT) -> list[red_ledger.RedEntry]:
    """The OPEN rows that a run is for. It tells which it leaves out, and refuses to look at none of them or at what it cannot check."""
    entries = red_ledger.open_entries(root)
    rows = [entry for entry in entries if red_part(entry) in parts and (not filters or any(part in entry.test or part in entry.path for part in filters))]
    if left := [entry.entry_id for entry in entries if entry not in rows]:
        print(f"run-scenarios: --mode or a filter leaves out {counted(len(left), 'OPEN row')}: {named(left)}", flush=True)
    if entries and not rows:
        raise RuntimeError("no OPEN row of tools/red_ledger.tsv is left to run")
    if unable := [entry.entry_id for entry in rows if red_part(entry) == "tests" and gate_steps.IN_A_BROWSER in entry.test]:
        raise RuntimeError(f"--red-open starts a browser for scenarios alone: {named(unable)}")
    return rows


def red_open_units_from_list(binary: Path, all_tests: Sequence[str], open_entries: Sequence[red_ledger.RedEntry],
                             *, crate: str = gate_steps.END_TO_END, label: str = "",
                             resources: tuple[str, str | None] | None = None,
                             test_threads: int = gate_steps.NATIVE_SCENARIO_THREADS,
                             max_tests: int = gate_steps.MAX_NATIVE_UNIT_TESTS,
                             manifest_dir: Path | None = None) -> list[Unit]:
    """Builds `--ignored` units for the tests of OPEN rows that this binary has: capped per module, and one per test in a browser."""
    grouped: dict[str, list[str]] = {}
    for name in sorted(set(all_tests)):
        if red_ledger.open_red_matches_test(name, crate, open_entries):
            grouped.setdefault(name if gate_steps.IN_A_BROWSER in name else module_group(name)[0], []).append(name)
    units: list[Unit] = []
    for group, members in sorted(grouped.items()):
        is_browser = gate_steps.IN_A_BROWSER in group
        scene = ((gate_steps.BROWSER_SCENE_MEMORY, gate_steps.BROWSER_SCENE_GPU_MEMORY) if is_browser
                 else (gate_steps.NATIVE_SCENE_MEMORY, gate_steps.NATIVE_SCENE_GPU_MEMORY))
        chunks = [tuple(members)] if (is_browser or crate != gate_steps.END_TO_END) else split_module_tests(members, max_tests)
        for index, chunk in enumerate(chunks, start=1):
            threads = test_threads if len(chunk) > 1 else 1
            key = f"{label}{_chunk_key(group, index, len(chunks))}"
            units.append(Unit(key, (str(binary), "--exact", *chunk, "--ignored", f"--test-threads={threads}"),
                              *(resources or scene), crate, manifest_dir, chunk))
    return units


def require_rows_matched(rows: Sequence[red_ledger.RedEntry], units: Sequence[Unit]) -> None:
    """Refuses a row whose test no binary has: nothing would say that it still fails."""
    known = {(unit.crate, test) for unit in units for test in unit.tests}
    if lost := [f"{row.entry_id} ({row.test})" for row in rows if (row.crate, row.test) not in known]:
        raise RuntimeError(f"no test binary has the test of {counted(len(lost), 'OPEN row')}: {named(lost)}")


_LIBTEST_RESULT_RE = re.compile(r"^test\s+(\S+)\s+\.\.\.\s+(ok|FAILED)\s*$", re.MULTILINE)


def still_red_problem(log_path: Path, expected_tests: Sequence[str], passed: list[str] | None = None) -> str | None:
    """Verifies every OPEN RED test executed with `--ignored` reported `FAILED` (none went silent). Those that passed are added to
    `passed` if there is such a list, and are a problem if there is none."""
    text = log_path.read_text(errors="replace") if log_path.is_file() else ""
    results = {m.group(1): m.group(2) for m in _LIBTEST_RESULT_RE.finditer(text)}
    passing = [name for name in expected_tests if results.get(name) == "ok"]
    silent = [name for name in expected_tests if results.get(name) not in ("ok", "FAILED")]
    problems: list[str] = []
    if passed is not None:
        passed += passing
    elif passing:
        problems.append(f"OPEN RED test(s) passed unexpectedly (close in tools/red_ledger.tsv): {' '.join(passing)}")
    if silent:
        problems.append(f"OPEN RED test(s) reported no result: {' '.join(silent)}")
    return "; ".join(problems) or None


def _open_red_skips(all_tests: Sequence[str], crate: str, root: Path,
                    open_red: Sequence[red_ledger.RedEntry] | None = None) -> set[str]:
    entries = red_ledger.open_entries(root) if open_red is None else list(open_red)
    if not entries:
        return set()
    return {name for name in all_tests if red_ledger.open_red_matches_test(name, crate, entries)}


def browser_units(binary: Path, filters: Sequence[str] = (), *, cwd: Path = ROOT, env: Mapping[str, str] | None = None,
                  memory: str = gate_steps.BROWSER_SCENE_MEMORY, gpu_memory: str | None = gate_steps.BROWSER_SCENE_GPU_MEMORY,
                  manifest_dir: Path | None = None, root: Path = ROOT, stop_fds: Sequence[int] = (),
                  step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> list[Unit]:
    tests = list_tests(binary, required=gate_steps.IN_A_BROWSER, cwd=cwd, env=env,
                       stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds)
    skips = _open_red_skips(tests, gate_steps.END_TO_END, root)
    units = browser_units_from_list(binary, tests, filters, skip_tests=skips, memory=memory, gpu_memory=gpu_memory, manifest_dir=manifest_dir)
    if not units:
        detail = f" matched {', '.join(filters)}" if filters else ""
        raise RuntimeError(f"no {gate_steps.IN_A_BROWSER} scenarios{detail} found in {binary}")
    return units


def native_units(binary: Path, filters: Sequence[str] = (), *, cwd: Path = ROOT, env: Mapping[str, str] | None = None,
                 memory: str = gate_steps.NATIVE_SCENE_MEMORY, gpu_memory: str | None = gate_steps.NATIVE_SCENE_GPU_MEMORY,
                 test_threads: int = gate_steps.NATIVE_SCENARIO_THREADS, manifest_dir: Path | None = None,
                 root: Path = ROOT, stop_fds: Sequence[int] = (),
                 step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> list[Unit]:
    tests = list_tests(binary, required="", cwd=cwd, env=env,
                       stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds)
    skips = _open_red_skips(tests, gate_steps.END_TO_END, root)
    units = native_units_from_list(binary, tests, filters, skip_tests=skips, memory=memory, gpu_memory=gpu_memory,
                                   test_threads=test_threads, manifest_dir=manifest_dir)
    if not units:
        detail = f" matched {', '.join(filters)}" if filters else ""
        raise RuntimeError(f"no native scenarios{detail} found in {binary}")
    require_index_matches(tests, root, binary)
    return units


def require_index_matches(listed: Collection[str], root: Path, binary: Path) -> None:
    """Refuses scenarios that tools/scenario_index.py does not see as they are, for what it misses `pregate` and `--hero` never select.

    It reads the sources, so a test that a macro makes is unknown to it, and one that a `cfg` leaves out is not.
    """
    indexed = scenario_index.build_index(root).by_path.keys()
    wrong = [f"{counted(len(names), 'test')} only {where}: {named(sorted(names))}"
             for names, where in ((indexed - set(listed), "in the sources"), (set(listed) - indexed, "in the binary")) if names]
    if wrong:
        raise RuntimeError(f"tools/scenario_index.py does not match {binary.name}: {'; '.join(wrong)}")


def _verify_expected_targets(binaries: Sequence[TestBinary], expected_crates: Sequence[gate_scope.Crate]) -> None:
    """Verifies every expected lib, bin, and integration test target of `expected_crates` was emitted by Cargo."""
    have_lib = {tb.crate for tb in binaries if tb.target_kind == "lib"}
    have_named = {(tb.crate, tb.target_kind, tb.target_name) for tb in binaries}
    missing: list[str] = []
    for crate in expected_crates:
        if crate.has_library and crate.name not in have_lib:
            missing.append(f"{crate.name}/lib")
        for name in crate.bin_targets:
            if (crate.name, "bin", name) not in have_named:
                missing.append(f"{crate.name}/bin:{name}")
        for name in crate.test_targets:
            if name != gate_steps.SCENARIOS and (crate.name, "test", name) not in have_named:
                missing.append(f"{crate.name}/test:{name}")
    if missing:
        raise RuntimeError(f"missing compiled test target(s) in cargo output: {', '.join(sorted(missing))}")


MAX_EXACT_ARGS = 200


def _chunk_exact(names: Sequence[str], limit: int = MAX_EXACT_ARGS) -> list[tuple[str, ...]]:
    return [tuple(names[offset:offset + limit]) for offset in range(0, len(names), limit)]


def _whole_binary_argv(binary: Path, tests: Sequence[str], threads: Sequence[str] = ()) -> tuple[str, ...]:
    argv = [str(binary), "--include-ignored"]
    if any(gate_steps.IN_A_BROWSER in name for name in tests):
        argv += ["--skip", gate_steps.IN_A_BROWSER]
    if any(gate_steps.SOUND_COST in name for name in tests):
        argv += ["--skip", gate_steps.SOUND_COST]
    argv.extend(threads)
    return tuple(argv)


def _split_chunks_to_limit(chunks: Sequence[tuple[str, ...]], limit: int = MAX_EXACT_ARGS) -> list[tuple[str, ...]]:
    bounded: list[tuple[str, ...]] = []
    for chunk in chunks:
        bounded.extend(_chunk_exact(chunk, limit))
    return bounded


def crate_test_units(build_output: str, *, crates: Sequence[str] | None = None,
                     expected_crates: Sequence[gate_scope.Crate] | None = None,
                     filters: Sequence[str] = (), root: Path = ROOT, env: Mapping[str, str] | None = None,
                     memory: str | None = None, gpu_memory: object = _UNSET, stop_fds: Sequence[int] = (),
                     step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> list[Unit]:
    """Builds one `Unit` per compiled crate unit/integration test binary with runnable tests.

    Skips `--skip ::chromium::` and `--skip SOUND_COST` unless the binary's `--list` actually contains them.
    """
    allowed = set(crates) if crates is not None else ({c.name for c in expected_crates} if expected_crates is not None else None)
    binaries = parse_test_binaries(build_output, root=root, crates=allowed, exclude_targets=(gate_steps.SCENARIOS,))
    if expected_crates is not None:
        _verify_expected_targets(binaries, expected_crates)
    elif allowed is not None:
        if missing := sorted(allowed - {tb.crate for tb in binaries}):
            raise RuntimeError(f"no compiled test binaries found for {', '.join(missing)} in cargo output")
    elif not binaries:
        raise RuntimeError("no compiled test binaries found in cargo output")

    open_red = red_ledger.open_entries(root)
    units: list[Unit] = []
    for binary in binaries:
        if filters and not any(part in binary.key for part in filters):
            continue
        list_cwd = binary.manifest_dir if (binary.manifest_dir and binary.manifest_dir.is_dir()) else root
        tests = list_tests(binary.path, required="", cwd=list_cwd, env=env,
                           stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds)
        red_skips = _open_red_skips(tests, binary.crate, root, open_red)
        runnable = [name for name in tests if gate_steps.IN_A_BROWSER not in name and gate_steps.SOUND_COST not in name and name not in red_skips]
        if not runnable:
            continue
        default_mem, default_vram = gate_steps.crate_test_resources(binary.crate)
        unit_vram: str | None = default_vram if gpu_memory is _UNSET else gpu_memory  # type: ignore[assignment]
        unit_mem = default_mem if memory is None else memory
        if red_skips:
            chunks = _chunk_exact(runnable)
            for index, chunk in enumerate(chunks, start=1):
                key = binary.key if len(chunks) == 1 else f"{binary.key} {index}-of-{len(chunks)}"
                units.append(Unit(key, (str(binary.path), "--exact", *chunk, "--include-ignored"),
                                  unit_mem, unit_vram, binary.crate, binary.manifest_dir, chunk))
        else:
            units.append(Unit(binary.key, _whole_binary_argv(binary.path, tests),
                              unit_mem, unit_vram, binary.crate, binary.manifest_dir, tuple(runnable)))
    if filters and not units:
        raise RuntimeError(f"no crate test binaries matched {', '.join(filters)}")
    return units


def wanted_units(build_output: str, wanted: Sequence[gate_steps.Wanted], *, root: Path = ROOT, env: Mapping[str, str] | None = None,
                 stop_fds: Sequence[int] = (), step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> list[Unit]:
    """Builds one `Unit` per wanted module, per batched exact-test module, or per binary wanted whole. None starts a browser."""
    binaries = {binary.key: binary for binary in parse_test_binaries(build_output, root=root)}
    open_red = red_ledger.open_entries(root)
    units: list[Unit] = []
    for each in wanted:
        if (binary := binaries.get(each.binary)) is None:
            raise RuntimeError(f"no compiled {each.binary} in cargo output")
        list_cwd = binary.manifest_dir if (binary.manifest_dir and binary.manifest_dir.is_dir()) else root
        tests = list_tests(binary.path, cwd=list_cwd, env=env, stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds)
        red_skips = _open_red_skips(tests, binary.crate, root, open_red)
        is_scenarios = binary.target_name == gate_steps.SCENARIOS
        resources = (gate_steps.NATIVE_SCENE_MEMORY, gate_steps.NATIVE_SCENE_GPU_MEMORY) if is_scenarios else gate_steps.crate_test_resources(binary.crate)
        threads = (f"--test-threads={gate_steps.NATIVE_SCENARIO_THREADS}",) if is_scenarios else ()

        covered: set[str] = set()
        if each.modules or not each.tests:
            for module in each.modules or (None,):
                inside = [name for name in tests if module is None or module.holds(name)]
                if module is not None and not inside:
                    raise RuntimeError(f"{each.binary} has no test of its own in {module.path}")
                names = [name for name in inside if gate_steps.IN_A_BROWSER not in name and gate_steps.SOUND_COST not in name and name not in red_skips]
                if names:
                    covered.update(names)
                    base_key = f"{each.binary}{f' {module.path}' if module else ''}"
                    chunks = _split_chunks_to_limit(split_module_tests(names) if is_scenarios else [tuple(names)])
                    for index, chunk in enumerate(chunks, start=1):
                        key = base_key if len(chunks) == 1 else f"{base_key} {index}-of-{len(chunks)}"
                        units.append(Unit(key, (str(binary.path), "--exact", *chunk, "--include-ignored", *threads),
                                          *resources, binary.crate, binary.manifest_dir, chunk))

        if each.tests:
            require_listed(each.tests, tests, each.binary)
            remaining = [
                name for name in sorted(set(each.tests))
                if name not in covered and gate_steps.IN_A_BROWSER not in name and gate_steps.SOUND_COST not in name and name not in red_skips
            ]
            grouped: dict[tuple[str, bool], list[str]] = {}
            for name in remaining:
                grouped.setdefault(module_group(name), []).append(name)
            for (group_key, is_exact), batch in sorted(grouped.items()):
                chunks = _split_chunks_to_limit(split_module_tests(batch) if (is_scenarios and not is_exact) else [tuple(batch)])
                for index, chunk in enumerate(chunks, start=1):
                    unit_threads = (f"--test-threads={gate_steps.NATIVE_SCENARIO_THREADS if len(chunk) > 1 else 1}",) if is_scenarios else ()
                    label = chunk[0] if is_exact else _chunk_key(group_key, index, len(chunks))
                    units.append(Unit(f"{each.binary} {label}", (str(binary.path), "--exact", *chunk, "--include-ignored", *unit_threads),
                                      *resources, binary.crate, binary.manifest_dir, chunk))
    require_unique_units(units)
    return units


def require_unique_units(units: Sequence[Unit]) -> None:
    """Refuses repeated unit keys or colliding log filenames: pass caching and log files both depend on uniqueness."""
    seen_keys: set[str] = set()
    dup_keys: list[str] = []
    seen_logs: dict[str, str] = {}
    dup_logs: list[str] = []
    for unit in units:
        if unit.key in seen_keys:
            dup_keys.append(unit.key)
            continue
        seen_keys.add(unit.key)
        log_name = unit_log_name(unit.key)
        if (other := seen_logs.setdefault(log_name, unit.key)) != unit.key:
            dup_logs.append(f"{log_name} ({other} and {unit.key})")
    if dup_keys:
        raise RuntimeError(f"duplicate unit key(s): {named(sorted(set(dup_keys)))}")
    if dup_logs:
        raise RuntimeError(f"duplicate unit log name(s): {named(dup_logs)}")


def run_build_step(command: Sequence[str], log_path: Path, *, root: Path = ROOT, env: Mapping[str, str],
                   governor: Path | None = None, json_stdout: bool = False, stop_fds: Sequence[int] = (),
                   step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> tuple[str, float, str]:
    """Runs a build command once, separating stdout JSON from stderr diagnostics when `json_stdout=True`."""
    log_path.parent.mkdir(parents=True, exist_ok=True)
    wrapped = governed_command(command, governor=governor, memory=BUILD_MEMORY, gpu_memory="0", env=env)
    queue, began = Queue(log_path), time.monotonic()
    json_path = log_path.with_suffix(".json.log") if json_stdout else None
    with contextlib.ExitStack() as stack:
        err_log = stack.enter_context(open(log_path, "wb"))
        out_log = stack.enter_context(open(json_path, "wb")) if json_path is not None else err_log
        try:
            process = subprocess.Popen(
                wrapped, cwd=root, env=dict(env), stdin=subprocess.DEVNULL,
                stdout=out_log, stderr=err_log if json_path is not None else subprocess.STDOUT,
                start_new_session=True,
            )
        except OSError as error:
            raise RuntimeError(f"failed to start cargo build: {error}") from None
        status = wait_process(process, stop_fds, queue, step_seconds=step_seconds, stop_seconds=stop_seconds)
    seconds = time.monotonic() - began
    if status is None:
        raise RuntimeError("stopped" if is_stopped(stop_fds) else f"cargo build timed out after {step_seconds:g} s")
    if status != 0:
        tail = read_tail(log_path)
        raise RuntimeError(f"cargo build failed with exit status {status} (full output: {log_path}){f'\n{tail}' if tail else ''}")
    text = (json_path or log_path).read_text(errors="replace")
    return text, seconds, str(queue)


def run_units(units: Sequence[Unit], log_dir: Path, *, env: Mapping[str, str], cwd: Path = ROOT,
              governor: Path | None = None, mode: str = "browser", jobs: int | None = None,
              fail_fast: bool = True, stop_fds: Sequence[int] = (),
              is_passed: Callable[[Unit], bool] | None = None,
              verify_unit: Callable[[Unit], str | None] | None = None,
              check_status: Callable[[Unit, int, Path], str | None] | None = None,
              on_reuse_summary: Callable[[tuple[str, ...], int], None] | None = None,
              on_pass: Callable[[Unit, float, str, Path], None] | None = None,
              on_fail: Callable[[UnitFailure], None] | None = None,
              step_seconds: float = STEP_SECONDS, stop_seconds: float = STOP_SECONDS) -> RunResult:
    """Runs each `Unit` as its own OS process with bounded concurrency and process-group teardown.

    Any unexpected worker exception records a `UnitFailure`, stops siblings when `fail_fast=True`, and prevents
    partial/incomplete execution from ever appearing as a pass.
    """
    require_unique_units(units)
    log_dir.mkdir(parents=True, exist_ok=True)
    reused: list[str] = []
    pending: list[Unit] = []
    for unit in units:
        if is_passed is not None and is_passed(unit):
            reused.append(unit.key)
        else:
            pending.append(unit)
    if reused and on_reuse_summary is not None:
        on_reuse_summary(tuple(reused), len(units))
    if not pending:
        return RunResult((), tuple(reused), (), stopped=is_stopped(stop_fds))

    slots = default_jobs(mode, governor, env) if jobs is None else jobs
    worker_count = max(1, min(slots, len(pending)))
    local_stopped, local_stop = os.pipe()
    os.set_blocking(local_stop, False)
    all_stop_fds = (*stop_fds, local_stopped)
    work = iter(pending)
    lock = threading.Lock()
    ran: list[str] = []
    tests_ran = 0
    failures: list[UnitFailure] = []

    def trigger_local_stop() -> None:
        with contextlib.suppress(BlockingIOError):
            os.write(local_stop, b"\0")

    def record_failure(failed: UnitFailure) -> None:
        with lock:
            should_report = (not failures) if fail_fast else True
            failures.append(failed)
            if fail_fast:
                trigger_local_stop()
        if should_report and on_fail is not None:
            on_fail(failed)

    def worker() -> None:
        nonlocal tests_ran
        current_unit: Unit | None = None
        current_log: Path = log_dir
        began = time.monotonic()
        try:
            while True:
                if is_stopped(all_stop_fds):
                    return
                with lock:
                    if fail_fast and failures:
                        return
                    unit = next(work, None)
                if unit is None:
                    return
                current_unit = unit
                current_log = log_dir / unit_log_name(unit.key)
                began = time.monotonic()
                unit_cwd = unit.manifest_dir if (unit.manifest_dir and unit.manifest_dir.is_dir()) else cwd
                child_env = dict(env)
                extra_env: tuple[tuple[str, str], ...] = ()
                if unit.manifest_dir is not None:
                    child_env["CARGO_MANIFEST_DIR"] = str(unit.manifest_dir)
                    extra_env = (("CARGO_MANIFEST_DIR", str(unit.manifest_dir)),)
                command = governed_command(
                    unit.command, governor=governor, memory=unit.memory, gpu_memory=unit.gpu_memory,
                    env=child_env, extra_env=extra_env,
                )
                queue = Queue(current_log)
                problem: str | None = None
                try:
                    with open(current_log, "wb") as log:
                        process = subprocess.Popen(
                            command, cwd=unit_cwd, env=child_env, stdin=subprocess.DEVNULL,
                            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
                        )
                        status = wait_process(process, all_stop_fds, queue, step_seconds=step_seconds, stop_seconds=stop_seconds)
                except OSError as error:
                    problem = str(error)
                    status = -1
                seconds = time.monotonic() - began
                if problem is None:
                    if status is None:
                        if is_stopped(all_stop_fds):
                            return
                        problem = f"no end after {step_seconds:g} s"
                    elif check_status is not None:
                        problem = check_status(unit, status, current_log)
                    elif status != 0:
                        problem = f"exit status {status}"
                    else:
                        problem = shortfall(unit, current_log)
                    if problem is None and verify_unit is not None:
                        problem = verify_unit(unit)
                if problem is not None:
                    record_failure(UnitFailure(unit.key, seconds, problem, current_log))
                    if fail_fast:
                        return
                    continue
                if on_pass is not None:
                    on_pass(unit, seconds, str(queue), current_log)
                with lock:
                    ran.append(unit.key)
                    tests_ran += len(unit.tests)
        except BaseException as error:
            name = current_unit.key if current_unit is not None else "<worker>"
            record_failure(UnitFailure(name, time.monotonic() - began, f"runner error: {error!r}", current_log))

    try:
        threads = [threading.Thread(target=worker) for _ in range(worker_count)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
    finally:
        os.close(local_stopped)
        os.close(local_stop)

    stopped = is_stopped(stop_fds)
    if not failures and not stopped and len(ran) + len(reused) != len(units):
        failures.append(UnitFailure("<incomplete>", 0.0, f"incomplete run: {len(ran) + len(reused)} of {len(units)} units accounted for", log_dir))
    return RunResult(tuple(ran), tuple(reused), tuple(failures), stopped, tests_ran)


# --- standalone CLI ----------------------------------------------------------------------------------------------------------


def positive_int(raw: str) -> int:
    try:
        value = int(raw)
    except ValueError:
        raise argparse.ArgumentTypeError(f"invalid integer: {raw!r}") from None
    if value < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return value


def _has_scenario_selectors(options: argparse.Namespace) -> bool:
    return bool(options.showcase or options.heroes or options.kinds or options.areas)


def parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="tools/run_scenarios.py",
        description="Build test binaries once and run each scenario module, browser test, or crate test binary in its own process and heavy.py lease.",
    )
    parser.add_argument("--mode", choices=MODES, default=None,
                        help="browser: per-test ::chromium:: scenarios; native: per-module native scenarios; "
                             "all: native modules then browser scenes (default without selectors); tests: per-binary crate tests")
    parser.add_argument("filters", nargs="*", metavar="FILTER", help="run only units/tests matching any of these substrings")
    parser.add_argument("--filter", action="append", default=[], dest="extra_filters", metavar="PATTERN",
                        help="additional substring filter (may be repeated)")
    parser.add_argument("--showcase", action="store_true", help="select the curated showcase scenarios from tools/scenario_showcase.tsv")
    parser.add_argument("--hero", action="append", default=[], dest="heroes", metavar="HERO",
                        help="select scenarios involving the named hero (repeatable)")
    parser.add_argument("--kind", action="append", default=[], dest="kinds", metavar="KIND",
                        help="select scenarios involving the named entity kind (repeatable)")
    parser.add_argument("--area", action="append", default=[], dest="areas", metavar="AREA",
                        help="select scenarios in the named functional area (repeatable)")
    parser.add_argument("--red-open", action="store_true",
                        help="run only the tests of OPEN rows in tools/red_ledger.tsv, of every crate unless --mode names a part, and verify each still fails")
    parser.add_argument("--write-closable", type=Path, default=None, metavar="FILE",
                        help="with --red-open: write the ids of the rows whose tests pass by now, for `tools/red_ledger.py unignore --ids-file`, "
                             "instead of failing on the first")
    parser.add_argument("--list-selection", action="store_true",
                        help="print the resolved exact test list and summary count without building or running")
    parser.add_argument("-j", "--jobs", type=positive_int, default=None,
                        help="max concurrent child processes (defaults: 2/2 browser, 6/3 native, 6/4 tests)")
    parser.add_argument("--dry-run", action="store_true", help="print what would run without running any build or test")
    parser.add_argument("--bin", dest="binary", type=Path, default=None, metavar="PATH",
                        help="use an already-built `scenarios` test binary (skip cargo builds; for browser/native/all)")
    parser.add_argument("--no-build", action="store_true", help="skip building the wasm32 capture page for browser scenes")
    parser.add_argument("--no-fail-fast", action="store_true", help="continue running remaining units after a failure and report all failures")
    parser.add_argument("--no-heavy", action="store_true", help="do not wrap child processes in heavy.py")
    parser.add_argument("--mem", default=None, help="override per-unit cold-start --mem passed to heavy.py")
    parser.add_argument("--vram", default=None, help="override per-unit --vram passed to heavy.py ('none' omits --vram)")
    parser.add_argument("-p", "--package", action="append", default=[], dest="packages", metavar="CRATE",
                        help="package(s) passed to cargo (default: --workspace)")
    parser.add_argument("--workspace", action="store_true", help="build across the whole workspace (default when no -p is given)")
    parser.add_argument("--log-dir", type=Path, default=None, metavar="DIR",
                        help="directory for per-unit logs (default: <target>/gate/run-scenarios)")
    options = parser.parse_args(argv)
    has_sel = _has_scenario_selectors(options)
    options.red_parts = RED_PARTS[options.mode]
    if options.mode is None:
        options.mode = "native" if has_sel else "all"
    if options.binary is not None and options.mode == "tests":
        parser.error("argument --bin: not allowed with --mode tests")
    if has_sel and options.mode == "tests":
        parser.error("arguments --showcase/--hero/--kind/--area: not allowed with --mode tests")
    if options.write_closable is not None and not options.red_open:
        parser.error("argument --write-closable: only with --red-open")
    if has_sel and options.red_open:
        parser.error("argument --red-open: cannot be combined with --showcase/--hero/--kind/--area")
    return options


def standalone_environment(governor: Path | None) -> dict[str, str]:
    """Environment for direct CLI runs: preserves developer capture variables while setting glibc trim thresholds and shader cache."""
    env = dict(os.environ)
    if env.get("CARGO_TARGET_DIR"):
        env["CARGO_TARGET_DIR"] = str(gate_steps.target_directory(ROOT))
    if governor is not None:
        env["HEAVY"] = str(governor)
    for name, value in gate_machine.shader_cache_environment(ROOT).items():
        env.setdefault(name, value)
    return env | gate_steps.FREED_IS_GIVEN_BACK


def _vram_override(raw: str | None) -> object:
    return _UNSET if raw is None else (None if raw.strip().lower() == "none" else raw)


def _with_overrides(units: Sequence[Unit], options: argparse.Namespace) -> list[Unit]:
    vram = _vram_override(options.vram)
    return [replace(unit, memory=options.mem or unit.memory, gpu_memory=unit.gpu_memory if vram is _UNSET else vram) for unit in units]  # type: ignore[arg-type]


def _packages(options: argparse.Namespace) -> tuple[str, ...]:
    """The crates that are named, or none for all."""
    return () if options.workspace else tuple(dict.fromkeys(options.packages))


def _package_args(packages: Sequence[str]) -> tuple[str, ...]:
    return tuple(word for name in packages for word in ("-p", name)) or ("--workspace",)


def _tests_mode_plan(packages: Sequence[str]) -> tuple[tuple[str, ...], tuple[gate_scope.Crate, ...]]:
    """What builds the tests of these crates, and those of them that have any."""
    by_name = {crate.name: crate for crate in gate_scope.workspace(ROOT)}
    if missing := [name for name in packages if name not in by_name]:
        raise Refusal(2, f"run-scenarios: unknown workspace package(s): {', '.join(missing)}")
    chosen = [by_name[name] for name in packages or by_name]
    tested = tuple(crate for crate in chosen if gate_steps.test_targets([crate]))
    if not tested:
        raise Refusal(2, "run-scenarios: selected package(s) have no non-scenario test targets")
    return gate_steps.tests_build_command(_package_args(packages), gate_steps.test_targets(list(tested))), tested


def resolve_exact_selection(options: argparse.Namespace, filters: Sequence[str] = (), *, root: Path = ROOT) -> list[str] | None:
    """Resolves `--showcase`/`--hero`/`--kind`/`--area` selectors via static `scenario_index`."""
    if not _has_scenario_selectors(options):
        return None
    index = scenario_index.build_index(root)
    include_browser = options.mode in ("browser", "all")
    table = root / "tools/scenario_showcase.tsv"
    if options.showcase and (stale := scenario_index.showcase_errors(index, scenario_index.load_showcase(table), table)):
        raise Refusal(2, "\n".join(f"run-scenarios: {error}" for error in stale))
    try:
        tests = index.select(
            showcase=options.showcase,
            heroes=scenario_index.split_csv(options.heroes),
            kinds=scenario_index.split_csv(options.kinds),
            areas=scenario_index.split_csv(options.areas),
            include_browser=include_browser,
        )
    except ValueError as error:
        raise Refusal(2, f"run-scenarios: {error}") from None
    paths = [t.test_path for t in tests if options.mode != "browser" or t.is_browser]
    if filters:
        paths = [p for p in paths if any(part in p for part in filters)]
    return paths


def _list_selection(options: argparse.Namespace, filters: Sequence[str], *, root: Path = ROOT) -> int:
    if options.red_open:
        rows = red_rows(options.red_parts, filters, root=root)
        for row in rows:
            print(f"{row.entry_id}\t{row.area}\t{row.path}:{row.line}\t{row.test}")
        print(f"selection: {counted(len(rows), 'OPEN red ledger test')}")
        return 0
    if options.mode == "tests":
        _, tested = _tests_mode_plan(_packages(options))
        for crate in tested:
            print(crate.name)
        print(f"selection: {len(tested)} crate{'' if len(tested) == 1 else 's'}")
        return 0
    exact = resolve_exact_selection(options, filters, root=root)
    if exact is None:
        index = scenario_index.build_index(root)
        include_browser = options.mode in ("browser", "all")
        tests = index.select(include_browser=include_browser)
        exact = [t.test_path for t in tests if options.mode != "browser" or t.is_browser]
        if filters:
            exact = [p for p in exact if any(part in p for part in filters)]
    modules = {module_group(p)[0] for p in exact}
    for path in exact:
        print(path)
    print(f"selection: {len(exact)} scenario{'' if len(exact) == 1 else 's'} across {len(modules)} module{'' if len(modules) == 1 else 's'} (mode={options.mode})")
    return 0


def _scenario_units_for_mode(mode: str, binary: Path, all_tests: Sequence[str], filters: Sequence[str],
                             options: argparse.Namespace, manifest_dir: Path | None,
                             *, exact_tests: Collection[str] | None = None,
                             root: Path = ROOT) -> tuple[list[Unit], list[Unit]]:
    vram_override = _vram_override(options.vram)
    skips = _open_red_skips(all_tests, gate_steps.END_TO_END, root)
    native: list[Unit] = []
    browser: list[Unit] = []
    if mode in ("native", "all"):
        vram = gate_steps.NATIVE_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
        native = native_units_from_list(binary, all_tests, filters, exact_tests=exact_tests, skip_tests=skips,
                                        memory=options.mem or gate_steps.NATIVE_SCENE_MEMORY,
                                        gpu_memory=vram, manifest_dir=manifest_dir)  # type: ignore[arg-type]
    if mode in ("browser", "all"):
        vram = gate_steps.BROWSER_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
        browser = browser_units_from_list(binary, all_tests, filters, exact_tests=exact_tests, skip_tests=skips,
                                          memory=options.mem or gate_steps.BROWSER_SCENE_MEMORY,
                                          gpu_memory=vram, manifest_dir=manifest_dir)  # type: ignore[arg-type]
    return native, browser


def _print_units(units: Sequence[Unit], governor: Path | None, env: Mapping[str, str]) -> None:
    for unit in units:
        extra = (("CARGO_MANIFEST_DIR", str(unit.manifest_dir)),) if unit.manifest_dir else ()
        print(f"  would   {unit.key}: {shlex.join(governed_command(unit.command, governor=governor, memory=unit.memory, gpu_memory=unit.gpu_memory, env=env, extra_env=extra))}")


def _dry_run_red(options: argparse.Namespace, filters: Sequence[str], governor: Path | None, env: Mapping[str, str]) -> int:
    rows = red_rows(options.red_parts, filters)
    print(f"red-open:    {counted(len(rows), 'OPEN row')} in tools/red_ledger.tsv")
    scenes = [row for row in rows if row.crate == gate_steps.END_TO_END]
    crates = sorted({row.crate for row in rows} - {gate_steps.END_TO_END})
    builds = [gate_steps.scenarios_build_command(_package_args(_packages(options)))] if scenes and options.binary is None else []
    builds += [_tests_mode_plan(crates)[0]] if crates else []
    for build in builds:
        print(f"would build: {shlex.join(governed_command(build, governor=governor, memory=BUILD_MEMORY, gpu_memory='0', env=env))}")
    for row in rows:
        print(f"would run:   {row.entry_id} {row.crate} {row.test}")
    if scenes and options.binary is not None:
        binary = options.binary.absolute()
        units = red_open_units_from_list(binary, list_tests(binary, cwd=ROOT, env=env), scenes, manifest_dir=default_scenarios_manifest_dir(ROOT))
        require_rows_matched(scenes, units)
        _print_units(_with_overrides(units, options), governor, env)
        print(f"run-scenarios: dry run of {counted(len(units), 'red-open unit')}")
    return 0


def _dry_run(options: argparse.Namespace, filters: Sequence[str], governor: Path | None, env: Mapping[str, str]) -> int:
    if options.red_open:
        return _dry_run_red(options, filters, governor, env)
    vram_override = _vram_override(options.vram)
    packages = _package_args(_packages(options))
    if options.mode == "tests":
        command, tested = _tests_mode_plan(_packages(options))
        build = governed_command(command, governor=governor, memory=BUILD_MEMORY, gpu_memory="0", env=env)
        jobs = default_jobs("tests", governor, env) if options.jobs is None else options.jobs
        print(f"would build: {shlex.join(build)}")
        print(f"would run:   per-binary tests for {', '.join(c.name for c in tested)}"
              f"{f' (filtered by: {', '.join(filters)})' if filters else ''} (jobs={jobs})")
        return 0

    exact = resolve_exact_selection(options, filters, root=ROOT)
    binary = options.binary.absolute() if options.binary is not None else None
    manifest_dir = default_scenarios_manifest_dir(ROOT)
    if binary is None:
        print(f"would build: {shlex.join(governed_command(gate_steps.scenarios_build_command(packages), governor=governor, memory=BUILD_MEMORY, gpu_memory='0', env=env))}")
        if options.mode in ("browser", "all") and not options.no_build:
            print(f"would build (capture): {shlex.join(governed_command(gate_steps.capture_build_command(), governor=governor, memory=BUILD_MEMORY, gpu_memory='0', env=env))}")
        if exact is not None:
            modules = {module_group(p)[0] for p in exact}
            print(f"selection:   {len(exact)} scenario{'' if len(exact) == 1 else 's'} across {len(modules)} module batch{'' if len(modules) == 1 else 'es'}")
        for mode, sample_args, def_mem, def_vram in (
            ("native", ("<scenarios_bin>", "scenarios::<module>::", "--include-ignored",
                        f"--test-threads={gate_steps.NATIVE_SCENARIO_THREADS}"),
             gate_steps.NATIVE_SCENE_MEMORY, gate_steps.NATIVE_SCENE_GPU_MEMORY),
            ("browser", ("<scenarios_bin>", "--exact", "<test_name>", "--test-threads=1", "--include-ignored"),
             gate_steps.BROWSER_SCENE_MEMORY, gate_steps.BROWSER_SCENE_GPU_MEMORY),
        ):
            if options.mode in (mode, "all"):
                vram = def_vram if vram_override is _UNSET else vram_override
                jobs = default_jobs(mode, governor, env) if options.jobs is None else options.jobs
                tpl = governed_command(sample_args, governor=governor, memory=options.mem or def_mem, gpu_memory=vram, env=env)  # type: ignore[arg-type]
                print(f"would run ({mode}):  {shlex.join(tpl)} (jobs={jobs})")
        if filters:
            print(f"filters:     {', '.join(filters)}")
        return 0

    all_tests = list_tests(binary, required=gate_steps.IN_A_BROWSER if options.mode == "browser" else "", cwd=ROOT, env=env)
    native, browser = _scenario_units_for_mode(options.mode, binary, all_tests, filters, options, manifest_dir, exact_tests=exact)
    shown = 0
    for label, unit_list in (("native", native), ("browser", browser)):
        if unit_list:
            jobs = default_jobs(label, governor, env) if options.jobs is None else options.jobs
            _print_units(unit_list, governor, env)
            print(f"run-scenarios: dry run of {len(unit_list)} {label} unit{'' if len(unit_list) == 1 else 's'} (jobs={jobs})")
            shown += len(unit_list)
    if shown == 0:
        raise RuntimeError(f"no {options.mode} scenarios matched in {binary}")
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    options = parse_args(sys.argv[1:] if argv is None else argv)
    filters = [*options.filters, *options.extra_filters]

    if options.list_selection:
        try:
            return _list_selection(options, filters, root=ROOT)
        except (Refusal, RuntimeError) as error:
            print(error if isinstance(error, Refusal) else f"run-scenarios: {error}", file=sys.stderr)
            return error.status if isinstance(error, Refusal) else 1

    try:
        governor = None if options.no_heavy else gate_machine.governor()
    except Refusal as refusal:
        print(refusal, file=sys.stderr)
        return refusal.status
    env = standalone_environment(governor)

    if options.dry_run:
        try:
            return _dry_run(options, filters, governor, env)
        except (Refusal, RuntimeError) as error:
            print(error if isinstance(error, Refusal) else f"run-scenarios: {error}", file=sys.stderr)
            return error.status if isinstance(error, Refusal) else 1

    log_dir = (options.log_dir.absolute() if options.log_dir is not None
               else gate_steps.target_directory(ROOT) / "gate/run-scenarios")
    log_dir.mkdir(parents=True, exist_ok=True)
    if cache := env.get("__GL_SHADER_DISK_CACHE_PATH"):
        Path(cache).mkdir(parents=True, exist_ok=True)
    stopped_fd, stop_fd = os.pipe()
    os.set_blocking(stop_fd, False)
    signalled: int | None = None

    def on_signal(number: int, _frame: object = None) -> None:
        nonlocal signalled
        signalled = signalled or number
        with contextlib.suppress(BlockingIOError):
            os.write(stop_fd, b"\0")

    def check_signal() -> None:
        if signalled is not None:
            raise _Interrupted

    earlier = {number: signal.signal(number, on_signal) for number in (signal.SIGINT, signal.SIGTERM)}
    began = time.monotonic()
    print_lock = threading.Lock()
    fail_fast = not options.no_fail_fast and options.write_closable is None  # a harvest is of all rows

    def on_pass(unit: Unit, seconds: float, waited: str, _log: Path) -> None:
        with print_lock:
            print(f"  ok      {unit.key} {seconds:.1f} s{waited}", flush=True)

    def on_fail(failed: UnitFailure) -> None:
        with print_lock:
            if tail := read_tail(failed.log):
                print(tail, flush=True)
            print(f"  FAIL    {failed.unit} after {failed.seconds:.1f} s ({failed.problem}; full output: {failed.log})", flush=True)

    def run_phase(label: str, units: Sequence[Unit], phase_env: Mapping[str, str], phase_dir: Path,
                  *, check_status: Callable[[Unit, int, Path], str | None] | None = None) -> None:
        nonlocal total_ran, total_tests
        if not units or (all_failures and fail_fast):
            return
        jobs = default_jobs(label, governor, phase_env) if options.jobs is None else options.jobs
        print(f"run-scenarios: running {counted(len(units), f'{label} unit')} with {counted(sum(len(unit.tests) for unit in units), 'test')} (jobs={jobs})", flush=True)
        res = run_units(units, phase_dir, env=phase_env, cwd=ROOT, governor=governor, mode=label, jobs=jobs,
                        fail_fast=fail_fast, stop_fds=(stopped_fd,), check_status=check_status, on_pass=on_pass, on_fail=on_fail)
        check_signal()
        total_ran += len(res.ran)
        total_tests += res.tests
        all_failures.extend(res.failures)

    def build_once(name: str, cmd: Sequence[str], *, json_stdout: bool = False) -> str:
        try:
            text, secs, queue_note = run_build_step(cmd, log_dir / f"{name}.log", root=ROOT, env=env,
                                                    governor=governor, json_stdout=json_stdout, stop_fds=(stopped_fd,))
        except RuntimeError:
            check_signal()
            raise
        print(f"  ok      {name} {secs:.1f} s{queue_note}", flush=True)
        return text

    def scenarios_binary() -> tuple[Path, Path | None]:
        """The binary of the scenarios, built unless one is given, and the directory of its manifest."""
        manifest_dir = default_scenarios_manifest_dir(ROOT)
        if options.binary is None:
            command = gate_steps.scenarios_build_command(_package_args(_packages(options)))
            artifact = parse_scenarios_artifact(build_once("scenarios-build", command, json_stdout=True), root=ROOT)
            return artifact.path, artifact.manifest_dir or manifest_dir
        if not options.binary.is_file():
            raise Refusal(2, f"run-scenarios: binary not found: {options.binary.absolute()}")
        return options.binary.absolute(), manifest_dir

    def prepare_browser() -> None:
        if options.binary is None and not options.no_build:
            build_once("capture-build", gate_steps.capture_build_command())
        if bindgen_error := ensure_capture_pkg(ROOT, env, stop_fds=(stopped_fd,)):
            check_signal()
            raise RuntimeError(bindgen_error)

    def listed(binary: Path, manifest_dir: Path | None, required: str = "") -> list[str]:
        tests = list_tests(binary, required=required, cwd=manifest_dir or ROOT, env=env, stop_fds=(stopped_fd,))
        check_signal()
        return tests

    def red_units(rows: Sequence[red_ledger.RedEntry]) -> list[Unit]:
        """Builds what holds the tests of these rows, and refuses a row whose test is nowhere in it."""
        units: list[Unit] = []
        if scenes := [row for row in rows if row.crate == gate_steps.END_TO_END]:
            binary, manifest_dir = scenarios_binary()
            units += red_open_units_from_list(binary, listed(binary, manifest_dir), scenes, manifest_dir=manifest_dir)
        if crates := sorted({row.crate for row in rows} - {gate_steps.END_TO_END}):
            command, tested = _tests_mode_plan(crates)
            binaries = parse_test_binaries(build_once("tests-build", command, json_stdout=True), crates=set(crates), exclude_targets=(gate_steps.SCENARIOS,))
            _verify_expected_targets(binaries, tested)
            for each in binaries:
                units += red_open_units_from_list(each.path, listed(each.path, each.manifest_dir), rows, crate=each.crate, label=f"{each.key} ",
                                                  resources=gate_steps.crate_test_resources(each.crate), manifest_dir=each.manifest_dir)
        require_rows_matched(rows, units)
        return _with_overrides(units, options)

    all_failures: list[UnitFailure] = []
    total_ran = total_tests = 0
    try:
        if options.red_open:
            if options.write_closable is not None:
                options.write_closable.parent.mkdir(parents=True, exist_ok=True)
                options.write_closable.write_text("", encoding="utf-8")
            rows = red_rows(options.red_parts, filters)
            if not rows:
                print("run-scenarios: no OPEN red ledger tests")
                return 0

            passed: dict[str, set[str]] = {}
            passed_lock = threading.Lock()

            def verify_red(unit: Unit, _status: int, log_path: Path) -> str | None:
                if options.write_closable is None:
                    return still_red_problem(log_path, unit.tests)
                unit_passed: list[str] = []
                problem = still_red_problem(log_path, unit.tests, unit_passed)
                if unit_passed:
                    with passed_lock:
                        passed.setdefault(unit.crate, set()).update(unit_passed)
                return problem

            units = red_units(rows)
            scenes = [unit for unit in units if unit.crate == gate_steps.END_TO_END]
            in_a_browser = [unit for unit in scenes if gate_steps.IN_A_BROWSER in unit.key]
            for label, part in (("native", [unit for unit in scenes if unit not in in_a_browser]), ("tests", [unit for unit in units if unit not in scenes])):
                run_phase(label, part, env | gate_steps.NO_BROWSER, log_dir / "red-open", check_status=verify_red)
            if in_a_browser and (not all_failures or not fail_fast):
                prepare_browser()
                run_phase("browser", in_a_browser, env, log_dir / "red-open", check_status=verify_red)
            if options.write_closable is not None:
                closable = [row.entry_id for row in rows if row.test in passed.get(row.crate, ())]
                options.write_closable.parent.mkdir(parents=True, exist_ok=True)
                options.write_closable.write_text("".join(f"{entry_id}\n" for entry_id in closable), encoding="utf-8")
                print(f"run-scenarios: {len(closable)} of {counted(len(rows), 'OPEN row')} pass, told in {options.write_closable}", flush=True)
        elif options.mode == "tests":
            command, tested = _tests_mode_plan(_packages(options))
            build_out = build_once("tests-build", command, json_stdout=True)
            test_env = env | gate_steps.NO_BROWSER
            units = crate_test_units(build_out, expected_crates=tested, filters=filters, root=ROOT, env=test_env,
                                     memory=options.mem, gpu_memory=_vram_override(options.vram), stop_fds=(stopped_fd,))
            check_signal()
            run_phase("tests", units, test_env, log_dir / "tests")
        else:
            exact = resolve_exact_selection(options, filters, root=ROOT)
            if exact is not None and not exact:
                raise RuntimeError("no scenarios matched the requested selector(s)")
            binary, manifest_dir = scenarios_binary()
            all_tests = listed(binary, manifest_dir, gate_steps.IN_A_BROWSER if options.mode == "browser" else "")
            native, browser = _scenario_units_for_mode(options.mode, binary, all_tests, filters, options, manifest_dir, exact_tests=exact)
            if not native and not browser:
                what = f" matched {', '.join(filters)}" if filters else ""
                raise RuntimeError(f"no {options.mode} scenarios{what} in {binary}")
            run_phase("native", native, env | gate_steps.NO_BROWSER, log_dir / "native")
            if browser and (not all_failures or not fail_fast):
                prepare_browser()
                run_phase("browser", browser, env, log_dir / "browser")

        elapsed = time.monotonic() - began
        if all_failures:
            names = ", ".join(f.unit for f in all_failures)
            print(f"run-scenarios: {len(all_failures)} failed ({names}), {total_ran} passed ({counted(total_tests, 'test')}) in {elapsed:.1f} s", flush=True)
            return 1
        told = "passed" if not options.red_open else "still red as the ledger says" if options.write_closable is None else "ran for the ledger"
        print(f"run-scenarios: {counted(total_tests, 'test')} in {counted(total_ran, 'unit')} {told} in {elapsed:.1f} s", flush=True)
        return 0
    except _Interrupted:
        assert signalled is not None
        print(f"run-scenarios: interrupted by {signal.Signals(signalled).name}", file=sys.stderr)
        return 128 + signalled
    except Refusal as refusal:
        print(refusal, file=sys.stderr)
        return refusal.status
    except RuntimeError as error:
        if signalled is not None:
            print(f"run-scenarios: interrupted by {signal.Signals(signalled).name}", file=sys.stderr)
            return 128 + signalled
        print(f"run-scenarios: {error}", file=sys.stderr)
        return 1
    finally:
        for number, handler in earlier.items():
            signal.signal(number, handler)
        os.close(stopped_fd)
        os.close(stop_fd)


if __name__ == "__main__":
    sys.exit(main())
