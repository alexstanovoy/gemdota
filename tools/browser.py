"""A headless Chromium for the tools here. Its profile lies on a disk, and it never outlives the tool that started it.

`/tmp` is memory on many hosts, and a profile takes up to a gigabyte. A tool that is killed cannot clean up, so the next one
removes the profiles of those that are gone. The browser itself holds the end of a pipe that only the tool keeps open: the
kernel closes it however the tool ends, and Chromium then exits by itself, whatever its pages are doing. The test kit does the
same with the same names and locks (crates/gemdota2_scratch, crates/gemdota2_testkit/src/capture/chromium.rs).
"""
import contextlib
import fcntl
import itertools
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
IN_MEMORY = {"tmpfs", "ramfs", "devtmpfs"}
OWNER = re.compile(r".+_pid_(\d+)_\d+")
WEBGPU = ("--no-sandbox", "--disable-gpu-sandbox", "--enable-unsafe-webgpu", "--use-angle=vulkan", "--enable-features=Vulkan",
          "--disable-vulkan-surface", "--ignore-gpu-blocklist", "--disable-gpu-watchdog",
          # Without a screen the compositor soon falls back to software by itself, and that drops every connection to the GPU.
          "--disable-gpu-compositing")
QUIET = ("--headless=new", "--no-first-run", "--disable-breakpad")
# Chromium reads commands from descriptor 3 and answers on 4. The shell puts the pipes there, which `Popen` cannot.
ON_PIPES = 'exec 3<&0 4>&1 </dev/null >/dev/null; exec "$@"'
STOP_SECONDS = 30  # a hang guard: the kernel has been told to kill them
MOST_TRIES = 10_000
_numbers = itertools.count(1)


def find_chromium() -> Path:
    named = os.environ.get("GEMDOTA_CHROMIUM")
    known = ("/usr/lib/chromium/chromium", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/google-chrome")
    found = (shutil.which(name) for name in ("chromium", "chromium-browser", "google-chrome"))
    for candidate in (named, *known, *found):
        if candidate and Path(candidate).is_file():
            return Path(candidate)
    raise SystemExit("headless Chromium not found (set GEMDOTA_CHROMIUM)")


def filesystem(path: Path, mounts: str | None = None) -> str:
    """The type of the filesystem that `path` is on or would be made on."""
    path = path.resolve()
    best = (0, "")
    for line in (Path("/proc/self/mountinfo").read_text() if mounts is None else mounts).splitlines():
        fields, _, of_filesystem = line.partition(" - ")
        point = re.sub(r"\\([0-7]{3})", lambda code: chr(int(code[1], 8)), fields.split()[4])
        if path.is_relative_to(point) and len(point) >= best[0]:
            best = (len(point), of_filesystem.split()[0])
    return best[1]


def profile_root() -> Path:
    """Where profiles live: GEMDOTA_WEB_PROFILE_DIR, or `web-profiles` in the first place of these that is on a disk: the
    target directory, that of this checkout, the user's cache."""
    named = os.environ.get("GEMDOTA_WEB_PROFILE_DIR")
    target = os.environ.get("CARGO_TARGET_DIR")
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    places = [Path(named)] if named else [
        *([Path(target) / "web-profiles"] if target else []), ROOT / "target/web-profiles", cache / "gemdota2/web-profiles",
    ]
    for place in places:
        if filesystem(place) not in IN_MEMORY:
            return place.absolute()
    raise SystemExit(f"browser profiles would take memory: {', '.join(map(str, places))} is no disk (set GEMDOTA_WEB_PROFILE_DIR)")


def lease(directory: Path) -> int:
    """Locks a directory for as long as this process lives or the descriptor is open."""
    held = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(held)
        raise
    return held


def sweep(root: Path) -> None:
    """Removes what tools that are gone have left in `root`. One in another container has a number that says nothing here, but
    it holds its lease."""
    for entry in root.iterdir():
        owner = OWNER.fullmatch(entry.name)
        if owner is None or Path("/proc", owner[1]).exists():
            continue
        with contextlib.suppress(FileNotFoundError, NotADirectoryError, BlockingIOError):
            os.close(lease(entry))
            remove(entry)


def remove(directory: Path) -> None:
    """Removes a directory that a process which was just killed may still be writing to."""
    for _ in range(MOST_TRIES):
        shutil.rmtree(directory, ignore_errors=True)
        if not directory.exists():
            return
        os.sched_yield()


@contextlib.contextmanager
def profile(purpose: str):
    """An empty profile directory for as long as the context lasts."""
    root = profile_root()
    root.mkdir(parents=True, exist_ok=True)
    sweep(root)
    directory = root / f"{purpose}_pid_{os.getpid()}_{next(_numbers)}"
    remove(directory)  # of an earlier process with this number
    directory.mkdir()
    held = lease(directory)
    try:
        yield directory
    finally:
        remove(directory)
        os.close(held)


class Browser:
    """A running Chromium with every process it has started. `commands` and `answers` are its debugging pipe."""

    def __init__(self, directory: Path, url: str, flags: tuple[str, ...] = WEBGPU):
        self.errors = tempfile.TemporaryFile(dir=directory)
        command = [str(find_chromium()), *QUIET, *flags, "--remote-debugging-pipe", f"--user-data-dir={directory}", url]
        # What it writes to a temporary directory goes with the profile, too. The path of a socket there may have no more than
        # 107 bytes.
        self.process = subprocess.Popen(["sh", "-c", ON_PIPES, "browser", *command], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=self.errors, start_new_session=True, cwd=directory, env={**os.environ, "TMPDIR": "/proc/self/cwd"})
        self.commands, self.answers = self.process.stdin, self.process.stdout

    def __enter__(self) -> "Browser":
        return self

    def __exit__(self, *_exception: object) -> None:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait(timeout=STOP_SECONDS)
        for end in (self.commands, self.answers, self.errors):
            with contextlib.suppress(BrokenPipeError):
                end.close()

    def last_words(self) -> str:
        """The end of what the browser wrote to its error output."""
        self.errors.seek(0)
        lines = self.errors.read().decode(errors="replace").splitlines()
        return "\n".join(line for line in lines if "dbus/bus.cc" not in line and "Fontconfig error" not in line)[-4000:]
