#!/usr/bin/env python3
"""Cuts the RePoE exports down to the fixtures in this directory.

Usage: trim_fixtures.py <download dir> <output dir>

The download directory holds one copy of each export, fetched once:

    poe1/base_items.min.json            https://repoe-fork.github.io/base_items.min.json
    poe1/mods.min.json                  https://repoe-fork.github.io/mods.min.json
    poe1/stat_translations.min.json     https://repoe-fork.github.io/stat_translations.min.json
    poe1/crafting_bench_options.min.json https://repoe-fork.github.io/crafting_bench_options.min.json
    poe1/essences.min.json              https://repoe-fork.github.io/essences.min.json
    poe1/fossils.min.json               https://repoe-fork.github.io/fossils.min.json
    poe2/base_items.min.json            https://repoe-fork.github.io/poe2/base_items.min.json
    poe2/mods.min.json                  https://repoe-fork.github.io/poe2/mods.min.json
    poe2/stat_descriptions.min.json     https://repoe-fork.github.io/poe2/stat_translations/stat_descriptions.min.json
    poe2/map_stat_descriptions.min.json https://repoe-fork.github.io/poe2/stat_translations/map_stat_descriptions.min.json

Entries are copied as they are, minus fields nothing here reads; nothing is rewritten.
"""
import json
import re
import sys

SRC, OUT = sys.argv[1], sys.argv[2]

# Bases kept whole, and extra tags (influences) whose mods are kept for them.
GAMES = {
    "poe1": {
        "translations": ["stat_translations.min.json"],
        "bases": ["Vaal Regalia", "Astral Plate", "Two-Stone Ring", "Paua Ring", "Cobalt Jewel",
                  "Divine Life Flask", "Strand Map", "Exalted Orb", "Sorcerer Gloves", "Imbued Wand"],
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
MOD_FIELDS_DROPPED = ("grants_effects", "grants_skill_gems")
# PoE1 essences whose recipes are kept: a few that grant ordinary modifiers, a few that do not.
ESSENCES = ("Greed", "Woe", "Hatred", "Insanity", "Horror")
# Implicits a currency adds.
IMPLICITS = ("corrupted", "searing_exarch_implicit", "eater_of_worlds_implicit")
# Of the thousands of Eldritch ones: those gloves get from the first and the third currency.
ELDRITCH_OUT = re.compile(r"^(?!.*[13]_*$)")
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

    recipes, wanted, costs = {}, set(), set()
    if game == "poe1":
        classes = {b["item_class"] for b in kept_bases.values()}
        bench = [dict(o, item_classes=sorted(classes & set(o["item_classes"]))) for o in load(game, "crafting_bench_options.min.json")
                 if classes & set(o["item_classes"])]
        essences = {k: dict(e, mods={c: m for c, m in e["mods"].items() if c in classes})
                    for k, e in load(game, "essences.min.json").items() if e["name"].endswith(ESSENCES)}
        fossils = {k: f for k, f in load(game, "fossils.min.json").items() if "Outcome" not in k or k.endswith("Outcome1")}
        recipes = {"crafting_bench_options": bench, "essences": essences, "fossils": fossils}
        costs = {c for o in bench for c in o["cost"]}
        wanted = {o["actions"]["add_explicit_mod"] for o in bench if "add_explicit_mod" in o["actions"]}
        wanted |= {m for e in essences.values() for m in e["mods"].values()}
        wanted |= {m for f in fossils.values() for m in f["added_mods"] + f["forced_mods"]}
        # The names of the currencies the bench asks for.
        for key in sorted(costs):
            kept_bases.setdefault(key, {f: bases[key][f] for f in MAP_BASE_FIELDS if f in bases[key]})

    def spawns(mod):
        """The game's rule: the first spawn weight whose tag the item has decides."""
        for domain, tags in tag_sets:
            # A PoE2 bone's modifiers have a domain of their own and go by the tags alone.
            if domain != mod["domain"] and (game, mod["domain"]) not in (("poe2", "desecrated"), ("poe1", "unveiled")):
                continue
            for weight in mod["spawn_weights"]:
                # Breach's share of the desecrated ones asks for a tag no base has.
                if weight["tag"] in tags | {"breach_desecration"}:
                    if weight["weight"] > 0:
                        return True
                    break
        return False

    kept_mods = {}
    for key, mod in mods.items():
        if key in wanted:
            kept_mods[key] = mod
            continue
        if mod["generation_type"] in IMPLICITS and spawns(mod):
            eldritch = mod["generation_type"] != "corrupted"
            if not eldritch or (not ELDRITCH_OUT.match(key) and any(w["tag"] == "gloves" and w["weight"] for w in mod["spawn_weights"])):
                kept_mods[key] = mod
            continue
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
        "corrupted": lambda m: m["domain"] == "item" and m["generation_type"] == "corrupted" and not positive(m),
        "crafted": lambda m: m["domain"] == "crafted",
        "essence": lambda m: m.get("is_essence_only") and m["generation_type"] in AFFIX,
        "zero": lambda m: m["domain"] == "item" and m["generation_type"] == "prefix" and not positive(m),
    }):
        kept_mods[key] = mods[key]

    # A few rollable mods RePoE rendered no text for, to exercise the translator.
    untranslated = [k for k, m in mods.items()
                    if m["domain"] == "item" and m["generation_type"] in AFFIX and not m.get("text")
                    and not m.get("is_essence_only") and positive(m)]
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
    def trimmed(mod):
        # Map modifiers are most of the file, and nothing reads their tags.
        # Tags a modifier adds to its item matter for PoE1 crafting; most add none.
        def dropped(f, v):
            return f in MOD_FIELDS_DROPPED or (f == "implicit_tags" and mod["domain"] == "area") or (f == "adds_tags" and (game == "poe2" or not v))
        return {f: v for f, v in mod.items() if not dropped(f, v)}

    save(game, "mods", {k: trimmed(m) for k, m in kept_mods.items()})
    save(game, "stat_translations", translations)
    for name, value in recipes.items():
        save(game, name, value)
    print(f"{game}: {len(kept_bases)} bases, {len(kept_mods)} mods, {len(translations)} translation entries")
