# Log test data

What each file is, where it comes from, and what could not be obtained. "Real" means the line
was written by a game client and is quoted unmodified by the project named; nothing in this
folder was fetched from a game server or from any trade site.

## Files

| File | Content | Real? |
| --- | --- | --- |
| `poe1_locales.tsv` | 252 `Client.txt` lines of Path of Exile 1 in eight client languages (en, de, fr, pt-BR, es, ru, th, ko-KR): area generation and entry, join/leave, level-up, death, AFK/DND, `/played`, `/age`, `/deaths`, `/remaining`, trade accepted/cancelled, whispers, and trade-site whispers (item and bulk) in every language. | Real, with the exception below |
| `real_misc.tsv` | 7 lines: Path of Exile 2 area generation, level-ups and a `/whois` reply; a Path of Exile 1 client exit line. | Real |
| `sample_poe1_client.txt` | A 23-line English session written by hand for `tests/replay.rs` (player names, hashes and times are invented). | **Synthetic** |

Lines composed inside the test sources (`crates/sextant-log/tests/features.rs` and the unit tests)
are synthetic as well and are not presented as samples.

## Sources

All are MIT-licensed; the notices are in `crates/sextant-log/NOTICE.md`.

| Project | Commit | Used |
| --- | --- | --- |
| [poe-log-events](https://github.com/moepmoep12/poe-log-events) © 2022 Andreas Schmidt | `581aabc3e8551dfdbe5ed2fef56415fb1f01d534` | `tests/resources/Messages.json`: every `rawLine` → `poe1_locales.tsv` (language, the project's event name, the line). `src/resources/worldAreas/WorldAreas_en.json` → `crates/sextant-log/src/area/poe1_areas.tsv`. |
| [exile-toolbelt-2](https://github.com/Physii/exile-toolbelt-2) © 2026 Physii | `4e99b578335af2f014536065aa44ce85d644c616` | Four PoE2 lines quoted in its sources → `real_misc.tsv`. |
| [RePoE](https://github.com/repoe-fork/repoe) © 2016 brather1ng | export of game version 1.0.0.2.8 | `https://repoe-fork.github.io/poe2/world_areas.min.json` → `crates/sextant-log/src/area/poe2_areas.tsv`. |
| [poe2campaigntracker](https://github.com/matthewloverton/poe2campaigntracker) © 2026 Matthew Overton | `9896a21d404c1cdd3b183e23f28e71c7909929a9` | Two PoE2 lines (a `/whois` reply and a level-up) → `real_misc.tsv`. |
| [TraXile](https://github.com/dermow/TraXile) © 2022 dermow | `c5e87d2a63c6a33d9d8f05d177942db81c0b7d81` | One PoE1 line (`Closing game gracefully`) → `real_misc.tsv`. Its matcher strings (no raw lines) are the source for the suicide and abnormal-disconnect texts. |
| [poe2-saegida](https://github.com/ktu0216/poe2-saegida) © 2026 ktu0216 | `6bbdebc63353d2f02b964d1016fb33767ddc589b` | No line copied. Its parser documents the PoE2 formats listed under "format known, no raw sample". |

The area tables are game data (the game's `WorldAreas` table) as redistributed by those projects.

### Doctored lines in `poe1_locales.tsv`

Two Russian lines start with `@Кому кого …`. The client writes `@Кому <name>:`; upstream edited
these two by hand. They are kept so the file matches its source, and the tests expect them
**not** to parse.

Upstream also files two English whispers that were *received* (`@From …`) under its
`buy…WhisperSent` events; the tests accept either direction for those.

## Format known, no raw sample

These line kinds are parsed, but no unmodified client line could be found for them. The format
comes from another tool's parser or string table, so treat them as unverified:

| Event | Format used | From |
| --- | --- | --- |
| `Suicide` | `: <name> has committed suicide.` | TraXile matcher string |
| `KillCount` (`/kills`) | `: You have killed <n> monsters.` | Exile UI string table |
| `HideoutDiscoverable` | `Spawning discoverable Hideout …` | Exile UI source |
| `SceneSource` | `[SCENE] Set Source [<area name>]` | poe2-saegida parser (its test lines have made-up tick counts) |
| `PassiveAllocated` | `Successfully allocated passive skill id: <id>, name: <name>` (and `unallocated`) | poe2-saegida parser |
| `PassivePointsReceived` | `: You have received 2 Passive Skill Points.`, `… a Passive Skill Point.`, `… 2 Weapon Set Passive Skill Points.` | poe2-saegida parser |
| `NpcDialogue` | `<Speaker>: <text>` with no channel prefix | poe2-saegida parser (PoE2), TraXile speaker list (PoE1) |
| `ClientExit` other than `Closing game gracefully` | any payload starting with `Closing game` | assumption |

All of these exist in English only here. The localised forms of `/whois`, suicide, `/kills` and the
passive lines are unknown and not parsed.

## Not obtained, not implemented

* **`/passives` reply**: no format found anywhere.
* **Japanese trade whispers** (and those of the separately operated Chinese realms): no sample
  was found, so no template was added. Whispers in those languages are
  delivered as plain whispers (`WhisperFrom` / `WhisperTo`) and do not become trade requests.
* **Japanese and Chinese client messages** (area entered, join/leave, …): same; only the
  language-independent lines (`Generating level …`, connections, whisper direction is *not* among
  them) work for those clients.
* **PoE2 in languages other than English**: the only real PoE2 lines are English. The eight
  PoE1 locales are tried for PoE2 too, which is an assumption.
* **Whether PoE2 writes `You have entered …`**: no raw PoE2 sample of that line was found; nothing
  here depends on it (areas are committed on `Generating level …`).
* **Chat-channel join lines** (`You have joined global chat 1`, 16 real samples): recognised by
  the fixture test as deliberately unparsed; they carry nothing the overlay uses.
