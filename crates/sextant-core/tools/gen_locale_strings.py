#!/usr/bin/env python3
"""Regenerates `src/locale/client_strings.tsv`: the words the game's item text is built from
("Rarity: ", "Corrupted", "Item Level: "...) in every language the game is translated into.

Usage (run with `python3 -I`; the inputs are only read):

    python3 -I tools/gen_locale_strings.py <awakened-poe-trade checkout> <Exiled-Exchange-2 checkout> <out file>

Sources, both MIT licensed and both made from the game's own `ClientStrings` table:

* Awakened PoE Trade (https://github.com/SnosMe/awakened-poe-trade), Path of Exile 1:
  `renderer/public/data/{en,ru,ko,cmn-Hant}/client_strings.js`
* Exiled Exchange 2 (https://github.com/Kvan7/Exiled-Exchange-2), Path of Exile 2:
  `renderer/public/data/{en,de,es,fr,ja,ko,pt,ru,th,cmn-Hant}/client_strings.js`

A row is `source`, a tab, the key, a tab, the language, a tab, `s` for a text or `r` for a regular
expression, a tab and the value, with `\\t`, `\\n` and `\\\\` escaped. Only the keys the item text
needs are kept: chat lines, help texts and the like are left out. Regular expressions are kept as
the JavaScript source wrote them; `src/locale.rs` turns them into Rust ones.
"""

import os
import re
import sys

APT_LANGS = ["en", "ru", "ko", "cmn-Hant"]
EE2_LANGS = ["en", "de", "es", "fr", "ja", "ko", "pt", "ru", "th", "cmn-Hant"]

# What the translator reads. Anything else in the files is chat, logs or help text.
KEYS = {
    # Header and properties.
    "ITEM_CLASS", "RARITY", "ITEM_LEVEL", "CORPSE_LEVEL", "TALISMAN_TIER", "GEM_LEVEL", "STACK_SIZE", "SOCKETS",
    "QUALITY", "PHYSICAL_DAMAGE", "ELEMENTAL_DAMAGE", "LIGHTNING_DAMAGE", "COLD_DAMAGE", "FIRE_DAMAGE",
    "CRIT_CHANCE", "ATTACK_SPEED", "ARMOUR", "EVASION", "ENERGY_SHIELD", "RUNIC_WARD", "TAG_WARD", "BLOCK_CHANCE",
    "AREA_LEVEL", "MAP_TIER", "MAP_ITEM_QUANTITY", "MAP_ITEM_RARITY", "MAP_MONSTER_PACK_SIZE", "MAP_ATLAS_DROPS",
    "MAP_MORE_MAPS", "MAP_MORE_THREADS", "MAP_MORE_CURRENCY", "MAP_MORE_DIVINATION_CARDS", "MEMORY_STRANDS",
    "STORED_EXPERIENCE", "CHARM_SLOTS", "BASE_SPIRIT", "PRICE_NOTE", "WAYSTONE_TIER", "RELOAD_SPEED",
    "WAYSTONE_REVIVES", "WAYSTONE_PACK_SIZE", "WAYSTONE_MAGIC_MONSTERS", "WAYSTONE_RARE_MONSTERS",
    "WAYSTONE_DROP_CHANCE", "WAYSTONE_RARITY", "WAYSTONE_MONSTER_RARITY", "WAYSTONE_EFFECTIVENESS",
    "HEIST_WINGS_REVEALED", "HEIST_TARGET", "HEIST_BLUEPRINT_TARGET", "SENTINEL_CHARGE", "REQUIREMENTS", "REQUIRES_LINE", "TRIAL_COUNT",
    # Rarities.
    "RARITY_NORMAL", "RARITY_MAGIC", "RARITY_RARE", "RARITY_UNIQUE", "RARITY_GEM", "RARITY_CURRENCY",
    "RARITY_DIVCARD", "RARITY_QUEST",
    # Lines of their own.
    "CORRUPTED", "TWICE_CORRUPTED", "DOUBLE_CORRUPTED", "UNIDENTIFIED", "MIRRORED", "SPLIT", "UNMODIFIABLE",
    "FOIL_UNIQUE", "SANCTIFIED", "FRACTURED_ITEM", "SECTION_SYNTHESISED", "INFLUENCE_SHAPER", "INFLUENCE_ELDER",
    "INFLUENCE_CRUSADER", "INFLUENCE_HUNTER", "INFLUENCE_REDEEMER", "INFLUENCE_WARLORD", "ITEM_EATER",
    "ITEM_EXARCH", "CANNOT_USE_ITEM",
    # Names.
    "ITEM_SUPERIOR", "ITEM_EXCEPTIONAL", "MAP_BLIGHTED", "MAP_BLIGHT_RAVAGED", "ITEM_SYNTHESISED", "FOULBORN_NAME",
    "VESTIGIAL_NAME",
    # The `{ … }` lines of the advanced copy.
    "MODIFIER_LINE", "MODIFIER_INCREASED", "PREFIX_MODIFIER", "SUFFIX_MODIFIER", "CRAFTED_PREFIX", "CRAFTED_SUFFIX",
    "IMPLICIT_MODIFIER", "FRACTURED_PREFIX", "FRACTURED_SUFFIX", "RARE_ONLY_PREFIX", "RARE_ONLY_SUFFIX",
    "ENCHANT_MODIFIER", "CORRUPTED_MODIFIER", "CORRUPTED_IMPLICIT", "CRAFTED_MODIFIER", "FRACTURED_MODIFIER",
    "DESECRATED_MODIFIER", "UNIQUE_MODIFIER", "VAAL_UNIQUE_MODIFIER", "FOULBORN_MODIFIER", "VESTIGIAL_IMPLICIT",
    "EATER_IMPLICIT", "EXARCH_IMPLICIT", "ELDRITCH_MOD_R1", "ELDRITCH_MOD_R2", "ELDRITCH_MOD_R3",
    "ELDRITCH_MOD_R4", "ELDRITCH_MOD_R5", "ELDRITCH_MOD_R6", "UNSCALABLE_VALUE", "VEILED_PREFIX", "VEILED_SUFFIX",
}

