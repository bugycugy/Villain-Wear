#!/usr/bin/env python3
"""Builds data/catalog-heads.tsv: where each character head drawable of the title's `packs.rpf` is stored, so Villain
Wear can make the player a private copy of a head from the player's own game files (src/head_copy.rs). Metadata only:
file offsets, stored and inflated sizes and the inflated bytes' SHA-256; no game data.

Needs the carved index of the player's own packs.rpf (rpf9 dump: index.jsonl + blobs.bin) and the drawable name list
(entry number -> name) of tools/meshrender. Usage: gen_head_table.py DUMP_ROOT NAMES_TSV OUT_TSV
"""
import json, os, re, sys

sys.path.insert(0, os.path.expanduser("~/larp-test/cac-menu/tools/meshrender"))
import drawable as D

root, names_tsv, out = sys.argv[1:4]
d = D.Rpf9Dump(root, "packs.rpf")
idx = [json.loads(l) for l in open(os.path.join(root, "packs.rpf", "index.jsonl"))]
names = {}
for line in open(names_tsv):
    if line.startswith("#"):
        continue
    n, nm = line.rstrip("\n").split("\t")
    names.setdefault(nm, []).append(int(n))
want = sorted(n for n in names if re.search(r"(^|_)head_(fr1|mr1)_", n) and "+" not in n and not re.search(r"_(eyes|eyecap|teeth)", n) and len(names[n]) == 3)

def chunk(n):
    e = idx[n]
    return "%d:%d:%d:%s" % (e["src_off"], e["comp_len"], e["out_len"], e["sha256"][:16])

def virtual_chunks(n):
    # as D.resource, noting the entries
    k = n
    while not d.is_vstart(k):
        k -= 1
    best = k
    while k > 0 and n - k < 64 and d.ents[k - 1][0] is not None and d.ents[k - 1][1] == 65536 and not d.is_vb(k - 1):
        k -= 1
        if d.is_vstart(k):
            best = k
    k = best
    ents = []
    while not d.is_vb(k):
        ents.append(k)
        k += 1
    return ents, k

rows, skipped = [], 0
for nm in want:
    ok = True
    row = []
    for lvl, ent in enumerate(names[nm]):
        try:
            v, k = D.resource(d, ent)
            g = D.find_geometries(v)
            need = max(max(x["vb"] + x["vbsize"], x["ib"] + x["ibsize"]) for x in g)
            vents, k2 = virtual_chunks(ent)
            assert k2 == k
            p = b""
            pents = []
            kk = k
            while len(p) < need:
                p += d.blob(kk)
                pents.append(kk)
                kk += 1
            row.append((vents, pents, len(v), len(p)))
        except Exception as e:
            ok = False
            break
    if not ok:
        skipped += 1
        continue
    for lvl, (vents, pents, vl, pl) in enumerate(row):
        rows.append("%s\t%d\t%s\t%s\t%d\t%d" % (nm, lvl, ",".join(chunk(i) for i in vents), ",".join(chunk(i) for i in pents), vl, pl))

with open(out, "w") as f:
    f.write("# Villain Wear head table (tools/headcopy/gen_head_table.py): name, level (0 base, 1 +hi, 2 +lo), virtual chunks, physical chunks (src_off:stored:inflated:sha256[:16]), virtual size, physical size.\n")
    f.write("\n".join(rows) + "\n")
print(len(want), "heads,", skipped, "skipped,", len(rows), "rows")
