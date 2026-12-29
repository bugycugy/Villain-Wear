#!/usr/bin/env python3
"""Builds data/villain-wear-body-meshes.tsv for Villain Wear Modular Body-Mesh Swap.

Extracts curated adult same-sex (`F` = `fr1`, `M` = `mr1`) swappable BODY_UPPERS (`0x3817131D`)
and BODY_LOWERS (`0x44925BFD`) from:
  - Repo data tables (`cac-menu/core/src/people_facts.rs`, `cac-menu/core/src/minor_facts.rs`,
    `src/skin_match_logic.rs`, `data/catalog-people-models.tsv`,
    `data/villain-wear-story-cast.tsv`, `data/villain-wear-pack-owners.tsv`)
  - Kerosene `ped_bodies.inc` (if available)
  - Game `packs.rpf` + drawables index (if available, matching `tools/gen_faces.py`)

Hard safety gates (fail-closed):
  - Strictly adults-only (`!CHILD_ITEMS`, `!CHILD_MODELS`, no minor-named models, no child/teen rigs `fc1`/`mc1`/`fk1`/`mk1`/`fi1`/`mi1`).
  - Strictly standard adult same-sex rigs (`fr1` female, `mr1` male) — excludes XXL/bodybuilder/skinny/non-human rigs (`fb1`/`fo1`/`mb1`/`mo1`/`fsk1`/`msk1`), mannequins, monsters, demons, aliens, and animals.
  - Excludes stock lead uppers/lowers (`0x492eee75`, `0x07d27af3`, `0xb9bab173`, `0x25789079`).

Output TSV format:
  item_hash\tslot(upper|lower)\tsex(F|M)\tresident(base|pack)\towner_model_key\tbrightness\tlabel

Usage:
  python3 tools/gen_body_meshes.py [--out data/villain-wear-body-meshes.tsv] [--stats]
"""

import argparse
import collections
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_faces as gf

LUCIA_UPPER = 0x492EEE75
LUCIA_LOWER = 0x07D27AF3
JASON_UPPER = 0xB9BAB173
JASON_LOWER = 0x25789079
STOCK_LEAD_BODIES = {LUCIA_UPPER, LUCIA_LOWER, JASON_UPPER, JASON_LOWER}

BAD_DRAWABLE_SUBSTRS = (
    "demon", "alien", "snake", "genitals", "hiddenpoly", "mannequin", "monster", "zombie", "animal",
)
BAD_MODEL_SUBSTRS = (
    "mannequin", "monster", "zombie", "kid", "child", "toddler", "baby", "infant",
)

