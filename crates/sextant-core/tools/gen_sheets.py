#!/usr/bin/env python3
"""Regenerates `src/sheets/game_data.json`: the reference sheets read straight from the game's data.

Usage (run with `python3 -I`; the inputs are only read):

    python3 -I tools/gen_sheets.py <PoE1 tree data.json> <PoE2 tree data.json> <folder of RePoE's PoE1 export>
        <PathOfBuilding checkout> <PathOfBuilding-PoE2 checkout> <Lua interpreter> <out file>

Sources:

* the passive trees Grinding Gear Games publishes (`skilltree-export`, `poe2-skilltree-export`): the
  anoint recipes and what the passives grant, and where the jewel sockets are
* RePoE's export of the game data: the essences and the modifiers of the eldritch altars
* Path of Building (MIT): what the timeless jewels do, from `src/Data/TimelessJewelData`, the jewels
  from `src/Data/Uniques/jewel.lua` and the conquerors from `src/Modules/ModParser.lua`
* Path of Building 2 (MIT): the areas and their bosses, from `src/Data/WorldAreas.lua`

A file that does not look as expected stops the script: a table with holes would mislead.
"""

import collections
import json
import math
import re
import subprocess
import sys
from pathlib import Path

tree1, tree2, export, pob1, pob2, lua, out = sys.argv[1:8]

GGG = "© Grinding Gear Games"
POB = "MIT"


def plain(text):
    """`text` as the game shows it: `[Id|word]` is the word, `600.0` is 600, and the lines are joined."""
    text = re.sub(r"\[(?:[^\]|]*\|)?([^\]]*)\]", r"\1", text)
    text = re.sub(r"(?<=\d)\.0(?!\d)", "", text)
    return "; ".join(" ".join(line.split()) for line in text.split("\n") if line.strip())


def lines(stats):
    """What a passive skill grants. Its stats are wrapped to the width of a tooltip, some hold a list."""
    stats = [plain(re.sub(r"\n[\n•]", "; ", re.sub(r":\s*\n•", ": ", s)).replace("\n", " ")) for s in stats]
    return "; ".join(stats).replace(",; ", ", ")


def need(ok, what):
    if not ok:
        sys.exit(f"unexpected data: {what}")


def row(label, *cells, tone=None, tag=None):
    made = {"label": label, "cells": list(cells)}
    if tone:
        made["tone"] = tone
    if tag:
        made["tag"] = tag
    return made


def sheet(id, game, title, source, url, licence, version, columns, rows, notes):
    need(rows and all(len(r["cells"]) == len(columns) - 1 for r in rows), id)
    return {
        "id": id, "game": game, "title": title, "source": source, "source_url": url, "license": licence,
        "version_note": version, "columns": columns, "rows": rows, "notes": notes,
    }


def version_of(checkout):
    """The release a Path of Building checkout is of."""
    found = re.search(r'<Version number="([\d.]+)"', Path(checkout, "manifest.xml").read_text())
    need(found, "manifest.xml")
    return found[1]


# ---- anoints -----------------------------------------------------------------------------------


def spaced(name):
    """`DilutedLiquidIre` -> `Diluted Liquid Ire`."""
    return re.sub(r"(?<=[a-z])(?=[A-Z])", " ", name)


def anoints(tree, short):
    rows = []
    for node in tree["nodes"].values():
        if node.get("recipe"):
            need(len(node["recipe"]) == 3 and node.get("stats"), node["name"])
            other = "keystone" if node.get("isKeystone") else "jewel socket" if node.get("isJewelSocket") else "small passive"
            tag = None if node.get("isNotable") else other
            rows.append(row(node["name"].strip(), " + ".join(short(spaced(item)) for item in node["recipe"]), lines(node["stats"]), tag=tag))
    return sorted(rows, key=lambda r: (r["label"].lower(), r["cells"]))


