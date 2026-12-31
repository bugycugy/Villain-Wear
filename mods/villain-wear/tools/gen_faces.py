#!/usr/bin/env python3
"""Builds data/catalog-faces.tsv (and optionally updates data/builtin-tsv.zlib) for Villain Wear Face-Swap.

Extracts all adult standard-rig (`fr1` female, `mr1` male) swappable faces from:
  - Game archives (`/mnt/game/Games/Goose-recovered/rpf9/packs.rpf`):
      * Main MetaPed PSIN (entries 143652..143801)
      * Wardrobe Map PSIN (entries 143819..143837)
      * Model Table PSIN  (entries 143839..143854)
      * All 2,715 `0DRP` ped kit packs (entries 361..3968)
  - Drawable name index (`~/.cache/vw-render/drawables-*.tsv`)
  - Villain Wear tables (`people_facts.rs`, `minor_facts.rs`, `skin_match_logic.rs`,
    `villain-wear-story-cast.tsv`, `catalog-people-models.tsv`, `catalog-models.tsv`)
  - Modmee 0.43.7 data tables (GPL-3.0-or-later, credit KLVS / Z-ROX / Modmee):
    `male_colours.inc` (`BN_SKIN`), `people_slots.inc`, `people_tags.inc`, `modmee_people.txt`
  - Kerosene 0.15.0-alpha data tables (MIT): `ped_bodies.inc`, `peds.txt`

Hard safety gates (fail-closed):
  - ONLY worn `0x378AD10C` (`HEADS`) items whose resolved drawable chain is strictly `fr1` or `mr1`.
  - Excludes all `CHILD_ITEMS`, `CHILD_MODELS`, child/infant/XXL/bodybuilder `ped_bodies.inc` models,
    minor-named models, mannequins, `LUCIA_HEAD`, `JASON_HEAD`, and all `player_*` protagonist heads.
  - Excludes unworn parent templates that never appear in a ped outfit.
  - Companion `face_part` (`0xEA24B45E`), `teeth` (`0x96EDAE5C`), and `skintone` (`0x2B7F9BC8`) are
    selected preferentially from the chosen `owner_model_key`'s own kit so pinning the donor streams all
    companion pieces together.

Usage:
  python3 tools/gen_faces.py [--out data/catalog-faces.tsv] [--rebuild-builtin] [--stats]
"""

import argparse
import collections
import json
import os
import re
import struct
import sys
import zlib
from pathlib import Path

BASE_VAR = 0x44E21C90
HEAD_SLOT = 0x378AD10C
FACE_SLOT = 0xEA24B45E
TEETH_SLOT = 0x96EDAE5C
SKIN_SLOT = 0x2B7F9BC8
UPPER_SLOT = 0x3817131D
LOWER_SLOT = 0x44925BFD

LUCIA_HEAD = 0x144E6EE3
LUCIA_FACE = 0x9B098D4E
LUCIA_TEETH = 0x9A20772D
JASON_HEAD = 0x1FFA54DC
JASON_FACE = 0x90355D25
JASON_TEETH = 0x9BB292B4

VBASE = 0x50000000
MAIN_METAPED_RANGE = (143652, 143801)
WARDROBE_MAP_RANGE = (143819, 143837)
MODEL_TABLE_RANGE = (143839, 143854)
KITS_RANGE = (361, 3968)

RIG_RE = re.compile(r"_(fr1|mr1|fb1|fo1|mb1|mo1|fc1|mc1|fk1|mk1|fi1|mi1|fsk1|msk1)(?:_|$)")
MINOR_NAME_RE = re.compile(r"(^|_)(kid|child|toddler|baby|infant|mannequin)(_|$)")

AMBIENT_PREFIXES = (
    "a_", "s_", "g_", "ie_", "ex_", "cmp_", "ci_", "fro_", "act_", "sws_", "cti_", "ag_", "csc_",
)

ACRONYMS = {
    "dj": "DJ", "vip": "VIP", "swat": "SWAT", "bj": "BJ", "bjj": "BJJ",
    "lc": "LC", "sj": "SJ", "mc": "MC", "dwnply": "DWNPLY", "tv": "TV",
    "bu": "BU", "ej": "EJ", "jr": "Jr.", "sr": "Sr.", "dr": "Dr.",
    "s4s": "S4S", "tr1": "TR1",
}

STORY_TOKEN_FIXES = {
    "lucias": "Lucia's",
    "manuels": "Manuel's",
    "senators": "Senator's",
    "hammerlady": "Hammer Lady",
    "hotelwoman": "Hotel Woman",
    "firewitch": "Fire Witch",
    "watchdealer": "Watch Dealer",
    "dirtycop": "Dirty Cop",
    "dealergoon": "Dealer Goon",
    "tourguard": "Tour Guard",
    "theimmigrator": "The Immigrator",
    "felixtheten": "Felix the Ten",
    "valentinabodyguard": "Valentina Bodyguard",
    "exassist": "Ex-Assistant",
}

STORY_CAST_POLISH = {
    "Bar Aviator1": "Bar Aviator #1",
    "Bar Aviator2": "Bar Aviator #2",
    "Bar Aviator4": "Bar Aviator #4",
    "Cal Brother In Law": "Cal's Brother-in-Law",
    "Cal Sister": "Cal's Sister",
    "Dealergoon Joe": "Dealer Goon Joe",
    "Dealergoon Milton": "Dealer Goon Milton",
    "Dirtycop #1": "Dirty Cop #1",
    "Dirtycop #2": "Dirty Cop #2",
    "DJ Sj Manager": "DJ SJ Manager",
    "Dr Merle": "Dr. Merle",
    "Dr Ray Dangelo": "Dr. Ray Dangelo",
    "Ej Billysgang": "EJ (Billy's Gang)",
    "Felixtheten": "Felix the Ten",
    "Firewitch": "Fire Witch",
    "Hammerlady": "Hammer Lady",
    "Hotelwoman": "Hotel Woman",
    "Jimmy Speargunguy": "Jimmy Speargun Guy",
    "Kd": "KD",
    "Lucia Dad": "Lucia's Dad",
    "Party Exassist": "Party Ex-Assistant",
    "Tal DJ Bd": "Tal DJ BD",
    "Tal DJ Sj": "Tal DJ SJ",
    "Tal Kb": "Tal KB",
    "Tal Sr": "Tal Sr.",
    "Theimmigrator": "The Immigrator",
    "Watchdealer": "Watch Dealer",
}

