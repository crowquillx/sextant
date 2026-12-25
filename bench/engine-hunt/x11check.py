# Does XWayland start under labwc in this sandbox at all? Nothing of Sextant is involved.
import os, subprocess as sp, time
os.makedirs("/tmp/r", mode=0o700, exist_ok=True); os.makedirs("/tmp/c", exist_ok=True)
open("/tmp/c/rc.xml", "w").write("<labwc_config/>")
e = dict(os.environ, XDG_RUNTIME_DIR="/tmp/r", WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1", WLR_RENDERER="pixman")
e.pop("DISPLAY", 0); e.pop("WAYLAND_DISPLAY", 0)
err = open("/tmp/err", "w")
open("/tmp/xw", "w").write('#!/bin/sh\nexport __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json\nexec /usr/bin/Xwayland "$@" -shm\n'); os.chmod("/tmp/xw", 0o755); e["WLR_XWAYLAND"] = "/tmp/xw"
p = sp.Popen(["labwc", "-d", "-C", "/tmp/c", "-s", "sh -c 'echo $DISPLAY >/tmp/disp'"], env=e, stderr=err, stdout=err)
time.sleep(3)
d = open("/tmp/disp").read().strip() if os.path.exists("/tmp/disp") else "none"
print("DISPLAY", d, sp.run("ls -lad /tmp /tmp/.X11-unix /tmp/.X11-unix/*; id -u", shell=True, capture_output=True, text=True).stdout)
r = sp.run(["timeout", "8", "xdotool", "getdisplaygeometry"], env=dict(e, DISPLAY=d), capture_output=True, text=True); print("xdotool", r)
p.terminate(); p.wait()
t = open("/tmp/err").read().splitlines()
i = next((i for i, l in enumerate(t) if "Starting Xwayland" in l), 0)
print("\n".join(t[i:i + 45]))
