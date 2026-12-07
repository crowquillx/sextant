#!/usr/bin/env python3
"""Regenerates `src/campaign/data.rs` from the upstream route data.

Usage (run with `python3 -I`, the clones are untrusted data and are only read):

    python3 -I tools/gen_campaign.py <exile-leveling clone> <Exile-UI clone> > src/campaign/data.rs

Sources (both MIT, see NOTICE.md at the workspace root):

* PoE1: github.com/HeartofPhos/exile-leveling
  `common/data/routes/act-*.txt`, `common/data/json/areas.json`, `common/data/json/quests.json`
* PoE2: github.com/Lailloken/Exile-UI
  `data/english/[leveltracker] default guide 2.json`

The PoE1 route is evaluated the way exile-leveling does for a fresh league start that kills all
three bandits (`LEAGUE_START`, `LIBRARY` and `BANDIT_KILL` defined). The PoE2 guide is evaluated
with its `leaguestart` lines and without its `twinkrun` lines.
"""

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
    return {"act": act, "id": area_id, "zone": zone, "town": town, "level": level, "optional": optional, "uncertain": False, "tasks": [], "flags": set(), "side": []}


def add_task(step, text, optional=False):
    text = tidy(text)
    if text:
        step["tasks"].append({"text": cap(text), "hints": [], "optional": optional})


def add_hint(step, text):
    text = tidy(text)
    if not text:
        return
    if not step["tasks"]:
        add_task(step, text)
    else:
        step["tasks"][-1]["hints"].append(cap(text))


# --------------------------------------------------------------------------- PoE1


def poe1(root):
    areas = json.loads((root / "common/data/json/areas.json").read_text(encoding="utf-8"))
    quests = json.loads((root / "common/data/json/quests.json").read_text(encoding="utf-8"))
    defs = {"LEAGUE_START", "LIBRARY", "BANDIT_KILL"}
    optional_defs = {"LEAGUE_START", "LIBRARY"}

    def area_step(act, area_id, optional):
        a = areas[area_id]
        return new_step(act, area_id, a["name"], a["is_town_area"], a["level"], optional)

    def render(text, flags):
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
                return quests[parts[1]]["name"]
            if kind == "trial":
                flags.add("trial")
                return "the Trial of Ascendancy"
            if kind == "ascend":
                flags.add("lab")
                return f"Run the Labyrinth and ascend ({parts[1]})"
            if kind == "crafting":
                return "the crafting recipe"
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
                add_hint(hint_target, render(line[5:], set()))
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
                add_task(cur, render(line[: m.end()], cur["flags"]), optional())
                move(m.group(1))
                rest = line[m.end() :].lstrip(" ,")
                if rest:
                    add_task(cur, render(rest, cur["flags"]), optional())
                continue
            add_task(cur, render(line, cur["flags"]), optional())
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


def title(text):
    out = []
    for i, w in enumerate(text.split()):
        out.append(w if (w in SMALL and i) or w.startswith("(") else w[:1].upper() + w[1:])
    return " ".join(out)


