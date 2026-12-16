# Network fixtures

What each file is, so nobody mistakes a hand-written file for a recording.

## Real recordings (7 December 2026, unauthenticated GET, generic User-Agent)

poe.ninja, PoE1 league **Covens**. Each file is the real response with the `lines`
array cut down to the entries the tests use (and `items` cut to match for exchange
files); no value inside a kept line was changed.

| File | Type | Lines kept |
| --- | --- | --- |
| `ninja_poe1_exchange_currency_covens.json` | exchange `Currency` | 108 (all) |
| `ninja_poe1_exchange_fossil.json` | exchange `Fossil` | 8 |
| `ninja_poe1_exchange_scarab_empty.json` | exchange `Scarab` | 0 (the type was empty in this league) |
| `ninja_poe1_item_map.json` | stash `Map` | 35 |
| `ninja_poe1_item_blightedmap.json` | stash `BlightedMap` | 16 |
| `ninja_poe1_item_blightravagedmap.json` | stash `BlightRavagedMap` | 1 |
| `ninja_poe1_item_uniquemap.json` | stash `UniqueMap` | 8 |
| `ninja_poe1_item_clusterjewel.json` | stash `ClusterJewel` | 55 |
| `ninja_poe1_item_uniqueaccessory.json` | stash `UniqueAccessory` | 24 (Mageblood, Headhunter, Xoph's Blood, Impresence and their variants) |
| `ninja_poe1_item_uniquejewel.json` | stash `UniqueJewel` | 24 |
| `ninja_poe1_item_forbiddenjewel.json` | stash `ForbiddenJewel` | 4 |
| `ninja_poe1_item_uniquearmour_foil.json` | stash `UniqueArmour` | 15 (uniques that have foil and linked entries) |
| `ninja_poe1_item_uniquerelic.json` | stash `UniqueRelic` | 12 |
| `ninja_poe1_item_beast.json` | stash `Beast` | 6 |
| `ninja_poe1_item_invitation.json` | stash `Invitation` | 4 |
| `ninja_poe1_item_incursiontemple.json` | stash `IncursionTemple` | 5 |
| `ninja_poe1_item_incubator_empty.json` | stash `Incubator` | 0 (the type was empty in this league) |
| `ninja_poe2_exchange_verisium.json` | PoE2 exchange `Verisium` | 8 |

Official trade API (public, no session):

- `poe1_fetch_cluster.json`, `poe1_fetch_crafted.json`, `poe2_fetch_runes.json`: whole
  `/api/trade(2)/fetch` answers.
- `../api/leagues_pc.json`: whole `/api/leagues?type=main&realm=pc` answer.
- `../api/trade2_data_leagues_between_leagues.json`: whole `/api/trade2/data/leagues` answer of
  8 December 2026, when no PoE2 challenge league was running (only Standard and Hardcore).

Found by the recording run and relied on by the code:

- Which poe.ninja type lives on which endpoint (`POE1_EXCHANGE_TYPES`,
  `POE1_ITEM_TYPES`); `BaseType` (~9 MB) and `ImbuedGem` (~7 MB) exist and are left out
  of the defaults.
- The PoE2 stash item endpoint answers 404 for PoE1's type names, which is why this run
  found no PoE2 unique prices. The PoE2 names are plural (`UniqueWeapons`); see below.
- `/api/leagues?realm=poe2` returns the PoE1 list; the PoE2 league list only comes
  from `/api/trade2/data/leagues`.

## Real recordings (10 December 2026, unauthenticated GET)

| File | Type | Lines kept |
| --- | --- | --- |
| `ninja_poe2_item_uniqueweapons.json` | PoE2 stash `UniqueWeapons`, league Forbidden Rites | 8 (Brain Rattler, Hoghunt, Redbeak on each of their bases) |

## Real recordings (15 December 2026, unauthenticated GET)

| File | Type | Lines kept |
| --- | --- | --- |
| `ninja_poe1_item_skillgem_transfigured.json` | stash `SkillGem`, league Covens | 62 (some transfigured gems beside their plain and Vaal versions) |
| `ninja_poe1_item_uniquearmour_foulborn.json` | stash `UniqueArmour`, league Covens | 8 (Foulborn and ordinary versions) |
| `ninja_poe2_exchange_forgemarks.json` | PoE2 exchange `Forgemarks`, league Conquerors of Wraeclast | 17 |
| `ninja_poe2_exchange_currency_conquerors.json` | PoE2 exchange `Currency`, same league | 53 (all) |
| `ninja_poe1_leagues.json` | the economy API's list of leagues, as its documentation gives it | whole document |

## Real recording (16 December 2026)

`price_service_poe2.bin`: an answer of the price service (`price-service/README.md` has the format)
for the PoE2 league Conquerors of Wraeclast, cut to four of its 24 lists: exchange `Currency` (53
lines) and `Verisium` (24), stash `UniqueFlasks` (7) and `UniqueTablets` (9). The lists are as sent,
each packed with gzip.

## Present before this change

`ninja_poe1_exchange_currency.json`, `ninja_poe1_item_uniquearmour.json`,
`ninja_poe1_item_skillgem.json`,
`ninja_poe2_exchange_currency.json`, `ninja_poe2_index_state.json`, `poe1_search.json`,
`poe1_fetch.json`, `poe1_exchange.json`, `poe2_search.json`, `poe2_fetch.json`,
`poe2_exchange.json`, `headers_*.txt`. They were not re-recorded here; their shapes
agree with the recordings above.

## Player names replaced

The trade answers above (`poe*_fetch*.json`, `poe*_exchange.json`) named real sellers. On
13 December 2026 every account name, `lastCharacterName` and the name in each `whisper` was
replaced with an invented one of the same shape: same script (Latin, Cyrillic, Hangul, Han),
spaces, underscores, digits, capitals and a four-digit discriminator. Nothing else was changed.

## Hand-written (no recording was possible)

- `poeprices_sample.json`, `poeprices_warning_exalt.json`, `poeprices_error.json`:
  www.poeprices.info refused connections from the recording machine (tried again on
  7 December 2026). Written from the response fields Awakened PoE Trade reads
  (`renderer/src/web/price-check/price-prediction/poeprices.ts`, commit `038ff62`):
  `currency`, `error`, `error_msg`, `warning_msg`, `min`, `max`,
  `pred_confidence_score`, `pred_explanation`. **Unverified:** the exact wording of
  error and warning messages, and which error codes exist.
- `stash_poe1_tab0.json`, `stash_poe1_tab1.json`, `stash_poe1_tab2.json`,
  `stash_my_account.html`, `stash_poe1_special_tab*.json`, `stash_characters.json`,
  `stash_character_items.json`: the stash and character endpoints need a login. Field
  names follow gucunja/PathOfExileNetWorth `PathOfExileNetWorth/GggData.cs` (tab list:
  `n`, `i`, `id`, `type`, `hidden`, `selected`, `colour`, `srcL/C/R`; item fields;
  character list: `name`, `league`, `classId`, `ascendancyClass`, `class`, `level`;
  `get-items`: `{ items, character }`) and CLOUGH/poe-recipe
  `src/app/core/models/stash-tab.ts` (`currencyLayout`, `quadLayout`).
  **Unverified:**
  - that `MapStash` and `UniqueStash` tabs come back with an empty `items` list (this
    is what stash tools report; the code treats such tabs as unreadable, not empty);
  - the inner shape of every `…Layout` object other than `currencyLayout` (the parser
    accepts slots directly, under `layout`, or under `sections`, and keeps the raw
    object);
  - whether stash items now carry modifiers as plain strings (assumed here) or in
    the object form the trade API switched to (the shared parser reads both);
  - that `get-characters` and `get-items` still answer on the website today;
  - what `/my-account` contains for a logged-in user (see `stash.rs`);
  - how a Foulborn unique's mutated modifiers are named on a stash item (`mutatedMods`
    is assumed).
- Session-only trade fields (`whisper_token`, `hideout_token`, `gold_fee` cases in
  `trade.rs` tests) are inline JSON written from Exiled Exchange 2
  (`renderer/src/web/price-check/trade/pathofexile-trade.ts`, commit `5dfba96c`) and
  arevtur (`src/services/tradeQuery/TradeQuery.js`). **Unverified:** the whisper /
  travel endpoint's answers beyond `{"success":true}` and `{"error":{code,message}}`.
