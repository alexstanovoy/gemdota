"""Rank unbound live keys by use. Same-tick leads are for offline review only."""
from collections import Counter, defaultdict
import csv
from pathlib import Path
import sys

from verify_witnesses import actor


def leads(live, dumps):
    with live.open() as source:
        rows = {(r["space"], r["key"]) for r in csv.DictReader(source, delimiter="\t")
                if r["space"] in ("ability", "item") and not r["roles"]}
    keys = {name.encode() for _,name in rows}
    phases = {name.replace(b"_",b""):name for name in keys}
    totals, events, counts = Counter(),Counter(),Counter()
    witnesses, games = {},defaultdict(set)
    paths = {p.stem:p for p in dumps.glob("9*.tsv")}
    paths.update({p.stem:p for p in (dumps/"batch").glob("9*.tsv")})

    def close_tick():
        for kind,key,caster,target in facts:
            totals[kind,key]+=1
            seen = set()
            for event,emitter in starts:
                if emitter==b"world":
                    role=b"world"
                elif emitter and emitter==caster:
                    role=b"caster"
                elif emitter and emitter==target:
                    role=b"target"
                else:
                    role=b"unmatched"
                pair=kind,key,event,role
                if pair in seen:
                    continue
                seen.add(pair)
                counts[pair]+=1
                games[pair].add(match)
                witnesses.setdefault(pair,match.encode()+b":"+tick)

    for match,path in sorted(paths.items()):
        tick = None
        starts,facts=[],[]
        with path.open("rb") as stream:
            for line in stream:
                stamp,_,data=line.partition(b"\t")
                tag,_,data=data.partition(b"\t")
                if tag not in (b"s_start",b"combat",b"e_phase",b"e_channel"):
                    continue
                if stamp!=tick:
                    close_tick()
                    tick=stamp
                    facts.clear()
                    starts.clear()
                if tag==b"s_start":
                    name,_,ent=data.partition(b"\t")
                    emitter=ent.partition(b":")[2].split(b"\t",1)[0].split(b"|",1)[0]
                    events[name]+=1
                    starts.append((name,b"world" if emitter==b"CWorld" else actor(emitter)))
                elif tag==b"combat":
                    fields=data.split(b"\t",4)
                    if len(fields)!=5 or fields[0] not in (b"ABILITY",b"ITEM",b"DAMAGE",b"HEAL"):
                        continue
                    key=fields[3].removeprefix(b"infl=")
                    if key in keys:
                        facts.append((fields[0].lower(),key,actor(fields[1][4:]),actor(fields[2][4:])))
                # The decoder emits e_channel only for a positive channel edge.
                elif b"phase=true" in data or tag==b"e_channel":
                    stem=data.split(b"\t",1)[0].partition(b"CDOTA_Ability_")[2].lower()
                    key=phases.get(stem.replace(b"_",b""))
                    if key:
                        facts.append((tag,key,stem.split(b"_")[0],None))
        close_tick()
    output=defaultdict(list)
    for pair,n in counts.items():
        kind,key,event,role=pair
        output[kind,key].append((n,event,role,len(games[pair]),witnesses[pair]))
    for anchor,n in totals.most_common():
        entries=sorted(output[anchor],reverse=True)
        if not entries:
            entries=[(0,b"-",b"-",0,b"-")]
        for hit,event,role,sources,first in entries:
            print(*(s.decode() for s in anchor),n,event.decode(),role.decode(),hit,events[event],sources,first.decode(),sep="\t")


if __name__=="__main__":
    leads(Path(sys.argv[1]),Path(sys.argv[2]))
