#!/usr/bin/env python3
"""Regenerates `src/stats/wording_poe1.tsv` and `wording_poe2.tsv`: what the game calls a modifier
where the trade site calls it something else.

Usage (run with `python3 -I`; the inputs are only read):

    python3 -I tools/gen_stat_wording.py <PathOfBuilding checkout> <trade stats.json> <out file>

    stats.json   PoE 1: https://www.pathofexile.com/api/trade/data/stats
                 PoE 2: https://www.pathofexile.com/api/trade2/data/stats

Source: `src/Data/StatDescriptions/stat_descriptions.lua` of Path of Building or Path of Building 2
(MIT), the game's own list of what it prints for which values of a stat: "#% chance to Intimidate
Enemies for 4 seconds on Hit", and "Intimidate Enemies for 4 seconds on Hit" from 100 up. The site
lists one of these forms, with an id that is a hash of the names of the stats, so a form finds its id
without comparing texts.

A row is a form the matcher in `src/stats.rs` would not find by itself, in small letters and with `#`
for every number, a tab, the number of the site's id, a tab, and the value to search for:

    #2     the second number of the text     -#1   the first one with the other sign
    #1#2   the middle of the two ("# to #")  100   a value the text does not show
    (nothing)  the text says nothing about it

Which number of several counts is the game's `canonical_stat`, and the first one without it. This
and the value of a text without its number are what Path of Building does in `Classes/TradeHelpers.lua`.
A text of several lines has `\\n` between them.
"""

import collections
import json
import re
import struct
import sys
from pathlib import Path

# --- the site's id of a modifier ---------------------------------------------------------------


def murmur2(data, seed):
    mult = 0x5BD1E995
    h = (seed ^ len(data)) & 0xFFFFFFFF
    whole = len(data) // 4 * 4
    for (k,) in struct.iter_unpack("<I", data[:whole]):
        k = k * mult & 0xFFFFFFFF
        k = (k ^ k >> 24) * mult & 0xFFFFFFFF
        h = h * mult & 0xFFFFFFFF ^ k
    if data[whole:]:
        h = (h ^ int.from_bytes(data[whole:], "little")) * mult & 0xFFFFFFFF
    h = (h ^ h >> 13) * mult & 0xFFFFFFFF
    return h ^ h >> 15


def site_id(stats):
    return murmur2(b"".join(struct.pack("<I", murmur2(s.encode(), 0xC58F1A7B)) for s in stats), 0x02312233)


# --- Path of Building's tables -----------------------------------------------------------------

TOKEN = re.compile(
    r'\s*(?:--[^\n]*\n\s*)*(?:(?P<open>\{)|(?P<close>\})|\[(?:"(?P<text_key>(?:[^"\\]|\\.)*)"|(?P<int_key>-?\d+))\]\s*='
    r'|(?P<bool>true|false)|(?P<key>[A-Za-z_]\w*)\s*=|"(?P<text>(?:[^"\\]|\\.)*)"|(?P<number>-?\d+(?:\.\d+)?)|(?P<comma>,))'
)


def unescape(text):
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m[1], m[1]), text)


def read_lua(text):
    """The table a data file returns. It holds nothing but tables, texts, numbers and booleans."""
    values = {"text": unescape, "bool": "true".__eq__, "number": float}
    at, outer, table, key = text.index("return") + 6, [], None, None
    while True:
        token = TOKEN.match(text, at)
        if not token:
            raise SystemExit(f"cannot read the table at {text[at:at + 60]!r}")
        at = token.end()
        kind, value = token.lastgroup, token[token.lastgroup]
        if kind == "close":
            done, table, key = table, outer.pop(), None
            if table is None:
                return done
        elif kind == "comma":
            key = None
        elif kind in ("text_key", "int_key", "key"):
            key = int(value) if kind == "int_key" else unescape(value)
        else:
            new = {} if kind == "open" else values[kind](value)
            if table is not None:
                table[len(table) + 1 if key is None else key] = new
            if kind == "open":
                outer.append(table)
                table, key = new, None


def in_order(table):
    return [table[i] for i in sorted(k for k in table if isinstance(k, int))]


# --- texts, as `data.rs` compares them ----------------------------------------------------------


def template_key(text):
    lines = (" ".join(line.split()) for line in text.split("\n"))
    return "\n".join(line for line in lines if line).lower().replace("+#", "#")


def fuzzy_key(key):
    words = []
    for w in key.split():
        w = w.strip(",.:;")
        if w in ("", "a", "an", "the"):
            continue
        if w == "additional" and words and words[-1] == "#":
            words.pop()
        w = {"is": "be", "are": "be", "has": "have", "were": "was"}.get(w, w)
        if w.endswith("ies") and len(w) > 5:
            w = w[:-3] + "y"
        elif len(w) > 3 and w.endswith("s") and not w.endswith("ss"):
            w = w[:-1]
        words.append(w)
    return " ".join(words)


