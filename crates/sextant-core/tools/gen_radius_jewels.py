#!/usr/bin/env python3
"""Regenerates `src/modref/radius_jewels.tsv`: which modifiers of PoE2's Time-Lost jewels give their
bonus to the small, and which to the notable passive skills in the jewel's radius.

Usage (run with `python3 -I`; the inputs are only read):

    python3 -I tools/gen_radius_jewels.py <PathOfBuilding-PoE2 checkout> <poe2 mods.min.json> <trade stats.json> <out file>

The exported modifiers say only "(2-3)% increased Totem Damage" where the game writes "Small Passive
Skills in Radius also grant (2-3)% increased Totem Damage". Two sources tell the two kinds apart:
`nodeType` in `src/Data/ModJewel.lua` of Path of Building 2 (MIT), and, for the desecrated modifiers
it does not list, the official trade site's stat list, which has the whole sentences. Where both
speak they are compared, and a contradiction stops the script.

A row is the id of the modifier, a tab, and `small` or `notable`.
"""

import json
import re
import sys
from pathlib import Path

pob, export, trade, out = sys.argv[1:5]
KINDS = {1: "small", 2: "notable"}

mods = json.loads(Path(export).read_text())


def plain(text):
    """`text` as the trade site would list it: no markup, `#` for a roll, always "increased"."""
    text = re.sub(r"\[(?:[^\]|]*\|)?([^\]]*)\]", r"\1", text)
    text = re.sub(r"[+-]?(\([\d.]+-[\d.]+\)|[\d.]+)", "#", text).lower()
    return text.replace("reduced", "increased").replace("charges per", "charge per")


# (group of the trade site, kind, text)
sentences = set()
for group in json.loads(Path(trade).read_text())["result"]:
    for entry in group["entries"]:
        found = re.match(r"(Small|Notable) Passive Skills in Radius also grant (.*)$", entry["text"], re.S)
        if found:
            sentences.add((entry["id"].split(".")[0], found[1].lower(), plain(found[2])))


def listed(mod_id):
    """The kinds the trade site lists the modifier's text under."""
    group = "desecrated" if mods[mod_id]["domain"] == "desecrated" else "explicit"
    return {kind for kind in KINDS.values() if (group, kind, plain(mods[mod_id]["text"])) in sentences}


kinds = {}
for line in Path(pob, "src/Data/ModJewel.lua").read_text().splitlines():
    entry = re.match(r'\s*\["(\w+)"\] = .*nodeType = (\d)', line)
    if entry:
        kinds[entry[1]] = KINDS[int(entry[2])]
for mod_id, kind in kinds.items():
    if mod_id not in mods or not mods[mod_id].get("text"):
        sys.exit(f"{mod_id} is not in the export")
    if "\n" in mods[mod_id]["text"]:
        sys.exit(f"{mod_id} has several lines: the sentence may not fit")
    if listed(mod_id) and kind not in listed(mod_id):
        sys.exit(f"{mod_id}: Path of Building says {kind}, the trade site {listed(mod_id)}")
unsure = []
for mod_id, mod in mods.items():
    rolls = any(w["weight"] and "radius_jewel" in w["tag"] for w in mod["spawn_weights"])
    if mod_id in kinds or not rolls or "in Radius" in mod["text"] or mod["text"].startswith("Upgrades Radius"):
        continue
    kind = listed(mod_id)
    if len(kind) == 1:
        kinds[mod_id] = kind.pop()
    else:
        unsure.append(mod_id)
if unsure:
    print(f"left out, for want of a source: {', '.join(unsure)}", file=sys.stderr)
Path(out).write_text("".join(f"{mod_id}\t{kinds[mod_id]}\n" for mod_id in sorted(kinds)))
print(f"{len(kinds)} modifiers: {sum(k == 'small' for k in kinds.values())} small, {sum(k == 'notable' for k in kinds.values())} notable", file=sys.stderr)
