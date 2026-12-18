# Build fixtures

| File | What it is | Where it comes from | Licence |
| --- | --- | --- | --- |
| `pob_real_cospri_coc_clusters_3_13.xml` | Real Path of Building save: Raider with five cluster jewels (nested, one from an older patch without a skill line), Thread of Hope, 122 `EditedNode` timeless-jewel records, `<Import>` hashes | `spec/TestBuilds/3.13/Dual Wield Cospris CoC.xml` of [PathOfBuildingCommunity/PathOfBuilding](https://github.com/PathOfBuildingCommunity/PathOfBuilding), unchanged | MIT (Path of Building) |
| `pob_real_perforate_berserker_clusters_3_13.xml` | Real save: Berserker with seven cluster jewels, one of them a unique that adds a keystone | `spec/TestBuilds/3.13/Generals Perforate Zerker.xml`, same repository, unchanged | MIT |
| `pob_real_toxic_rain_clusters_3_13.xml` | Real save with three tree specs (3.6, 3.12, 3.13), eleven crafted cluster jewels, some in sockets the active tree does not have | `spec/TestBuilds/3.13/Mirage Archer Toxic Rain.xml`, same repository, unchanged | MIT |
| `pob_real_dual_saviour_3_13.xml`, `pob_real_occultist_vortex_3_13.xml` | Real saves from the same test suite (present before; see the test module `real_builds`) | `spec/TestBuilds/3.13/`, same repository | MIT |
| `titan_warrior.build` | GGG's example Build Planner file | <https://www.pathofexile.com/developer/docs/game> ("Build Planner (PoE2 only)") | Published by Grinding Gear Games as documentation; no licence stated |
| `pob_poe1.xml`, `pob_poe2.xml`, `pob_poe2.code.txt`, `solved_exile_share.html` | Present before this change; not touched | see the tests that use them | |
| `mobalytics_poe2_document.json` | Mobalytics' GraphQL answer for a PoE 2 guide on an author's profile without a Path of Building code: title, author, tags and four variants with their titles. Widgets other than the variant switcher are dropped from `content` | `POST https://mobalytics.gg/api/poe-2/v1/graphql/query` with Sextant's query for `/poe-2/profile/perra/builds/0-3-eravin-s-crit-lightning-arrow-deadeye`, 17 December 2026 | Mobalytics; written by the guide's author |
| `mobalytics_poe2_stages.json` | The Build Planner file of each of those four variants (`exportToGame`), unchanged | the same API, Sextant's second query, the same day | as above |
| `mobalytics_poe2_pobb_link.json` | A PoE 2 guide whose Path of Building field is a pobb.in link, with ten variants | the same API for `/poe-2/builds/twister-gemling-legionnaire`, the same day | as above |
| `mobalytics_poe1_document.json` | A PoE 1 guide with a Path of Building code (3.30) | the same API (`/api/poe/…`) for `/poe/builds/fubgun-winter-orb-elementalist`, the same day | as above |

All saves were written by Path of Building 3.13-era versions, so cluster-jewel passives use its
old numbering and timeless jewels are recorded as `<EditedNodes>`.

Not available as fixtures: Path of Building's repositories contain no Path of Exile 2 save and no
save with several skill sets titled by level, so those cases are tested with documents written
by hand in the tests (`every_skill_set_is_exposed_with_its_levels`).
