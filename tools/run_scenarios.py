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
from collections.abc import Callable, Mapping, Sequence
import contextlib
from dataclasses import dataclass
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

MODES = ("browser", "native", "all", "tests")
BUILD_MEMORY = "4G"
# (governed_slots, ungoverned_or_nested_slots)
DEFAULT_JOBS: dict[str, tuple[int, int]] = {
    "browser": (4, 2),
    "native": (6, 3),
    "tests": (6, 4),
}
LIB_KINDS = frozenset({"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"})
SHOWN_LINES = 40
STOP_SECONDS = 10
STEP_SECONDS = 3 * 3600  # a hang guard
QUEUE_SECONDS = 0.25  # how often a process waiting for the governor is polled
_UNSET = object()


@dataclass(frozen=True)
class TestBinary:
    """One compiled Rust test executable emitted by `cargo test --no-run --message-format=json*`."""

    crate: str
    target_kind: str  # "lib", "bin", or "test"
    target_name: str
    path: Path

    @property
    def key(self) -> str:
        return f"{self.crate}/{self.target_kind}:{self.target_name}"


@dataclass(frozen=True)
class Unit:
    """One child test process with its own pass-cache key, log name, and resource-governor priors."""

    key: str
    command: tuple[str, ...]
    memory: str
    gpu_memory: str | None = None
    crate: str = ""


@dataclass(frozen=True)
class UnitFailure:
    unit: str
    seconds: float
    problem: str
    log: Path


@dataclass(frozen=True)
class RunResult:
    total: int
    ran: tuple[str, ...]
    reused: tuple[str, ...]
    failure: UnitFailure | None = None
    stopped: bool = False


def use_governor(governor: Path | None, env: Mapping[str, str] | None = None) -> bool:
    """Whether an individual child command should wrap itself in `heavy.py`."""
    active = os.environ.get("HEAVY_ACTIVE") if env is None else env.get("HEAVY_ACTIVE")
    return governor is not None and active != "1"


def default_jobs(mode: str, governor: Path | None, env: Mapping[str, str] | None = None) -> int:
    """Bounded worker concurrency: higher when `heavy.py` governs real headroom, conservative otherwise."""
    governed_slots, capped_slots = DEFAULT_JOBS.get(mode, DEFAULT_JOBS["browser"])
    return governed_slots if use_governor(governor, env) else capped_slots


def governed_command(
    command: Sequence[str],
    *,
    governor: Path | None = None,
    memory: str = BUILD_MEMORY,
    gpu_memory: str | None = "0",
    env: Mapping[str, str] | None = None,
) -> list[str]:
    """Wraps `command` in `heavy.py` when the governor is available and not already active.

    Passing `gpu_memory=None` omits `--vram` so the governor uses its family cold prior on run #1
    and exact measured peak VRAM on subsequent runs.
    """
    words = [*command]
    if not use_governor(governor, env):
        return words
    vram = ["--vram", gpu_memory] if gpu_memory is not None else []
    # `env -v` emits on stderr once the governor admits the job, marking the end of queue wait; the governor looks past it.
    return [str(governor), "--mem", memory, *vram, "--", "env", "-v", *words]


def scenarios_build_command(packages: Sequence[str] = ("--workspace",)) -> tuple[str, ...]:
    """Cargo command that compiles `scenarios` once with the same feature unification as `tools/gate`."""
    return (
        "cargo", "test", "--locked", "--no-fail-fast", *packages,
        "--all-features", "--profile", "test-release", "--quiet",
        "--test", gate_steps.SCENARIOS, "--no-run", "--message-format=json-render-diagnostics",
    )


def tests_build_command(packages: Sequence[str], targets: Sequence[str]) -> tuple[str, ...]:
    """Cargo command that compiles crate unit/integration test binaries once with unified features."""
    return (
        "cargo", "test", "--locked", "--no-fail-fast", *packages,
        "--all-features", "--profile", "test-release", "--quiet",
        *targets, "--no-run", "--message-format=json-render-diagnostics",
    )


def _crate_name(message: Mapping[str, object]) -> str:
    package_id = message.get("package_id")
    if isinstance(package_id, str) and "#" in package_id:
        after = package_id.rsplit("#", 1)[1]
        if "@" in after:
            name = after.split("@", 1)[0]
            if name:
                return name
    manifest = message.get("manifest_path")
    if isinstance(manifest, str) and manifest:
        return Path(manifest).parent.name
    target = message.get("target")
    if isinstance(target, dict) and isinstance(target.get("name"), str):
        return target["name"]
    return ""


def _target_kind(kinds: Sequence[str]) -> str | None:
    kind_set = set(kinds)
    if "test" in kind_set:
        return "test"
    if "bin" in kind_set:
        return "bin"
    if kind_set & LIB_KINDS:
        return "lib"
    return None