def poe2(root):
    guide = json.loads((root / "data/english/[leveltracker] default guide 2.json").read_text(encoding="utf-8"))

    def pages():
        for ai, act in enumerate(guide):
            for page in act:
                if isinstance(page, dict):
                    if page.get("condition") != ["league-start", "yes"]:
                        continue
                    page = page["lines"]
                yield ai + 1, page

    variants = defaultdict(Counter)
    for _, page in pages():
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
    for act in json.loads((root / "data/english/[leveltracker] areas 2.json").read_text(encoding="utf-8")):
        for a in act:
            listed.add(a["id"])
            # This list abbreviates most names (drops articles); only used for zones the guide never names.
            names.setdefault(a["id"], title(a["name"]))

    def classify(line):
        """Returns (kind, optional, body) with kind in task/hint/drop."""
        line = line.split(";;")[0].strip()
        optional = False
        while True:
            if line.startswith("leaguestart: "):
                line = line[13:]
            elif line.startswith("optional: "):
                line, optional = line[10:], True
            else:
                break
        if line.startswith("twinkrun:") or line.startswith("<the_act-tracker"):
            return "drop", optional, line
        m = re.match(r"\(hint\)_*\s*-?\s*", line)
        if m:
            return "hint", optional, line[m.end() :]
        return "task", optional, line

    def segment(seg):
        seg = seg.strip()
        ph = []

        def area(m):
            ph.append(names[m.group(1)])
            return f"\x00{len(ph) - 1}\x00"

        seg = re.sub(r"areaid([a-z0-9_]+)", area, seg)
        # Interactable / NPC marker.
        m = re.match(r"\(img:quest_2\) (?!\()([^:;,]*)(:?)", seg)
        if m and (m.group(2) or len(m.group(1).split()) <= 3) and "\x00" not in m.group(1):
            ph.append("Talk to " + title(m.group(1).replace("_", " ").strip()))
            seg = f"\x00{len(ph) - 1}\x00" + seg[m.end(1) :]
        seg = re.sub(r":\s*\(img:quest_2\) (?=[a-z])", ": talk to ", seg)
        seg = seg.replace("(img:quest_2)", "")
        seg = re.sub(r"\(color:[^)]*\)", "", seg)
        seg = re.sub(r"\(quest:(\(?[^()]*\)?)\)", r"\1", seg)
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
        seg = cap(tidy(seg))
        return re.sub(r"\x00(\d+)\x00", lambda m: ph[int(m.group(1))], seg)

    def render(body):
        parts = [segment(s) for s in body.split("||")]
        return "; ".join(p for p in parts if p)

    steps = []
    zone = "g1_1"
    for act, page in pages():
        step = new_step(act, zone, names[zone], zone.endswith("_town"), None, False)
        step["uncertain"] = zone in conflicted or (zone not in variants and zone not in listed)
        steps.append(step)
        dest = dest_optional = None
        skip_hints = False
        mentioned = []
        for line in page:
            kind, optional, body = classify(line)
            if kind == "drop":
                skip_hints = True
                continue
            if kind == "hint":
                if not skip_hints:
                    mentioned += re.findall(r"areaid([a-z0-9_]+)", body)
                    add_hint(step, render(body))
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
            skip_hints = bool(re.match(r"\(color:red\)(info: optional rewards|using_the_timer|timer-users)|how to:", body))
            if skip_hints:
                continue
            add_task(step, render(body), optional)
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
        for area_id in mentioned:
            # Zones the page sends you into and straight back out of (waypoint grabs, side bosses).
            if area_id not in (zone, nxt) and names[area_id] not in step["side"]:
                step["side"].append(names[area_id])
        zone = nxt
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
            flags = "".join(f", {f}: {'true' if (f in s['flags'] or s.get(f) is True) else 'false'}" for f in ("town", "optional", "waypoint", "trial", "lab", "quest_reward", "boss", "uncertain"))
            out.append(f"        CampaignStep {{ zone: {rs(s['zone'])}, area_id: {rs(s['id'])}, level: {level}, objective: {rs(objective(s, name == "POE1"))}{flags}, side_zones: &[{", ".join(rs(z) for z in s["side"])}], tasks: &[")
            for t in s["tasks"]:
                hints = ", ".join(rs(h) for h in t["hints"])
                out.append(f"            CampaignTask {{ text: {rs(t['text'])}, optional: {'true' if t['optional'] else 'false'}, hints: &[{hints}] }},")
            out.append("        ] },")
        out.append("    ] },")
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
    one = poe1(Path(sys.argv[1]))
    two = poe2(Path(sys.argv[2]))
    # Act titles are the act's own town, which is the only "title" the sources carry.
    own1 = {1: "Lioneye's Watch", 2: "The Forest Encampment", 3: "The Sarn Encampment", 4: "Highgate", 5: "Overseer's Tower", 6: "Lioneye's Watch", 7: "The Bridge Encampment", 8: "The Sarn Encampment", 9: "Highgate", 10: "Oriath Docks"}
    seen1 = town_titles(one)
    for act, name in own1.items():
        assert name in seen1[act], (act, name, seen1[act])
    seen2 = town_titles(two)
    own2 = {1: "Clearfell Encampment", 2: "The Ardura Caravan", 3: "Ziggurat Encampment", 4: "Kingsmarch", 5: "Interlude: The Khari Bazaar and The Glade", 6: "Interlude: The Khari Bazaar", 7: "Interlude: The Refuge"}
    for act, name in own2.items():
        assert any(t in name for t in seen2[act]), (act, name, seen2[act])
    out = [
        "// @generated by tools/gen_campaign.py. Do not edit by hand; edit the generator and rerun it.",
        "//",
        "// PoE1 route: derived from exile-leveling (https://github.com/HeartofPhos/exile-leveling),",
        "// Copyright (c) 2025 HeartofPhos, MIT License.",
        "// PoE2 route: derived from Exile UI (https://github.com/Lailloken/Exile-UI),",
        "// Copyright (c) 2022 Lailloken, MIT License.",
        "// See NOTICE.md at the workspace root for the full notices.",
        "",
        "use super::{CampaignAct, CampaignStep, CampaignTask};",
        "",
    ]
    emit("POE1", one, own1, out)
    emit("POE2", two, own2, out)
    sys.stdout.write("\n".join(out))


if __name__ == "__main__":
    main()
