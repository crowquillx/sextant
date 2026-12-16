# Modifier reference fixtures

Trimmed copies of the RePoE exports (https://repoe-fork.github.io/, fetched once in December 2026),
used by the tests of `sextant_core::modref`, `sextant_core::craft`, `sextant_core::mapregex` and `sextant_net::repoe`.

| File | Cut from |
| --- | --- |
| `poe1_base_items.json` | `base_items.min.json` |
| `poe1_mods.json` | `mods.min.json` |
| `poe1_stat_translations.json` | `stat_translations.min.json` |
| `poe1_crafting_bench_options.json` | `crafting_bench_options.min.json` |
| `poe1_essences.json` | `essences.min.json` |
| `poe1_fossils.json` | `fossils.min.json` |
| `poe2_base_items.json` | `poe2/base_items.min.json` |
| `poe2_mods.json` | `poe2/mods.min.json` |
| `poe2_stat_translations.json` | `poe2/stat_translations/stat_descriptions.min.json` and `map_stat_descriptions.min.json`, concatenated |

What was kept (see `trim_fixtures.py`, which regenerates the files from a fresh download):

* a handful of bases in full (PoE1: Vaal Regalia, Astral Plate, Two-Stone Ring, Paua Ring, Cobalt Jewel,
  Divine Life Flask, Strand Map, Exalted Orb, Sorcerer Gloves, Imbued Wand; PoE2: Feathered Raiment, Sapphire Ring, Utility Belt, Sapphire,
  two Waystones) and every other map / waystone base reduced to the fields the reader uses;
* every prefix and suffix that can spawn on those bases (plus Shaper/Elder body armour and Shaper ring mods);
* every PoE2 desecrated modifier a bone can add to those bases (fetched later in December 2026, game version 1.0.0.4);
* the PoE1 crafting recipes (bench options, fossils and a few essences) with the modifiers they bring, and the
  corrupted, unveiled and Eldritch modifiers of those bases (Eldritch ones for the gloves, first and third grade);
* the PoE2 corruption enchantments and otherworldly modifiers of those bases;
* every map / waystone prefix and suffix that has a text, including the ones nothing spawns any more;
* one example of each kind the reader must skip (unique, corrupted implicit, bench craft, essence-only,
  zero weight) and three PoE2 mods RePoE rendered no text for;
* the stat translation entries of the stats those mods use, without their `trade_stats` lists.

Entries are otherwise unchanged; two unused fields (`grants_effects`, `grants_skill_gems`)
were dropped from the mods to keep the files small, `adds_tags` where it is empty and for PoE2, and `implicit_tags`
from the map and waystone ones.

The export tooling (RePoE) is MIT licensed. The data itself is game data owned by Grinding Gear Games and is
included here only as small test samples.

## Exile UI map modifier lists

`exile_ui_map_info_poe1.txt` and `exile_ui_map_info_poe2.txt` are unmodified copies of
`data/english/map-info.txt` and `data/english/map-info 2.txt` from Exile UI
(https://github.com/Lailloken/Exile-UI, commit `9fe2da26020e78b037664b89aa0c32963ebaa95a`, MIT licence,
copyright (c) 2022 Lailloken). The tests of `sextant_core::map_danger` use them as an independent list of
map, waystone, heist and logbook modifier lines that the built-in catalogue must classify.
