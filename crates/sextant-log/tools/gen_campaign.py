#!/usr/bin/env python3
"""Regenerates `src/campaign/data.rs` from the upstream route data.

Usage (run with `python3 -I`, the clones are untrusted data and are only read):

    python3 -I tools/gen_campaign.py <exile-leveling clone> <Exile-UI clone> > src/campaign/data.rs

Sources (both MIT, see NOTICE.md in this crate):

* PoE1: github.com/HeartofPhos/exile-leveling
  `common/data/routes/act-*.txt`, `common/data/json/areas.json`, `common/data/json/quests.json`
* PoE2: github.com/Lailloken/Exile-UI
  `data/english/[leveltracker] default guide 2.json` (Acts 1 to 6)

Every variant the sources offer is evaluated and the results are merged into one list of steps,
each carrying a bit mask of the variants it belongs to (`CampaignStep::variants`):

    variant index = bandit + 4 * twink
    bandit: 0 kill all, 1 help Alira, 2 help Kraityn, 3 help Oak   (PoE1 only; PoE2 sets all four)
    twink:  0 league start (`LEAGUE_START` / `leaguestart:` lines and league-start pages),
            1 twinked rerun (`#ifndef LEAGUE_START` / `twinkrun:` lines)

`LIBRARY` (the optional Act 3 library visit) is defined in every PoE1 variant and marked optional.

Besides the route this emits: quest and vendor rewards per quest and class (quests.json), the gem
table (gems.json), class starting gems (characters.json), crafting recipes per area and the
boss-kill waypoints (areas.json, kill-waypoints.json), PoE2 recommended levels
(`[leveltracker] areas 2.json`), and the *file names* of Exile UI's zone-layout and hint pictures
(the pictures themselves are not copied).

Not used from the sources: areas.json `map_name` (world-map label, equal to `name` for nearly all
areas), gem-colours.json (UI colours), vaal-gem-lookup.json and awakened-gem-lookup.json (gem
variants that no campaign vendor sells).
"""

import difflib
import json
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

DIRS = ["north", "north-east", "east", "south-east", "south", "south-west", "west", "north-west"]


def cap(text):
    return text[:1].upper() + text[1:]


def tidy(text):
    text = re.sub(r"\s+", " ", text).strip()
    text = re.sub(r"\s+([,;:?])", r"\1", text)
    return text.strip(" ,;")


def new_step(act, area_id, zone, town, level, optional):
    return {"act": act, "id": area_id, "zone": zone, "town": town, "level": level, "optional": optional, "uncertain": False, "tasks": [], "flags": set(), "side": [], "quests": [], "recipes": [], "has_waypoint": False, "recommended": None}


def add_task(step, text, optional=False):
    text = tidy(text)
    if text:
        step["tasks"].append({"text": cap(text), "hints": [], "optional": optional, "images": []})


def add_hint(step, text):
    text = tidy(text)
    if not text:
        return
    if not step["tasks"]:
        add_task(step, text)
    else:
        step["tasks"][-1]["hints"].append(cap(text))


# --------------------------------------------------------------------------- PoE1


