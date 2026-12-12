"""Check reviewed 6997 bindings against decoded replay TSVs.

Each included event and its proposed fact must pair exactly on the same tick
and emitter role in both directions across the whole corpus. This validates
the observations only. It does not infer runtime triggers or recipient grants.
"""
from collections import Counter, defaultdict
from pathlib import Path
import sys


def actor(name):
    name = name.lower()
    for prefix in (b"cdota_unit_hero_", b"npc_dota_hero_"):
        if name.startswith(prefix):
            return name[len(prefix):].replace(b"_", b"")
    return None


def check(table, directory):
    rows = [line.split(b"\t") for line in table.read_bytes().splitlines() if not line.startswith(b"#")]
    # Search only for the reviewed equations. A sound with two possible
    # owners must instead be verified with a controlled capture.
    mapping = {(edge, key, event): role for edge, key, event, role, *_ in rows}
    anchors = defaultdict(list)
    phases = {}
    for edge, key, event in mapping:
        anchors[edge, key].append(event)
        if edge == b"phase":
            phases[key.replace(b"_", b"")] = key
    names = {event for _, _, event in mapping}
    if len(names) != len(rows):
        raise ValueError("ambiguous event owner")
    missing, counts, matches, witnessed = Counter(), Counter(), defaultdict(set), set()
    paths = {p.stem: p for p in directory.glob("9*.tsv")}
    paths.update({p.stem: p for p in (directory/"batch").glob("9*.tsv")})
    for match, path in sorted(paths.items()):
        expected, heard = Counter(), Counter()
        with path.open("rb") as stream:
            for line in stream:
                if b"\ts_start\t" in line:
                    tick, _, event, ent, *_ = line.split(b"\t")
                    if event in names:
                        entity = ent.partition(b":")[2].partition(b"|")[0]
                        source = b"world" if entity == b"CWorld" else actor(entity)
                        heard[tick, event, source] += 1
                    continue
                if b"\tcombat\t" in line:
                    tick, _, kind, who, target, subject, *_ = line.split(b"\t")
                    kind, subject = kind.lower(), subject[5:]
                    caster, target = actor(who[4:]), actor(target[4:])
                elif b"\te_phase\t" in line and b"phase=true" in line:
                    tick, _, ability, *_ = line.split(b"\t")
                    stem = ability.partition(b"CDOTA_Ability_")[2].lower()
                    kind, subject = b"phase", phases.get(stem.replace(b"_", b""))
                    caster, target = stem.split(b"_")[0], None
                else:
                    continue
                for event in anchors.get((kind, subject), ()):
                    role = mapping[kind, subject, event]
                    source = {b"world": b"world", b"caster": caster, b"target": target}[role]
                    expected[tick, event, source] += 1
                    counts[event] += 1
                    matches[event].add(match)
                    witnessed.add((event, match.encode()+b":"+tick))
        for key in expected.keys() | heard.keys():
            tick, event, entity = key
            if entity is None or expected[key] != heard[key]:
                missing[event] += 1
    for _, _, event, _, count, games, witness in rows:
        if counts[event] != int(count) or len(matches[event]) != int(games) or (event,witness) not in witnessed:
            missing[event] += 1
    if missing:
        raise ValueError(sorted(e.decode() for e in missing))
    print(len(paths), "replays,", len(rows), "sound bindings,", sum(counts.values()), "starts")


if __name__ == "__main__":
    check(Path(sys.argv[1]),Path(sys.argv[2]))
