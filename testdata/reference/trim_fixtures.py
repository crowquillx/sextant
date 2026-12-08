#!/usr/bin/env python3
"""Cuts the RePoE exports down to the fixtures in this directory.

Usage: trim_fixtures.py <download dir> <output dir>

The download directory holds one copy of each export, fetched once:

    poe1/base_items.min.json            https://repoe-fork.github.io/base_items.min.json
    poe1/mods.min.json                  https://repoe-fork.github.io/mods.min.json
    poe1/stat_translations.min.json     https://repoe-fork.github.io/stat_translations.min.json
    poe2/base_items.min.json            https://repoe-fork.github.io/poe2/base_items.min.json
    poe2/mods.min.json                  https://repoe-fork.github.io/poe2/mods.min.json
    poe2/stat_descriptions.min.json     https://repoe-fork.github.io/poe2/stat_translations/stat_descriptions.min.json
    poe2/map_stat_descriptions.min.json https://repoe-fork.github.io/poe2/stat_translations/map_stat_descriptions.min.json

Entries are copied as they are, minus fields nothing here reads; nothing is rewritten.
"""
import json
import sys

SRC, OUT = sys.argv[1], sys.argv[2]

# Bases kept whole, and extra tags (influences) whose mods are kept for them.
GAMES = {
    "poe1": {
        "translations": ["stat_translations.min.json"],
        "bases": ["Vaal Regalia", "Astral Plate", "Two-Stone Ring", "Paua Ring", "Cobalt Jewel",
                  "Divine Life Flask", "Strand Map", "Exalted Orb"],
        "extra_tags": ["body_armour_shaper", "body_armour_elder", "ring_shaper"],
    },
    "poe2": {
        "translations": ["stat_descriptions.min.json", "map_stat_descriptions.min.json"],
        "bases": ["Feathered Raiment", "Sapphire Ring", "Utility Belt", "Sapphire",
                  "Waystone (Tier 1)", "Waystone (Tier 15)"],
        "extra_tags": [],
    },
}
# Map-like items other than maps; their modifiers only repeat the texts of the map ones.
OTHER_AREA_TAGS = {"expedition_logbook", "maven_map", "maven_void_map", "maven_void_map_feared",
                   "maven_void_map_hidden", "primordial_map", "secret_area"}
MOD_FIELDS_DROPPED = ("adds_tags", "grants_effects", "implicit_tags", "grants_skill_gems")
MAP_BASE_FIELDS = ("name", "domain", "item_class", "tags", "drop_level", "release_state")
AFFIX = ("prefix", "suffix")


def load(game, name):
    with open(f"{SRC}/{game}/{name}", encoding="utf-8") as f:
        return json.load(f)


def save(game, name, value):
    with open(f"{OUT}/{game}_{name}.json", "w", encoding="utf-8") as f:
        f.write(json.dumps(value, separators=(",", ":"), ensure_ascii=False))


def positive(mod):
    return {w["tag"] for w in mod["spawn_weights"] if w["weight"] > 0}


def first_of(mods, wanted):
    """First mod id matching each predicate, in data order."""
    found = {}
    for key, mod in mods.items():
        for label, predicate in wanted.items():
            if label not in found and predicate(mod):
                found[label] = key
    return list(found.values())


for game, cfg in GAMES.items():
    mods, bases = load(game, "mods.min.json"), load(game, "base_items.min.json")

    kept_bases = {k: v for k, v in bases.items() if v["name"] in cfg["bases"]}
    # Every map / waystone base, reduced: their names are background text for the search builder.
    for key, base in bases.items():
        if base["domain"] == "area" and base["item_class"] == "Map" and key not in kept_bases:
            kept_bases[key] = {f: base[f] for f in MAP_BASE_FIELDS if f in base}

    tag_sets = []
    for base in kept_bases.values():
        if base["domain"] in ("area", "undefined"):
            continue
        tag_sets.append((base["domain"], set(base["tags"])))
        prefix = base["item_class"].lower().replace(" ", "_")
        tag_sets += [(base["domain"], set(base["tags"]) | {t}) for t in cfg["extra_tags"] if t.startswith(prefix)]

    def spawns(mod):
        """The game's rule: the first spawn weight whose tag the item has decides."""
        for domain, tags in tag_sets:
            if domain != mod["domain"]:
                continue
            for weight in mod["spawn_weights"]:
                if weight["tag"] in tags:
                    if weight["weight"] > 0:
                        return True
                    break
        return False

    kept_mods = {}
    for key, mod in mods.items():
        if mod["generation_type"] not in AFFIX:
            continue
        if mod["domain"] == "area":
            tags = positive(mod)
            if mod.get("text") and not (tags and tags <= OTHER_AREA_TAGS):
                kept_mods[key] = mod
        elif spawns(mod):
            kept_mods[key] = mod

    # One of each kind the reader must leave out.
    for key in first_of(mods, {
        "unique": lambda m: m["domain"] == "item" and m["generation_type"] == "unique",
        "corrupted": lambda m: m["domain"] == "item" and m["generation_type"] == "corrupted",
        "crafted": lambda m: m["domain"] == "crafted",
        "essence": lambda m: m["is_essence_only"] and m["generation_type"] in AFFIX,
        "zero": lambda m: m["domain"] == "item" and m["generation_type"] == "prefix" and not positive(m),
    }):
        kept_mods[key] = mods[key]

    # A few rollable mods RePoE rendered no text for, to exercise the translator.
    untranslated = [k for k, m in mods.items()
                    if m["domain"] == "item" and m["generation_type"] in AFFIX and not m.get("text")
                    and not m["is_essence_only"] and positive(m)]
    for key in untranslated[:3]:
        kept_mods[key] = mods[key]

    stat_ids = {s["id"] for m in kept_mods.values() for s in m["stats"]}
    translations = []
    for name in cfg["translations"]:
        for entry in load(game, name):
            if set(entry["ids"]) & stat_ids:
                entry = dict(entry)
                entry.pop("trade_stats", None)
                translations.append(entry)

    save(game, "base_items", kept_bases)
    save(game, "mods", {k: {f: v for f, v in m.items() if f not in MOD_FIELDS_DROPPED} for k, m in kept_mods.items()})
    save(game, "stat_translations", translations)
    print(f"{game}: {len(kept_bases)} bases, {len(kept_mods)} mods, {len(translations)} translation entries")
