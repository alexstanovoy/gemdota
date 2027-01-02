"""A headless Chromium for the tools here. Its profile lies on a disk, and it never outlives the tool that started it.

`/tmp` is memory on many hosts, and a profile takes up to a gigabyte. A tool that is killed cannot clean up, so the next one
removes the profiles that nobody holds. A profile is locked before it gets its name and until its tool ends, so the lock alone
tells: numbers of processes mean nothing in another container, and are given out again. The browser itself holds the end of a pipe that only the tool keeps open: the
kernel closes it however the tool ends, and Chromium then exits by itself, whatever its pages are doing. The test kit does the
same with the same names and locks (crates/gemdota_scratch, crates/gemdota_testkit/src/capture/chromium.rs).
"""
import contextlib
import errno
import fcntl
import itertools
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
IN_MEMORY = {"tmpfs", "ramfs", "devtmpfs"}
OF_A_PROCESS = re.compile(r".+_pid_\d+_\d+")
WEBGPU = ("--no-sandbox", "--disable-gpu-sandbox", "--enable-unsafe-webgpu", "--use-angle=vulkan", "--enable-features=Vulkan",
          "--disable-vulkan-surface", "--ignore-gpu-blocklist", "--disable-gpu-watchdog",
          # Without a screen the compositor soon falls back to software by itself, and that drops every connection to the GPU.
          "--disable-gpu-compositing")
QUIET = ("--headless=new", "--no-first-run", "--disable-breakpad")
DESKTOP_DISPLAY_VARS = frozenset({"DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"})
# Chromium reads commands from descriptor 3 and answers on 4. The shell puts the pipes there, which `Popen` cannot.
ON_PIPES = 'exec 3<&0 4>&1 </dev/null >/dev/null; exec "$@"'
STOP_SECONDS = 30  # a hang guard: the kernel has been told to kill them
MOST_TRIES = 10_000
_numbers = itertools.count(1)


def known_chromiums() -> list[Path]:
    """Every Chromium here, the one to take first."""
    named = os.environ.get("GEMDOTA_CHROMIUM")
    known = ("/usr/lib/chromium/chromium", "/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/google-chrome")
    found = (shutil.which(name) for name in ("chromium", "chromium-browser", "google-chrome"))
    return [Path(candidate) for candidate in dict.fromkeys((named, *known, *found)) if candidate and Path(candidate).is_file()]


def find_chromium() -> Path:
    for candidate in known_chromiums():
        return candidate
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
        *([ROOT / target / "web-profiles"] if target else []), ROOT / "target/web-profiles", cache / "gemdota/web-profiles",
    ]
    for place in places:
        if filesystem(place) not in IN_MEMORY:
            return place.absolute()
    raise SystemExit(f"browser profiles would take memory: {', '.join(map(str, places))} is no disk (set GEMDOTA_WEB_PROFILE_DIR)")


def lease(directory: Path) -> int:
    """Locks a directory, and not what a link leads to, for as long as this process lives or the descriptor is open."""
    held = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        os.close(held)
        raise
    return held


def sweep(root: Path) -> None:
    """Removes the profiles in `root` that nobody holds."""
    for entry in root.iterdir():
        if not OF_A_PROCESS.fullmatch(entry.name):
            continue
        try:
            held = lease(entry)
        except OSError:  # somebody holds or has just removed it, or it is no directory
            continue
        remove(entry)
        os.close(held)


def remove(directory: Path) -> None:
    """Removes a directory that a process which was just killed may still be writing to."""
    for _ in range(MOST_TRIES):
        try:
            shutil.rmtree(directory)
        except FileNotFoundError:
            if not directory.exists():
                return
        except OSError as error:
            if error.errno != errno.ENOTEMPTY:  # it is only in the way of the disk
                print(f"remove {directory}: {error}", file=sys.stderr)
                return
        else:
            return
        os.sched_yield()


def hold(hidden: Path, name: str) -> tuple[Path, int] | None:
    """Locks the directory `hidden`, then gives it its name, which ends with its inode: no two directories of a disk have the
    same one, whichever container made them. None if somebody swept it before it was locked."""
    try:
        held = lease(hidden)
    except (FileNotFoundError, BlockingIOError):
        return None
    directory = hidden.with_name(f"{name}_{os.fstat(held).st_ino}")
    try:
        hidden.rename(directory)
    except FileNotFoundError:
        os.close(held)
        return None
    return directory, held


@contextlib.contextmanager
def profile(purpose: str):
    """An empty profile directory for as long as the context lasts."""
    root = profile_root()
    root.mkdir(parents=True, exist_ok=True)
    sweep(root)
    made = None
    while made is None:
        name = f"{purpose}_pid_{os.getpid()}"
        hidden = root / f".{name}_{next(_numbers)}"
        with contextlib.suppress(FileExistsError):  # of a process with this number in another container
            hidden.mkdir()
            made = hold(hidden, name)
    directory, held = made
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
        # 107 bytes. Nor does it touch what the user's own browser has: reports of crashes, certificates, the session D-Bus
        # (which can stall headless startup), or a desktop display server.
        own = {
            "TMPDIR": "/proc/self/cwd",
            "XDG_CONFIG_HOME": str(directory / "xdg-config"),
            "XDG_DATA_HOME": str(directory / "xdg-data"),
            "DBUS_SESSION_BUS_ADDRESS": "disabled:",
        }
        environment = {name: value for name, value in os.environ.items() if name not in DESKTOP_DISPLAY_VARS} | own
        self.process = subprocess.Popen(["sh", "-c", ON_PIPES, "browser", *command], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=self.errors, start_new_session=True, cwd=directory, env=environment)
        self.commands, self.answers = self.process.stdin, self.process.stdout

    def __enter__(self) -> "Browser":
        return self

    def __exit__(self, *_exception: object) -> None:
        if self.process.returncode is None:  # else it was waited for, and the number may be somebody else's by now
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
