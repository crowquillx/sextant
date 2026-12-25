import os, subprocess as sp, sys
os.chdir(os.environ["ROOT"] + "/crates/sextant-platform")
# XWayland crashes in the NVIDIA EGL library without a GPU: Mesa and software buffers instead.
open("/tmp/xw", "w").write('#!/bin/sh\nexport __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json\nexec /usr/bin/Xwayland "$@" -shm\n'); os.chmod("/tmp/xw", 0o755); os.environ["WLR_XWAYLAND"] = "/tmp/xw"
r = sp.run([os.environ["BIN"], "--ignored", "--nocapture", "--exact", "labwc_suite"], capture_output=True, text=True, timeout=160)
print("\n".join(l for l in (r.stdout + r.stderr).splitlines() if l.startswith("test ") or "panicked" in l or "assert" in l or "result" in l)[-3500:], r.returncode)