# Featured curated labels & priority ordering for recognizable base & story builds.
# (item_hash -> (priority_rank, forced_label, preferred_owner_model_name_or_None))
FEATURED_ITEMS = {
    # Male Uppers — base-resident + smooth/story builds first
    0x3799C88D: (1, "Smooth Male (Base)", None),
    0x2BF65238: (2, "Average Male (Base)", None),
    0x4DACB222: (3, "Phil Cassidy (Base)", None),
    0x733367A8: (4, "Cal (Smooth Male)", "cs_cal"),
    0xEE1DEE1C: (5, "Cal Alt (Smooth Male)", "cs_cal"),
    0x021208C8: (6, "Raul (Athletic Male)", "cs_raul"),
    0x18CF22E3: (7, "Boobie Ike (Male)", "cs_boobie_ike"),
    0xAB5052F7: (8, "Brian Heder (Mature Male)", "cs_brian_heder"),
    0x4845169D: (9, "Brian Bradley (Male)", "cs_brian_bradley"),
    0x8C352341: (10, "Average Male Light", "cs_beau"),
    0x3CD54088: (11, "Average Male Tan", "cs_abe_gonzales"),
    0x7FFD5C92: (12, "Athletic Male Light", "cs_buck_wilder"),
    0x6219B6A2: (13, "Athletic Male Tan", "cs_andres_deleon"),
    0x8669B4B1: (14, "Athletic Male Deep", "cs_dr_ray_dangelo"),
    0x4AA86D70: (15, "Sturdy Male Light", "cs_anchor_bartender"),
    0xEC2EFB45: (16, "Sturdy Male Deep", "cs_cordite_brown"),
    # Male Lowers — base-resident + matching story builds first
    0x2199DBD1: (1, "Average Male Legs (Base)", None),
    0x152847E3: (2, "Phil Cassidy Legs (Base)", None),
    0x53A75C53: (3, "Cal Legs (Smooth)", "cs_cal"),
    0x74B2EBCC: (4, "Raul Legs (Athletic)", "cs_raul"),
    0x316CC30D: (5, "Boobie Ike Legs", "cs_boobie_ike"),
    0x4F23E598: (6, "Brian Heder Legs (Mature)", "cs_brian_heder"),
    0x692AA56E: (7, "Brian Bradley Legs", "cs_brian_bradley"),
    0x6326FDCB: (8, "Average Male Legs Light", "cs_beau"),
    0x0EAFAD52: (9, "Average Male Legs Tan", "cs_abe_gonzales"),
    0x115C9349: (10, "Athletic Male Legs Light", "cs_buck_wilder"),
    0xD2D31D4A: (11, "Athletic Male Legs Tan", "cs_andres_deleon"),
    0xB54C5B99: (12, "Athletic Male Legs Deep", "cs_dr_ray_dangelo"),
    0x952F57C7: (13, "Sturdy Male Legs Light", "cs_anchor_bartender"),
    0x1B56A917: (14, "Sturdy Male Legs Deep", "cs_cordite_brown"),
    # Female Uppers — base-resident + iconic story builds first
    0x6675A3A8: (1, "Average Female (Base)", None),
    0x806B7D17: (2, "Mandy (Slim Female)", "cs_mandy"),
    0x0E906361: (3, "Vicki (Fair Female)", "cs_vicki"),
    0xD16402D4: (4, "Bae-Luxe (Female)", "cs_baelux"),
    0x499DA9B2: (5, "Mia (Athletic Female)", "cs_mia"),
    0xA6577E3D: (6, "Slim Female Light", "cs_cecilia"),
    0xBC717A02: (7, "Curvy Female Light", "cs_cal_sister"),
    0x098BB855: (8, "Athletic Female Light", "cs_bailey_moore"),
    0x4A597A36: (9, "Athletic Female Tan", "cs_nicole"),
    0x5C9871DA: (10, "Slim Female Deep", "cs_ali"),
    0x9BADE3EF: (11, "Curvy Female Deep", "cs_lexy"),
    0xD1478B4F: (12, "Curvy Female Tan", "cs_maryam_ansari"),
    0x2E983408: (13, "Mature Female Light", "cs_evelyn"),
    # Female Lowers — base-resident + matching story builds first
    0x06BED6F8: (1, "Average Female Legs (Base)", None),
    0x2D338191: (2, "Mandy Legs (Slim)", "cs_mandy"),
    0x322B75C7: (3, "Vicki Legs (Fair)", "cs_vicki"),
    0x19C25032: (4, "Bae-Luxe Legs", "cs_baelux"),
    0x09A9D095: (5, "Mia Legs (Athletic)", "cs_mia"),
    0x085575A3: (6, "Slim Female Legs Light", "cs_cecilia"),
    0xA1137023: (7, "Curvy Female Legs Light", "cs_cal_sister"),
    0xCD13A1A6: (8, "Athletic Female Legs Light", "cs_bailey_moore"),
    0xAB917C53: (9, "Athletic Female Legs Tan", "cs_nicole"),
    0x19CC4248: (10, "Slim Female Legs Deep", "cs_ali"),
    0x3634ACA6: (11, "Curvy Female Legs Deep", "cs_lexy"),
    0x88EB74E6: (12, "Curvy Female Legs Tan", "cs_maryam_ansari"),
    0x26ED03A6: (13, "Mature Female Legs Light", "cs_evelyn"),
}

# Explicit extra items not present in BODY_UPPER/BODY_LOWER arrays (verified adult mr1 in packs.rpf).
EXTRA_ADULT_ITEMS = {
    0x3799C88D: ("upper", "M", "base", 0, 141),
    0xEE1DEE1C: ("upper", "M", "pack", gf.name64("cs_cal"), 148),
}


def load_pack_owners_tsv(path):
    owners = {}
    if not path.exists():
        return owners
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) >= 3:
            try:
                ih = int(cols[0].strip(), 16)
                mk = int(cols[1].strip(), 16)
                mn = cols[2].strip().lower()
                owners[ih] = (mk, mn)
            except ValueError:
                continue
    return owners


def load_people_models_sex(path):
    sex_map = {}
    if not path.exists():
        return sex_map
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) >= 4:
            try:
                mk = int(cols[0].strip(), 16)
                sx = cols[3].strip().upper()
                if sx in ("F", "M"):
                    sex_map[mk] = sx
            except ValueError:
                continue
    return sex_map


