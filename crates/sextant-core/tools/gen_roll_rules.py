#!/usr/bin/env python3
"""Regenerates `src/build/roll_rules.tsv`: the modifiers whose numbers are not plain whole numbers.

Usage (run with `python3 -I`; the two checkouts are only read):

    python3 -I tools/gen_roll_rules.py <PathOfBuilding checkout> <PathOfBuilding-PoE2 checkout> <out file>

Source: `src/Data/ModScalability.lua` of Path of Building and of Path of Building 2 (MIT), which
list every modifier text of the game with, for each of its numbers, whether catalysts and other
increases of a modifier scale it, and how the game keeps and prints it.

A row is the text with `#` for every number, a tab, and one code per `#`:

    .       a number that is part of the text, not a value
    -       a whole number that scales
    60:1    kept in 60ths, shown with up to 1 decimal; `60:2!` always shows its 2 decimals
    =       in front of either: increases do not scale it

Texts whose numbers are all `-` are left out: that is what a reader assumes of the rest. So are
the hundreds that name a level ("Grants Level 20 ..."), which nothing scales. The lines of a text of
several lines are listed one by one, as Path of Building writes them in an item.
A text the two games treat differently (there are two) has the rule of Path of Exile 1.
"""

import math
import re
import sys
from pathlib import Path

poe1, poe2, out = (Path(a) for a in sys.argv[1:4])

# `itemLib.applyRange` in `src/Modules/ItemTools.lua`: steps per unit, decimals shown, always shown.
FORMATS = {
    "divide_by_two_0dp": (2, 0, False),
    "divide_by_ten_0dp": (10, 0, False),
    "divide_by_ten_1dp": (10, 1, True),
    "divide_by_ten_1dp_if_required": (10, 1, False),
    "divide_by_fifteen_0dp": (15, 0, False),
    "divide_by_twenty_then_double_0dp": (10, 0, False),
    "divide_by_one_hundred_0dp": (100, 0, False),
    "divide_by_one_hundred_1dp": (100, 1, True),
    "divide_by_one_hundred_2dp": (100, 2, True),
    "divide_by_one_hundred_2dp_if_required": (100, 2, False),
    "divide_by_ten_thousand_1dp": (10000, 1, True),
    "per_minute_to_per_second_0dp": (60, 0, False),
    "per_minute_to_per_second_1dp": (60, 1, True),
    "per_minute_to_per_second_2dp": (60, 2, True),
    "per_minute_to_per_second_2dp_if_required": (60, 2, False),
    "milliseconds_to_seconds_0dp": (1000, 0, False),
    "milliseconds_to_seconds_1dp": (1000, 1, True),
    "milliseconds_to_seconds_2dp": (1000, 2, True),
    "milliseconds_to_seconds_2dp_if_required": (1000, 2, False),
    # Path of Building always prints one decimal of a distance; the game writes "2 metres".
    "locations_to_metres": (10, 1, False),
}
STEPS = {
    "divide_by_three": 3,
    "divide_by_four": 4,
    "divide_by_five": 5,
    "divide_by_six": 6,
    "divide_by_twelve": 12,
    "divide_by_twenty": 20,
    "divide_by_one_hundred": 100,
    "divide_by_one_hundred_and_negate": 100,
    "divide_by_one_thousand": 1000,
    "per_minute_to_per_second": 60,
    "milliseconds_to_seconds": 1000,
    "milliseconds_to_seconds_halved": 1000,
    "deciseconds_to_seconds": 10,
}
for name, steps in STEPS.items():
    FORMATS[name] = (steps, min(2, int(math.log10(steps) + 0.001)), False)
# Numbers that stand for something else (a passive, a skill): the text has a name there.
NAMES = re.compile("hash|index|tree_version|_type|_name|_slot|radius|ability|canonical_stat|affinity")

NUMBER = re.compile(r"\+?#|[+]?-?\d+(?:\.\d+)?")


def code(scalable, formats):
    steps, digits, always = 1, 0, False
    for name in formats:
        steps, digits, always = FORMATS.get(name, (steps, digits, always))
    text = "-" if steps == 1 else f"{steps}:{digits}" + ("!" if always else "")
    return text if scalable else "=" + text.removeprefix("-")


def rules(checkout):
    rows = {}
    text = (checkout / "src/Data/ModScalability.lua").read_text("utf-8")
    for key, body in re.findall(r'^\t\["(.*)"\] = \{(.*)\},?$', text, re.M):
        values = re.findall(r"\{ isScalable = (true|false)(?:, formats = \{([^}]*)\})? \}", body)
        values = [(flag == "true", re.findall(r'"([^"]+)"', formats)) for flag, formats in values]
        if any(NAMES.search(name) for _, formats in values for name in formats) or key.count("#") != len(values):
            continue
        codes = iter([code(*value) for value in values])
        for line in key.replace('\\"', '"').split("\\n"):
            found = [next(codes) if "#" in number else "." for number in NUMBER.findall(line)]
            if set(found) - {"-", "."} and not (re.search("[Ll]evel #", line) and set(found) <= {"=", "."}):
                rows.setdefault(NUMBER.sub("#", line), " ".join(found))
    return rows


first, second = rules(poe1), rules(poe2)
lines = [f"{text}\t{codes}" for text, codes in sorted((second | first).items())]
out.write_text("\n".join(lines) + "\n", "utf-8")
print(len(first), "texts of Path of Exile 1,", len(second), "of Path of Exile 2,", len(lines), "rows")