ETHNICITY_RE = re.compile(r"_(cau|lat|afr|asi|mea|sas|ind)_(\d{3})_")

# Fallback skin tone medians (derived from BN_SKIN) for people_tags.inc skin groups 1..6 and drawable ethnicity tokens.
TAG_SKIN_FALLBACK = {
    1: (141, (175, 129, 115)),  # cau
    2: (122, (150, 114, 90)),   # lat
    3: (75, (98, 67, 54)),      # afr
    4: (138, (173, 128, 101)),  # asi
    5: (123, (152, 115, 90)),   # mea
    6: (100, (124, 89, 72)),    # sas
}
ETHNICITY_SKIN_FALLBACK = {
    "cau": TAG_SKIN_FALLBACK[1],
    "lat": TAG_SKIN_FALLBACK[2],
    "afr": TAG_SKIN_FALLBACK[3],
    "asi": TAG_SKIN_FALLBACK[4],
    "mea": TAG_SKIN_FALLBACK[5],
    "sas": TAG_SKIN_FALLBACK[6],
    "ind": TAG_SKIN_FALLBACK[6],
}

# All disk TSVs embedded in data/builtin-tsv.zlib (must match data_files::swap_tests).
BUILTIN_TSV_FILES = [
    "catalog-wear.tsv",
    "catalog-models.tsv",
    "catalog-basemesh.tsv",
    "catalog-tattoo-zones.tsv",
    "catalog-tattoo-covers.tsv",
    "catalog-owner-names.tsv",
    "catalog-people.tsv",
    "catalog-people-models.tsv",
    "catalog-faces.tsv",
    "villain-wear-story-cast.tsv",
    "villain-wear-furry.tsv",
    "villain-wear-fur-palette.tsv",
    "villain-wear-anims.tsv",
    "villain-wear-unavailable.tsv",
    "villain-wear-capture-unwearable.tsv",
    "villain-wear-pack-owners.tsv",
    "villain-wear-heights.tsv",
    "catalog-heads.tsv",
]

M64 = (1 << 64) - 1


def _rotl64(x, r):
    return ((x << r) | (x >> (64 - r))) & M64


def _fmix64(k):
    k ^= k >> 33
    k = (k * 0xFF51AFD7ED558CCD) & M64
    k ^= k >> 33
    k = (k * 0xC4CEB9FE1A85EC53) & M64
    return k ^ (k >> 33)