def is_minor_or_bad_model(mkey, mname, refs):
    if mkey in refs["child_models"]:
        return True
    if refs["ped_body"].get(mkey) in ("k", "i"):
        return True
    low = (mname or "").lower()
    if any(re.search(rf"(^|_){w}(_|$)", low) for w in BAD_MODEL_SUBSTRS):
        return True
    return False


def tone_word(brightness):
    if brightness is None:
        return ""
    if brightness >= 160:
        return "Fair"
    if brightness >= 144:
        return "Light"
    if brightness >= 126:
        return "Tan"
    if brightness >= 100:
        return "Warm"
    return "Deep"


def build_from_packs(refs, dname, pack_owners, main_recs, global_items, packs_parsed):
    child_items = refs["child_items"]
    skin = refs["skin"]
    story_names = refs["story_names"]
    mkey_to_name = refs["mkey_to_name"]

    def resolve(k):
        cur, slot, drs, seen = k, 0, [], set()
        while cur and cur not in seen:
            seen.add(cur)
            if cur in global_items:
                p, s, el = global_items[cur]
                if not slot and s:
                    slot = s
                for _v, m64, _m2 in el:
                    if m64:
                        drs.append(dname.get(m64, f"0x{m64:016x}"))
            elif cur in main_recs:
                p, s, el = main_recs[cur]
                if not slot and s:
                    slot = s
                for _v, m64 in el:
                    if m64:
                        drs.append(dname.get(m64, f"0x{m64:016x}"))
            else:
                break
            if p in (0, gf.BASE_VAR):
                break
            cur = p
        return slot, drs

    slot_map = {}
    drs_map = {}
    for k in set(global_items) | set(main_recs):
        sl, drs = resolve(k)
        slot_map[k] = sl or refs["backup_slots"].get(k, 0)
        drs_map[k] = drs

    worn_models = collections.defaultdict(set)
    pack_models = collections.defaultdict(set)
    for _pi, p_models, p_items, outfits in packs_parsed:
        for ih in p_items:
            sl = slot_map.get(ih, 0)
            if sl in (gf.UPPER_SLOT, gf.LOWER_SLOT) or ih in refs["body_upper"] or ih in refs["body_lower"]:
                for mk, mn in p_models:
                    pack_models[ih].add((mk, mn))
        for _lid, (_pl, pcs) in outfits.items():
            for ih, _iv in pcs:
                sl = slot_map.get(ih, 0)
                if sl in (gf.UPPER_SLOT, gf.LOWER_SLOT) or ih in refs["body_upper"] or ih in refs["body_lower"]:
                    for mk, mn in p_models:
                        worn_models[ih].add((mk, mn))

    candidates = set(worn_models.keys()) | set(EXTRA_ADULT_ITEMS.keys())
    entries = []
    stats = collections.Counter()

    for ih in sorted(candidates):
        if ih == 0 or ih in STOCK_LEAD_BODIES or ih in child_items:
            stats["skip_stock_or_child"] += 1
            continue

        drs = drs_map.get(ih, [])
        if any(any(bad in dn.lower() for bad in BAD_DRAWABLE_SUBSTRS) for dn in drs):
            stats["skip_bad_drawable"] += 1
            continue

        if ih in EXTRA_ADULT_ITEMS:
            slot_s, sex, res_override, owner_override, br_override = EXTRA_ADULT_ITEMS[ih]
        else:
            sl = slot_map.get(ih, 0)
            if sl == gf.UPPER_SLOT or ih in refs["body_upper"]:
                slot_s = "upper"
            elif sl == gf.LOWER_SLOT or ih in refs["body_lower"]:
                slot_s = "lower"
            else:
                stats["skip_non_body"] += 1
                continue
            rigs = sorted({gf.RIG_RE.search(dn).group(1) for dn in drs if gf.RIG_RE.search(dn)})
            if rigs == ["fr1"]:
                sex = "F"
            elif rigs == ["mr1"]:
                sex = "M"
            else:
                stats[f"skip_rig_{'_'.join(rigs) or 'none'}"] += 1
                continue
            res_override = None
            owner_override = None
            br_override = None

        ms_raw = worn_models.get(ih) or pack_models.get(ih) or set()
        # Exclude child/minor/monster/mannequin/player models when selecting an adult pack owner
        adult_ms = [
            (mk, mn)
            for mk, mn in ms_raw
            if mk != 0
            and not is_minor_or_bad_model(mk, mn, refs)
            and not (mn or "").startswith("player_")
            and refs["ped_body"].get(mk) not in ("M", "F", "b", "k", "i")
        ]
        # Require at least one adult non-bad model (unless explicitly base-resident in Main MetaPed)
        in_main = ih in main_recs
        if not in_main and not adult_ms and owner_override is None:
            stats["skip_no_adult_owner"] += 1
            continue
        # Reject single-model weird/unmeasured story monsters (e.g. Mr. Mangrove, Kyle Monster)
        if not in_main and ih not in EXTRA_ADULT_ITEMS and ih not in skin:
            stats["skip_unmeasured"] += 1
            continue

        # Check featured override
        feat = FEATURED_ITEMS.get(ih)
        preferred_mn = feat[2] if feat else None

        if res_override is not None:
            resident = res_override
        else:
            resident = "base" if in_main else "pack"

        if resident == "base":
            owner_key = 0
            owner_name = ""
        elif owner_override is not None:
            owner_key = owner_override
            owner_name = mkey_to_name.get(owner_key, preferred_mn or "")
        else:
            def owner_rank(item):
                mk, mn = item
                is_pref = bool(preferred_mn and mn == preferred_mn)
                in_cast = mk in story_names
                is_cs = (mn or "").startswith("cs_")
                is_street = (mn or "").startswith(("a_f_", "a_m_"))
                is_listed = mk in refs["adult_models"]
                return (
                    not is_pref,
                    not in_cast,
                    not is_cs,
                    not is_street,
                    not is_listed,
                    len(mn or "") or 999,
                    mn or "",
                    mk,
                )

            owner_key, owner_name = min(adult_ms, key=owner_rank)
            if owner_key in refs["child_models"]:
                stats["skip_child_owner"] += 1
                continue

        brightness = br_override if br_override is not None else (skin[ih][1] if ih in skin else None)

        # Build clean, human-readable label
        if feat:
            label = feat[1]
            priority = feat[0]
        else:
            priority = 100
            tw = tone_word(brightness)
            part_noun = "Torso" if slot_s == "upper" else "Legs"
            sex_noun = "Female" if sex == "F" else "Male"
            cs_adult = [
                (mk, mn)
                for mk, mn in adult_ms
                if mk in story_names and (mn or "").startswith("cs_")
            ]
            if cs_adult:
                cs_adult.sort(key=lambda x: (len(story_names[x[0]]), story_names[x[0]]))
                sn = story_names[cs_adult[0][0]]
                label = f"{sn} ({part_noun})"
            else:
                style = "Mature" if any("_o_" in (mn or "") for _, mn in adult_ms) and not any("_x_" in (mn or "") for _, mn in adult_ms) else "Ambient"
                label = " ".join(x for x in (style, sex_noun, part_noun, tw) if x)

        entries.append({
            "item_hash": ih,
            "slot": slot_s,
            "sex": sex,
            "resident": resident,
            "owner_model_key": owner_key,
            "brightness": brightness,
            "label": label,
            "priority": priority,
            "pop": len(adult_ms),
        })

    # Disambiguate duplicate labels cleanly
    label_groups = collections.defaultdict(list)
    for e in entries:
        label_groups[(e["sex"], e["slot"], e["label"])].append(e)
    for _k, grp in label_groups.items():
        if len(grp) > 1:
            grp.sort(key=lambda e: (e["priority"], -e["pop"], e["item_hash"]))
            for idx, e in enumerate(grp, start=1):
                e["label"] = f"{e['label']} #{idx}"

    # Sort: Female then Male, Upper then Lower, featured priority first, base before pack, popular first
    entries.sort(
        key=lambda e: (
            0 if e["sex"] == "F" else 1,
            0 if e["slot"] == "upper" else 1,
            e["priority"],
            0 if e["resident"] == "base" else 1,
            -e["pop"],
            -(e["brightness"] or 0),
            e["item_hash"],
        )
    )
    return entries, stats