ANTONYMS = {"reduced": "increased", "increased": "reduced", "less": "more", "more": "less"}


def antonym(key):
    """The text with the opposite of its first such word, which `stats.rs` tries by itself."""
    for word, other in ANTONYMS.items():
        if word in key.split():
            return "\n".join(" ".join(other if w == word else w for w in line.split(" ")) for line in key.split("\n"))
    return None


SCOPE = re.compile(r" \(([A-Za-z ]+)\)$")

# --- the forms of a modifier --------------------------------------------------------------------

# What a printed number has to be multiplied with to get the value the game keeps.
SCALES = {
    "negate": -1,
    "double": 1 / 2,
    "negate_and_double": -1 / 2,
    "times_one_point_five": 2 / 3,
    "times_twenty": 1 / 20,
    "divide_by_two_0dp": 2,
    "divide_by_three": 3,
    "divide_by_four": 4,
    "divide_by_five": 5,
    "divide_by_six": 6,
    "divide_by_eight": 8,
    "divide_by_ten_0dp": 10,
    "divide_by_ten_1dp": 10,
    "divide_by_ten_1dp_if_required": 10,
    "divide_by_twelve": 12,
    "divide_by_fifteen_0dp": 15,
    "divide_by_twenty": 20,
    "divide_by_twenty_then_double_0dp": 10,
    "divide_by_fifty": 50,
    "divide_by_one_hundred": 100,
    "divide_by_one_hundred_1dp": 100,
    "divide_by_one_hundred_2dp": 100,
    "divide_by_one_hundred_2dp_if_required": 100,
    "divide_by_one_hundred_and_negate": -100,
    "divide_by_one_thousand": 1000,
    "deciseconds_to_seconds": 10,
    "locations_to_metres": 10,
    "milliseconds_to_seconds": 1000,
    "milliseconds_to_seconds_0dp": 1000,
    "milliseconds_to_seconds_1dp": 1000,
    "milliseconds_to_seconds_2dp": 1000,
    "milliseconds_to_seconds_2dp_if_required": 1000,
    "per_minute_to_per_second": 60,
    "per_minute_to_per_second_0dp": 60,
    "per_minute_to_per_second_1dp": 60,
    "per_minute_to_per_second_2dp": 60,
    "per_minute_to_per_second_2dp_if_required": 60,
    "old_leech_percent": 5,
    "old_leech_permyriad": 500,
}

PLACE = re.compile(r"\{(\d*)(?::[^}]*)?\}")


class Form:
    """One of the texts of a modifier. `places` has the stat of each of its numbers, from 0."""

    def __init__(self, table):
        text = re.sub(r"\[(?:[^\]|]*\|)?([^\]]*)\]", r"\1", table["text"])
        self.places = [int(i) if i else n for n, i in enumerate(PLACE.findall(text))]
        self.key = template_key(PLACE.sub("#", text))
        self.limits = [tuple(None if b == "#" else b for b in in_order(pair)) for pair in in_order(table.get("limit", {}))]
        self.flags = [(f["k"], f["v"]) for f in in_order(table)]

    def flag(self, name):
        return next((v for k, v in self.flags if k == name), None)

    def limit(self, stat):
        return self.limits[stat] if stat < len(self.limits) else (None, None)

    def about(self, skip):
        """For every stat but `skip`: 1 or -1 when the text needs it above or below zero, 0 when it needs it gone."""
        signs = {}
        for stat, (low, high) in enumerate(self.limits):
            if stat != skip and (low, high) != (None, None):
                signs[stat] = 1 if low == "!" or (low or 0) > 0 else -1 if (high or 0) < 0 else 0
        return signs

    def scale(self, stat):
        out = 1
        for name, at in self.flags:
            if at == stat + 1:
                out *= SCALES.get(name, 1)
        return out


def value_rule(form, canonical, before):
    """The value column of `form`; None when its text is about something else than the site's."""
    stat = canonical.flag("canonical_stat")
    stat = int(stat) - 1 if stat else next(iter(canonical.places), 0)
    if stat in form.places:
        ratio = form.scale(stat) / canonical.scale(stat)
        if abs(abs(ratio) - 1) > 1e-9:
            return ""  # seconds where the site keeps milliseconds
        n = form.places.index(stat)
        start = [m.start() for m in re.finditer("#", form.key)][n]
        return ("-" if ratio < 0 else "") + f"#{n + 1}" + (f"#{n + 2}" if form.key.startswith("# to #", start) else "")
    low, high = form.limit(stat)
    if low == "!" or (low is None and high is None):
        ours, theirs = form.about(stat), canonical.about(stat)
        return "" if all(bool(ours.get(s)) == bool(theirs.get(s)) and ours.get(s, 0) == theirs.get(s, 0) for s in {*ours, *theirs}) else None
    # The text stands for a value it does not show: the lowest one it is used for.
    value = high if low is None else low
    if low is not None and (high is None or low < high) and any(f.limit(stat)[1] == low for f in before):
        value += 1
    return format(round(value / canonical.scale(stat), 4), "g") if value else None


