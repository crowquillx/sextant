# Reference sheet data

The files here are embedded by `sheets.rs`. They come from different places, so they are kept apart.

## The game's own data

`game_data.json` is written by `tools/gen_sheets.py`; **run it again for every new game version**. It says what it
needs, and stops when a source does not look as expected.

| Sheets | Source |
| --- | --- |
| `anoints` (both games), `timeless-sockets` (PoE1) | the passive trees Grinding Gear Games publishes, [skilltree-export](https://github.com/grindinggear/skilltree-export) commit `550fb34a` (3.30.0) and [poe2-skilltree-export](https://github.com/grindinggear/poe2-skilltree-export) commit `73854d1d` (1.0.0) |
| `essences`, `eldritch-altars` (PoE1) | [RePoE](https://repoe-fork.github.io/)'s export of version 3.30.0.6, `essences.min.json` and `mods.min.json` |
| `timeless-keystones`, `timeless-notables` (PoE1) | [Path of Building](https://github.com/PathOfBuildingCommunity/PathOfBuilding) 2.69.1 (MIT), `src/Data/TimelessJewelData`, `src/Data/Uniques/jewel.lua`, `src/Modules/ModParser.lua` |
| `maps` (PoE2) | [Path of Building 2](https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2) 0.26.0 (MIT), `src/Data/WorldAreas.lua`; which of its areas are part of the endgame was compared with [poe2db](https://poe2db.tw/us/Waystones) |

Not included: what a timeless jewel does to each single passive. Those tables are tens of megabytes large.

## Exile UI (MIT)

Unmodified copies of files from [Exile UI](https://github.com/Lailloken/Exile-UI), commit
`9685d0110fa518f7a38b09dee959810c57f9d43a` (2026-12-13), MIT licence, copyright (c) 2022 Lailloken.
See `NOTICE.md` at the workspace root for the licence text. `exile_ui.rs` turns them into sheets.

| File here | File in Exile UI | Sheets |
| --- | --- | --- |
| `exile_ui_betrayal.json` | `data/english/Betrayal.json` (`_timestamp` 2026-11-18) | `betrayal`, `betrayal-ruthless` (PoE1) |
| `exile_ui_anoints.json` | `data/english/anoints.json` (`_timestamp` 2026-11-12) | `anoints-rings` (PoE1) |
| `exile_ui_sanctum_relics.json` | `data/english/[sanctum] relics.json` | `sanctum-relics` (PoE1) |
| `exile_ui_sanctum_relics_2.json` | `data/english/[sanctum] relics 2.json` | `trial-relics` (PoE2) |
| `exile_ui_tldr_tooltips.json` | `data/english/TLDR-tooltips.json` | `vaal-side-areas` (PoE1) |
| `exile_ui_item_drop_tiers.json` | `data/global/item drop-tiers.json` | `unique-tiers` (PoE1) |
| `exile_ui_item_drop_tiers_2.json` | `data/global/item drop-tiers 2.json` | `unique-tiers` (PoE2) |

The oil names behind the recipe numbers of the ring anoints come from `modules/anoints.ahk`
(`vars.anoints.currencies`) of the same commit. The amulets of that file, and the eldritch altars of
`TLDR-tooltips.json`, are not used: the game's own data has them with their numbers.

## Wikis (CC BY-NC-SA 3.0)

- `wiki_cc_by_nc_sa.json`: tables written for Sextant from pages of the Path of Exile Wiki
  (poewiki.net) and the Path of Exile 2 Wiki (poe2wiki.net). The wikis' text is licensed
  **CC BY-NC-SA 3.0**, and so is this file: attribution, non-commercial use only, and
  adaptations under the same licence. It is *not* covered by the MIT licence of the rest of the
  repository. Building `sextant-core` without the default `wiki-sheets` feature leaves it out;
  every other sheet stays.
