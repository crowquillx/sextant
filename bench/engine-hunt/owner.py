# owner.py text|image W H : a real GTK3 clipboard owner (what any GTK screenshot tool does), holds the selection.
import sys, time, gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk, GdkPixbuf, GLib
import random
kind = sys.argv[1]
w = Gtk.Window(title="owner"); w.set_default_size(200, 100); w.show_all()
cb = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
def go():
    if kind == "image":
        W, H = int(sys.argv[2]), int(sys.argv[3])
        # Screenshot-like: a real picture scaled up, not noise.
        pb = GdkPixbuf.Pixbuf.new_from_file_at_scale(sys.argv[4], W, H, False)
        cb.set_image(pb)
        ok, targets = cb.wait_for_targets()
        print("targets", [t.name() for t in targets or []], flush=True)
    else:
        cb.set_text("hello", -1); print("text", flush=True)
    return False
GLib.timeout_add(500, go); Gtk.main()