def on_a_tablet(key):
    """What PoE 2's tablets call "in Area": their texts are not among those Path of Building has."""
    key = re.sub(r"^areas? (with powerful map bosses )?contains?\b", "map contains", key)
    return re.sub(r"^area (has|is)\b", r"map \1", re.sub(r"\bin (this )?area\b", "in map", key))


def as_copied(key, rule):
    """The row for a text with a minus of its own ("-# seconds"): on an item that is the number's."""
    if "-#" not in key:
        return key, rule
    return key.replace("-#", "#"), rule[1:] if rule.startswith("-#") else "-" + rule if rule.startswith("#") else rule


def found_already(key, rule, texts):
    """Whether `stats.rs` gets from this form to one of the site's `texts` with the same value."""
    if key in texts:
        return True
    if rule in ("", "#1", "#1#2") and any(fuzzy_key(key) == fuzzy_key(t) and key.count("#") == t.count("#") for t in texts):
        return True
    other = antonym(key)
    return rule in ("-#1", "-#1#2") and other is not None and any(fuzzy_key(other) == fuzzy_key(t) for t in texts)


def main():
    checkout, stats, out = (Path(a) for a in sys.argv[1:4])
    units = in_order(read_lua((checkout / "src/Data/StatDescriptions/stat_descriptions.lua").read_text("utf-8")))
    # The site's texts of every id, and the ids with options: those have a text for each of them.
    site, options, groups = collections.defaultdict(set), set(), collections.defaultdict(set)
    for group in json.loads(stats.read_text("utf-8"))["result"]:
        for e in group["entries"]:
            number = re.fullmatch(r"(\w+)\.stat_(\d+)(\|.*)?", e["id"])
            if number:
                site[int(number[2])].add(template_key("\n".join(SCOPE.sub("", line.strip()) for line in e["text"].split("\n"))))
                groups[int(number[2])].add(number[1])
                if number[3] or "option" in e:
                    options.add(int(number[2]))
    alike = collections.defaultdict(set)
    for number, texts in site.items():
        for text in texts:
            alike[fuzzy_key(text), text.count("#")].add(number)
    # Time-lost jewels put one more stat after those of the modifier they grant.
    grants = [
        ([], ""),
        (["local_jewel_mod_stats_added_to_notable_passives"], "notable passive skills in radius also grant "),
        (["local_jewel_mod_stats_added_to_small_passives"], "small passive skills in radius also grant "),
    ]

    rows = {}
    for unit in units:
        names = in_order(unit["stats"])
        forms = [Form(f) for f in in_order(unit.get(1, {})) if f.get("text")]
        for more, prefix in grants:
            number = site_id(names + more)
            texts = site.get(number)
            if not texts or number in options or not forms:
                continue
            # What the site shows decides, should it not be the form the game marks for it.
            marked = [f for f in forms if f.flag("canonical_line")] + forms
            canonical = next((f for f in marked if prefix + f.key in texts), marked[0])
            rules = collections.defaultdict(list)
            tablet = any(on_a_tablet(f.key) in texts for f in forms)
            for n, form in enumerate(forms):
                rule = value_rule(form, canonical, forms[:n])
                rules[prefix + form.key].append(rule)
                if tablet and on_a_tablet(form.key) != form.key:
                    rules[on_a_tablet(form.key)].append(rule)
            for key, found in rules.items():
                # One text can stand for a value and for another stat as well ("No Physical Damage").
                rule = next((r for r in found if r), "" if "" in found else None)
                if rule is None or (None in found and rule.startswith("-")):
                    continue
                key, rule = as_copied(key, rule)
                if found_already(key, rule, texts):
                    continue
                rows[key, number] = rule
                # This row comes before texts that only resemble the form: those of the same kind stay in.
                if rule == "#1" and key not in {t for n in alike[fuzzy_key(key), 1] for t in site[n]}:
                    for n in alike[fuzzy_key(key), key.count("#")] - {number}:
                        if groups[n] & groups[number]:
                            rows.setdefault((key, n), rule)
    lines = ["\t".join((key.replace("\n", "\\n"), str(number), rule)) for (key, number), rule in sorted(rows.items())]
    out.write_text("\n".join(lines) + "\n", "utf-8")
    print(f"{len(rows)} forms of {len({number for _, number in rows})} modifiers", file=sys.stderr)


if __name__ == "__main__":
    main()
