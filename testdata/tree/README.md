# Passive tree fixtures

All of these are cut down from the real files so they stay small; node ids, positions,
groups, texts and constants are the originals.

| File | Cut from | Kept | Licence |
| --- | --- | --- | --- |
| `poe1_3.30.0_trimmed.json`, `poe2_pob_0_5_trimmed.json` | present before this change | | |
| `poe1_3.13.0_clusters_trimmed.json` | `data.json` of tag `3.13.0` of [grindinggear/skilltree-export](https://github.com/grindinggear/skilltree-export) | every passive the five `pob_real_*_3_13.xml` builds allocate or socket, all cluster sockets and their proxy groups, the cluster notables and keystones those builds' jewels name, class and ascendancy starts; `skillSprites` at the largest zoom, coordinates of the kept icons only | The repository has no licence file. It is the data Grinding Gear Games publish for third-party tools. |
| `poe1_3.30.0_putrid_seed_trimmed.json` | `data.json` of tag `3.30.0`, same repository | the passives a Putrid Seed grows around one jewel socket, the socket, the four notables a real build's seed names, and a notable and a mastery whose texts hold links; without icons | as above |
| `poe1_3.9.0_sample.txt` | `data.txt` of tag `3.9.0`, same repository: the script the web tree of that time loaded (`var passiveSkillTreeData = {…};` followed by `var opts = …`) | 51 passives around the Marauder start plus every class start | as above |
| `poe2_pob_0_5_titan_trimmed.json` | `src/TreeData/0_5/tree.json` of [PathOfBuildingCommunity/PathOfBuilding-PoE2](https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2) (`dev`) | every passive of `testdata/builds/titan_warrior.build`, the whole Titan ascendancy, the four passives of `pob_poe2.xml`, class starts; `ddsCoords` of the kept icons only | MIT (Path of Building 2) |
| `poe2_1.0.0_trimmed.json` | `data.json` of tag `1.0.0` of [grindinggear/poe2-skilltree-export](https://github.com/grindinggear/poe2-skilltree-export) | every passive of `testdata/builds/titan_warrior.build`, the whole Titan, Smith of Kitava, Master at Arms, Lich and Gemling Legionnaire ascendancies, the passives around the Warrior start, class starts and a few special cases; without `grantedSkill` and `keystonesInRadius` | as the other export |
| `poe2_1.0.0_skills_trimmed.json` | `assets/skills.json`, same tag | the sprites of the passives above | as above |

No artwork is included: sprite sheets and texture arrays are named by the files, not contained in them.

The cluster-jewel tables compiled into `crates/sextant-core/src/tree.rs` (`CLUSTER_TABLE`, and
`GROWN_PASSIVES` for the Putrid Seed) are reduced from `src/Data/ClusterJewels.lua` of Path of Building (MIT).
