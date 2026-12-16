#!/usr/bin/env python3
"""Regenerates the PoE2 crafting tables `src/craft/poe2_weights.tsv` and `src/craft/poe2_essences.tsv`.

Usage (run with `python3 -I`; the downloads are untrusted data and are only read):

    python3 -I tools/gen_craft.py <repoe poe2 dir> <poe2db dir> <out dir>

Sources, downloaded by hand (at most one page a second, once per game patch):

* RePoE's PoE 2 export: `mods.min.json`, `base_items.min.json` and `version.txt` from
  https://repoe-fork.github.io/poe2/ . It has every modifier, but writes each spawn weight as
  0 or 1 and does not say which essence grants which modifier.
* poe2db (https://poe2db.tw): `Essence.html` from /us/Essence, and in `mods/` one page for each
  link to `#ModifiersCalc` on /us/Modifiers (`mods/Amulets.html`, `mods/Boots_dex.html`...);
  `Crafted_Modifiers.html`, which lists the Liquid Emotions; and in `alloys/` one page for each
  alloy on /us/Alloy (`alloys/Runic_Alloy.html`...).
  Only the numbers and the lists of what each one grants are read from them.

poe2_weights.tsv: modifier id, its usual weight, then the pools where it differs as `pool=weight`
(`?` where the weight is not known). A pool is an item class id, or class/defence tag for armour
that comes in several (`Boots/dex_armour`). The `#estimated` line lists the pools poe2db has next
to no weights for, whose modifiers take their usual weight; `#unknown` those without any.

poe2_essences.tsv: essence, alloy or Liquid Emotion; what it is (an essence that can `upgrade` a
magic item or `replace` a modifier of a rare one, an `alloy`, an `emotion`), item classes (for
emotions the jewel's base), prefix/suffix, modifier groups, text. Lists are separated by `|`, the
lines of a text by `\\n`.
"""

import collections
import html
import json
import re
import sys
from pathlib import Path

repoe, poe2db, out = (Path(a) for a in sys.argv[1:4])
mods = json.loads((repoe / "mods.min.json").read_text("utf-8"))
bases = [b for b in json.loads((repoe / "base_items.min.json").read_text("utf-8")).values()
         if b["release_state"] == "released" and b["name"]]
version = (repoe / "version.txt").read_text("utf-8").strip()
decoder = json.JSONDecoder()
AFFIXES = ("prefix", "suffix")


def plain(text):
    """Text without markup of either source, with plain dashes and single spaces."""
    text = html.unescape(re.sub(r"<[^>]+>", "", re.sub(r"<br\s*/?>", " ", text)))
    text = re.sub(r"\[(?:[^\]|]*\|)?([^\]]*)\]", r"\1", text)
    return re.sub(r"\s+", " ", re.sub("[–—]", "-", text)).strip()


def spawns(mod, tags):
    """The game's rule: the first spawn weight whose tag the item has decides."""
    return next((w["weight"] > 0 for w in mod["spawn_weights"] if w["tag"] in tags), False)


# ---- weights

by_key = collections.defaultdict(list)
for mod_id, mod in mods.items():
    if mod["generation_type"] in AFFIXES and mod["domain"] in ("item", "misc", "flask"):
        by_key[mod["generation_type"], mod["name"], mod["required_level"], frozenset(mod["groups"])].append(mod_id)

pools = {}
missed = 0
for page in sorted((poe2db / "mods").glob("*.html")):
    source = page.read_text("utf-8")
    opt = decoder.raw_decode(source, source.index('"opt":{') + 6)[0]
    rows = [row for m in re.finditer(r'"normal":(?=\[\{"Name")', source) for row in decoder.raw_decode(source, m.end())[0]]
    item_class, tag, name = opt["ItemClassesCode"], opt.get("tags"), opt.get("BaseItemName")
    if name:  # Jewels: a page per base, none of them with weights.
        pools.setdefault(item_class, {})
        continue
    tag_sets = {frozenset(b["tags"]) for b in bases if b["item_class"] == item_class and (not tag or tag in b["tags"])}
    weights = pools.setdefault(f"{item_class}/{tag}" if tag else item_class, {})
    for row in rows:
        affix = {"1": "prefix", "2": "suffix"}.get(row["ModGenerationTypeID"])
        found = by_key.get((affix, html.unescape(row["Name"]), int(row["Level"]), frozenset(row["ModFamilyList"])), [])
        if len(found) > 1:
            found = [i for i in found if any(spawns(mods[i], t) for t in tag_sets)]
        if len(found) > 1:
            found = [i for i in found if plain(mods[i]["text"] or "") == plain(row["str"])]
        if len(found) != 1:
            missed += 1
            continue
        # A known weight is a string; the number 1 stands for "not known".
        known = isinstance(row["DropChance"], str) and int(row["DropChance"]) > 0
        weights[found[0]] = int(row["DropChance"]) if known else None

