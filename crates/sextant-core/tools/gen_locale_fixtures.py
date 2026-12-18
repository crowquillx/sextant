#!/usr/bin/env python3
"""Cuts the documents a locale table is built from down to what some item texts need, for the tests
of `src/locale.rs` (`testdata/locale/`).

Usage (run with `python3 -I`; the inputs are only read):

    python3 -I tools/gen_locale_fixtures.py repoe <lang dir> <English dir> <out dir> <prefix> <item text>...
    python3 -I tools/gen_locale_fixtures.py ee2 <lang code> <EE2 data dir> <RePoE poe2 dir> <out dir> <prefix> <item text>...

`repoe` reads `{base_items,uniques,stat_translations,item_classes}.min.json` of RePoE's export in
English and in the language (`https://repoe-fork.github.io/` and `.../Korean/`). `ee2` reads Exiled
Exchange 2's `renderer/public/data/{en,<code>}/{items,stats}.ndjson` and RePoE's English
`poe2/{base_items,item_classes}.min.json`. A name is kept when an item text holds it; a modifier
text when, numbers taken out, it is a line of an item text.
"""

import json
import os
import re
import sys


def skeleton(s):
    s = re.sub(r"\{\d+\}|#", "#", s)
    s = re.sub(r"[+-]?\d+(?:\.\d+)?(?:\([\d.+-]+\))?", "#", s)
    s = re.sub(r"(?:\s\([a-z]+\))+$", "", s)
    return re.sub(r"\s+", " ", s).strip().lower()


def item_lines(paths):
    lines = []
    for p in paths:
        with open(p, encoding="utf-8") as f:
            lines += [l.strip() for l in f if l.strip() and l.strip() != "--------"]
    return lines


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def dump(obj, path):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(obj, f, ensure_ascii=False, separators=(",", ":"))
        f.write("\n")


def repoe(lang_dir, en_dir, out, prefix, items):
    lines = item_lines(items)
    text = "\n".join(lines)
    keys = {skeleton(l) for l in lines}
    lang = os.path.basename(lang_dir.rstrip("/"))
    code = {"Korean": "ko", "German": "de", "Russian": "ru"}.get(lang, lang.lower())
    lo_b, en_b = load(f"{lang_dir}/base_items.min.json"), load(f"{en_dir}/base_items.min.json")
    keep = {k for k, v in lo_b.items() if v.get("name") and v["name"] in text}
    dump({k: lo_b[k] for k in keep}, f"{out}/{prefix}_base_items_{code}.json")
    en_keep = {k: en_b[k] for k in keep if k in en_b}
    old = f"{out}/{prefix}_base_items_en.json"
    if os.path.exists(old):
        en_keep.update(load(old))
    dump(en_keep, old)
    lo_u, en_u = load(f"{lang_dir}/uniques.min.json"), load(f"{en_dir}/uniques.min.json")
    keep = {k for k, v in lo_u.items() if v.get("name") and v["name"] in text}
    dump({k: lo_u[k] for k in keep}, f"{out}/{prefix}_uniques_{code}.json")
    dump({k: en_u[k] for k in keep if k in en_u}, f"{out}/{prefix}_uniques_en.json")
    lo_s, en_s = load(f"{lang_dir}/stat_translations.min.json"), load(f"{en_dir}/stat_translations.min.json")
    picked = [e for e in lo_s if any(skeleton(v["string"].split("\n")[0]) in keys for v in e.get(lang, []))]
    ids = {json.dumps(e["ids"]) for e in picked}
    dump(picked, f"{out}/{prefix}_stat_translations_{code}.json")
    dump([e for e in en_s if json.dumps(e["ids"]) in ids], f"{out}/{prefix}_stat_translations_en.json")
    dump(load(f"{en_dir}/item_classes.min.json"), f"{out}/{prefix}_item_classes.json")


def ee2(code, data, repoe2, out, prefix, items):
    lines = item_lines(items)
    text = "\n".join(lines)
    keys = {skeleton(l) for l in lines}

    def ndjson(path):
        with open(path, encoding="utf-8") as f:
            return [json.loads(l) for l in f if l.strip()]

    kept_names = set()
    with open(f"{out}/{prefix}_items_{code}.ndjson", "w", encoding="utf-8") as f:
        for item in ndjson(f"{data}/{code}/items.ndjson"):
            if item.get("name") and item["name"] in text:
                kept_names.add(item["refName"])
                f.write(json.dumps({k: item[k] for k in ("name", "refName", "namespace") if k in item}, ensure_ascii=False) + "\n")

    def stats(entry):
        return entry["stats"] if "stats" in entry else [entry]

    refs = set()
    with open(f"{out}/{prefix}_stats_{code}.ndjson", "w", encoding="utf-8") as f:
        for entry in ndjson(f"{data}/{code}/stats.ndjson"):
            for s in stats(entry):
                if any(skeleton(m.get("string", "")) in keys for m in s["matchers"]):
                    refs.add((s["ref"], s.get("id")))
                    f.write(json.dumps({k: s[k] for k in ("ref", "id", "matchers") if k in s}, ensure_ascii=False) + "\n")
    with open(f"{out}/{prefix}_stats_en.ndjson", "w", encoding="utf-8") as f:
        for entry in ndjson(f"{data}/en/stats.ndjson"):
            for s in stats(entry):
                if (s["ref"], s.get("id")) in refs:
                    f.write(json.dumps({k: s[k] for k in ("ref", "id", "matchers") if k in s}, ensure_ascii=False) + "\n")
    bases = load(f"{repoe2}/base_items.min.json")
    dump({k: v for k, v in bases.items() if v.get("name") in kept_names}, f"{out}/{prefix}_base_items_en.json")
    dump(load(f"{repoe2}/item_classes.min.json"), f"{out}/{prefix}_item_classes.json")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    if sys.argv[1] == "repoe":
        repoe(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6:])
    elif sys.argv[1] == "ee2":
        ee2(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6], sys.argv[7:])
    else:
        sys.exit(__doc__)