def build_offline_fallback(refs, pack_owners, people_sex):
    """Fallback builder when packs.rpf is unavailable (uses repo TSVs + SKIN + FEATURED_ITEMS)."""
    entries = []
    seen = set()
    for ih, (prio, label, pref_mn) in sorted(FEATURED_ITEMS.items(), key=lambda kv: kv[1][0]):
        if ih in refs["child_items"] or ih in STOCK_LEAD_BODIES or ih in seen:
            continue
        seen.add(ih)
        if ih in EXTRA_ADULT_ITEMS:
            slot_s, sex, res, owner, br = EXTRA_ADULT_ITEMS[ih]
        else:
            slot_s = "upper" if ih in refs["body_upper"] else "lower"
            owner = gf.name64(pref_mn) if pref_mn else 0
            if owner == 0 and ih in pack_owners:
                owner = pack_owners[ih][0]
            res = "base" if owner == 0 else "pack"
            sex = "F" if "Female" in label or any(w in label for w in ("Mandy", "Vicki", "Bae-Luxe", "Mia")) else "M"
            br = refs["skin"].get(ih, (None, None))[1]
        if owner in refs["child_models"]:
            continue
        entries.append({
            "item_hash": ih,
            "slot": slot_s,
            "sex": sex,
            "resident": res,
            "owner_model_key": owner,
            "brightness": br,
            "label": label,
            "priority": prio,
            "pop": 1,
        })
    entries.sort(key=lambda e: (0 if e["sex"] == "F" else 1, 0 if e["slot"] == "upper" else 1, e["priority"], e["item_hash"]))
    return entries, collections.Counter({"offline_fallback": len(entries)})