estimated, unknown = [], []
usual = collections.defaultdict(collections.Counter)
for pool, weights in pools.items():
    for mod_id, weight in weights.items():
        if weight:
            usual[mod_id][weight] += 1
usual = {mod_id: max(c.items(), key=lambda e: (e[1], e[0]))[0] for mod_id, c in usual.items()}
for pool, weights in pools.items():
    if sum(w is None for w in weights.values()) * 2 <= len(weights) and weights:
        continue
    covered = sum(mod_id in usual for mod_id in weights)
    (estimated if covered * 2 > len(weights) else unknown).append(pool)
differs = collections.defaultdict(list)
for pool, weights in sorted(pools.items()):
    if pool in unknown:
        continue
    for mod_id, weight in weights.items():
        if weight != usual.get(mod_id) and mod_id in usual and (weight or pool not in estimated):
            differs[mod_id].append(f"{pool}={weight or '?'}")
with open(out / "poe2_weights.tsv", "w", encoding="utf-8") as f:
    f.write(f"#version\t{version}\n#estimated\t{'|'.join(sorted(estimated))}\n#unknown\t{'|'.join(sorted(unknown))}\n")
    for mod_id in sorted(usual):
        f.write("\t".join([mod_id, str(usual[mod_id]), *differs[mod_id]]) + "\n")
print(f"{len(usual)} weights in {len(pools)} pools; {missed} rows not matched; estimated {estimated}; unknown {unknown}")

# ---- essences

class_tags = collections.defaultdict(set)
for b in bases:
    if b["domain"] == "item" and b["item_class"] not in ("FishingRod", "HiddenItem"):
        class_tags[b["item_class"]] |= set(b["tags"])


def having(*tags):
    return {c for c, t in class_tags.items() if t & set(tags)}


RANGED = {"Bow", "Crossbow"}
MARTIAL = having("weapon") - {"TrapTool"}
TARGETS = {
    "Armour": having("armour"), "Shield": having("shield"), "Jewellery": {"Amulet", "Ring"}, "Trap": {"TrapTool"},
    "Martial Weapon": MARTIAL, "Ranged Weapon": RANGED, "Melee Weapon": MARTIAL - RANGED,
    "One Handed Melee Weapon": having("one_hand_weapon"), "Two Handed Melee Weapon": having("two_hand_weapon") - RANGED - {"TrapTool"},
    "Equipment": set(class_tags),
}


def classes(phrase):
    found = set()
    for target in re.split(r", | or ", phrase):
        if target not in TARGETS and target not in class_tags:
            sys.exit(f"unknown essence target {target!r}")
        found |= TARGETS.get(target, {target})
    return found


# The modifiers only essences grant are named after them: they decide where a text is ambiguous.
by_text, own_text = collections.defaultdict(set), collections.defaultdict(set)
for mod in mods.values():
    if mod["generation_type"] in AFFIXES and mod["domain"] in ("item", "misc", "crafted") and mod.get("text"):
        kind = mod["generation_type"], "|".join(sorted(mod["groups"]))
        by_text[plain(mod["text"])].add(kind)
        if "Essence" in (mod["name"] or ""):
            own_text[plain(mod["text"])].add(kind)

rows, seen = [], set()
for block in (poe2db / "Essence.html").read_text("utf-8").split('<div class="flex-grow-1 ms-2">')[1:]:
    name = re.search(r'height="16" />([^<]+)</a>', block)
    if not name or "Essence" not in name[1] or plain(name[1]) in seen:
        continue
    name = plain(name[1])
    seen.add(name)
    effect, *targets = [plain(t) for t in re.findall(r'<div class="explicitMod">(.*?)</div>', block, re.S)]
    action = "upgrade" if effect.startswith("Upgrades a Magic item") else "replace"
    for target in targets:
        phrase, text = target.split(": ", 1)
        # One of the three attributes, picked at random.
        kinds = own_text.get(text) or by_text.get(text) or by_text.get(text.replace("Strength, Dexterity or Intelligence", "Strength")) or set()
        affixes = {a for a, _ in kinds}
        groups = {g for _, g in kinds}
        if "Strength, Dexterity" in text:
            groups = set()
        affix = affixes.pop() if len(affixes) == 1 else "?"
        if affix == "?":
            print(f"affix not known: {name}: {text}")
        rows.append([name, action, "|".join(sorted(classes(phrase))), affix, groups.pop() if len(groups) == 1 else "", text])