def poe1(root, defs):
    areas = json.loads((root / "common/data/json/areas.json").read_text(encoding="utf-8"))
    quests = json.loads((root / "common/data/json/quests.json").read_text(encoding="utf-8"))
    optional_defs = {"LEAGUE_START", "LIBRARY"}

    def area_step(act, area_id, optional):
        a = areas[area_id]
        step = new_step(act, area_id, a["name"], a["is_town_area"], a["level"], optional)
        step["has_waypoint"] = a["has_waypoint"]
        return step

    def render(text, step):
        flags = step["flags"]

        def frag(m):
            parts = m.group(1).split("|")
            kind = parts[0]
            if kind == "kill":
                if parts[1] != "Everything":
                    flags.add("boss")
                return parts[1]
            if kind in ("arena", "generic", "quest_text"):
                return parts[1]
            if kind in ("area", "enter"):
                return areas[parts[1]]["name"]
            if kind == "waypoint":
                return "the waypoint"
            if kind == "waypoint_get":
                flags.add("waypoint")
                return "the waypoint"
            if kind == "portal":
                return "a portal" if parts[1] == "set" else "the portal"
            if kind == "quest":
                flags.add("quest_reward")
                offers = [parts[2]] if len(parts) > 2 else list(quests[parts[1]]["reward_offers"])
                for offer in offers:
                    assert offer in quests[parts[1]]["reward_offers"], (parts, offer)
                    if (parts[1], offer) not in step["quests"]:
                        step["quests"].append((parts[1], offer))
                return quests[parts[1]]["name"]
            if kind == "trial":
                flags.add("trial")
                return "the Trial of Ascendancy"
            if kind == "ascend":
                flags.add("lab")
                return f"Run the Labyrinth and ascend ({parts[1]})"
            if kind == "crafting":
                source = parts[1] if len(parts) > 1 else step["id"]
                found = areas[source]["crafting_recipes"]
                for recipe in found:
                    if recipe not in step["recipes"]:
                        step["recipes"].append(recipe)
                return f"the crafting recipe ({', '.join(found)})" if found else "the crafting recipe"
            if kind == "dir":
                return DIRS[int(parts[1]) % 360 // 45]
            raise SystemExit(f"unknown fragment {m.group(0)}")

        text = re.sub(r"(\d)x\{", r"\1x {", text)
        text = re.sub(r"\{([^{}]*)\}", frag, text)
        text = re.sub(r"^➞\s*", "Enter ", text.strip())
        text = re.sub(r",?\s*➞\s*", ", enter ", text)
        return text

    steps = []
    act = 1
    cur = area_step(1, "1_1_1", False)
    steps.append(cur)
    portal_area = None
    stack = []  # (active, optional)
    hint_target = cur
    detour_from = None  # zone in which the outermost optional block began

    def active():
        return all(a for a, _ in stack)

    def optional():
        return any(o for _, o in stack)

    def move(area_id):
        nonlocal cur
        if area_id != cur["id"]:
            cur = area_step(act, area_id, optional())
            steps.append(cur)

    for n in range(1, 11):
        for raw in (root / f"common/data/routes/act-{n}.txt").read_text(encoding="utf-8").splitlines():
            line = raw.strip()
            if not line:
                continue
            if line.startswith("#ifdef ") or line.startswith("#ifndef "):
                name = line.split()[1]
                defined = name in defs
                on = defined if line.startswith("#ifdef ") else not defined
                opt = on and line.startswith("#ifdef ") and name in optional_defs
                if opt and not optional():
                    detour_from = cur["id"]
                stack.append((on, opt))
                continue
            if line.startswith("#endif"):
                stack.pop()
                continue
            if not active():
                continue
            if line.startswith("#section"):
                act = int(line.split()[-1])
                continue
            if line.startswith("#sub "):
                add_hint(hint_target, render(line[5:], hint_target))
                continue
            line = re.sub(r"\s+#[^{}]*$", "", line)
            if cur["optional"] and not optional() and cur["id"] == detour_from:
                # The optional detour came back to where it started: the main route continues
                # here, so it gets a step of its own that is not optional.
                if cur["tasks"]:
                    cur = area_step(act, cur["id"], False)
                    steps.append(cur)
                else:
                    cur["optional"] = False
            hint_target = cur
            if line == "{logout}":
                town = areas[cur["id"]]["parent_town_area_id"]
                add_task(cur, f"Log out to {areas[town]['name']}", optional())
                move(town)
                continue
            if line == "{portal|use}" or line == "Take {portal|use}":
                if cur["town"] and portal_area:
                    target, portal_area = portal_area, None
                    add_task(cur, f"Take the portal back to {areas[target]['name']}", optional())
                else:
                    target, portal_area = areas[cur["id"]]["parent_town_area_id"], cur["id"]
                    add_task(cur, f"Take a portal to {areas[target]['name']}", optional())
                move(target)
                continue
            m = re.fullmatch(r"\{waypoint\|([^{}|]+)\}", line)
            if m:
                if not cur["town"]:
                    cur["flags"].add("waypoint")
                add_task(cur, f"Waypoint to {areas[m.group(1)]['name']}", optional())
                move(m.group(1))
                continue
            if "{portal|set}" in line:
                portal_area = cur["id"]
            m = re.search(r"\{enter\|([^{}|]+)\}", line)
            if m:
                add_task(cur, render(line[: m.end()], cur), optional())
                move(m.group(1))
                rest = line[m.end() :].lstrip(" ,")
                if rest:
                    add_task(cur, render(rest, cur), optional())
                continue
            add_task(cur, render(line, cur), optional())
    assert not stack
    for s in steps:
        if s["town"]:
            s["flags"].discard("waypoint")
    return steps


# --------------------------------------------------------------------------- PoE2

IMG = {
    "waypoint": "waypoint",
    "portal": "portal",
    "arena": "",
    "town2": "",
    "skill": "skill gem",
    "skill2": "skill gem",
    "support": "support gem",
    "support2": "support gem",
    "spirit": "spirit gem",
    "spirit2": "spirit gem",
    "exa": "Exalted Orb",
    "regal": "Regal Orb",
    "alch": "Orb of Alchemy",
    "trans": "Orb of Transmutation",
    "aug": "Orb of Augmentation",
    "gcp": "Gemcutter's Prism",
    "artificer": "Artificer's Orb",
    "jeweller": "Jeweller's Orb",
    "rune": "rune",
    "b-rune": "b-rune",
    "ring": "ring",
    "flasks": "flasks",
    "checkpoint": "checkpoint",
    "quest_2": "",
}
SMALL = {"of", "the", "and", "&", "or"}
# Names the guide writes in lower case outside a kill or talk line.
NPCS = r"\b(asala|doryani|tavakai|innocence|cedrus|cassius|veronica)\b"


def interact(what):
    """The text for the guide's interact marker: people are talked to, loot and objects are not."""
    if what.endswith(" loot"):
        owner = title(what[: -len(" loot")])
        return "Take " + re.sub(r"^The ", "the ", owner) + " loot"
    if re.fullmatch(r"sarcopha?\.\.\.", what):
        return "Interact with the sarcophagus"
    return "Talk to " + title(what)


def title(text):
    out = []
    for i, w in enumerate(text.split()):
        out.append(w if (w in SMALL and i) or w.startswith("(") else w[:1].upper() + w[1:])
    return " ".join(out)


# What Exile UI's guide has wrong or outdated, by zone and the text `poe2` makes of it. Only what
# is named here changes; an entry that fits no task any more is an error, so that it gets dropped.
CORRECTIONS = {
    # Listed as optional loot. The quest of The Blind Beast gives a Sulphite Potion, "+10% to
    # Lightning Resistance" for good (https://poe2db.tw/us/Quest, 1.0).
    ("g4_1_1", "T3 b-rune from blind beast (checkpoint)"): {
        "text": "Kill the Blind Beast (checkpoint): potion for +10% Lightning Resistance",
        "optional": False,
        "flags": {"boss", "quest_reward"},
    },
    # "Cannot be changed later": since 1.0 the Passive Skill screen changes these choices
    # (GGG, https://x.com/pathofexile/status/2131236238787223975).
    ("g3_town", "Talk to Servi: perma buff + Artificer's Orb"): {"hints": ["Can be changed later on the Passive Skill screen"]},
    ("g4_11_1a", "Give shark fin to kaimana"): {"hints": ["Buff can be changed later on the Passive Skill screen"]},
}

# Side zones a page means without naming them: `{area id: [side zone ids]}`.
EXTRA_SIDE = {
    # "enter & clear 3 dreams", naming Asala's only.
    "g6_1": ["g6_3", "g6_4"],
}


def poe2(root, twink, table):
    guide = json.loads((root / "data/english/[leveltracker] default guide 2.json").read_text(encoding="utf-8"))
    # Path of Exile 2 1.0 (11 December 2026) removed the interludes and added Acts 5 and 6. The
    # source covers all six acts and ends in the endgame town.
    assert len(guide) == 6 and guide[5][-1][-1] == "<the_act-tracker_ends_here>", "the source changed: look at its acts"
    assert "areaidg_endgame_town" in guide[5][-2][-1], "the source changed: look at its last act"
    hint_dir = root / "img/GUI/leveling tracker/hints 2"
    # Exile UI shows `<key>.jpg` when a guide line contains the key (underscores for spaces).
    hint_keys = sorted(p.stem for p in hint_dir.glob("*.jpg"))

    def pages(everything=False):
        for ai, act in enumerate(guide):
            for page in act:
                if isinstance(page, dict):
                    assert page.get("condition") == ["league-start", "yes"], page.get("condition")
                    if twink and not everything:
                        continue
                    page = page["lines"]
                yield ai + 1, page

    def images(raw):
        return [f"hints 2/{k}.jpg" for k in hint_keys if k in raw or k.replace("_", " ") in raw]

    variants = defaultdict(Counter)
    for _, page in pages(True):
        for line in page:
            ids = re.findall(r"areaid([a-z0-9_]+)", line)
            if ";;" in line and ids:
                variants[ids[-1]][re.sub(r"\s*\(.*?\)", "", line.split(";;")[1]).strip()] += 1
    names, conflicted = {}, set()
    for area_id, c in variants.items():
        if len(c) > 1:
            conflicted.add(area_id)
        names[area_id] = title(sorted(c.items(), key=lambda kv: (-kv[1], not kv[0].startswith("the ")))[0][0])
    listed = set()
    recommended = {}
    for act in json.loads((root / "data/english/[leveltracker] areas 2.json").read_text(encoding="utf-8")):
        for a in act:
            listed.add(a["id"])
            if "recommendation" in a:
                # "enter at | leave at", kept as written: values such as `15.5` and `13+` occur.
                lo, hi = (x.strip() for x in a["recommendation"].split("|"))
                assert re.fullmatch(r"\d+(\.5)?\+?", lo) and re.fullmatch(r"\d+(\.5)?\+?", hi), a
                recommended[a["id"]] = (lo, hi)
            # This list abbreviates most names (drops articles); only used for zones the guide never names.
            names.setdefault(a["id"], title(a["name"]))
    # The guide's labels drop articles and use US spellings ("oriath harbor"); the tracker matches
    # zones by the names the game logs, so the game's own name wins wherever the area table has one.
    for area_id in names:
        if area_id in table:
            names[area_id] = table[area_id]["name"]

    def classify(line):
        """Returns (kind, optional, body) with kind in task/hint/drop."""
        line = line.split(";;")[0].strip()
        optional = False
        while True:
            if line.startswith("leaguestart: "):
                if twink:
                    return "drop", optional, line
                line = line[13:]
            elif line.startswith("twinkrun: "):
                if not twink:
                    return "drop", optional, line
                line = line[10:]
            elif line.startswith("optional: "):
                line, optional = line[10:], True
            else:
                break
        assert not line.startswith(("twinkrun", "leaguestart")), line
        # Exile UI's own notes: where its guide ends, and what changed since the last version.
        if line.startswith(("<the_act-tracker", "<guide_is_ready")):
            return "drop", optional, line
        m = re.match(r"\(hint\)_*\s*-?\s*", line)
        if m:
            return "hint", optional, line[m.end() :]
        return "task", optional, line

    def segment(seg):
        seg = seg.strip()
        ph = []

        placeholders_areas = set()

        def area(m):
            ph.append(names[m.group(1)])
            placeholders_areas.add(str(len(ph) - 1))
            return f"\x00{len(ph) - 1}\x00"

        seg = re.sub(r"areaid([a-z0-9_]+)", area, seg)
        # Interactable / NPC marker.
        m = re.match(r"\(img:quest_2\) (?!\()([^:;,]*)(:?)", seg)
        if m and (m.group(2) or len(m.group(1).split()) <= 3) and "\x00" not in m.group(1):
            ph.append(interact(m.group(1).replace("_", " ").strip()))
            seg = f"\x00{len(ph) - 1}\x00" + seg[m.end(1) :]
        seg = re.sub(r":\s*\(img:quest_2\) (?=[a-z])", ": talk to ", seg)
        seg = seg.replace("(img:quest_2)", "")
        seg = re.sub(r"\(color:[^)]*\)", "", seg)
        seg = re.sub(r"\(quest:((?:[^()]|\([^()]*\))*)\)", r"\1", seg)
        seg = re.sub(r"\(img:([0-7])\)", lambda m: DIRS[int(m.group(1))], seg)
        seg = re.sub(r"\(img:checkpoint\)\s*-travel", "checkpoint-travel", seg)

        def checkpoint(m):
            tok = m.group(1)
            if tok.startswith("checkpoint") or tok in ("near", "to", "and"):
                return "checkpoint " + tok
            core = tok.rstrip(":,")
            return f"{core} (checkpoint){tok[len(core):]}"

        seg = re.sub(r"\(img:checkpoint\)\s+(\S+)", checkpoint, seg)
        seg = re.sub(r"\(img:in-out2\)\s*", "dip into ", seg)
        seg = re.sub(r"enter \(img:portal\)\s*(?=\x00)", "enter the portal to ", seg)
        seg = re.sub(r"\(img:(portal|waypoint)\)\s*(?:to\s+)?(?=\x00)", r"\1 to ", seg)
        seg = re.sub(r"\(img:arena\) arena:\s*", "the arena, then ", seg)
        seg = re.sub(r"\(img:([^)]*)\)", lambda m: IMG[m.group(1)], seg)
        seg = re.sub(r"<([^<>]*)>", r"\1", seg)
        seg = seg.replace("arena:", "").replace("_", " ")

        def kill(m):
            words, out, done = m.group(2).split(" "), [], False
            for w in words:
                if not done and (not w or w in ("for", "in", "to", "near", "then", "enter") or not re.match(r"[a-z&]", w)):
                    done = True
                out.append(w if done or w in SMALL else w[:1].upper() + w[1:])
                if w.endswith((",", ":", ";")):
                    done = True
            return m.group(1) + " " + " ".join(out)

        seg = re.sub(r"\b(kill|defeat) ([^;\x00(]*)", kill, seg)
        seg = re.sub(r"\bsarcopha?\.\.\.", "sarcophagus", seg)
        seg = re.sub(NPCS, lambda m: cap(m.group(0)), seg)
        seg = cap(tidy(seg))
        # A line that is only a zone name: the way on.
        if re.fullmatch(r"\x00\d+\x00", seg) and seg[1:-1] in placeholders_areas:
            seg = "Go to " + seg
        return re.sub(r"\x00(\d+)\x00", lambda m: ph[int(m.group(1))], seg)

    def render(body):
        parts = [segment(s) for s in body.split("||")]
        return "; ".join(p for p in parts if p)

    steps = []
    zone = "g1_1"
    for act, page in pages():
        row = table.get(zone)
        step = new_step(act, zone, names[zone], zone.endswith("_town"), row["level"] if row else None, False)
        step["has_waypoint"] = bool(row and "w" in row["flags"])
        step["recommended"] = recommended.get(zone)
        step["uncertain"] = zone in conflicted or (zone not in variants and zone not in listed)
        steps.append(step)
        dest = dest_optional = None
        skip_hints = False
        mentioned = []
        for line in page:
            # What the two leagues before 1.0 had lying in a zone; the next one has something else.
            line = re.sub(r"\(color:cc99ff\)league:[^|]*(\|\|\s*)?", "", line)
            if re.fullmatch(r"(leaguestart: |twinkrun: |optional: )*\s*", line):
                skip_hints = True
                continue
            kind, optional, body = classify(line)
            if kind == "drop":
                skip_hints = True
                continue
            if kind == "hint":
                if not skip_hints:
                    mentioned += re.findall(r"areaid([a-z0-9_]+)", body)
                    add_hint(step, render(body))
                    if step["tasks"]:
                        step["tasks"][-1]["images"] += [i for i in images(body) if i not in step["tasks"][-1]["images"]]
                    if "in-out2" not in body and "(img:waypoint)" in body:
                        step["flags"].add("waypoint")
                    if "arena:" in body or re.search(r"\b(kill|defeat) (\(img:checkpoint\) (\(color:[^)]*\))?|arena:)?[a-z]", body):
                        step["flags"].add("boss")
                continue
            ids = re.findall(r"areaid([a-z0-9_]+)", body)
            mentioned += ids
            if ids:
                if optional:
                    dest_optional = ids[-1]
                else:
                    dest = ids[-1]
            # Notes about Exile UI's own settings, world-map popup and run timer are not route steps.
            skip_hints = bool(re.match(r"\(color:ff8000\)info:|\(color:red\)(info: optional rewards|using_the_timer|timer-users)|how to:", body))
            if skip_hints:
                continue
            add_task(step, render(body), optional)
            step["tasks"][-1]["images"] += images(body)
            if optional:
                continue
            if "in-out2" not in body and re.search(r"\(img:waypoint\)(?! (to )?areaid)", body):
                step["flags"].add("waypoint")
            if "arena:" in body or re.search(r"\b(kill|defeat) (\(img:checkpoint\) (\(color:[^)]*\))?|arena:)?[a-z]", body):
                step["flags"].add("boss")
            if "(quest:ascen" in body or "trial_key" in body:
                step["flags"].add("trial")
            if re.search(r"\(img:quest_2\) [a-z ]+(\(ship\))?: (?!areaid)", body):
                step["flags"].add("quest_reward")
        if step["town"]:
            step["flags"] -= {"waypoint", "boss"}
        nxt = dest or dest_optional or zone
        mentioned += EXTRA_SIDE.get(zone, [])
        for area_id in mentioned:
            # Zones the page sends you into and straight back out of (waypoint grabs, side bosses).
            if area_id not in (zone, nxt) and names[area_id] not in step["side"]:
                step["side"].append(names[area_id])
        zone = nxt
    assert zone == "g_endgame_town" and steps[-1]["id"] == zone, zone
    used = set()
    for step in steps:
        for task in step["tasks"]:
            fix = CORRECTIONS.get((step["id"], task["text"]))
            if fix:
                used.add((step["id"], task["text"]))
                step["flags"] |= fix.get("flags", set())
                task.update({k: v for k, v in fix.items() if k != "flags"})
    assert used == set(CORRECTIONS), f"the source changed: {set(CORRECTIONS) - used}"
    add_task(steps[-1], "The campaign is done: the map device here starts the endgame")
    return steps


# --------------------------------------------------------------------------- output


def rs(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def objective(step, with_optional):
    """A one-line summary for small widgets: the tasks, minus crafting recipes and checkpoint notes.

    PoE1's optional tasks are the league-start ones (trials, waypoints) and stay in; PoE2's are
    side loot and are left to `tasks`.
    """
    tasks = step["tasks"] if with_optional else [t for t in step["tasks"] if not t["optional"]] or step["tasks"]
    texts = []
    for t in tasks:
        text = t["text"]
        if "crafting recipe" in text and len(tasks) > 1:
            continue
        if text.endswith(":"):
            text = text + " " + " / ".join(t["hints"]) if t["hints"] else text[:-1]
        texts.append(tidy(text.replace(" (checkpoint)", "")))
    out = texts[0]
    for i, text in enumerate(texts[1:], 1):
        if len(out) + 2 + len(text) > 150:
            # Keep the way out of the zone (always the last task) visible.
            last = texts[-1]
            out += "; … " + last if i < len(texts) - 1 and len(out) + 4 + len(last) <= 170 else "; …"
            break
        out += "; " + text
    return out


def step_key(s):
    return json.dumps([s["act"], s["id"], s["zone"], s["optional"], s["uncertain"], s["level"], s["tasks"], sorted(s["flags"]), s["side"], s["quests"], s["recipes"]], sort_keys=True)


def merge(variants):
    """Merges `[(mask, steps)]` into one step list; every input is a subsequence of the result."""
    merged = []
    for mask, steps in variants:
        new = [(step_key(s), s) for s in steps]
        ops = difflib.SequenceMatcher(None, [k for k, _, _ in merged], [k for k, _ in new], autojunk=False).get_opcodes()
        out = []
        for tag, i1, i2, j1, j2 in ops:
            if tag == "equal":
                out += [(k, s, m | mask) for k, s, m in merged[i1:i2]]
                continue
            out += merged[i1:i2]
            out += [(k, s, mask) for k, s in new[j1:j2]]
        merged = out
    for mask, steps in variants:
        assert [k for k, _, m in merged if m & mask] == [step_key(s) for s in steps]
    for _, s, m in merged:
        s["variants"] = m
    return [s for _, s, _ in merged]


def emit(name, steps, titles, out):
    out.append("#[rustfmt::skip]")
    out.append(f"pub(super) const {name}: &[CampaignAct] = &[")
    for act in sorted({s["act"] for s in steps}):
        out.append(f"    CampaignAct {{ number: {act}, title: {rs(titles[act])}, steps: &[")
        for s in steps:
            if s["act"] != act:
                continue
            assert s["tasks"], s
            level = f"Some({s['level']})" if s["level"] else "None"
            rec = f"Some(({rs(s['recommended'][0])}, {rs(s['recommended'][1])}))" if s["recommended"] else "None"
            flags = "".join(f", {f}: {'true' if (f in s['flags'] or s.get(f) is True) else 'false'}" for f in ("town", "optional", "waypoint", "trial", "lab", "quest_reward", "boss", "uncertain", "has_waypoint"))
            quests = ", ".join(f"({rs(q)}, {rs(o)})" for q, o in s["quests"])
            recipes = ", ".join(rs(r) for r in s["recipes"])
            out.append(f"        CampaignStep {{ zone: {rs(s['zone'])}, area_id: {rs(s['id'])}, level: {level}, recommended: {rec}, variants: 0x{s['variants']:02X}, objective: {rs(objective(s, name == "POE1"))}{flags}, side_zones: &[{", ".join(rs(z) for z in s["side"])}], quests: &[{quests}], recipes: &[{recipes}], tasks: &[")
            for t in s["tasks"]:
                hints = ", ".join(rs(h) for h in t["hints"])
                imgs = ", ".join(rs(h) for h in t["images"])
                out.append(f"            CampaignTask {{ text: {rs(t['text'])}, optional: {'true' if t['optional'] else 'false'}, hints: &[{hints}], images: &[{imgs}] }},")
            out.append("        ] },")
        out.append("    ] },")
    out.append("];")
    out.append("")


CLASSES = ["Marauder", "Ranger", "Witch", "Duelist", "Templar", "Shadow", "Scion"]

# New in 3.30 and not yet in exile-leveling's gems.json; its vendor lists name the item already.
# "It is offered to the Scion for completing Breaking the Seal, and can be purchased from Petarus
# and Vanja by the Marauder, Duelist and Templar" (3.30.0 patch notes). Attribute and level are the
# game data's.
ARCANE_LINK = {"id": "Metadata/Items/Gems/SkillGemArcaneLink", "name": "Arcane Link", "primary_attribute": "intelligence", "required_level": 34, "is_support": False}


def complete(quests, gems):
    """Adds what the source files lack. Fails once they have it, so that this gets dropped."""
    gem, offer = ARCANE_LINK["id"], quests["a4q2"]["reward_offers"]["a4q2"]
    assert gem not in gems and gem not in offer["quest"] and gem in offer["vendor"], "exile-leveling changed: look at Arcane Link"
    gems[gem] = ARCANE_LINK
    offer["quest"][gem] = {"classes": ["Scion"]}


def emit_tables(leveling, exile_ui, out):
    data = leveling / "common/data/json"
    quests = json.loads((data / "quests.json").read_text(encoding="utf-8"))
    gems = json.loads((data / "gems.json").read_text(encoding="utf-8"))
    areas = json.loads((data / "areas.json").read_text(encoding="utf-8"))
    chars = json.loads((data / "characters.json").read_text(encoding="utf-8"))
    kills = json.loads((data / "kill-waypoints.json").read_text(encoding="utf-8"))
    complete(quests, gems)

    def item(full):
        assert full.startswith("Metadata/Items/"), full
        return full[len("Metadata/Items/") :]

    def mask(classes):
        assert all(c in CLASSES for c in classes), classes
        return sum(1 << CLASSES.index(c) for c in classes) if classes else 0x7F

    def name(full):
        return f"Some({rs(gems[full]['name'])})" if full in gems else "None"

    out.append("#[rustfmt::skip]")
    out.append("pub(super) const GEMS: &[Gem] = &[")
    for g in sorted(gems.values(), key=lambda g: item(g["id"])):
        attr = {"strength": "Strength", "dexterity": "Dexterity", "intelligence": "Intelligence", "none": "None"}[g["primary_attribute"]]
        out.append(f"    Gem {{ id: {rs(item(g['id']))}, name: {rs(g['name'])}, attribute: GemAttribute::{attr}, required_level: {g['required_level']}, support: {'true' if g['is_support'] else 'false'} }},")
    out.append("];")
    out.append("")
    out.append("#[rustfmt::skip]")
    out.append("pub(super) const QUESTS: &[Quest] = &[")
    for q in quests.values():
        out.append(f"    Quest {{ id: {rs(q['id'])}, name: {rs(q['name'])}, act: {int(q['act'])}, offers: &[")
        for oid, o in q["reward_offers"].items():
            out.append(f"        RewardOffer {{ id: {rs(oid)}, npc: {rs(o['quest_npc'])}, quest: &[")
            for full, r in o["quest"].items():
                out.append(f"            Reward {{ item: {rs(item(full))}, name: {name(full)}, classes: 0x{mask(r['classes']):02X}, npc: {rs(o['quest_npc'])} }},")
            out.append("        ], vendor: &[")
            for full, r in o["vendor"].items():
                out.append(f"            Reward {{ item: {rs(item(full))}, name: {name(full)}, classes: 0x{mask(r['classes']):02X}, npc: {rs(r['npc'])} }},")
            out.append("        ] },")
        out.append("    ] },")
    out.append("];")
    out.append("")
    out.append("/// `(class, starting skill gem, support gem from the first chest)`, item ids as in [`GEMS`].")
    out.append("#[rustfmt::skip]")
    out.append("pub(super) const CLASS_START_GEMS: &[(&str, &str, &str)] = &[")
    for c in CLASSES:
        out.append(f"    ({rs(c)}, {rs(item(chars[c]['start_gem_id']))}, {rs(item(chars[c]['chest_gem_id']))}),")
    assert set(chars) == set(CLASSES)
    out.append("];")
    out.append("")
    out.append("/// `(area id, crafting recipes found there)`.")
    out.append("#[rustfmt::skip]")
    out.append("pub(super) const AREA_RECIPES: &[(&str, &[&str])] = &[")
    for a in areas.values():
        if a["crafting_recipes"]:
            out.append(f"    ({rs(a['id'])}, &[{', '.join(rs(r) for r in a['crafting_recipes'])}]),")
    out.append("];")
    out.append("")
    out.append("/// `(boss, areas whose waypoint only appears once that boss is dead)`.")
    out.append("#[rustfmt::skip]")
    out.append("pub(super) const KILL_WAYPOINTS: &[(&str, &[&str])] = &[")
    for boss, ids in kills.items():
        out.append(f"    ({rs(boss)}, &[{', '.join(rs(i) for i in ids)}]),")
    out.append("];")
    out.append("")
    for const, folder in (("POE1_LAYOUTS", "zones"), ("POE2_LAYOUTS", "zones 2")):
        by_area = defaultdict(list)
        for p in sorted((exile_ui / "img/GUI/act-decoder" / folder).glob("*.jpg")):
            m = re.fullmatch(r"(\S+) (?:\d+|x)(?:_(?:\d+|x))*", p.stem)
            if not m:
                assert p.stem == "explanation", p.name
                continue
            by_area[m.group(1).lower()].append(p.name)
        out.append(f"/// `(lower-case area id, picture file names in Exile UI's img/GUI/act-decoder/{folder}/)`, sorted by id.")
        out.append("/// `<id> <layout>.jpg` is a layout, `<id> <layout>_<n>.jpg` a follow-up picture of the same layout.")
        out.append("/// An `x` in place of a number marks a picture that applies whichever layout was picked at that level.")
        out.append("#[rustfmt::skip]")
        out.append(f"pub(super) const {const}: &[(&str, &[&str])] = &[")
        for area_id in sorted(by_area):
            out.append(f"    ({rs(area_id)}, &[{', '.join(rs(n) for n in by_area[area_id])}]),")
        out.append("];")
        out.append("")


def town_titles(steps, prefix=None):
    titles = {}
    for act in sorted({s["act"] for s in steps}):
        towns = []
        for s in steps:
            if s["act"] == act and s["town"] and s["zone"] not in towns:
                towns.append(s["zone"])
        titles[act] = towns
    return titles


def main():
    leveling, exile_ui = Path(sys.argv[1]), Path(sys.argv[2])
    bandits = ["BANDIT_KILL", "BANDIT_ALIRA", "BANDIT_KRAITYN", "BANDIT_OAK"]
    one = merge([(1 << (b + 4 * twink), poe1(leveling, {"LIBRARY", bandits[b]} | (set() if twink else {"LEAGUE_START"}))) for twink in (0, 1) for b in range(4)])
    table = {}
    for line in (Path(__file__).resolve().parent.parent / "src/area/poe2_areas.tsv").read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            cols = line.split("\t")
            table[cols[0].lower()] = {"name": cols[1], "level": int(cols[3]) if cols[3] else None, "flags": cols[4], "links": [c.lower() for c in cols[5].split(",") if c]}
    two = merge([(0x0F, poe2(exile_ui, False, table)), (0xF0, poe2(exile_ui, True, table))])
    # Act titles are the act's own town, which is the only "title" the sources carry.
    own1 = {1: "Lioneye's Watch", 2: "The Forest Encampment", 3: "The Sarn Encampment", 4: "Highgate", 5: "Overseer's Tower", 6: "Lioneye's Watch", 7: "The Bridge Encampment", 8: "The Sarn Encampment", 9: "Highgate", 10: "Oriath Docks"}
    seen1 = town_titles(one)
    for act, name in own1.items():
        assert name in seen1[act], (act, name, seen1[act])
    seen2 = town_titles(two)
    own2 = {1: "Clearfell Encampment", 2: "The Ardura Caravan", 3: "Ziggurat Encampment", 4: "Kingsmarch", 5: "The Hideaway", 6: "All That Remains"}
    for act, name in own2.items():
        assert any(t in name for t in seen2[act]), (act, name, seen2[act])
    out = [
        "// @generated by tools/gen_campaign.py. Do not edit by hand; edit the generator and rerun it.",
        "//",
        "// PoE1 route: derived from exile-leveling (https://github.com/HeartofPhos/exile-leveling),",
        "// Copyright (c) 2025 HeartofPhos, MIT License.",
        "// PoE2 route: derived from Exile UI (https://github.com/Lailloken/Exile-UI),",
        "// Copyright (c) 2022 Lailloken, MIT License.",
        "// See NOTICE.md in this crate for the full notices.",
        "",
        "// The picture file names listed in POE1_LAYOUTS / POE2_LAYOUTS and in `CampaignTask::images`",
        "// refer to files of Exile UI; the pictures are not part of this crate.",
        "",
        "use super::{CampaignAct, CampaignStep, CampaignTask, Gem, GemAttribute, Quest, Reward, RewardOffer};",
        "",
    ]
    emit("POE1", one, own1, out)
    emit("POE2", two, own2, out)
    emit_tables(leveling, exile_ui, out)
    sys.stdout.write("\n".join(out))


if __name__ == "__main__":
    main()