def format_tsv(entries):
    lines = [
        "# Villain Wear Body-Mesh Swap Catalog — generated by tools/gen_body_meshes.py",
        "# Curated adult standard-rig (fr1 female, mr1 male) BODY_UPPERS (0x3817131D) & BODY_LOWERS (0x44925BFD).",
        "# Strictly adults-only: zero CHILD_ITEMS, zero CHILD_MODELS, zero stock lead bodies, zero XXL/monster/mannequin rigs.",
        "# item_hash\tslot\tsex\tresident\towner_model_key\tbrightness\tlabel",
    ]
    for e in entries:
        br = str(e["brightness"]) if e["brightness"] is not None else "-"
        lines.append(
            "\t".join([
                f"{e['item_hash']:08x}",
                e["slot"],
                e["sex"],
                e["resident"],
                f"{e['owner_model_key']:016x}",
                br,
                e["label"],
            ])
        )
    return "\n".join(lines) + "\n"


def main():
    repo_default = Path(__file__).resolve().parent.parent
    ap = argparse.ArgumentParser(description="Generate data/villain-wear-body-meshes.tsv.")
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
    ap.add_argument("--out", type=Path, default=None)
    ap.add_argument("--stats", action="store_true")
    args = ap.parse_args()

    refs = gf.load_reference_tables(args.repo, args.modmee, args.kerosene)
    pack_owners = load_pack_owners_tsv(args.repo / "data/villain-wear-pack-owners.tsv")
    people_sex = load_people_models_sex(args.repo / "data/catalog-people-models.tsv")

    if os.path.isdir(args.packs) and os.path.exists(os.path.join(args.packs, "index.jsonl")):
        dname = gf.load_drawables(args.drawables)
        main_recs, global_items, packs_parsed = gf.parse_packs(args.packs, refs, dname)
        entries, stats = build_from_packs(refs, dname, pack_owners, main_recs, global_items, packs_parsed)
    else:
        entries, stats = build_offline_fallback(refs, pack_owners, people_sex)

    # Hard safety assertions (fail-closed)
    seen = set()
    for e in entries:
        ih = e["item_hash"]
        assert ih not in seen, f"duplicate item {ih:08x}"
        seen.add(ih)
        assert ih not in refs["child_items"], f"child item leaked: {ih:08x}"
        assert ih not in STOCK_LEAD_BODIES, f"stock lead body leaked: {ih:08x}"
        assert e["owner_model_key"] not in refs["child_models"], f"child model leaked: {e['owner_model_key']:016x}"
        assert e["slot"] in ("upper", "lower")
        assert e["sex"] in ("F", "M")
        assert e["resident"] in ("base", "pack")
        if e["resident"] == "pack":
            assert e["owner_model_key"] != 0, f"pack item {ih:08x} missing owner_model_key"

    counts = collections.Counter()
    for e in entries:
        counts["total"] += 1
        counts[f"{e['sex']}_{e['slot']}"] += 1
        counts[e["resident"]] += 1

    print(
        f"Body meshes total: {counts['total']} "
        f"(F_upper={counts['F_upper']}, F_lower={counts['F_lower']}, "
        f"M_upper={counts['M_upper']}, M_lower={counts['M_lower']}; "
        f"base={counts['base']}, pack={counts['pack']})\n"
        f"Stats: {dict(sorted(stats.items()))}",
        file=sys.stderr,
    )

    if args.stats:
        return

    out_path = args.out or (args.repo / "data/villain-wear-body-meshes.tsv")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(format_tsv(entries), encoding="utf-8")
    print(f"Wrote {out_path} ({len(entries)} entries)", file=sys.stderr)


if __name__ == "__main__":
    main()
