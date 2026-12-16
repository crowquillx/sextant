#!/usr/bin/env python3
"""Regenerates `src/versions/poe1.tsv` and `poe2.tsv`: the uniques that
exist in several versions or with modifiers picked at random, and which of their lines do not tell
one copy from another.

Usage (run with `python3 -I`; the input is only read):

    python3 -I tools/gen_unique_versions.py <uniques of Path of Building> <out file>

Source: Path of Building and Path of Building 2 (MIT), which list the versions of a unique as
variants. `tools/dump_uniques.lua` writes the input.

A row is the name of a unique, a tab, a word, a tab, and a line of the unique in small letters with
`#` for every number. The word says what the line is:

    same      every copy has it, or it comes with a line that tells the version already
    number    its number tells the version: "Has 2 Abyssal Sockets"
    seed      its number picks what a timeless jewel does, and none is better than another
    implicit  (no line) the versions differ in their implicit modifiers or enchantments
    random    (no line) no line is the same on all copies

The explicit lines a unique of this table has beyond these rows say which version it is.
"""

import collections
import json
import re
import sys

# What Path of Building does not say.
EXTRA = {
    "poe1": """
Cinderswallow Urn|same|# to maximum charges
Cinderswallow Urn|same|recharges # charges when you consume an ignited corpse
Cinderswallow Urn|same|#% increased charges per use
Cinderswallow Urn|same|enemies ignited by you during effect take #% increased damage
The Adorned|random|
The First Crest|same|this item is destroyed when applied to a sanctum
Twisted Wish|same|ultimatum modifiers in your maps start a tier higher if possible
Twisted Wish|same|ultimatum encounters in your maps get #% increased radius each round
""",
    "poe2": """
Grip of Kulemak|same|#% reduced presence area of effect
Grip of Kulemak|same|#% reduced light radius
Mastered Domain|random|
Megalomaniac|implicit|
Runeseeker's Call|same|only runes can be socketed in this item
Runeseeker's Call|same|#% increased effect of socketed runes
The Adorned|random|
""",
}

NUMBER = re.compile(r"(?<![\w.])[+-]?\d[\d,]*(?:\.\d+)?")
RANGE = re.compile(r"[+-]?\((-?\d+(?:\.\d+)?)-(-?\d+(?:\.\d+)?)\)")
META = re.compile(r"(?!Bonded:|Grants Skill:)([A-Z][A-Za-z ]*): ?(.*)")
OLD = re.compile(r"^(pre|post)\b|\bpre \d|^legacy$|\(legacy\)|^\d+\.\d+(\.\d+)?\w?$", re.I)
CURRENT = re.compile(r"^current\b|\(current\)$|\bcurrent$", re.I)
FLAGS = ("Corrupted", "Shaper Item", "Elder Item")


def key(line):
    return re.sub(r"\s+", " ", NUMBER.sub("#", RANGE.sub("#", line))).strip().lower().replace("+#", "#")


class Unique:
    def __init__(self, text):
        lines = [line.strip() for line in text.split("\n") if line.strip()]
        while re.match(r"(Rarity|Item Class):", lines[0]):
            lines = lines[1:]
        self.name, self.variants, self.versions, self.rows, self.affixes = lines[0], [], [], [], False
        bases, implicits = True, 0
        for line in lines[2:]:
            marks = re.match(r"(?:\{[^{}]*\})*", line)[0]
            tags = dict((t.split(":", 1) + [""])[:2] for t in re.findall(r"\{([^{}]*)\}", marks))
            line = line[len(marks) :]
            meta = META.fullmatch(line)
            if meta:
                bases = False
                if meta[1] == "Variant":
                    self.variants.append(meta[2])
                elif meta[1] == "Version":
                    self.versions.append(meta[2])
                elif meta[1] == "Implicits":
                    self.rows, implicits = [], int(meta[2])
                # Path of Building lets the user add affixes to it.
                elif meta[1] == "Crafted":
                    self.affixes = True
            elif not (bases and "variant" in tags) and line not in FLAGS and not line.startswith("Requires Level "):
                numbers = {name: {int(n) for n in tags[name].split(",")} for name in ("variant", "version") if name in tags}
                self.rows.append((line, numbers, "enchant" in tags or len(self.rows) < implicits))
        names = dict(enumerate(self.variants, 1))
        today = {i for i, v in names.items() if not OLD.search(v)}
        marked = {i for i in today if CURRENT.search(names[i])}
        # "One Abyssal Socket (Current)", or "Current" beside the choices there are.
        self.choices = marked if len(marked) > 1 else today - marked
        self.always = marked if len(marked) == 1 else set()

    def lines(self, implicit):
        """The lines copies drop with today, and the choices that have each. None for all copies."""
        for line, numbers, is_implicit in self.rows:
            if is_implicit == implicit and len(self.versions) in numbers.get("version", {len(self.versions)}):
                has = numbers.get("variant")
                if has is None or has & self.always or self.choices and self.choices <= has:
                    yield line, None
                elif has & self.choices:
                    yield line, has & self.choices

    def rules(self):
        """The rows for this unique, as (word, line); None when all copies are alike."""
        lines = list(self.lines(False))
        shared = [line for line, has in lines if has is None]
        varying = [(line, has) for line, has in lines if has is not None]
        seeds = any(re.match(r"Passives (in radius|affected) are Conquered by", line) for line in shared)
        if seeds:
            varying += [(line, None) for line in shared if RANGE.search(line)]
            shared = [line for line in shared if not RANGE.search(line)]
        elif not self.affixes and (len(self.choices) < 2 or not varying):
            implicit = len(self.choices) > 1 and any(has is not None for _, has in self.lines(True))
            return [("same", key(line)) for line in shared] + [("implicit", "")] if implicit else None
        else:
            # A version that has a line without a roll is told by that: "Anger has no Reservation",
            # not by the attribute that comes with it.
            plain = {v: frozenset(line for line, has in varying if v in has and not RANGE.search(line)) for v in self.choices}
            if all(plain.values()) and len(set(plain.values())) == len(plain):
                shared += [line for line, _ in varying if RANGE.search(line)]
                varying = [(line, has) for line, has in varying if not RANGE.search(line)]
        texts = collections.defaultdict(set)
        for line, _ in varying:
            texts[re.sub(r"s\b", "", key(line))].add(line)
        number = [key(line) for t in texts.values() if len(t) > 1 and not any(RANGE.search(line) for line in t) for line in t]
        seed = [key(line) for line, _ in varying if seeds and RANGE.search(line)]
        # Loreweave always has a rarity of up to 20%, and can have that of another ring on top.
        both = {key(line) for line, _ in varying}
        return [("same", key(line)) for line in shared if key(line) not in both] + [("number", k) for k in number] + [("seed", k) for k in seed]


def main(source, out):
    uniques = collections.defaultdict(list)
    for row in open(source, encoding="utf-8"):
        unique = Unique(json.loads(row))
        uniques[unique.name].append(unique)
    table = {}
    for name, entries in uniques.items():
        rules = [r for r in (u.rules() for u in entries) if r is not None]
        if rules:
            table[name] = {rule for r in rules for rule in r}
    for row in EXTRA["poe2" if "Grip of Kulemak" in uniques else "poe1"].split("\n")[1:-1]:
        name, word, line = row.split("|")
        table.setdefault(name, set()).update([(word, line)] if word != "random" else [])
    with open(out, "w", encoding="utf-8") as f:
        for name, rules in sorted(table.items()):
            for word, line in sorted(rules) or [("random", "")]:
                f.write(f"{name}\t{word}\t{line}\n")


if __name__ == "__main__":
    main(*sys.argv[1:])