poe1 = json.loads(Path(tree1).read_text())
poe2 = json.loads(Path(tree2).read_text())
TREE = "Passive tree data published by Grinding Gear Games"
amulets1 = sheet(
    "anoints", "poe1", "Amulet anoints", f"{TREE} (skilltree-export)", "https://github.com/grindinggear/skilltree-export", GGG,
    "Path of Exile 3.30.0.", ["Notable", "Oils", "Grants"], anoints(poe1, lambda name: name.removesuffix(" Oil")),
    ["Anoint an amulet with the three oils at Cassia to allocate the notable.", "Search by notable, by oil names or by a stat."],
)
need(len({tuple(sorted(r["cells"][0].split(" + "))) for r in amulets1["rows"]}) == len(amulets1["rows"]), "two notables with the same oils")
amulets2 = sheet(
    "anoints", "poe2", "Amulet anoints", f"{TREE} (poe2-skilltree-export)", "https://github.com/grindinggear/poe2-skilltree-export", GGG,
    "Path of Exile 2 1.0.0.", ["Passive skill", "Distilled emotions", "Grants"], anoints(poe2, lambda name: name),
    [
        "Instill an amulet with the three distilled emotions to allocate the passive skill.",
        "The order counts: the same three emotions in another order allocate something else.",
    ],
)
need(len({r["cells"][0] for r in amulets2["rows"]}) == len(amulets2["rows"]), "two passives with the same emotions")


# ---- essences ----------------------------------------------------------------------------------

ONE_HAND = ["Claw", "Dagger", "One Hand Axe", "One Hand Mace", "One Hand Sword", "Sceptre", "Thrusting One Hand Sword"]
TWO_HAND = ["Staff", "Two Hand Axe", "Two Hand Mace", "Two Hand Sword"]
# Kinds that mostly go together, the larger groups first.
GROUPS = [
    ({*ONE_HAND, "Wand"}, "One-handed weapons (Axe, Claw, Dagger, Mace, Sceptre, Sword, Wand)"),
    (set(ONE_HAND), "One-handed melee weapons (Axe, Claw, Dagger, Mace, Sceptre, Sword)"),
    ({*TWO_HAND, "Bow"}, "Two-handed weapons (Axe, Bow, Mace, Staff, Sword)"),
    (set(TWO_HAND), "Two-handed melee weapons (Axe, Mace, Staff, Sword)"),
]
CLASSES = {*ONE_HAND, *TWO_HAND, "Amulet", "Belt", "Body Armour", "Boots", "Bow", "Gloves", "Helmet", "Quiver", "Ring", "Shield", "Wand"}


def kinds(classes):
    left, named = set(classes), []
    need(left <= CLASSES, f"item classes {left - CLASSES}")
    for group, name in GROUPS:
        if group <= left:
            named.append(name)
            left -= group
    return ", ".join(named + sorted(left))


mods = json.loads(Path(export, "mods.min.json").read_text())
essences = []
for essence in json.loads(Path(export, "essences.min.json").read_text()).values():
    by_text = collections.defaultdict(list)
    for item, mod in essence["mods"].items():
        text = plain(mods[mod]["text"])
        need(text, mod)
        by_text[text].append(item)
    # "Remnant of Corruption" changes other essences and guarantees nothing.
    tier, family = essence["type"]["tier"], essence["name"].split("Essence of ")[-1]
    tag = "by corruption only" if essence["type"]["is_corruption_only"] else None
    made = [row(essence["name"], kinds(items), text, tag=tag) for text, items in by_text.items()]
    # The families by name, each from weak to strong, and last the ones without tiers.
    order = (essence["name"].startswith("Essence"), family, tier)
    essences += [(order, r) for r in sorted(made, key=lambda r: (-len(r["cells"][0]), r["cells"]))]
essences.sort(key=lambda e: e[0])
exported = Path(export, "version.txt").read_text().strip()
REPOE = dict(source="Game data exported by RePoE", url="https://repoe-fork.github.io/", licence=GGG, version=f"Path of Exile {exported}.")
essences = sheet(
    "essences", "poe1", "Essences", **REPOE, columns=["Essence", "Item", "Guaranteed modifier"], rows=[r for _, r in essences],
    notes=["Essences marked “by corruption only” come from corrupting the essences that trap a monster, with a Remnant of Corruption."],
)