def name64(s):
    """MurmurHash3_x64_128 (seed 0) low 64 bits of lower-cased ASCII string."""
    data = s.lower().encode("utf-8")
    n = len(data)
    h1 = h2 = 0
    c1, c2 = 0x87C37B91114253D5, 0x4CF5AD432745937F
    for i in range(n // 16):
        k1, k2 = struct.unpack_from("<QQ", data, i * 16)
        k1 = (_rotl64((k1 * c1) & M64, 31) * c2) & M64
        h1 ^= k1
        h1 = (((_rotl64(h1, 27) + h2) & M64) * 5 + 0x52DCE729) & M64
        k2 = (_rotl64((k2 * c2) & M64, 33) * c1) & M64
        h2 ^= k2
        h2 = (((_rotl64(h2, 31) + h1) & M64) * 5 + 0x38495AB5) & M64
    t = data[(n // 16) * 16:]
    if len(t) > 8:
        h2 ^= (_rotl64((int.from_bytes(t[8:], "little") * c2) & M64, 33) * c1) & M64
    if t:
        h1 ^= (_rotl64((int.from_bytes(t[:8], "little") * c1) & M64, 31) * c2) & M64
    h1 ^= n
    h2 ^= n
    h1 = (h1 + h2) & M64
    h2 = (h2 + h1) & M64
    h1, h2 = _fmix64(h1), _fmix64(h2)
    return (h1 + h2) & M64


def luma(r, g, b):
    return max(0, min(255, int(round(0.299 * r + 0.587 * g + 0.114 * b))))


def parse_rust_hex_array(path, const_name, width):
    text = Path(path).read_text(encoding="utf-8")
    m = re.search(rf"pub const {const_name}:.*?\[(.*?)\];", text, re.S)
    if not m:
        raise RuntimeError(f"{const_name} not found in {path}")
    return {int(x, 16) for x in re.findall(rf"0x([0-9a-fA-F]{{{width}}})", m.group(1))}


def clean_story_name_from_model(mname):
    raw = mname[3:] if mname.startswith("cs_") else mname
    parts = [p for p in raw.split("_") if p]
    suffix = ""
    if len(parts) >= 2 and parts[-1].lower() == "billysgang":
        parts = parts[:-1]
        suffix = " (Billy's Gang)"
    out = []
    for p in parts:
        low = p.lower()
        if low in STORY_TOKEN_FIXES:
            out.append(STORY_TOKEN_FIXES[low])
        elif low in ACRONYMS:
            out.append(ACRONYMS[low])
        elif p.isdigit():
            out.append(f"#{int(p)}")
        else:
            m = re.match(r"^([a-zA-Z]+)(\d+)$", p)
            if m and low not in ACRONYMS:
                stem, num = m.group(1), int(m.group(2))
                stem_fmt = STORY_TOKEN_FIXES.get(stem.lower(), stem[:1].upper() + stem[1:])
                out.append(f"{stem_fmt} #{num}")
            else:
                out.append(p[:1].upper() + p[1:])
    return (" ".join(out).strip() + suffix).strip()


def load_reference_tables(repo, modmee, kerosene):
    refs = {}
    pf = repo / "cac-menu/core/src/people_facts.rs"
    mf = repo / "cac-menu/core/src/minor_facts.rs"
    refs["facts_heads"] = parse_rust_hex_array(pf, "HEADS", 8)
    refs["body_upper"] = parse_rust_hex_array(pf, "BODY_UPPER", 8)
    refs["body_lower"] = parse_rust_hex_array(pf, "BODY_LOWER", 8)
    refs["child_items"] = parse_rust_hex_array(mf, "CHILD_ITEMS", 8)
    refs["child_models"] = parse_rust_hex_array(mf, "CHILD_MODELS", 16)
    refs["adult_models"] = parse_rust_hex_array(mf, "ADULT_MODELS", 16)

    # Measured brightness table (SKIN in skin_match_logic.rs)
    sm_text = (repo / "src/skin_match_logic.rs").read_text(encoding="utf-8")
    refs["skin"] = {
        int(h, 16): (int(z), int(b))
        for h, z, b in re.findall(r"\(0x([0-9a-fA-F]{8}), (\d), (\d+)\)", sm_text)
    }

    # Measured RGB + texture hash table (BN_SKIN in Modmee male_colours.inc)
    bn_skin = {}
    bn_by_tex = {}
    brightness_rgbs = collections.defaultdict(list)
    mc_path = modmee / "source/src/male_colours.inc"
    if mc_path.exists():
        mc_text = mc_path.read_text(encoding="utf-8")
        for h, _v, pr, r, g, b, tex in re.findall(
            r"\{0x([0-9a-fA-F]{8})u, 0x([0-9a-fA-F]{8})u, (-?\d+), (\d+), (\d+), (\d+)\},\s*//\s*([0-9a-fA-F]{16})",
            mc_text,
        ):
            ih, ipr, ir, ig, ib, itex = int(h, 16), int(pr), int(r), int(g), int(b), int(tex, 16)
            bn_skin[ih] = (ipr, (ir, ig, ib))
            bn_by_tex.setdefault(itex, (ir, ig, ib))
            if ipr == 2:
                brightness_rgbs[luma(ir, ig, ib)].append((ir, ig, ib))
    refs["bn_skin"] = bn_skin
    refs["bn_by_tex"] = bn_by_tex
    # Build smooth brightness -> median RGB fallback ramp
    ramp = []
    for br in sorted(brightness_rgbs):
        vs = brightness_rgbs[br]
        rs = sorted(x[0] for x in vs)
        gs = sorted(x[1] for x in vs)
        bs = sorted(x[2] for x in vs)
        mid = len(vs) // 2
        ramp.append((br, (rs[mid], gs[mid], bs[mid])))
    refs["rgb_ramp"] = ramp

    # Backup slots from Modmee people_slots.inc
    backup_slots = {}
    ps_path = modmee / "source/src/people_slots.inc"
    if ps_path.exists():
        for h, s in re.findall(r"\{0x([0-9A-Fa-f]{8})u, 0x([0-9A-Fa-f]{8})u\}", ps_path.read_text(encoding="utf-8")):
            backup_slots[int(h, 16)] = int(s, 16)
    refs["backup_slots"] = backup_slots

    # People skin/sex/age tags from Modmee people_tags.inc
    tags = {}
    pt_path = modmee / "source/src/people_tags.inc"
    if pt_path.exists():
        for nm, sx, age, sk in re.findall(r'\{"([a-z0-9_]+)", (\d), (\d), (\d)\}', pt_path.read_text(encoding="utf-8")):
            tags[nm] = (int(sx), int(age), int(sk))
    refs["people_tags"] = tags

    # Clean story display names from villain-wear-story-cast.tsv
    story_names = {}
    sc_path = repo / "data/villain-wear-story-cast.tsv"
    if sc_path.exists():
        for line in sc_path.read_text(encoding="utf-8").splitlines():
            if not line.strip() or line.startswith("#"):
                continue
            cols = line.split("\t")
            if len(cols) >= 3:
                mk = int(cols[0], 16)
                story_names[mk] = cols[2].strip()
    refs["story_names"] = story_names

    # Model names and labels across all tables
    mkey_to_name = {}
    mkey_to_label = {}
    ped_body = {}

    def add_mname(n):
        n = n.strip().lower()
        if not n or "||" in n:
            return
        mkey_to_name[name64(n)] = n

    pb_path = kerosene / "src/ped_bodies.inc"
    if pb_path.exists():
        for line in pb_path.read_text(encoding="utf-8").splitlines():
            m = re.search(r"\{0x([0-9A-Fa-f]{8})u, '(.)', (\d+)\},\s*//\s*([a-z0-9_]+)", line)
            if m:
                nm = m.group(4).lower()
                add_mname(nm)
                ped_body[name64(nm)] = m.group(2)

    peds_txt = kerosene / "data/peds.txt"
    if peds_txt.exists():
        for line in peds_txt.read_text(encoding="utf-8").splitlines():
            if "|" in line and not line.startswith("#"):
                add_mname(line.split("|")[1])

    for p in (repo / "data/catalog-models.tsv", repo / "data/catalog-people-models.tsv"):
        if not p.exists():
            continue
        for line in p.read_text(encoding="utf-8").splitlines():
            if not line.strip() or line.startswith("#"):
                continue
            cols = line.split("\t")
            if len(cols) >= 2 and cols[1].strip():
                add_mname(cols[1])
                if len(cols) >= 3 and cols[2].strip():
                    mk = int(cols[0], 16)
                    mkey_to_label.setdefault(mk, cols[2].strip())

    mp_txt = modmee / "plugins/modmee_people.txt"
    if mp_txt.exists():
        for line in mp_txt.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line[0] in "#;":
                continue
            nm, _, lbl = line.partition("=")
            nm = nm.strip().lower()
            add_mname(nm)
            if lbl.strip():
                mkey_to_label.setdefault(name64(nm), lbl.strip())

    refs["mkey_to_name"] = mkey_to_name
    refs["mkey_to_label"] = mkey_to_label
    refs["ped_body"] = ped_body
    return refs


def rgb_from_brightness(br, ramp):
    if not ramp:
        return (194, 146, 118)
    best = min(ramp, key=lambda kv: abs(kv[0] - br))
    return best[1]


def load_drawables(paths):
    dname = {}
    for p in paths:
        if not os.path.exists(p):
            continue
        with open(p, encoding="utf-8") as fh:
            for line in fh:
                if not line.strip() or line.startswith("#"):
                    continue
                _, nm = line.rstrip("\n").split("\t")
                dname.setdefault(name64(nm), nm)
    return dname


class PacksArchive:
    def __init__(self, packs_dir):
        self.idx = [json.loads(line) for line in open(os.path.join(packs_dir, "index.jsonl"), encoding="utf-8")]
        self.bf = open(os.path.join(packs_dir, "blobs.bin"), "rb")

    def read_blob(self, i):
        e = self.idx[i]
        self.bf.seek(e["pack_off"])
        return self.bf.read(e["out_len"])

    def read_range(self, a, b):
        buf = bytearray()
        for i in range(a, b + 1):
            buf += self.read_blob(i)
        return bytes(buf)

    def close(self):
        self.bf.close()


def parse_packs(packs_dir, refs, dname):
    arc = PacksArchive(packs_dir)
    try:
        # 1. Main MetaPed PSIN (base-resident item records)
        mp = arc.read_range(*MAIN_METAPED_RANGE)
        mp = mp[: struct.unpack_from(">I", mp, 4)[0]]
        msecs, mo = [], 0x10
        while struct.unpack_from("<I", mp, mo)[0] == 0xAAAAAAAA:
            msecs.append(struct.unpack_from("<II", mp, mo + 8))
            mo += 16
        mbases = [mo + struct.unpack_from("<I", mp, 0x0C)[0]]
        for _, sz in msecs:
            mbases.append(mbases[-1] + sz)

        main_recs = {}
        for si, (tp, sz) in enumerate(msecs):
            if tp != 0xF795E8BA:
                continue
            b = mbases[si]
            for ki in range(sz // 0x58):
                ro = b + ki * 0x58
                k, parent, _, ecnt, eptr = struct.unpack_from("<IIIIQ", mp, ro)
                slot, = struct.unpack_from("<I", mp, ro + 0x18)
                elems = []
                if eptr and ecnt:
                    esec = (eptr & 0xFFFFF) - 2
                    if 0 <= esec < len(msecs):
                        ea = mbases[esec] + (eptr >> 20)
                        if ea + ecnt * 0xB8 <= len(mp):
                            for j in range(ecnt):
                                x = ea + j * 0xB8
                                var, = struct.unpack_from("<I", mp, x + 0x2C)
                                m64, = struct.unpack_from("<Q", mp, x + 0x34)
                                elems.append((var, m64))
                main_recs[k] = (parent, slot, elems)

        # 2. Wardrobe Map PSIN (wardrobe_hash -> pack look IDs)
        wd = arc.read_range(*WARDROBE_MAP_RANGE)
        wd = wd[: struct.unpack_from(">I", wd, 4)[0]]
        wsecs, wo = [], 0x10
        while struct.unpack_from("<I", wd, wo)[0] == 0xAAAAAAAA:
            wsecs.append(struct.unpack_from("<II", wd, wo + 8))
            wo += 16
        wfirst = struct.unpack_from("<I", wd, 0x0C)[0]
        wbases = [None, wo, wo + wfirst]
        for _, sz in wsecs:
            wbases.append(wbases[-1] + sz)
        look_to_wh = collections.defaultdict(set)
        for i in range(wfirst // 0x18):
            wh, _z, cnt, _cap, ptr = struct.unpack_from("<IIIIQ", wd, wo + i * 0x18)
            if wh == 0 or cnt == 0:
                continue
            base = wbases[ptr & 0xFFFFF] + (ptr >> 20)
            for j in range(cnt):
                _ml, pl = struct.unpack_from("<II", wd, base + j * 0x20)
                look_to_wh[pl].add(wh)

        # 3. Model Table PSIN (0x180-byte rows: mkey, joaat, wardrobe_hash)
        md = arc.read_range(*MODEL_TABLE_RANGE)
        md = md[: struct.unpack_from(">I", md, 4)[0]]
        wh_to_models = collections.defaultdict(list)
        mkey_to_name = refs["mkey_to_name"]
        for r in range(0xFE700 // 0x180):
            off = 0x40 + r * 0x180
            mkey, _mjoaat, wh = struct.unpack_from("<QII", md, off)
            if mkey:
                wh_to_models[wh].append((mkey, mkey_to_name.get(mkey, "")))

        # 4. All 2,715 `0DRP` ped kit packs in KITS_RANGE
        drp_ranges = []
        cur = None
        for i in range(KITS_RANGE[0], KITS_RANGE[1] + 1):
            e = arc.idx[i]
            if e.get("pack_off") is None:
                continue
            arc.bf.seek(e["pack_off"] + 0x10)
            if e["out_len"] >= 0x50 and arc.bf.read(4) == b"0DRP":
                if cur is not None:
                    drp_ranges.append((cur, i - 1))
                cur = i
        if cur is not None:
            drp_ranges.append((cur, KITS_RANGE[1]))

        global_items = {}
        packs_parsed = []
        for a, b in drp_ranges:
            d = arc.read_range(a, b)
            _ps, _pe, pb = struct.unpack_from("<QQQ", d, 0x28)
            _ns, _ne, nb = struct.unpack_from("<HHH", d, 0x48)
            blocks = []
            for bi in range(nb):
                t, n, p = struct.unpack_from("<IIQ", d, pb - VBASE + bi * 16)
                blocks.append((t, p - VBASE, n))

            p_items = set()
            for t, off, sz in blocks:
                if t != 0xF795E8BA:
                    continue
                for ki in range(sz // 0x58):
                    ro = off + ki * 0x58
                    k, parent, ecnt, _ecap, eptr = struct.unpack_from("<IIIIQ", d, ro)
                    slot, = struct.unpack_from("<I", d, ro + 0x18)
                    elems = []
                    if eptr and ecnt:
                        bi = (eptr & 0xFFFFF) - 1
                        if 0 <= bi < len(blocks):
                            ea = blocks[bi][1] + (eptr >> 20)
                            if ea + ecnt * 0xB8 <= len(d):
                                for j in range(ecnt):
                                    x = ea + j * 0xB8
                                    var, = struct.unpack_from("<I", d, x + 0x00)
                                    m64, m2 = struct.unpack_from("<QQ", d, x + 0x08)
                                    elems.append((var, m64, m2))
                    p_items.add(k)
                    if k not in global_items:
                        global_items[k] = (parent, slot, elems)
                    else:
                        gp, gs, ge = global_items[k]
                        global_items[k] = (gp or parent, gs or slot, ge or elems)

            looks = []
            outfits = {}
            for t, off, sz in blocks:
                if t != 0xA9D57751:
                    continue
                for oi in range(sz // 0x50):
                    oo = off + oi * 0x50
                    lid, plid = struct.unpack_from("<II", d, oo)
                    pcnt, _pcap, pptr = struct.unpack_from("<IIQ", d, oo + 0x38)
                    looks.append(lid)
                    pcs = []
                    if pptr and pcnt:
                        bi = (pptr & 0xFFFFF) - 1
                        if 0 <= bi < len(blocks):
                            pa = blocks[bi][1] + (pptr >> 20)
                            if pa + pcnt * 8 <= len(d):
                                for j in range(pcnt):
                                    pcs.append(struct.unpack_from("<II", d, pa + j * 8))
                    outfits[lid] = (plid, pcs)

            cand_wh = None
            for lid in looks:
                ws = look_to_wh.get(lid)
                if ws:
                    cand_wh = set(ws) if cand_wh is None else (cand_wh & ws)
            p_models = []
            if cand_wh:
                for wh in cand_wh:
                    p_models.extend(wh_to_models.get(wh, []))
            packs_parsed.append((a, p_models, p_items, outfits))

        return main_recs, global_items, packs_parsed
    finally:
        arc.close()


def is_banned_model(mkey, mname, refs):
    if mkey in refs["child_models"]:
        return True
    if refs["ped_body"].get(mkey) in ("M", "F", "b", "k", "i"):
        return True
    if mname and MINOR_NAME_RE.search(mname):
        return True
    return False


def build_faces(refs, dname, main_recs, global_items, packs_parsed):
    child_items = refs["child_items"]
    body_upper = refs["body_upper"]
    body_lower = refs["body_lower"]
    skin = refs["skin"]
    bn_skin = refs["bn_skin"]
    bn_by_tex = refs["bn_by_tex"]
    rgb_ramp = refs["rgb_ramp"]
    people_tags = refs["people_tags"]
    story_names = refs["story_names"]
    mkey_to_label = refs["mkey_to_label"]

    def resolve_global(k):
        cur = k
        slot = 0
        drs = []
        m2s = []
        seen = set()
        while cur and cur not in seen:
            seen.add(cur)
            if cur in global_items:
                p, s, el = global_items[cur]
                if not slot and s:
                    slot = s
                for _v, m64, m2 in el:
                    if m64:
                        drs.append(dname.get(m64, f"0x{m64:016x}"))
                    if m2:
                        m2s.append(m2)
            elif cur in main_recs:
                p, s, el = main_recs[cur]
                if not slot and s:
                    slot = s
                for _v, m64 in el:
                    if m64:
                        drs.append(dname.get(m64, f"0x{m64:016x}"))
            else:
                break
            if p in (0, BASE_VAR):
                break
            cur = p
        return slot, drs, m2s

    all_keys = set(global_items.keys()) | set(main_recs.keys())
    slot_cache = {}
    head_rigs = {}
    head_m2s = {}
    for k in all_keys:
        sl, drs, m2s = resolve_global(k)
        slot_cache[k] = sl or refs["backup_slots"].get(k, 0)
        if slot_cache[k] == HEAD_SLOT:
            rigs = {RIG_RE.search(dn).group(1) for dn in drs if RIG_RE.search(dn)}
            if len(rigs) == 1:
                head_rigs[k] = next(iter(rigs))
                if m2s:
                    head_m2s[k] = m2s

    # Collect per-head worn metadata across all 2,715 packs
    head_models_all = collections.defaultdict(set)          # head -> all (mkey, mname) whose outfits wear it
    head_banned_touch = set()                               # heads worn by any banned/child/XXL/minor-item kit
    head_player_models = collections.defaultdict(set)       # head -> player_* models wearing it
    head_vars = collections.defaultdict(collections.Counter)
    # Per-(head, mkey) companion stats so we pick companions that live inside the chosen owner's pack!
    pair_face = collections.defaultdict(collections.Counter)
    pair_teeth = collections.defaultdict(collections.Counter)
    pair_skin = collections.defaultdict(collections.Counter)
    pair_upper = collections.defaultdict(collections.Counter)
    pair_lower = collections.defaultdict(collections.Counter)
    pair_outfit_count = collections.Counter()
    # Global companion fallbacks
    glob_face = collections.defaultdict(collections.Counter)
    glob_teeth = collections.defaultdict(collections.Counter)
    glob_skin = collections.defaultdict(collections.Counter)
    glob_upper = collections.defaultdict(collections.Counter)
    glob_lower = collections.defaultdict(collections.Counter)

    for _pack_idx, p_models, p_items, outfits in packs_parsed:
        # Check if this pack belongs to any banned model (child, infant, XXL, bodybuilder, minor-named, mannequin)
        pack_has_banned_model = any(is_banned_model(mk, mn, refs) for mk, mn in p_models)

        def expand_outfit(lid):
            chain, seen, cur = [], set(), lid
            while cur and cur not in seen and cur in outfits:
                seen.add(cur)
                plid, pcs = outfits[cur]
                chain.append(pcs)
                cur = plid
            out = []
            for pcs in reversed(chain):
                out.extend(pcs)
            return out

        pack_worn_heads = set()
        pack_worn_uppers = []
        pack_worn_lowers = []
        pack_worn_skins = []

        for lid in outfits:
            pcs = expand_outfit(lid)
            hs, fs, ts, sks, ups, lows = [], [], [], [], [], []
            for ih, iv in pcs:
                sl = slot_cache.get(ih, 0)
                if sl == HEAD_SLOT:
                    hs.append((ih, iv))
                elif sl == FACE_SLOT:
                    fs.append((ih, iv))
                elif sl == TEETH_SLOT:
                    ts.append(ih)
                elif sl == SKIN_SLOT:
                    sks.append(ih)
                elif sl == UPPER_SLOT or ih in body_upper:
                    ups.append(ih)
                elif sl == LOWER_SLOT or ih in body_lower:
                    lows.append(ih)

            pack_worn_uppers.extend(ups)
            pack_worn_lowers.extend(lows)
            pack_worn_skins.extend(sks)

            if not hs:
                continue
            hh, hv = hs[-1]
            pack_worn_heads.add(hh)
            if pack_has_banned_model:
                head_banned_touch.add(hh)
            head_vars[hh][hv] += 1

            for mk, mn in p_models:
                head_models_all[hh].add((mk, mn))
                pair_outfit_count[(hh, mk)] += 1
                if mn.startswith("player_"):
                    head_player_models[hh].add(mn)
                if fs:
                    pair_face[(hh, mk)][fs[-1]] += 1
                if ts:
                    pair_teeth[(hh, mk)][ts[-1]] += 1
                if sks:
                    pair_skin[(hh, mk)][sks[-1]] += 1
                if ups:
                    pair_upper[(hh, mk)][ups[-1]] += 1
                if lows:
                    pair_lower[(hh, mk)][lows[-1]] += 1

            if fs:
                glob_face[hh][fs[-1]] += 1
            if ts:
                glob_teeth[hh][ts[-1]] += 1
            if sks:
                glob_skin[hh][sks[-1]] += 1
            if ups:
                glob_upper[hh][ups[-1]] += 1
            if lows:
                glob_lower[hh][lows[-1]] += 1

        # Sub-outfit composition at pack level (e.g. cs_mandy puts body upper/lower & skintone in separate sub-outfits)
        if len(pack_worn_heads) == 1:
            hh = next(iter(pack_worn_heads))
            for u in pack_worn_uppers:
                glob_upper[hh][u] += 1
                for mk, _ in p_models:
                    pair_upper[(hh, mk)][u] += 1
            for lw in pack_worn_lowers:
                glob_lower[hh][lw] += 1
                for mk, _ in p_models:
                    pair_lower[(hh, mk)][lw] += 1
            for sk in pack_worn_skins:
                glob_skin[hh][sk] += 1
                for mk, _ in p_models:
                    pair_skin[(hh, mk)][sk] += 1
        elif pack_worn_heads:
            # Multi-head pack: only propagate upper/lower/skintone when unambiguous across the pack
            up_brights = {skin[u][1] for u in pack_worn_uppers if u in skin}
            if len(up_brights) == 1:
                u0 = next(u for u in pack_worn_uppers if u in skin)
                for hh in pack_worn_heads:
                    glob_upper[hh][u0] += 1
                    for mk, _ in p_models:
                        pair_upper[(hh, mk)][u0] += 1
            low_brights = {skin[lw][1] for lw in pack_worn_lowers if lw in skin}
            if len(low_brights) == 1:
                l0 = next(lw for lw in pack_worn_lowers if lw in skin)
                for hh in pack_worn_heads:
                    glob_lower[hh][l0] += 1
                    for mk, _ in p_models:
                        pair_lower[(hh, mk)][l0] += 1
            if len(set(pack_worn_skins)) == 1:
                s0 = pack_worn_skins[0]
                for hh in pack_worn_heads:
                    glob_skin[hh][s0] += 1
                    for mk, _ in p_models:
                        pair_skin[(hh, mk)][s0] += 1

    # Filter to strictly safe adult fr1 / mr1 worn faces
    raw_entries = []
    stats = collections.Counter()

    for hh in sorted(head_models_all):
        rig = head_rigs.get(hh)
        if rig not in ("fr1", "mr1"):
            stats["skip_rig"] += 1
            continue
        if hh in child_items or hh in (LUCIA_HEAD, JASON_HEAD):
            stats["skip_stock_or_child_item"] += 1
            continue
        if hh in head_banned_touch:
            stats["skip_banned_model_or_child_kit"] += 1
            continue
        ms = head_models_all[hh]
        named_ms = [(mk, mn) for mk, mn in ms if mn]
        if named_ms and all(mn.startswith("player_") for _mk, mn in named_ms):
            stats["skip_player_lead"] += 1
            continue

        gender = "F" if rig == "fr1" else "M"
        other_face = JASON_FACE if gender == "F" else LUCIA_FACE
        other_teeth = JASON_TEETH if gender == "F" else LUCIA_TEETH

        # Determine source (story vs ambient)
        cs_models = [(mk, mn) for mk, mn in ms if mn.startswith("cs_")]
        non_cs_named = [(mk, mn) for mk, mn in ms if mn and not mn.startswith("cs_")]
        has_ambient_class = any(mn.startswith(AMBIENT_PREFIXES) for _mk, mn in non_cs_named)
        is_story = bool(cs_models) and not has_ambient_class and len(non_cs_named) <= 2

        # Choose the single best owner_model_key (guaranteed non-zero so pack_hold can always stream it)
        if is_story:
            # Prefer story model in villain-wear-story-cast.tsv, then shorter/cleaner name, then more outfits
            def story_owner_rank(item):
                mk, mn = item
                in_cast = mk in story_names
                has_face = bool(pair_face[(hh, mk)])
                return (
                    not in_cast,
                    not has_face,
                    -pair_outfit_count[(hh, mk)],
                    len(mn),
                    mn,
                    mk,
                )

            owner_key, owner_name = min(cs_models, key=story_owner_rank)
            source = "story"
            residency = "base" if hh in main_recs else "pack"
        else:
            source = "ambient"
            street_models = [(mk, mn) for mk, mn in ms if mn.startswith(("a_f_", "a_m_"))]
            # Common free-roam street ambient heads (or Main MetaPed) are marked base ("Instant");
            # rare single-model/mission/event/service/gang ambient heads are marked pack.
            is_base = (hh in main_recs) or (bool(street_models) and len(ms) >= 2)
            residency = "base" if is_base else "pack"

            # Prefer a named adult street/genpop model whose kit also carries the companion face_part
            def amb_owner_rank(item):
                mk, mn = item
                has_face = bool(pair_face[(hh, mk)])
                is_genpop = ("genpop" in mn)
                is_street = mn.startswith(("a_f_", "a_m_"))
                is_named = bool(mn)
                is_listed_adult = mk in refs["adult_models"]
                return (
                    not has_face,
                    not is_named,
                    not is_street,
                    not is_genpop,
                    not is_listed_adult,
                    -pair_outfit_count[(hh, mk)],
                    mn,
                    mk,
                )

            owner_key, owner_name = min(ms, key=amb_owner_rank)

        if owner_key in refs["child_models"]:
            stats["skip_child_owner"] += 1
            continue

        head_var = head_vars[hh].most_common(1)[0][0] if head_vars[hh] else BASE_VAR
        if head_var == 0:
            head_var = BASE_VAR

        # Pick companion face_part, teeth, skintone from chosen owner's kit first, then global fallback
        def pick_face(counter):
            for (fh, fv), _cnt in counter.most_common():
                if fh and fh not in child_items and fh != other_face:
                    return (fh, fv or BASE_VAR)
            return None

        def pick_teeth(counter):
            for th, _cnt in counter.most_common():
                if th and th not in child_items and th != other_teeth:
                    return th
            return None

        def pick_skin_hash(counter):
            for sh, _cnt in counter.most_common():
                if sh and sh not in child_items:
                    return sh
            return None

        face_part = pick_face(pair_face[(hh, owner_key)]) or pick_face(glob_face[hh])
        teeth = pick_teeth(pair_teeth[(hh, owner_key)]) or pick_teeth(glob_teeth[hh])
        skintone = pick_skin_hash(pair_skin[(hh, owner_key)]) or pick_skin_hash(glob_skin[hh])

        # Resolve brightness & RGB swatch:
        #   direct SKIN -> head m2 texture -> owner upper SKIN -> owner lower SKIN
        #   -> people_tags -> direct head/face drawable ethnicity -> neutral fallback
        brightness = None
        rgb = None
        bright_src = "none"

        if hh in skin:
            brightness = skin[hh][1]
            if hh in bn_skin:
                rgb = bn_skin[hh][1]
            bright_src = "head_skin"
        else:
            for m2 in head_m2s.get(hh, ()):
                if m2 in bn_by_tex:
                    rgb = bn_by_tex[m2]
                    brightness = luma(*rgb)
                    bright_src = "m2_tex"
                    break
        if brightness is None:
            # Try owner's pack uppers, then global uppers, then lowers
            for cnt in (pair_upper[(hh, owner_key)], glob_upper[hh]):
                for uh, _ in cnt.most_common():
                    if uh in skin:
                        brightness = skin[uh][1]
                        if uh in bn_skin:
                            rgb = bn_skin[uh][1]
                        bright_src = "upper_skin"
                        break
                if brightness is not None:
                    break
            if brightness is None:
                for cnt in (pair_lower[(hh, owner_key)], glob_lower[hh]):
                    for lh, _ in cnt.most_common():
                        if lh in skin:
                            brightness = skin[lh][1]
                            if lh in bn_skin:
                                rgb = bn_skin[lh][1]
                            bright_src = "lower_skin"
                            break
                    if brightness is not None:
                        break
            if brightness is None and owner_name in people_tags:
                sk_tag = people_tags[owner_name][2]
                if sk_tag in TAG_SKIN_FALLBACK:
                    brightness, rgb = TAG_SKIN_FALLBACK[sk_tag]
                    bright_src = "people_tag"
            if brightness is None:
                # Drawable ethnicity token on head or face_part chain (ignoring generic _000_ base placeholders unless albino/story)
                cand_drs = list(resolve_global(hh)[1])
                if face_part:
                    cand_drs.extend(resolve_global(face_part[0])[1])
                for dn in cand_drs:
                    if "albino" in dn:
                        brightness, rgb = (165, (201, 157, 134))
                        bright_src = "drawable_eth"
                        break
                    m = ETHNICITY_RE.search(dn)
                    if m and (m.group(2) != "000" or dn.startswith("cs_")):
                        brightness, rgb = ETHNICITY_SKIN_FALLBACK[m.group(1)]
                        bright_src = "drawable_eth"
                        break

        if rgb is None:
            if brightness is not None:
                rgb = rgb_from_brightness(brightness, rgb_ramp)
            else:
                # Warm neutral swatch for cards lacking a measured texture; brightness stays unmeasured ("-")
                rgb = (194, 146, 118)

        stats[f"bright_{bright_src}"] += 1

        # Clean base name for story NPCs
        if is_story:
            raw_sn = story_names.get(owner_key)
            if raw_sn:
                base_name = STORY_CAST_POLISH.get(raw_sn, raw_sn)
            elif owner_name:
                base_name = clean_story_name_from_model(owner_name)
            else:
                base_name = mkey_to_label.get(owner_key) or f"Story Face {hh:08X}"
        else:
            base_name = ""

        raw_entries.append({
            "head_hash": hh,
            "head_var": head_var,
            "base_name": base_name,
            "gender": gender,
            "rig": rig,
            "source": source,
            "residency": residency,
            "owner_model_key": owner_key,
            "owner_model_name": owner_name,
            "owner_outfits": pair_outfit_count[(hh, owner_key)],
            "face_part": face_part,
            "teeth": teeth,
            "skintone": skintone,
            "brightness": brightness,
            "rgb": rgb,
            "preview_key": f"face:{hh:08x}",
        })

    # Disambiguate duplicate story names cleanly (e.g., "Cal" + "Cal (Alt)")
    story_groups = collections.defaultdict(list)
    for e in raw_entries:
        if e["source"] == "story":
            story_groups[(e["gender"], e["base_name"].lower())].append(e)
    for _gk, grp in story_groups.items():
        if len(grp) == 1:
            grp[0]["name"] = grp[0]["base_name"]
        else:
            # Primary = more outfits in donor pack, then lower head_hash
            grp.sort(key=lambda e: (-e["owner_outfits"], e["head_hash"]))
            grp[0]["name"] = grp[0]["base_name"]
            for idx_dup, e in enumerate(grp[1:], start=2):
                e["name"] = f"{e['base_name']} (Alt)" if len(grp) == 2 else f"{e['base_name']} #{idx_dup}"

    # Sort curated order:
    #   1. Female then Male (or interleaved by source; FaceCatalog::for_gender filters per gender preserving order)
    #   2. Within each gender:
    #        a) Story NPCs alphabetically by clean name
    #        b) Ambient Base ("Instant") ordered cleanly by skin brightness descending (light -> deep), then head_hash
    #        c) Ambient Pack ordered cleanly by skin brightness descending, then head_hash
    def sort_key(e):
        g_ord = 0 if e["gender"] == "F" else 1
        s_ord = 0 if e["source"] == "story" else 1
        r_ord = 0 if e["residency"] == "base" else 1
        if e["source"] == "story":
            return (g_ord, s_ord, 0, e["name"].lower(), e["head_hash"])
        # Ambient: brighter tones first, unmeasured at the end of its residency tier
        br_key = -(e["brightness"]) if e["brightness"] is not None else 999
        return (g_ord, s_ord, r_ord, br_key, e["head_hash"])

    raw_entries.sort(key=sort_key)

    # Number ambient faces cleanly in curated display order
    amb_num = {"F": 0, "M": 0}
    for e in raw_entries:
        if e["source"] == "ambient":
            amb_num[e["gender"]] += 1
            prefix = "Female Face" if e["gender"] == "F" else "Male Face"
            e["name"] = f"{prefix} #{amb_num[e['gender']]:03d}"

    return raw_entries, stats


def format_tsv(entries):
    lines = [
        "# Villain Wear Face-Swap Catalog — generated by tools/gen_faces.py",
        "# Adult standard-rig faces only (fr1 female, mr1 male); zero child items/models, zero stock lead heads, zero XXL/bodybuilder rigs.",
        "# Credits: GTA VI 1.0.2.1 MetaPed/ped kits; Modmee 0.43.7 BN_SKIN/people_slots/people_tags (KLVS, Z-ROX, GPL-3.0-or-later); Kerosene 0.15.0 ped_bodies (MIT).",
        "# head_hash\thead_var\tname\tgender\trig\tsource\tresident\towner_model_key\tface_part_hash\tface_part_var\tteeth_hash\tskintone_hash\tbrightness\trgb\tpreview_key",
    ]
    for e in entries:
        fp_h = f"{e['face_part'][0]:08x}" if e["face_part"] else "-"
        fp_v = f"{e['face_part'][1]:08x}" if e["face_part"] else "-"
        th = f"{e['teeth']:08x}" if e["teeth"] else "-"
        sk = f"{e['skintone']:08x}" if e["skintone"] else "-"
        br = str(e["brightness"]) if e["brightness"] is not None else "-"
        r, g, b = e["rgb"]
        rgb_hex = f"{r:02x}{g:02x}{b:02x}"
        lines.append(
            "\t".join([
                f"{e['head_hash']:08x}",
                f"{e['head_var']:08x}",
                e["name"],
                e["gender"],
                e["rig"],
                e["source"],
                e["residency"],
                f"{e['owner_model_key']:016x}",
                fp_h,
                fp_v,
                th,
                sk,
                br,
                rgb_hex,
                e["preview_key"],
            ])
        )
    return "\n".join(lines) + "\n"


def rebuild_builtin_tsv_zlib(data_dir):
    raw = bytearray()
    for name in BUILTIN_TSV_FILES:
        p = data_dir / name
        if not p.exists():
            raise FileNotFoundError(f"missing {p} while rebuilding builtin-tsv.zlib")
        body = p.read_bytes()
        nb = name.encode("utf-8")
        raw += struct.pack("<H", len(nb))
        raw += nb
        raw += struct.pack("<I", len(body))
        raw += body
    comp = zlib.compress(bytes(raw), level=9)
    out = data_dir / "builtin-tsv.zlib"
    out.write_bytes(comp)
    return len(raw), len(comp), len(BUILTIN_TSV_FILES)


def main():
    repo_default = Path(__file__).resolve().parent.parent
    ap = argparse.ArgumentParser(description="Generate data/catalog-faces.tsv for Villain Wear Face-Swap.")
    ap.add_argument("--repo", type=Path, default=repo_default)
    ap.add_argument("--modmee", type=Path, default=Path("/home/villain/third-party/modmee-0.43.7"))
    ap.add_argument("--kerosene", type=Path, default=Path("/home/villain/third-party/kerosene-v0.15.0-alpha"))
    ap.add_argument("--packs", default="/mnt/game/Games/Goose-recovered/rpf9/packs.rpf")
    ap.add_argument(
        "--drawables",
        nargs="*",
        default=[
            os.path.expanduser("~/.cache/vw-render/drawables-packs.rpf.tsv"),
            os.path.expanduser("~/.cache/vw-render/drawables-pack__core_restofworld__core_restofworld.rpf.tsv"),
        ],
    )
    ap.add_argument("--out", type=Path, default=None, help="Output TSV path (default: <repo>/data/catalog-faces.tsv)")
    ap.add_argument("--rebuild-builtin", action="store_true", help="Also rebuild data/builtin-tsv.zlib")
    ap.add_argument("--stats", action="store_true", help="Print stats only (do not write)")
    args = ap.parse_args()

    refs = load_reference_tables(args.repo, args.modmee, args.kerosene)
    dname = load_drawables(args.drawables)
    main_recs, global_items, packs_parsed = parse_packs(args.packs, refs, dname)
    entries, stats = build_faces(refs, dname, main_recs, global_items, packs_parsed)

    # Sanity assertions (fail-closed!)
    seen = set()
    for e in entries:
        hh = e["head_hash"]
        assert hh not in seen, f"duplicate head {hh:08x}"
        seen.add(hh)
        assert hh not in refs["child_items"], f"child head leaked: {hh:08x}"
        assert hh not in (LUCIA_HEAD, JASON_HEAD), f"stock lead head leaked: {hh:08x}"
        assert e["owner_model_key"] not in refs["child_models"], f"child model leaked: {e['owner_model_key']:016x}"
        assert (e["gender"] == "F" and e["rig"] == "fr1") or (e["gender"] == "M" and e["rig"] == "mr1")

    counts = collections.Counter()
    for e in entries:
        counts["total"] += 1
        counts[e["gender"]] += 1
        counts[e["source"]] += 1
        counts[e["residency"]] += 1
        counts[f"{e['gender']}_{e['source']}"] += 1
        counts[f"{e['gender']}_{e['source']}_{e['residency']}"] += 1
        if e["face_part"]:
            counts["has_face_part"] += 1
        if e["teeth"]:
            counts["has_teeth"] += 1
        if e["skintone"]:
            counts["has_skintone"] += 1
        if e["brightness"] is not None:
            counts["has_brightness"] += 1

    print(
        f"Total: {counts['total']} (F={counts['F']}, M={counts['M']})\n"
        f"  Story:   {counts['story']} (F={counts['F_story']}, M={counts['M_story']})\n"
        f"  Ambient: {counts['ambient']} (F={counts['F_ambient']}, M={counts['M_ambient']})\n"
        f"  Residency: base={counts['base']} (F_amb_base={counts['F_ambient_base']}, M_amb_base={counts['M_ambient_base']}), "
        f"pack={counts['pack']} (F_amb_pack={counts['F_ambient_pack']}, M_amb_pack={counts['M_ambient_pack']})\n"
        f"  Companions: face_part={counts['has_face_part']}, teeth={counts['has_teeth']}, "
        f"skintone={counts['has_skintone']}, brightness={counts['has_brightness']}/{counts['total']}\n"
        f"  Detail stats: {dict(sorted(stats.items()))}",
        file=sys.stderr,
    )

    if args.stats:
        return

    out_path = args.out or (args.repo / "data/catalog-faces.tsv")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(format_tsv(entries), encoding="utf-8")
    print(f"Wrote {out_path} ({len(entries)} faces)", file=sys.stderr)

    if args.rebuild_builtin:
        raw_len, comp_len, nfiles = rebuild_builtin_tsv_zlib(args.repo / "data")
        print(f"Rebuilt data/builtin-tsv.zlib ({nfiles} files, {raw_len} -> {comp_len} bytes)", file=sys.stderr)


if __name__ == "__main__":
    main()
