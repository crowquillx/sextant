# The "game": answers Ctrl+Alt+C / Ctrl+C by copying an item, FRAME ms later, like a game polling input each frame.
import os, subprocess as sp, sys, time, tty
tty.setraw(0); item = open(sys.argv[1]).read(); log = open(sys.argv[2], "a", buffering=1); frame = float(sys.argv[3]) / 1000
while True:
    b = os.read(0, 64); t = time.time(); log.write(f"{t:.4f} key {b!r}\n")
    if b"\x03" in b and not os.path.exists("/tmp/run/deaf"):
        if b == b"\x03" or not os.path.exists("/tmp/run/noadv"):
            time.sleep(frame); sp.run(["wl-copy", "--type", "text/plain;charset=utf-8", item]); log.write(f"{time.time():.4f} copied\n")
