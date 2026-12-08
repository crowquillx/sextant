# Reference sheet data

The files here are embedded by `sheets.rs`. They have different licences, so they are kept apart.

## Exile UI (MIT)

Unmodified copies of files from [Exile UI](https://github.com/Lailloken/Exile-UI), commit
`9fe2da26020e78b037664b89aa0c32963ebaa95a` (2026-12-03), MIT licence, copyright (c) 2022 Lailloken.
See `NOTICE.md` at the workspace root for the licence text. `exile_ui.rs` turns them into sheets.

| File here | File in Exile UI | Sheets |
| --- | --- | --- |
| `exile_ui_betrayal.json` | `data/english/Betrayal.json` (`_timestamp` 2026-11-18) | `betrayal`, `betrayal-ruthless` (PoE1) |
| `exile_ui_anoints.json` | `data/english/anoints.json` (`_timestamp` 2026-11-12) | `anoints`, `anoints-rings` (PoE1) |
| `exile_ui_anoints_2.json` | `data/english/anoints 2.json` (`_timestamp` 2026-06-22) | `anoints` (PoE2) |
| `exile_ui_essences.json` | `data/english/essences.json` | `essences` (PoE1) |
| `exile_ui_timeless_jewels.json` | `data/english/timeless jewels.json` | `timeless-keystones`, `timeless-notables`, `timeless-sockets` (PoE1) |
| `exile_ui_sanctum_relics.json` | `data/english/[sanctum] relics.json` | `sanctum-relics` (PoE1) |
| `exile_ui_sanctum_relics_2.json` | `data/english/[sanctum] relics 2.json` | `trial-relics` (PoE2) |
| `exile_ui_maps_2.json` | `data/english/maps 2.json` | `maps` (PoE2) |
| `exile_ui_tldr_tooltips.json` | `data/english/TLDR-tooltips.json` | `eldritch-altars`, `vaal-side-areas` (PoE1) |
| `exile_ui_item_drop_tiers.json` | `data/global/item drop-tiers.json` | `unique-tiers` (PoE1) |
| `exile_ui_item_drop_tiers_2.json` | `data/global/item drop-tiers 2.json` | `unique-tiers` (PoE2) |

The oil and distilled-emotion names behind the recipe numbers of the anoint files come from
`modules/anoints.ahk` (`vars.anoints.currencies`) of the same commit.

Not taken from Exile UI: `data/english/mercenaries.json` (greeting lines used to recognise
mercenaries in the client log, not reference data), the flat `notables` list inside
`timeless jewels.json`, and the per-seed timeless jewel tables `data/global/[legion] *.csv` (about 30 MB).

## Wikis (CC BY-NC-SA 3.0)

- `wiki_cc_by_nc_sa.json`: tables written for Sextant from pages of the Path of Exile Wiki
  (poewiki.net) and the Path of Exile 2 Wiki (poe2wiki.net). The wikis' text is licensed
  **CC BY-NC-SA 3.0**, and so is this file: attribution, non-commercial use only, and
  adaptations under the same licence. It is *not* covered by the MIT licence of the rest of the
  repository. Building `sextant-core` without the default `wiki-sheets` feature leaves it out;
  every other sheet is MIT data and stays.