# ---- eldritch altars ---------------------------------------------------------------------------

ALTARS = {"cleansing_fire_altar": "Searing Exarch", "tangle_altar": "Eater of Worlds"}
TARGETS = {"Player": "Player", "Boss": "Map boss", "Monster": "Eldritch minions"}
altars = {}
for mod_id, mod in mods.items():
    # The "HardMode" ones are those of Ruthless.
    found = re.match(r"(?:Cleansing|Tangled?)Altar(Upside|Downside)(Player|Boss|Monster)", mod_id)
    if mod["domain"] != "primordial_altar" or not found:
        continue
    gods = [ALTARS[w["tag"]] for w in mod["spawn_weights"] if w["tag"] in ALTARS and w["weight"] > 0]
    if gods:
        need(len(gods) == 1 and mod.get("text"), mod_id)
        altars.setdefault((found[1] == "Upside", list(TARGETS).index(found[2]), plain(mod["text"])), []).append(gods[0])
altars = sheet(
    "eldritch-altars", "poe1", "Eldritch altar modifiers", **REPOE, columns=["Applies to", "Modifier", "Altar"],
    rows=[
        row(list(TARGETS.values())[target], text, " and ".join(sorted(gods)), tone="good" if reward else "caution", tag="reward" if reward else "downside")
        for (reward, target, text), gods in sorted(altars.items())
    ],
    notes=["Each choice of an altar puts downsides and a reward on one target. The numbers are the range a modifier can have."],
)


# ---- timeless jewels ---------------------------------------------------------------------------

DUMP = """
local passives = dofile("Data/TimelessJewelData/LegionPassives.lua")
for _, list in ipairs({"nodes", "additions"}) do
    for _, p in pairs(passives[list]) do
        io.write(list, "\\t", p.id, "\\t", p.dn, "\\t", p.ks and "keystone" or p["not"] and "notable" or "", "\\t", table.concat(p.sd or {}, "\\31"), "\\n")
    end
end
"""
src = Path(pob1, "src")
passives = {"nodes": {}, "additions": {}}
for line in subprocess.run([lua, "-e", DUMP], cwd=src, check=True, capture_output=True, text=True).stdout.splitlines():
    part, passive, name, kind, text = line.split("\t")
    passives[part][passive] = (name.strip(), kind, lines(text.split("\x1f")))

conquerors = {
    name: (kind, number.strip('"'))
    for name, number, kind in re.findall(r'\["(\w+)"\]\s*=\s*\{ id = ("?\w+"?), type = "(\w+)" \}', Path(src, "Modules/ModParser.lua").read_text())
}
keystones, jewels = [], {}
for text in re.findall(r"\[\[(.*?)\]\]", Path(src, "Data/Uniques/jewel.lua").read_text(), re.S):
    entry = text.strip().splitlines()
    if "Historic" not in entry:
        continue
    for conqueror in re.findall(r"^(?:\{[^}]*\})?(?:Bathed|Commanded|Carved|Denoted|Commissioned|Remembrancing|Subjugating|Binding).* (\w+)$", text, re.M):
        kind, number = conquerors[conqueror.lower()]
        jewels[kind] = entry[0]
        name, _, effect = passives["nodes"].get(f"{kind}_keystone_{number}") or passives["nodes"].get(f"{kind}_keystone", (None, None, None))
        if name:
            old = re.search(rf"^Variant: {conqueror} .*\(Pre ([\d.]+?)(?:\.0)?\)$", text, re.M)
            keystones.append(row(name, entry[0], conqueror, effect, tag=f"jewels from before {old[1]}" if old else None))
