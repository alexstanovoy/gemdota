"""The use of a pack of the cache that the tests and benchmarks of many checkouts share (crates/gemdota2_cooker/src/pack_cache.rs).

Whoever adds a pack to it removes those that nobody has used for longest, but none that somebody has a lock of.
"""
import contextlib
import fcntl
import os
from pathlib import Path


@contextlib.contextmanager
def in_use(pack: Path):
    """Keeps a pack of the cache where it is. One that is not in a cache, which marks its packs and has a lock beside each,
    stays anyway."""
    pack = pack.resolve()
    ready, lock = pack / ".ready", pack.with_name(pack.name + ".lock")
    if not ready.is_file() and not lock.is_file():
        yield
        return
    with leased(lock):
        if not ready.is_file():  # asked under the lock: until then anybody may have removed it
            raise SystemExit(f"no whole pack: {pack} (removed from the cache, or not made yet)")
        with contextlib.suppress(OSError):  # a cache of somebody else
            os.utime(ready)  # it was used now
        yield


@contextlib.contextmanager
def leased(lock: Path):
    try:
        held = os.open(lock, os.O_RDONLY | os.O_CLOEXEC)
    except FileNotFoundError:
        held = os.open(lock, os.O_RDONLY | os.O_CLOEXEC | os.O_CREAT, 0o644)
    try:
        fcntl.flock(held, fcntl.LOCK_SH)
        yield
    finally:
        os.close(held)
