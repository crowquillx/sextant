import sys, os, time, shutil, signal; sys.path.insert(0, os.environ["HERE"]); import lab; from lab import *
# mem.py: what the resident process keeps after its tables are loaded, and what giving free memory back would leave.
os.makedirs(R + "/cache/sextant", exist_ok=True); api = ROOT + "/testdata/api/"
for g, p in (("poe1", "trade_data_"), ("poe2", "trade2_data_")):
    for k in ("stats", "items", "static"): shutil.copy(api + p + k + ".json", f"{R}/cache/sextant/{g}_{k}.json")
px = E["HERE"] + "/engine/cache"
if os.path.isdir(px): shutil.copytree(px, R + "/cache/sextant", dirs_exist_ok=True)
E["LD_PRELOAD"] = E["HERE"] + "/engine/trim.so"
app = start('[general]\npoe1_log = "@LOG"\ngame = "poe1"\nproxy = "@PROXY"\n[leagues]\npoe1 = "Standard"\npoe2 = "Standard"\n[price_check]\nauto_search = false\n[hotkeys]\nbackend = "none"\n')
del E["LD_PRELOAD"]
def note(label):
    n = open("/tmp/trim.log").read().count("\n") if os.path.exists("/tmp/trim.log") else 0
    os.kill(app.pid, signal.SIGUSR1); time.sleep(.6)
    print(f"{label:30}", *open("/tmp/trim.log").read().splitlines()[n:], flush=True)
time.sleep(5); note("started, tables loaded")
item = lambda n: f"{ROOT}/testdata/items/poe1/{n}.txt"
ipc("check", item("bodyarmour_carcass_jack")); time.sleep(3); note("after a gear check")
for t in ("history", "tools", "build", "market"): ipc("show", t); time.sleep(1.2)
note("after four tabs"); ipc("trigger", "dismiss"); time.sleep(1); note("panel closed")
ipc("trigger", "tree"); time.sleep(5); ipc("trigger", "tree"); time.sleep(1); note("tree seen and closed")
print(open(OUT + "/app.log").read()[-600:]); finish(app)
