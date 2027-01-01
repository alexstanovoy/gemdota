"""Independent, read-only directory census for unresolved stock references."""
import argparse
from collections import Counter
import csv
from hashlib import sha256
import os
from pathlib import Path
import re
import struct
import sys


CRATE = Path(__file__).resolve().parent.parent
EVIDENCE = CRATE / "ABSENT.tsv"
RECORD = struct.Struct("<IHHIIH")


def canonical(name):
    name = name.lower().replace("\\", "/").removesuffix("_c")
    if name.endswith((".wav", ".mp3")):
        name = name[:-4] + ".vsnd"
    return name + "_c"


def leaves():
    # Follow the actual reported chain. Count a propagated failure only once.
    causes = {}
    rows = []
    for report in sorted((CRATE / "coverage").glob("*.tsv")):
        if report.name == "particles.tsv":
            continue
        with report.open(encoding="utf8") as file:
            for row in csv.reader(file, delimiter="\t", quoting=csv.QUOTE_NONE):
                if row[0] == "missing":
                    _, _, name, reason = row
                    rows.append((name, reason))
                    causes.setdefault(name, reason)
    counts = Counter()
    present = Counter()
    for name, reason in rows:
        visited = set()
        while reason.startswith("dependency "):
            if name in visited:
                raise ValueError("cycle in reported dependencies")
            visited.add(name)
            name = reason.removeprefix("dependency ")
            reason = causes.get(name, "absent")
        if reason == "absent" or reason.endswith(": no such file"):
            counts[canonical(name)] += 1
        else:
            present[name, reason] += 1
    return counts, present


def vpk_directory(path, fingerprint):
    # The tree is complete without opening the numbered payload files.
    with path.open("rb") as file:
        magic, version, length = struct.unpack("<III", file.read(12))
        if magic != 0x55AA1234 or version not in (1, 2) or length > 256 << 20:
            raise ValueError(f"bad directory header in {path}")
        if version == 2:
            file.seek(28)
        tree = file.read(length)
        if len(tree) != length:
            raise ValueError(f"short directory in {path}")
    fingerprint.update(sha256(tree).digest())
    offset = 0

    def token():
        nonlocal offset
        end = tree.index(0, offset)
        value = tree[offset:end].decode("utf8")
        offset = end + 1
        return value

    while ext := token():
        while directory := token():
            while filename := token():
                _, preload, _, _, _, end = RECORD.unpack_from(tree, offset)
                offset += RECORD.size + preload
                if end != 65535 or offset > length:
                    raise ValueError(f"bad VPK member in {path}")
                prefix = "" if directory == " " else directory + "/"
                suffix = "" if ext == " " else "." + ext
                yield (prefix + filename + suffix).lower()
    if offset != length:
        raise ValueError(f"unread directory data in {path}")


def client_version(root):
    for line in (root / "dota/steam.inf").read_text(encoding="utf8").splitlines():
        if line.startswith("ClientVersion="):
            version = line.removeprefix("ClientVersion=").strip()
            if version.isdigit():
                return version
    raise ValueError("missing numeric ClientVersion in dota/steam.inf")


def evidence(root):
    counts, present = leaves()
    wanted = set(counts)
    # Check source-extension spellings too, including uncompiled audio.
    for key in counts:
        wanted.add(key.removesuffix("_c"))
        if key.endswith(".vsnd_c"):
            for suffix in (".mp3", ".wav"):
                wanted.add(key[:-7] + suffix)
        if key.endswith(".vsvg_c"):
            wanted.add(key[:-7] + ".svg")
        match = re.fullmatch(r"(.+)_(png|jpg|tga|psd)(?:_[0-9a-f]+)?\.vtex_c", key)
        if match:
            wanted.add(f"{match[1]}.{match[2]}")
    if not (root / "dota/pak01_dir.vpk").is_file():
        raise ValueError("DOTA_DIR must be the directory containing the game's pak01_dir.vpk")
    version = client_version(root)
    fingerprint = sha256()
    indexes = entries = loose = 0
    matches = []

    def failed(error):
        raise error

    for base, dirs, files in os.walk(root, onerror=failed):
        dirs.sort()
        for name in dirs + sorted(files):
            path = Path(base) / name
            if path.is_symlink():
                raise ValueError(f"refuse symlink in inventory {path}")
            if name in dirs:
                continue
            key = path.relative_to(root).as_posix().lower()
            if key.endswith(".vpk"):
                # A numeric suffix alone does not identify a numbered archive.
                parent = re.sub(r"_\d{3,}\.vpk$", "_dir.vpk", name)
                if parent != name and (path.parent / parent).is_file():
                    continue
                indexes += 1
                fingerprint.update(key.encode() + b"\0")
                for member in vpk_directory(path, fingerprint):
                    entries += 1
                    if member in wanted:
                        matches.append((key, member))
            else:
                loose += 1
                pieces = key.split("/")
                for i in range(len(pieces)):
                    if "/".join(pieces[i:]) in wanted:
                        matches.append(("loose", key))
                fingerprint.update(key.encode() + b"\0")
    if matches:
        raise ValueError(f"inspect exact installed matches before declaring absence: {matches[:20]}")
    yield f"GD2-ABSENCE\t1\t{version}\t{fingerprint.hexdigest()}"
    yield f"searched\tvpk-directories\t{indexes}\tentries\t{entries}\tloose-files\t{loose}"
    yield f"absent-inputs\t{len(counts)}\taffected-checks\t{sum(counts.values())}"
    for name, count in sorted(counts.items()):
        yield f"absent\t{count}\t{name}"
    for (name, reason), count in sorted(present.items()):
        yield f"present-invalid\t{count}\t{name}\t{reason}"


if __name__ == "__main__":
    cli = argparse.ArgumentParser()
    cli.add_argument("--record", action="store_true")
    opts = cli.parse_args()
    lines = list(evidence(Path(os.environ["DOTA_DIR"]).absolute().parent))
    report = "\n".join(lines) + "\n"
    if opts.record:
        EVIDENCE.write_text(report, encoding="utf8")
    elif EVIDENCE.read_text(encoding="utf8") != report:
        sys.exit("absence evidence changed")
    print("\n".join(lines[:3]))
