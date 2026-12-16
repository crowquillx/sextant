# Third-party notices for sextant-log

This crate contains data and test fixtures derived from the projects below. The workspace-level
`NOTICE.md` lists the two campaign sources as well; this file is the complete list for the crate.

[poe2-saegida](https://github.com/ktu0216/poe2-saegida) (MIT, commit `6bbdebc63353d2f02b964d1016fb33767ddc589b`) was read
to learn the format of several Path of Exile 2 log lines; nothing was copied from it.

## poe-log-events

- Source: https://github.com/moepmoep12/poe-log-events (commit `581aabc3e8551dfdbe5ed2fef56415fb1f01d534`)
- License: MIT
- Used for: real Path of Exile 1 log lines in `testdata/log/poe1_locales.tsv` (from `tests/resources/Messages.json`) and six of the flags in the PoE1 area table `src/area/poe1_areas.tsv` (from `src/resources/worldAreas/WorldAreas_en.json`; the rest of the table comes from RePoE, see there).

```
MIT License

Copyright (c) 2022 Andreas Schmidt

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## exile-toolbelt-2

- Source: https://github.com/Physii/exile-toolbelt-2 (commit `4e99b578335af2f014536065aa44ce85d644c616`)
- License: MIT
- Used for: four real Path of Exile 2 log lines in `testdata/log/real_misc.tsv`. Its area-data script (`source/tools/update-area-data.mjs`) is the model for how `tools/gen_areas.py` reads RePoE; until Path of Exile 2 1.0 the PoE2 area table was generated from its `source/static/areas.json`.

```
MIT License

Copyright (c) 2026 Physii

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## RePoE

- Source: https://github.com/repoe-fork/repoe, its published exports
  https://repoe-fork.github.io/world_areas.min.json (Path of Exile 1, game version 3.30.0.6) and
  https://repoe-fork.github.io/poe2/world_areas.min.json (Path of Exile 2, game version 1.0.0.4.3)
- License: MIT for the code. RePoE states that the exported game data is owned by Grinding Gear
  Games.
- Used for: the area tables `src/area/poe1_areas.tsv` and `src/area/poe2_areas.tsv` (generated
  by `tools/gen_areas.py`; names, acts, area levels, town, waypoint and PoE2 boss flags,
  connections).

```
MIT License

Copyright (c) 2016 brather1ng

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## poe2campaigntracker

- Source: https://github.com/matthewloverton/poe2campaigntracker (commit `9896a21d404c1cdd3b183e23f28e71c7909929a9`)
- License: MIT
- Used for: two real Path of Exile 2 log lines in `testdata/log/real_misc.tsv`.

```
MIT License

Copyright (c) 2026 Matthew Overton

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## TraXile

- Source: https://github.com/dermow/TraXile (commit `c5e87d2a63c6a33d9d8f05d177942db81c0b7d81`)
- License: MIT
- Used for: one real Path of Exile 1 log line in `testdata/log/real_misc.tsv`; the wording of the suicide message.

```
MIT License

Copyright (c) 2022 dermow

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## exile-leveling

- Source: https://github.com/HeartofPhos/exile-leveling (commit `d6951db0ca9463e42074e1e05e9ffde3d42d1604`)
- License: MIT
- Used for: the Path of Exile 1 campaign data in `src/campaign/data.rs` (generated by `tools/gen_campaign.py`): the route in all variants from `common/data/routes/act-*.txt`, and from `common/data/json/` the areas (names, levels, waypoints, crafting recipes), quests with quest and vendor rewards, gems, class starting gems and boss-kill waypoints. The generator adds Arcane Link (new in 3.30), which the gem list lacks, and offers it to the Scion.

```
MIT License

Copyright (c) 2025 HeartofPhos

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Exile UI

- Source: https://github.com/Lailloken/Exile-UI (commit `9685d0110fa518f7a38b09dee959810c57f9d43a`; the log wording below was read at `31fd5da391e34dee8bbdbf144ab09895e4a166cb`)
- License: MIT
- Used for: the Path of Exile 2 campaign data in `src/campaign/data.rs`: the default act-tracker guide for Acts 1 to 6 (league-start and twink-run variants) and recommended levels from `data/english/`. Also the *file names* of its zone-layout pictures (`img/GUI/act-decoder/zones*/`) and hint pictures (`img/GUI/leveling tracker/hints 2/`); the pictures themselves are not included. The wording of the `/kills` reply and of the discoverable-hideout line comes from its sources. `CORRECTIONS` in the generator lists the few guide lines that were changed for version 1.0.

```
MIT License

Copyright (c) 2022 Lailloken

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