def parse_test_binaries(
    output: str,
    *,
    root: Path = ROOT,
    crates: set[str] | None = None,
    exclude_targets: Sequence[str] = (),
) -> list[TestBinary]:
    """Extracts compiled test-harness executables (`profile.test == true`) from Cargo JSON messages."""
    excluded = set(exclude_targets)
    found: dict[tuple[str, str, str], TestBinary] = {}
    for line in output.splitlines():
        text = line.strip()
        if not text.startswith("{"):
            continue
        try:
            message = json.loads(text)
        except json.JSONDecodeError:
            continue
        if message.get("reason") != "compiler-artifact":
            continue
        profile = message.get("profile")
        if not isinstance(profile, dict) or profile.get("test") is not True:
            continue
        executable = message.get("executable")
        target = message.get("target")
        if not isinstance(executable, str) or not executable or not isinstance(target, dict):
            continue
        kinds = target.get("kind")
        target_name = target.get("name")
        if not isinstance(kinds, list) or not isinstance(target_name, str) or not target_name:
            continue
        kind = _target_kind(kinds)
        if kind is None or target_name in excluded:
            continue
        crate = _crate_name(message)
        if crates is not None and crate not in crates:
            continue
        path = Path(executable)
        binary = TestBinary(crate, kind, target_name, path if path.is_absolute() else (root / path))
        found[(crate, kind, target_name)] = binary
    return [found[key] for key in sorted(found)]


def parse_scenarios_binary(
    output: str,
    *,
    target_name: str = gate_steps.SCENARIOS,
    package: str = gate_steps.END_TO_END,
    root: Path = ROOT,
) -> Path:
    """Extracts the compiled `scenarios` test executable path from Cargo JSON messages."""
    binaries = parse_test_binaries(output, root=root, crates={package} if package else None)
    matches = [tb.path for tb in binaries if tb.target_kind == "test" and tb.target_name == target_name]
    if not matches:
        raise RuntimeError(f"no compiled `{target_name}` test binary in cargo output")
    return matches[-1]


def parse_test_list(output: str, *, required: str = "") -> list[str]:
    """Parses `libtest --list` output into a deterministically sorted list of matching test names."""
    found: list[str] = []
    for line in output.splitlines():
        if not line.endswith(": test"):
            continue
        name = line.removesuffix(": test").strip()
        if name and (not required or required in name):
            found.append(name)
    return sorted(set(found))


def unit_log_name(unit_key: str) -> str:
    """Collision-free log filename for one scenario/test unit key."""
    normalized = unit_key.replace("::", ".").replace("/", ".").replace(":", ".")
    safe = re.sub(r"[^A-Za-z0-9._-]+", ".", normalized).strip(".")
    if len(safe) > 180 or safe != normalized.strip("."):
        digest = hashlib.sha256(unit_key.encode()).hexdigest()[:8]
        safe = f"{safe[:160]}.{digest}"
    return f"{safe or 'unit'}.log"


def is_stopped(stop_fds: Sequence[int]) -> bool:
    return bool(stop_fds and select.select(list(stop_fds), [], [], 0)[0])


def wait_process(
    process: subprocess.Popen,
    stop_fds: Sequence[int] = (),
    queue: Queue | None = None,
    *,
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> int | None:
    """Exit status of `process`, or None when stopped by `stop_fds` or after `step_seconds`.

    Nothing of `process`'s process group outlives this call: the group is signalled before the leader is reaped,
    while its zombie still pins its PID.
    """
    ending = os.pidfd_open(process.pid)
    last = time.monotonic() + step_seconds
    ready: list[int] = []
    watched = [ending, *stop_fds]
    try:
        while not ready and (left := last - time.monotonic()) > 0:
            started = queue is None or queue.is_over()
            ready, _, _ = select.select(watched, [], [], left if started else min(left, QUEUE_SECONDS))
        ended = ending in ready
        if queue is not None:
            queue.is_over()  # as of now: what follows is not of the process
        if not ended:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGTERM)
            select.select([ending], [], [], stop_seconds)
        with contextlib.suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)
    finally:
        os.close(ending)
    status = process.wait()
    return status if ended else None


def find_wasm_bindgen(env: Mapping[str, str]) -> Path | None:
    """Locates `wasm-bindgen` in the same order as `gemdota2_testkit`'s capture harness."""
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