if len(seen) < 60:
    sys.exit(f"only {len(seen)} essences found: the page has changed")

# ---- alloys and Liquid Emotions

def lines(cell):
    """The text of a modifier as the game shows it, its lines separated."""
    parts = [plain(t) for t in re.split(r"<br\s*/?>", cell)]
    return "\\n".join(t for t in parts if t and not t.startswith("local jewel effect"))


def key(text):
    """A modifier's text whatever the order of its lines and ranges. The export leaves out the
    lead-in of what a Time-Lost jewel does to the passives around it."""
    text = re.sub(r"(Small|Notable) Passive Skills in Radius also grant ", "", text)
    ranged = re.sub(r"\(([\d.]+)-([\d.]+)\)", lambda m: "({}-{})".format(*sorted(m.groups(), key=float)), text)
    return sorted(ranged.split("\\n"))


def groups_of(text, affix, wanted):
    """Groups of the one modifier `wanted` accepts that has this text."""
    found = {"|".join(sorted(m["groups"])) for i, m in mods.items()
             if m["generation_type"] == affix and wanted(i, m) and key(lines((m.get("text") or "").replace("\n", "<br>"))) == key(text)}
    if len(found) != 1:
        print(f"groups not known: {affix} {text}: {found}")
    return found.pop() if len(found) == 1 else ""


page_class = {}
for page in (poe2db / "mods").glob("*.html"):
    source = page.read_text("utf-8")
    page_class[re.sub(r"_(str|dex|int)(_.*)?$", "", page.stem).replace("_", " ")] = decoder.raw_decode(source, source.index('"opt":{') + 6)[0]["ItemClassesCode"]
alloys = [plain(a).replace("'", "").replace(" ", "_") for a in re.findall(r'>([^<>]*Alloy)</a>', (poe2db / "Alloy.html").read_text("utf-8"))]
for stem in dict.fromkeys(a for a in alloys if a != "Alloy"):
    source = (poe2db / "alloys" / f"{stem}.html").read_text("utf-8")
    name = plain(re.search(r"<title>([^<]+?) - ", source)[1])
    table = source[source.index("<th>Required Level</th>"):]
    by_mod = {}
    for row in re.findall(r"<tr><td>(.*?)</tr>", table[:table.index("</table>")], re.S):
        item_class, text, affix = row.split("</td>")[:3]
        by_mod.setdefault((lines(text.partition("<td>")[2]), plain(affix).lower()), []).append(page_class[plain(item_class)])
    for (text, affix), found in by_mod.items():
        rows.append([name, "alloy", "|".join(sorted(found)), affix, groups_of(text, affix, lambda i, m: i.startswith("Alloy")), text])
for block in (poe2db / "Crafted_Modifiers.html").read_text("utf-8").split('<div class="flex-grow-1 ms-2">')[1:]:
    name = plain(re.search(r'height="16" />([^<]+)</a>', block)[1])
    if "Liquid" not in name:
        continue
    for target in re.findall(r'<div class="explicitMod">(.*?)</div>', block, re.S):
        base, affix, text = re.match(r"(?:(\w+) (Prefix|Suffix): )?(.*)", lines(target), re.S).groups()
        if base:
            base = f"Time-Lost {base}" if name.startswith("Ancient") else base
            rows.append([name, "emotion", base, affix.lower(), groups_of(text, affix.lower(), lambda i, m: m["domain"] == "misc" and (i.startswith("JewelRadius") or "also grant" not in text)), text])

with open(out / "poe2_essences.tsv", "w", encoding="utf-8") as f:
    f.write(f"#version\t{version}\n")
    f.writelines("\t".join(r) + "\n" for r in rows)
print(f"{len(seen)} essences, {len({r[0] for r in rows}) - len(seen)} alloys and emotions, {len(rows)} rows")
