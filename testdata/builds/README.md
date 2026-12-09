# Build fixtures

| File | What it is | Where it comes from | Licence |
| --- | --- | --- | --- |
| `pob_real_cospri_coc_clusters_3_13.xml` | Real Path of Building save: Raider with five cluster jewels (nested, one from an older patch without a skill line), Thread of Hope, 122 `EditedNode` timeless-jewel records, `<Import>` hashes | `spec/TestBuilds/3.13/Dual Wield Cospris CoC.xml` of [PathOfBuildingCommunity/PathOfBuilding](https://github.com/PathOfBuildingCommunity/PathOfBuilding), unchanged | MIT (Path of Building) |
| `pob_real_perforate_berserker_clusters_3_13.xml` | Real save: Berserker with seven cluster jewels, one of them a unique that adds a keystone | `spec/TestBuilds/3.13/Generals Perforate Zerker.xml`, same repository, unchanged | MIT |
| `pob_real_toxic_rain_clusters_3_13.xml` | Real save with three tree specs (3.6, 3.12, 3.13), eleven crafted cluster jewels, some in sockets the active tree does not have | `spec/TestBuilds/3.13/Mirage Archer Toxic Rain.xml`, same repository, unchanged | MIT |
| `pob_real_dual_saviour_3_13.xml`, `pob_real_occultist_vortex_3_13.xml` | Real saves from the same test suite (present before; see the test module `real_builds`) | `spec/TestBuilds/3.13/`, same repository | MIT |
| `titan_warrior.build` | GGG's example Build Planner file | <https://www.pathofexile.com/developer/docs/game> ("Build Planner (PoE2 only)") | Published by Grinding Gear Games as documentation; no licence stated |
| `ninja_poe2_build_index_state_between_leagues.json` | Real poe.ninja PoE2 build index between challenge leagues: Standard and the old leagues without statistics, private leagues with them | `GET https://poe.ninja/poe2/api/data/build-index-state`, 8 December 2026, unauthenticated, generic User-Agent; 10 of 73 leagues kept, each `statistics` list cut to its first 3 entries, no kept value changed | poe.ninja data |
| `pob_poe1.xml`, `pob_poe2.xml`, `pob_poe2.code.txt`, `solved_exile_share.html`, `ninja_*_build_index_state.json` | Present before this change; not touched | see the tests that use them | |

All saves were written by Path of Building 3.13-era versions, so cluster-jewel passives use its
old numbering and timeless jewels are recorded as `<EditedNodes>`.

Not available as fixtures: Path of Building's repositories contain no Path of Exile 2 save and no
save with several skill sets titled by level, so those cases are tested with documents written
by hand in the tests (`every_skill_set_is_exposed_with_its_levels`).