# Ahuana is what Mazcotl was called before 3.30; Zorath's jewel has no keystone.
need({c.lower() for c in (r["cells"][1] for r in keystones)} == set(conquerors) - {"ahuana", "zorath"}, "conquerors")
TIMELESS = dict(
    source="Path of Building Community, src/Data/TimelessJewelData", url="https://github.com/PathOfBuildingCommunity/PathOfBuilding", licence=POB,
    version=f"Path of Building {version_of(pob1)}, which is of Path of Exile 3.30.",
)
ABYSS = "Jewels of the Abyssals ({}) have no radius: which passives they change depends on their number and on the socket.".format(
    ", ".join(sorted(name for kind, name in jewels.items() if kind.startswith("abyss")))
)
timeless_keystones = sheet(
    "timeless-keystones", "poe1", "Timeless jewel keystones", **TIMELESS, columns=["Keystone", "Jewel", "Conqueror", "Effect"],
    rows=sorted(keystones, key=lambda r: (r["cells"][0], r["label"])),
    notes=["The conqueror named on the jewel decides which keystone takes the place of those in its radius.", "Before 3.30 the jewels of Mazcotl named Ahuana.", ABYSS],
)

RANDOM = {
    "Might of the Vaal": "3 or 4 random small bonuses, mostly to damage",
    "Legacy of the Vaal": "3 or 4 random small bonuses, mostly to defence",
}
ADDED = "Added to the notable"
results = collections.defaultdict(list)
for passive, (name, kind, text) in passives["nodes"].items():
    if kind == "notable":
        need(text or name in RANDOM, name)
        results[name, text or RANDOM[name]].append(jewels[passive.split("_notable_")[0]])
for passive, (_, _, text) in passives["additions"].items():
    if "_notable_" in passive:
        results[ADDED, text].append(jewels[passive.split("_notable_")[0]])
notables = [row(name, ", ".join(sorted(set(found))), effect) for (name, effect), found in results.items()]
timeless_notables = sheet(
    "timeless-notables", "poe1", "Timeless jewel notables", **TIMELESS, columns=["Result", "Jewel", "Effect"],
    rows=sorted(notables, key=lambda r: (r["label"] == ADDED, r["cells"][0], r["label"], r["cells"][1])),
    notes=[
        "What a notable can become, or gain on top of what it does; which notable gets what depends on the number on the jewel.",
        "The tables per number are not included, so a jewel's number cannot be looked up here.",
    ],
)

constants = poe1["constants"]
ANGLES = {
    16: [0, 30, 45, 60, 90, 120, 135, 150, 180, 210, 225, 240, 270, 300, 315, 330],
    40: [0, 10, 20, 30, 40, 45, 50, 60, 70, 80, 90, 100, 110, 120, 130, 135, 140, 150, 160, 170,
         180, 190, 200, 210, 220, 225, 230, 240, 250, 260, 270, 280, 290, 300, 310, 315, 320, 330, 340, 350],
}
RADIUS = 1800
need(re.search(rf'\{{ inner = 0, outer = {RADIUS}, col = "[^"]*", label = "Large" \}}', Path(src, "Modules/Data.lua").read_text()), "radius of a timeless jewel")


def place(node):
    group = poe1["groups"][str(node["group"])]
    count = constants["skillsPerOrbit"][node["orbit"]]
    degrees = ANGLES[count][node["orbitIndex"]] if count in ANGLES else 360 * node["orbitIndex"] / count
    radius, angle = constants["orbitRadii"][node["orbit"]], math.radians(degrees)
    return group["x"] + radius * math.sin(angle), group["y"] - radius * math.cos(angle)


# The passives of the tree itself: no ascendancy, and nothing only an anoint allocates.
on_tree = [
    n for n in poe1["nodes"].values()
    if "group" in n and "orbit" in n and not n.get("ascendancyName") and not n.get("isProxy") and not n.get("isBlighted")
]
sockets = []
for socket in on_tree:
    if not socket.get("isJewelSocket") or socket.get("expansionJewel", {}).get("parent"):
        continue
    at = place(socket)
    near = sorted((math.dist(place(n), at), n["name"], bool(n.get("isKeystone"))) for n in on_tree if n.get("isKeystone") or n.get("isNotable"))
    inside = {keystone: sorted(name for far, name, is_keystone in near if far <= RADIUS and is_keystone == keystone) for keystone in (True, False)}
    percent = [round(100 * (v - poe1[f"min_{axis}"]) / (poe1[f"max_{axis}"] - poe1[f"min_{axis}"])) for v, axis in zip(at, "xy")]
    nearest = next(name for _, name, is_keystone in near if is_keystone)
    where = f"{percent[0]}% from the left, {percent[1]}% from the top"
    sockets.append(row(nearest, "; ".join(inside[False]), "; ".join(inside[True]) or "none", tag=where))
