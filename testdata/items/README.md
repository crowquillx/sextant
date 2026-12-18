# Item text fixtures

Clipboard texts as produced by the game (Ctrl+C and the advanced Ctrl+Alt+C format).

* Files without a `synthetic_` prefix are real item texts, taken from the public test suite of the
  open-source Sidekick project (https://github.com/Sidekick-Poe/Sidekick, MIT licence), where they
  are embedded as string literals. Only the item texts were taken; no code.
* Files starting with `synthetic_` were written by hand from knowledge of the format, to cover cases
  the real samples lack (eldritch implicits, synthesised items, bench crafts and veiled modifiers in the
  advanced format). Treat them as plausible rather than authoritative.

## Additions for the pricing audit

Real texts:

* `poe2/ee2_*.txt` come from the spec file of the open-source Exiled Exchange 2 project
  (https://github.com/Kvan7/Exiled-Exchange-2, MIT licence, `renderer/specs/Parser/items.ts`), where
  they are template strings; only the item texts were taken. That file does not say which of its
  items are unedited game copies. `ee2_weapon_storm_core_all_modifier_types` is, going by its name
  there (`ItemAllTheModifierTypes`), a test item assembled to carry every modifier kind at once, so
  read it as "valid format" rather than "an item that dropped". Its explicitly fake sibling
  (`RareMapFakeAllProps`) was not taken.

No open-source test suite checked (Sidekick, Awakened PoE Trade, Exiled Exchange 2) contains an
Inscribed Ultimatum, an incubator, an awakened gem, a Facetor's Lens, a Mirrored Tablet, a scourged
item or a Forbidden Tome with a run in progress. These are therefore hand-written and marked
`synthetic_`:

* `poe1/synthetic_inscribed_ultimatum_currency.txt`, `poe1/synthetic_inscribed_ultimatum_unique.txt`:
  layout written from memory of the in-game item; the modifier names are real ones from the trade
  stats document.
* `poe1/synthetic_currency_diviners_incubator.txt`, `poe1/synthetic_gem_awakened_multistrike_support.txt`,
  `poe1/synthetic_currency_facetors_lens.txt`, `poe1/synthetic_accessory_scourged_ring.txt`.
* `poe1/synthetic_sanctum_forbidden_tome_in_progress.txt`: **format unverified.** The trade site can
  filter tomes by resolve, inspiration and aureus, but it is not confirmed that the game writes those
  values into the clipboard text; the parser accepts them if it does.
* `poe1/synthetic_map_mirrored_tablet.txt`: **format unverified**, same caveat for the reflection lines.

Still missing: an item with Crucible passives (the clipboard layout of the Crucible tree is not known
to this project, so none was invented).

## Item text in other languages

* `poe1/locale_korean_unique_belt.txt` and `poe1/locale_korean_unique_amulet.txt` are real Korean
  client copies from Sidekick's test suite (`tests/Sidekick.Game.Parser.Tests/Poe1/Korean/KoreanParsing.cs`).
* `poe2/synthetic_locale_german_*.txt` were written by hand from the German words and modifier texts
  of Exiled Exchange 2; no real German PoE 2 copy was found in an open-source test suite.

The tests read them after putting them into English with the cut-down tables in `testdata/locale/`
(Korean RePoE exports for PoE 1, German Exiled Exchange 2 files for PoE 2), so every audit over the
fixtures also covers the translation. Those tables are made by
`crates/sextant-core/tools/gen_locale_fixtures.py`, which keeps only what these items need.