def ensure_capture_pkg(
    root: Path,
    env: Mapping[str, str],
    *,
    stop_fds: Sequence[int] = (),
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> str | None:
    """Refreshes `web-pkg-capture` once before fanning out concurrent browser scene processes.

    Without this, multiple processes starting right after `capture-build` would concurrently run
    `wasm-bindgen` into the same `web-pkg-capture` directory.
    """
    if env.get("GEMDOTA_WEB_CAPTURE_PKG"):
        return None
    target_dir = root / (env.get("CARGO_TARGET_DIR") or "target")
    wasm_candidates = (
        target_dir / "wasm32-unknown-unknown/test-release/gemdota2_web.wasm",
        target_dir / "wasm32-unknown-unknown/release/gemdota2_web.wasm",
        target_dir / "wasm32-unknown-unknown/debug/gemdota2_web.wasm",
    )
    wasm = next((path for path in wasm_candidates if path.is_file()), None)
    if wasm is None:
        return None
    pkg_dir = target_dir / "web-pkg-capture"
    js_file, bg_file = pkg_dir / "gemdota2_web.js", pkg_dir / "gemdota2_web_bg.wasm"
    need_bindgen = (
        not js_file.is_file()
        or not bg_file.is_file()
        or wasm.stat().st_mtime_ns > bg_file.stat().st_mtime_ns
    )
    if not need_bindgen:
        return None
    bindgen = find_wasm_bindgen(env)
    if bindgen is None:
        return "wasm-bindgen not found on PATH or CARGO_HOME/bin"
    pkg_dir.mkdir(parents=True, exist_ok=True)
    command = [str(bindgen), "--target", "web", "--out-dir", str(pkg_dir), str(wasm)]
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
    return None


def list_tests(
    binary: Path,
    *,
    required: str = "",
    cwd: Path = ROOT,
    env: Mapping[str, str] | None = None,
    stop_fds: Sequence[int] = (),
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> list[str]:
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

    Tests under `scenarios::<module>::...` (3+ path segments) group by `scenarios::<module>::` (with trailing `::`
    so e.g. `scenarios::menu::` never overlaps `scenarios::menu_screens::`). Standalone tests with fewer than 3
    segments run individually with `--exact`.
    """
    parts = test_name.split("::")
    if len(parts) >= 3:
        return f"{parts[0]}::{parts[1]}::", False
    return test_name, True


def browser_units_from_list(
    binary: Path,
    all_tests: Sequence[str],
    filters: Sequence[str] = (),
    *,
    memory: str = gate_steps.BROWSER_SCENE_MEMORY,
    gpu_memory: str | None = gate_steps.BROWSER_SCENE_GPU_MEMORY,
) -> list[Unit]:
    """Builds one `Unit` per `::chromium::` test."""
    scenes = sorted(set(name for name in all_tests if gate_steps.IN_A_BROWSER in name))
    if filters:
        scenes = [name for name in scenes if any(part in name for part in filters)]
    return [
        Unit(
            key=name,
            command=(str(binary), "--exact", name, "--test-threads=1", "--include-ignored"),
            memory=memory,
            gpu_memory=gpu_memory,
            crate=gate_steps.END_TO_END,
        )
        for name in scenes
    ]


def native_units_from_list(
    binary: Path,
    all_tests: Sequence[str],
    filters: Sequence[str] = (),
    *,
    memory: str = gate_steps.NATIVE_SCENE_MEMORY,
    gpu_memory: str | None = gate_steps.NATIVE_SCENE_GPU_MEMORY,
    test_threads: int = gate_steps.NATIVE_SCENARIO_THREADS,
) -> list[Unit]:
    """Builds one `Unit` per top-level native scenario module (or `--exact` for standalone/narrowly filtered tests).

    Omits `--skip ::chromium::` for modules that have no `::chromium::` tests so pure-CPU modules never
    carry the word `chromium` in argv and never match the resource governor's `gpu_capture` rule.
    """
    unique = sorted(set(all_tests))
    chromium_tests = [name for name in unique if gate_steps.IN_A_BROWSER in name]
    native_tests = [name for name in unique if gate_steps.IN_A_BROWSER not in name]
    grouped: dict[tuple[str, bool], list[str]] = {}
    for name in native_tests:
        grouped.setdefault(module_group(name), []).append(name)

    units: list[Unit] = []
    for (group_key, is_exact), members in sorted(grouped.items()):
        if filters:
            matched = [name for name in members if any(part in name for part in filters)]
            if not matched:
                continue
            if not is_exact and len(matched) < len(members):
                for name in matched:
                    units.append(Unit(
                        key=name,
                        command=(str(binary), "--exact", name, "--include-ignored", "--test-threads=1"),
                        memory=memory,
                        gpu_memory=gpu_memory,
                        crate=gate_steps.END_TO_END,
                    ))
                continue
        if is_exact:
            units.append(Unit(
                key=group_key,
                command=(str(binary), "--exact", group_key, "--include-ignored", "--test-threads=1"),
                memory=memory,
                gpu_memory=gpu_memory,
                crate=gate_steps.END_TO_END,
            ))
            continue
        has_chromium = any(group_key in name for name in chromium_tests)
        skip = ("--skip", gate_steps.IN_A_BROWSER) if has_chromium else ()
        units.append(Unit(
            key=group_key,
            command=(str(binary), group_key, "--include-ignored", *skip, f"--test-threads={test_threads}"),
            memory=memory,
            gpu_memory=gpu_memory,
            crate=gate_steps.END_TO_END,
        ))
    return units


def browser_units(
    binary: Path,
    filters: Sequence[str] = (),
    *,
    cwd: Path = ROOT,
    env: Mapping[str, str] | None = None,
    memory: str = gate_steps.BROWSER_SCENE_MEMORY,
    gpu_memory: str | None = gate_steps.BROWSER_SCENE_GPU_MEMORY,
    stop_fds: Sequence[int] = (),
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> list[Unit]:
    """Discovers all `::chromium::` tests from `binary` and fails loudly if none match."""
    tests = list_tests(
        binary, required=gate_steps.IN_A_BROWSER, cwd=cwd, env=env,
        stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds,
    )
    units = browser_units_from_list(binary, tests, filters, memory=memory, gpu_memory=gpu_memory)
    if not units:
        if filters:
            raise RuntimeError(f"no {gate_steps.IN_A_BROWSER} scenarios matched {', '.join(filters)} in {binary}")
        raise RuntimeError(f"no {gate_steps.IN_A_BROWSER} scenarios found in {binary}")
    return units


def native_units(
    binary: Path,
    filters: Sequence[str] = (),
    *,
    cwd: Path = ROOT,
    env: Mapping[str, str] | None = None,
    memory: str = gate_steps.NATIVE_SCENE_MEMORY,
    gpu_memory: str | None = gate_steps.NATIVE_SCENE_GPU_MEMORY,
    test_threads: int = gate_steps.NATIVE_SCENARIO_THREADS,
    stop_fds: Sequence[int] = (),
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> list[Unit]:
    """Discovers all native scenario modules from `binary` and fails loudly if none match."""
    tests = list_tests(
        binary, required="", cwd=cwd, env=env,
        stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds,
    )
    units = native_units_from_list(
        binary, tests, filters, memory=memory, gpu_memory=gpu_memory, test_threads=test_threads,
    )
    if not units:
        if filters:
            raise RuntimeError(f"no native scenarios matched {', '.join(filters)} in {binary}")
        raise RuntimeError(f"no native scenarios found in {binary}")
    return units


def crate_test_units(
    build_output: str,
    *,
    crates: Sequence[str] | None = None,
    filters: Sequence[str] = (),
    root: Path = ROOT,
    env: Mapping[str, str] | None = None,
    memory: str | None = None,
    gpu_memory: object = _UNSET,
    stop_fds: Sequence[int] = (),
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> list[Unit]:
    """Builds one `Unit` per compiled crate unit/integration test binary with runnable tests.

    Skips `--skip ::chromium::` and `--skip SOUND_COST` unless the binary's `--list` actually contains them.
    """
    allowed = set(crates) if crates is not None else None
    binaries = parse_test_binaries(build_output, root=root, crates=allowed, exclude_targets=(gate_steps.SCENARIOS,))
    if allowed is not None:
        found_crates = {tb.crate for tb in binaries}
        if missing := sorted(allowed - found_crates):
            raise RuntimeError(f"no compiled test binaries found for {', '.join(missing)} in cargo output")
    elif not binaries:
        raise RuntimeError("no compiled test binaries found in cargo output")

    units: list[Unit] = []
    for binary in binaries:
        if filters and not any(part in binary.key for part in filters):
            continue
        tests = list_tests(
            binary.path, required="", cwd=root, env=env,
            stop_fds=stop_fds, step_seconds=step_seconds, stop_seconds=stop_seconds,
        )
        has_chromium = any(gate_steps.IN_A_BROWSER in name for name in tests)
        has_sound_cost = any(gate_steps.SOUND_COST in name for name in tests)
        runnable = [name for name in tests if gate_steps.IN_A_BROWSER not in name and gate_steps.SOUND_COST not in name]
        if not runnable:
            continue
        argv = [str(binary.path), "--include-ignored"]
        if has_chromium:
            argv += ["--skip", gate_steps.IN_A_BROWSER]
        if has_sound_cost:
            argv += ["--skip", gate_steps.SOUND_COST]
        default_mem, default_vram = gate_steps.crate_test_resources(binary.crate)
        unit_mem = default_mem if memory is None else memory
        unit_vram: str | None = default_vram if gpu_memory is _UNSET else gpu_memory  # type: ignore[assignment]
        units.append(Unit(key=binary.key, command=tuple(argv), memory=unit_mem, gpu_memory=unit_vram, crate=binary.crate))
    if filters and not units:
        raise RuntimeError(f"no crate test binaries matched {', '.join(filters)}")
    return units


def build_cargo_json(
    command: Sequence[str],
    log_path: Path,
    *,
    root: Path = ROOT,
    env: Mapping[str, str],
    governor: Path | None = None,
    stop_fds: Sequence[int] = (),
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> tuple[str, float, str]:
    """Runs a Cargo `--no-run --message-format=json*` command once and returns `(output, seconds, queue_note)`."""
    log_path.parent.mkdir(parents=True, exist_ok=True)
    wrapped = governed_command(command, governor=governor, memory=BUILD_MEMORY, gpu_memory="0", env=env)
    queue, began = Queue(log_path), time.monotonic()
    with open(log_path, "wb") as log:
        try:
            process = subprocess.Popen(
                wrapped, cwd=root, env=dict(env), stdin=subprocess.DEVNULL,
                stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
            )
        except OSError as error:
            raise RuntimeError(f"failed to start cargo build: {error}") from None
        status = wait_process(process, stop_fds, queue, step_seconds=step_seconds, stop_seconds=stop_seconds)
    seconds = time.monotonic() - began
    if status is None:
        raise RuntimeError("stopped" if is_stopped(stop_fds) else f"cargo build timed out after {step_seconds:g} s")
    output = log_path.read_text(errors="replace")
    if status != 0:
        tail = "\n".join(output.splitlines()[-SHOWN_LINES:])
        raise RuntimeError(f"cargo build failed with exit status {status} (full output: {log_path})\n{tail}")
    return output, seconds, str(queue)


def run_units(
    units: Sequence[Unit],
    log_dir: Path,
    *,
    env: Mapping[str, str],
    cwd: Path = ROOT,
    governor: Path | None = None,
    mode: str = "browser",
    jobs: int | None = None,
    stop_fds: Sequence[int] = (),
    is_passed: Callable[[Unit], bool] | None = None,
    verify_unit: Callable[[Unit], str | None] | None = None,
    on_reuse_summary: Callable[[tuple[str, ...], int], None] | None = None,
    on_pass: Callable[[Unit, float, str, Path], None] | None = None,
    on_fail: Callable[[UnitFailure], None] | None = None,
    step_seconds: float = STEP_SECONDS,
    stop_seconds: float = STOP_SECONDS,
) -> RunResult:
    """Runs each `Unit` as its own OS process with bounded concurrency and fail-fast process-group teardown."""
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
        return RunResult(len(units), (), tuple(reused), failure=None, stopped=is_stopped(stop_fds))

    slots = default_jobs(mode, governor, env) if jobs is None else jobs
    worker_count = max(1, min(slots, len(pending)))
    local_stopped, local_stop = os.pipe()
    os.set_blocking(local_stop, False)
    all_stop_fds = (*stop_fds, local_stopped)
    work = iter(pending)
    lock = threading.Lock()
    ran: list[str] = []
    failure: UnitFailure | None = None

    def trigger_local_stop() -> None:
        with contextlib.suppress(BlockingIOError):
            os.write(local_stop, b"\0")

    def worker() -> None:
        nonlocal failure
        while True:
            if is_stopped(all_stop_fds):
                return
            with lock:
                if failure is not None:
                    return
                unit = next(work, None)
            if unit is None:
                return
            log_path = log_dir / unit_log_name(unit.key)
            command = governed_command(
                unit.command, governor=governor, memory=unit.memory, gpu_memory=unit.gpu_memory, env=env,
            )
            queue, began = Queue(log_path), time.monotonic()
            problem: str | None = None
            with open(log_path, "wb") as log:
                try:
                    process = subprocess.Popen(
                        command, cwd=cwd, env=dict(env), stdin=subprocess.DEVNULL,
                        stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
                    )
                except OSError as error:
                    problem = str(error)
                    status = -1
                else:
                    status = wait_process(process, all_stop_fds, queue, step_seconds=step_seconds, stop_seconds=stop_seconds)
            seconds = time.monotonic() - began
            if problem is None:
                if status is None:
                    if is_stopped(all_stop_fds):
                        return
                    problem = f"no end after {step_seconds:g} s"
                elif status != 0:
                    problem = f"exit status {status}"
                elif verify_unit is not None:
                    problem = verify_unit(unit)
            if problem is not None:
                first_failure: UnitFailure | None = None
                with lock:
                    if failure is None:
                        failure = UnitFailure(unit.key, seconds, problem, log_path)
                        first_failure = failure
                        trigger_local_stop()
                if first_failure is not None and on_fail is not None:
                    on_fail(first_failure)
                return
            with lock:
                ran.append(unit.key)
            if on_pass is not None:
                on_pass(unit, seconds, str(queue), log_path)

    try:
        threads = [threading.Thread(target=worker) for _ in range(worker_count)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
    finally:
        os.close(local_stopped)
        os.close(local_stop)
    return RunResult(len(units), tuple(ran), tuple(reused), failure=failure, stopped=is_stopped(stop_fds))


# --- standalone CLI ----------------------------------------------------------------------------------------------------------


def positive_int(raw: str) -> int:
    try:
        value = int(raw)
    except ValueError:
        raise argparse.ArgumentTypeError(f"invalid integer: {raw!r}") from None
    if value < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return value


def parse_args(argv: Sequence[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="tools/run_scenarios.py",
        description="Build test binaries once and run each scenario module, browser test, or crate test binary in its own process and heavy.py lease.",
    )
    parser.add_argument("--mode", choices=MODES, default="all",
                        help="browser: per-test ::chromium:: scenarios; native: per-module native scenarios; "
                             "all (default): native modules then browser scenes; tests: per-binary crate unit/integration tests")
    parser.add_argument("filters", nargs="*", metavar="FILTER", help="run only units/tests matching any of these substrings")
    parser.add_argument("--filter", action="append", default=[], dest="extra_filters", metavar="PATTERN",
                        help="additional substring filter (may be repeated)")
    parser.add_argument("-j", "--jobs", type=positive_int, default=None,
                        help="max concurrent child processes (defaults: 4/2 browser, 6/3 native, 6/4 tests)")
    parser.add_argument("--dry-run", action="store_true", help="print what would run without running any build or test")
    parser.add_argument("--bin", dest="binary", type=Path, default=None, metavar="PATH",
                        help="use an already-built `scenarios` test binary (skip cargo build; for browser/native/all)")
    parser.add_argument("--no-heavy", action="store_true", help="do not wrap child processes in heavy.py")
    parser.add_argument("--mem", default=None, help="override per-unit cold-start --mem passed to heavy.py")
    parser.add_argument("--vram", default=None, help="override per-unit --vram passed to heavy.py ('none' omits --vram)")
    parser.add_argument("-p", "--package", action="append", default=[], dest="packages", metavar="CRATE",
                        help="package(s) passed to cargo (default: --workspace)")
    parser.add_argument("--workspace", action="store_true", help="build across the whole workspace (default when no -p is given)")
    parser.add_argument("--log-dir", type=Path, default=None, metavar="DIR",
                        help="directory for per-unit logs (default: <target>/gate/run-scenarios)")
    options = parser.parse_args(argv)
    if options.binary is not None and options.mode == "tests":
        parser.error("argument --bin: not allowed with --mode tests")
    return options


def standalone_environment(governor: Path | None, *, no_browser: bool = False) -> dict[str, str]:
    """Environment for direct CLI runs: preserves developer capture variables while setting glibc trim thresholds."""
    env = dict(os.environ)
    if env.get("CARGO_TARGET_DIR"):
        env["CARGO_TARGET_DIR"] = str(gate_steps.target_directory(ROOT))
    if governor is not None:
        env["HEAVY"] = str(governor)
    env |= gate_steps.FREED_IS_GIVEN_BACK
    if no_browser:
        env |= gate_steps.NO_BROWSER
    return env


def _vram_override(raw: str | None) -> object:
    if raw is None:
        return _UNSET
    return None if raw.strip().lower() == "none" else raw


def _package_args(options: argparse.Namespace) -> tuple[str, ...]:
    if options.workspace or not options.packages:
        return ("--workspace",)
    return tuple(word for name in dict.fromkeys(options.packages) for word in ("-p", name))


def _tests_mode_plan(options: argparse.Namespace) -> tuple[tuple[str, ...], tuple[str, ...], tuple[str, ...]]:
    """Returns `(packages_args, test_targets_args, tested_crate_names)` for `--mode tests`."""
    all_crates = gate_scope.workspace(ROOT)
    by_name = {crate.name: crate for crate in all_crates}
    if options.workspace or not options.packages:
        chosen = all_crates
    else:
        missing = [name for name in options.packages if name not in by_name]
        if missing:
            raise Refusal(2, f"run-scenarios: unknown workspace package(s): {', '.join(missing)}")
        chosen = tuple(by_name[name] for name in dict.fromkeys(options.packages))
    tested = tuple(crate.name for crate in chosen if gate_steps.test_targets([crate]))
    if not tested:
        raise Refusal(2, "run-scenarios: selected package(s) have no non-scenario test targets")
    packages = _package_args(options)
    targets = gate_steps.test_targets([by_name[name] for name in tested])
    return packages, targets, tested


def _print_dry_run_units(units: Sequence[Unit], governor: Path | None, env: Mapping[str, str], label: str, jobs: int) -> None:
    for unit in units:
        cmd = governed_command(unit.command, governor=governor, memory=unit.memory, gpu_memory=unit.gpu_memory, env=env)
        print(f"  would   {unit.key}: {shlex.join(cmd)}")
    print(f"run-scenarios: dry run of {len(units)} {label} unit{'' if len(units) == 1 else 's'} (jobs={jobs})")


def _dry_run(options: argparse.Namespace, filters: Sequence[str], governor: Path | None, env: Mapping[str, str]) -> int:
    vram_override = _vram_override(options.vram)
    packages = _package_args(options)
    if options.mode == "tests":
        pkg_args, targets, tested = _tests_mode_plan(options)
        build = governed_command(tests_build_command(pkg_args, targets), governor=governor, memory=BUILD_MEMORY, gpu_memory="0", env=env)
        jobs = default_jobs("tests", governor, env) if options.jobs is None else options.jobs
        print(f"would build: {shlex.join(build)}")
        print(f"would run:   per-binary tests for {', '.join(tested)}"
              f"{f' (filtered by: {', '.join(filters)})' if filters else ''} (jobs={jobs})")
        return 0

    binary = options.binary.absolute() if options.binary is not None else None
    if binary is None:
        build = governed_command(scenarios_build_command(packages), governor=governor, memory=BUILD_MEMORY, gpu_memory="0", env=env)
        print(f"would build: {shlex.join(build)}")
        if options.mode in ("native", "all"):
            mem = options.mem or gate_steps.NATIVE_SCENE_MEMORY
            vram = gate_steps.NATIVE_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
            jobs = default_jobs("native", governor, env) if options.jobs is None else options.jobs
            tpl = governed_command(
                ("<scenarios_bin>", "scenarios::<module>::", "--include-ignored", f"--test-threads={gate_steps.NATIVE_SCENARIO_THREADS}"),
                governor=governor, memory=mem, gpu_memory=vram, env=env,  # type: ignore[arg-type]
            )
            print(f"would run (native):  {shlex.join(tpl)} (jobs={jobs})")
        if options.mode in ("browser", "all"):
            mem = options.mem or gate_steps.BROWSER_SCENE_MEMORY
            vram = gate_steps.BROWSER_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
            jobs = default_jobs("browser", governor, env) if options.jobs is None else options.jobs
            tpl = governed_command(
                ("<scenarios_bin>", "--exact", "<test_name>", "--test-threads=1", "--include-ignored"),
                governor=governor, memory=mem, gpu_memory=vram, env=env,  # type: ignore[arg-type]
            )
            print(f"would run (browser): {shlex.join(tpl)} (jobs={jobs})")
        if filters:
            print(f"filters:     {', '.join(filters)}")
        return 0

    try:
        all_tests = list_tests(
            binary, required=gate_steps.IN_A_BROWSER if options.mode == "browser" else "", cwd=ROOT, env=env,
        )
    except RuntimeError as error:
        print(f"run-scenarios: {error}", file=sys.stderr)
        return 1
    shown = 0
    if options.mode in ("native", "all"):
        mem = options.mem or gate_steps.NATIVE_SCENE_MEMORY
        vram = gate_steps.NATIVE_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
        native = native_units_from_list(binary, all_tests, filters, memory=mem, gpu_memory=vram)  # type: ignore[arg-type]
        if native:
            jobs = default_jobs("native", governor, env) if options.jobs is None else options.jobs
            _print_dry_run_units(native, governor, env, "native", jobs)
            shown += len(native)
    if options.mode in ("browser", "all"):
        mem = options.mem or gate_steps.BROWSER_SCENE_MEMORY
        vram = gate_steps.BROWSER_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
        browser = browser_units_from_list(binary, all_tests, filters, memory=mem, gpu_memory=vram)  # type: ignore[arg-type]
        if browser:
            jobs = default_jobs("browser", governor, env) if options.jobs is None else options.jobs
            _print_dry_run_units(browser, governor, env, "browser", jobs)
            shown += len(browser)
    if shown == 0:
        print(f"run-scenarios: no {options.mode} scenarios matched in {binary}", file=sys.stderr)
        return 1
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    options = parse_args(sys.argv[1:] if argv is None else argv)
    filters = [*options.filters, *options.extra_filters]
    try:
        governor = None if options.no_heavy else gate_machine.governor()
    except Refusal as refusal:
        print(refusal, file=sys.stderr)
        return refusal.status
    env = standalone_environment(governor)

    if options.dry_run:
        try:
            return _dry_run(options, filters, governor, env)
        except Refusal as refusal:
            print(refusal, file=sys.stderr)
            return refusal.status

    vram_override = _vram_override(options.vram)
    log_dir = (options.log_dir.absolute() if options.log_dir is not None
               else gate_steps.target_directory(ROOT) / "gate/run-scenarios")
    log_dir.mkdir(parents=True, exist_ok=True)
    stopped_fd, stop_fd = os.pipe()
    os.set_blocking(stop_fd, False)
    signalled: int | None = None

    def on_signal(number: int, _frame: object = None) -> None:
        nonlocal signalled
        signalled = signalled or number
        with contextlib.suppress(BlockingIOError):
            os.write(stop_fd, b"\0")

    earlier = {number: signal.signal(number, on_signal) for number in (signal.SIGINT, signal.SIGTERM)}
    began = time.monotonic()
    print_lock = threading.Lock()

    def interrupted() -> int:
        assert signalled is not None
        print(f"run-scenarios: interrupted by {signal.Signals(signalled).name}", file=sys.stderr)
        return 128 + signalled

    def on_pass(unit: Unit, seconds: float, waited: str, _log: Path) -> None:
        with print_lock:
            print(f"  ok      {unit.key} {seconds:.1f} s{waited}", flush=True)

    def on_fail(failed: UnitFailure) -> None:
        with print_lock:
            tail = "\n".join(failed.log.read_text(errors="replace").splitlines()[-SHOWN_LINES:])
            if tail:
                print(tail, flush=True)
            print(f"  FAIL    {failed.unit} after {failed.seconds:.1f} s ({failed.problem}; full output: {failed.log})", flush=True)

    try:
        if options.mode == "tests":
            try:
                pkg_args, targets, tested = _tests_mode_plan(options)
            except Refusal as refusal:
                print(refusal, file=sys.stderr)
                return refusal.status
            try:
                build_out, build_secs, queue_note = build_cargo_json(
                    tests_build_command(pkg_args, targets), log_dir / "tests-build.log",
                    root=ROOT, env=env, governor=governor, stop_fds=(stopped_fd,),
                )
            except RuntimeError as error:
                return interrupted() if signalled is not None else (print(f"run-scenarios: {error}", file=sys.stderr) or 1)
            print(f"  ok      tests-build {build_secs:.1f} s{queue_note}", flush=True)
            test_env = env | gate_steps.NO_BROWSER
            try:
                units = crate_test_units(
                    build_out, crates=tested, filters=filters, root=ROOT, env=test_env,
                    memory=options.mem, gpu_memory=vram_override, stop_fds=(stopped_fd,),
                )
            except RuntimeError as error:
                return interrupted() if signalled is not None else (print(f"run-scenarios: {error}", file=sys.stderr) or 1)
            jobs = default_jobs("tests", governor, test_env) if options.jobs is None else options.jobs
            print(f"run-scenarios: running {len(units)} test binary unit{'' if len(units) == 1 else 's'} (jobs={jobs})", flush=True)
            result = run_units(
                units, log_dir / "tests", env=test_env, cwd=ROOT, governor=governor,
                mode="tests", jobs=jobs, stop_fds=(stopped_fd,), on_pass=on_pass, on_fail=on_fail,
            )
            if signalled is not None:
                return interrupted()
            if result.failure is not None:
                return 1
            print(f"run-scenarios: {len(result.ran)} passed in {time.monotonic() - began:.1f} s", flush=True)
            return 0

        binary = options.binary.absolute() if options.binary is not None else None
        if binary is None:
            try:
                build_out, build_secs, queue_note = build_cargo_json(
                    scenarios_build_command(_package_args(options)), log_dir / "scenarios-build.log",
                    root=ROOT, env=env, governor=governor, stop_fds=(stopped_fd,),
                )
                binary = parse_scenarios_binary(build_out, root=ROOT)
            except RuntimeError as error:
                return interrupted() if signalled is not None else (print(f"run-scenarios: {error}", file=sys.stderr) or 1)
            print(f"  ok      scenarios-build {build_secs:.1f} s{queue_note}", flush=True)
        elif not binary.is_file():
            print(f"run-scenarios: binary not found: {binary}", file=sys.stderr)
            return 2

        try:
            all_tests = list_tests(
                binary, required=gate_steps.IN_A_BROWSER if options.mode == "browser" else "",
                cwd=ROOT, env=env, stop_fds=(stopped_fd,),
            )
        except RuntimeError as error:
            return interrupted() if signalled is not None else (print(f"run-scenarios: {error}", file=sys.stderr) or 1)

        native: list[Unit] = []
        browser: list[Unit] = []
        if options.mode in ("native", "all"):
            mem = options.mem or gate_steps.NATIVE_SCENE_MEMORY
            vram = gate_steps.NATIVE_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
            native = native_units_from_list(binary, all_tests, filters, memory=mem, gpu_memory=vram)  # type: ignore[arg-type]
        if options.mode in ("browser", "all"):
            mem = options.mem or gate_steps.BROWSER_SCENE_MEMORY
            vram = gate_steps.BROWSER_SCENE_GPU_MEMORY if vram_override is _UNSET else vram_override
            browser = browser_units_from_list(binary, all_tests, filters, memory=mem, gpu_memory=vram)  # type: ignore[arg-type]

        if not native and not browser:
            what = f" matched {', '.join(filters)}" if filters else ""
            print(f"run-scenarios: no {options.mode} scenarios{what} in {binary}", file=sys.stderr)
            return 1

        total_ran = 0
        if native:
            native_env = env | gate_steps.NO_BROWSER
            jobs = default_jobs("native", governor, native_env) if options.jobs is None else options.jobs
            print(f"run-scenarios: running {len(native)} native scenario module{'' if len(native) == 1 else 's'} (jobs={jobs})", flush=True)
            result = run_units(
                native, log_dir / "native", env=native_env, cwd=ROOT, governor=governor,
                mode="native", jobs=jobs, stop_fds=(stopped_fd,), on_pass=on_pass, on_fail=on_fail,
            )
            if signalled is not None:
                return interrupted()
            if result.failure is not None:
                return 1
            total_ran += len(result.ran)

        if browser:
            if bindgen_error := ensure_capture_pkg(ROOT, env, stop_fds=(stopped_fd,)):
                return interrupted() if signalled is not None else (print(f"run-scenarios: {bindgen_error}", file=sys.stderr) or 1)
            jobs = default_jobs("browser", governor, env) if options.jobs is None else options.jobs
            print(f"run-scenarios: running {len(browser)} browser scenario{'' if len(browser) == 1 else 's'} (jobs={jobs})", flush=True)
            result = run_units(
                browser, log_dir / "browser", env=env, cwd=ROOT, governor=governor,
                mode="browser", jobs=jobs, stop_fds=(stopped_fd,), on_pass=on_pass, on_fail=on_fail,
            )
            if signalled is not None:
                return interrupted()
            if result.failure is not None:
                return 1
            total_ran += len(result.ran)

        print(f"run-scenarios: {total_ran} passed in {time.monotonic() - began:.1f} s", flush=True)
        return 0
    finally:
        for number, handler in earlier.items():
            signal.signal(number, handler)
        os.close(stopped_fd)
        os.close(stop_fd)


if __name__ == "__main__":
    sys.exit(main())