need(len(sockets) == 21 and len({r["label"] for r in sockets}) == 21, "jewel sockets")
timeless_sockets = sheet(
    "timeless-sockets", "poe1", "Timeless jewel sockets", f"{TREE} (skilltree-export)", "https://github.com/grindinggear/skilltree-export", GGG,
    "Path of Exile 3.30.0.",
    ["Socket (nearest keystone)", "Notables in radius", "Keystones in radius"], sorted(sockets, key=lambda r: r["label"]),
    ["A socket is named after the keystone nearest to it, with its place on the tree.", ABYSS],
)


# ---- PoE2 maps ---------------------------------------------------------------------------------

# In the game files, but not among the maps of the endgame (compared with the list of
# https://poe2db.tw/us/Waystones on 2026-12-15).
NOT_IN_GAME = {
    "MapArroyo", "MapFetid", "MapGeode", "MapKarst", "MapTerrace", "MapLeaguePortal", "MapUniqueFreight_", "MapUniqueMerchant04_PirateShip",
    "Conquerors_Lighthouse_Endgame",
}
ENDGAME = re.compile(
    r"Map|Expedition(LogBook|SubArea)_\w+|ExpeditionLeagueBoss|BreachDomain|ChayulaLeague|RitualLeagueBoss|Abyss_(Boss|Pinnacle)|Conquerors_(.*_Endgame|Castle_(?!.*PvP))"
)
areas = set()
for area, text in re.findall(r'^worldAreas\["([^"]+)"\] = \{\n(.*?)^\}', Path(pob2, "src/Data/WorldAreas.lua").read_text(), re.S | re.M):
    name = re.search(r'^\tbaseName = "(.*)",$', text, re.M)[1]
    bosses = re.findall(r'"([^"]+)"', (re.search(r"^\tbossVarieties = \{(.*?)^\t\}", text, re.S | re.M) or [0, ""])[1])
    bosses = " + ".join(dict.fromkeys(" ".join(b.split()) for b in bosses))
    # Hideouts and the camps of traders have nothing to fight.
    if not ENDGAME.match(area) or area in NOT_IN_GAME or "Hideout" in area or "Campsite" in name:
        continue
    if area.startswith("ExpeditionSubArea") and not bosses:
        continue
    areas.add((name, bosses))
maps = sheet(
    "maps", "poe2", "Maps and their bosses", "Path of Building Community, PathOfBuilding-PoE2, src/Data/WorldAreas.lua",
    "https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2", POB, f"Path of Building 2 {version_of(pob2)}, which is of Path of Exile 2 1.0.",
    ["Area", "Boss"], [row(name, bosses or "none listed") for name, bosses in sorted(areas)],
    ["“none listed” means that the game's files name no boss for the area."],
)


# ---- output ------------------------------------------------------------------------------------

sheets = [amulets1, essences, timeless_keystones, timeless_notables, timeless_sockets, altars, amulets2, maps]
text = []
for made in sheets:
    rows = ",\n".join("    " + json.dumps(r, ensure_ascii=False) for r in made["rows"])
    head = json.dumps({**made, "rows": 0}, ensure_ascii=False, indent=1)
    text.append(head.replace('"rows": 0', '"rows": [\n' + rows + "\n ]"))
Path(out).write_text('{"sheets": [\n' + ",\n".join(text) + "\n]}\n")
for made in sheets:
    print(made["game"], made["id"], len(made["rows"]))