LINE = re.compile(r"^  ([A-Z_0-9]+): (.*?),?$")


def js_string(raw):
    """The text of a single- or double-quoted JavaScript string literal."""
    quote = raw[0]
    assert raw[-1] == quote, raw
    out, i = [], 1
    while i < len(raw) - 1:
        c = raw[i]
        if c == "\\":
            n = raw[i + 1]
            if n == "u":
                out.append(chr(int(raw[i + 2:i + 6], 16)))
                i += 6
                continue
            out.append({"n": "\n", "t": "\t"}.get(n, n))
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


def read(path):
    rows = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            m = LINE.match(line.rstrip("\n"))
            if not m or m.group(1) not in KEYS:
                continue
            key, value = m.group(1), m.group(2).strip()
            if value.startswith("/"):
                end = value.rfind("/")
                rows[key] = ("r", value[1:end])
            elif value[0] in "'\"":
                rows[key] = ("s", js_string(value))
    return rows


def escape(s):
    return s.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n")


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    apt, ee2, out = sys.argv[1:]
    rows = []
    for source, root, langs in [("apt", apt, APT_LANGS), ("ee2", ee2, EE2_LANGS)]:
        for lang in langs:
            path = os.path.join(root, "renderer", "public", "data", lang, "client_strings.js")
            for key, (kind, value) in sorted(read(path).items()):
                rows.append("\t".join([source, key, lang, kind, escape(value)]))
    with open(out, "w", encoding="utf-8") as f:
        f.write("# Generated by tools/gen_locale_strings.py from Awakened PoE Trade (apt) and Exiled Exchange 2 (ee2); MIT.\n")
        f.write("\n".join(rows) + "\n")


if __name__ == "__main__":
    main()
