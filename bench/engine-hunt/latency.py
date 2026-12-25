import sys, os, time, re, shutil; sys.path.insert(0, os.environ["HERE"])
import lab; from lab import *
# latency.py: trigger price-check; when does the game see the key, when is the panel opens?
api = ROOT + "/testdata/api/"
os.makedirs(R + "/cache/sextant", exist_ok=True)
for g, p in (("poe1", "trade_data_"), ("poe2", "trade2_data_")):
    for k in ("stats", "items", "static"): shutil.copy(api + p + k + ".json", f"{R}/cache/sextant/{g}_{k}.json")
app = start('[general]\npoe1_log = "@LOG"\ngame = "poe1"\nproxy = "@PROXY"\n[leagues]\npoe1 = "Standard"\npoe2 = "Standard"\n[price_check]\nauto_search = false\n[hotkeys]\nbackend = "none"\n')
G = OUT + "/game.log"; open(G, "w").close()
def kids(): return [p for p in procs if p.args[0] == "foot"]
for p in kids(): p.kill()
item = f"{ROOT}/testdata/items/poe1/{os.environ.get('ITEM', 'bodyarmour_carcass_jack')}.txt"
def game():
    p = sp.Popen(["foot", "--app-id", "steam_app_238960", "--title", "Path of Exile", "-e", sys.executable, "-I", E["HERE"] + "/engine/game.py", item, G, "8"], stdout=open(OUT + "/foot.log", "a"), stderr=sp.STDOUT); procs.append(p); time.sleep(1.2); return p
game(); time.sleep(2)
def panel_draw(after, wait=4):
    end = time.time() + wait
    while time.time() < end:
        out = open(OUT + "/app.log", errors="replace").read()
        t = [x for x in draws(out, after) if x[0] >= after]
        if t: return t[0][0]
        time.sleep(.05)
def draws(out, after):
    name, res = {}, []
    lt = time.localtime(after); base = after - (lt.tm_hour * 3600 + lt.tm_min * 60 + lt.tm_sec + after % 1)
    for l in out.splitlines():
        g = re.search(r'get_layer_surface.*wl_surface[#@](\d+).*"sextant-([\w-]+)"', l)
        if g: name[g[1]] = g[2]
        if not g: continue
        m = re.search(r"\[(\d+):(\d+):([\d.]+)\]", l); n = re.search(r"\[\s*([\d.]+)\]", l)
        if m: t = base + int(m[1]) * 3600 + int(m[2]) * 60 + float(m[3])
        elif n: ms = float(n[1]) / 1000; t = ms + round((after - ms) / 4294.967296) * 4294.967296
        else: continue
        if g[2] == "panel": res.append((t, g[2]))
    return res
import socket
def check(label):
    n = len(open(G).read().splitlines()); t = time.time()
    s = socket.socket(socket.AF_UNIX); s.connect(R + "/sextant.sock"); s.sendall(b"trigger price-check\n"); s.close()
    d = panel_draw(t); time.sleep(.3)
    g = [l.split(" ", 1) for l in open(G).read().splitlines()[n:]]
    f = lambda x: "-" if x is None else f"{(x - t) * 1000:6.0f} ms"
    print(f"{label:34} key seen {f(next((float(a) for a, b in g if b.startswith('key')), None))}  copied {f(next((float(a) for a, b in g if b == 'copied'), None))}  panel opens {f(d)}  [{' | '.join(b for a, b in g)}]", flush=True)
    if "GTK" in label:
        time.sleep(1.3); kinds = sp.run(["wl-paste", "-l"], capture_output=True, text=True, timeout=10).stdout.split()
        png = sp.run(["wl-paste", "-t", "image/png"], capture_output=True, timeout=10).stdout
        print(f"     put back: {len(kinds)} formats {kinds[:4]}, png {len(png)} bytes {png[:4]!r}", flush=True)
    ipc("trigger", "dismiss"); time.sleep(.6)
print("load", open("/proc/loadavg").read().strip())
def rounds(label, prep=None, n=4):
    for i in range(n):
        if prep: prep()
        check(f"{label} {i}")
rounds("empty clipboard", lambda: sp.run(["wl-copy", "--clear"]))
rounds("plain text", lambda: sp.run(["wl-copy", "hello"]))
own = None
def owner(*a):
    def f():
        global own
        if own: own.kill()
        own = sp.Popen([sys.executable, "-I", E["HERE"] + "/engine/owner.py", *a], env={**E, "GDK_BACKEND": "wayland"}, stdout=open(OUT + "/owner.log", "a"), stderr=sp.STDOUT); procs.append(own); time.sleep(3.5)
        own_focus()
    return f
def own_focus():
    # The game back in front: labwc focuses the newest window.
    for p in kids()[1:]: p.kill()
    game()
img = open(E["HERE"] + "/engine/img").read().strip()
if img:
    rounds("GTK image 1920x1080", owner("image", "1920", "1080", img), 2)
    rounds("GTK image 3840x2160", owner("image", "3840", "2160", img), 2)
    check("same image, next check")
open(R + "/noadv", "w").close(); rounds("Ctrl+Alt+C taken by the desktop"); os.remove(R + "/noadv")
open(R + "/deaf", "w").close(); rounds("nothing under the cursor", n=3); os.remove(R + "/deaf")
shot("end"); print(open(OUT + "/owner.log").read()[:900] if os.path.exists(OUT + "/owner.log") else ""); finish(app)
