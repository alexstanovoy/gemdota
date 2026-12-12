"""Run the release ui_cost example through the shared build wrapper on Linux."""
import statistics
import subprocess
import sys
import time
from pathlib import Path


def measure(worker):
    pid, rows, visible, *cases = worker.stdout.readline().split()
    print(f"{rows} rows, {visible} visible")
    for case in cases or ("idle", "hit", "number", "class"):
        durations = []
        for _ in range(21):
            start = time.perf_counter_ns()
            worker.stdin.write(case + "\n")
            worker.stdin.flush()
            line = worker.stdout.readline()
            elapsed = time.perf_counter_ns() - start
            frames, work = line.split(" ", 1)
            durations.append(elapsed / int(frames))
        samples = sorted(durations[1:])
        print(f"{case:>7} {frames:>5}/batch, median {statistics.median(samples):.1f}, "
              f"p95 {samples[18]:.1f} ns/frame. Last {work.strip()}")
    for line in Path("/proc", pid, "status").read_text().splitlines():
        if line.startswith(("VmRSS:", "VmHWM:", "RssAnon:")):
            print(line)


if __name__ == "__main__":
    with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True) as worker:
        measure(worker)
        worker.stdin.close()
        if worker.wait():
            raise SystemExit(worker.returncode)
