#!/usr/bin/env bash
# Run a command inside a private headless labwc session (wlroots: layer-shell, virtual keyboard,
# data-control, foreign-toplevel) and optionally take a screenshot. Used to test overlays without
# a real desktop.
#
#   scripts/headless.sh [-s shot.png] [-w seconds] [-b] [-r WxH] -- command...
#     -s FILE   screenshot the output to FILE after the wait
#     -w SECS   seconds to let the command run before the screenshot / exit (default 4)
#     -b        open a terminal behind the overlay as a stand-in "game" window
#     -r WxH    output resolution (default 1920x1080)
#     -x CMD    shell snippet to run inside the session just before the screenshot
set -euo pipefail
shot="" wait=4 backdrop=0 res=1920x1080 extra=""
while getopts "s:w:br:x:" o; do case $o in s) shot=$OPTARG;; w) wait=$OPTARG;; b) backdrop=1;; r) res=$OPTARG;; x) extra=$OPTARG;; *) exit 2;; esac; done
shift $((OPTIND - 1))
rt=$(mktemp -d /tmp/sextant-headless.XXXXXX); chmod 700 "$rt"
cfg="$rt/labwc"; mkdir -p "$cfg"
cat > "$cfg/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config><core><decoration>server</decoration></core>
<windowRules><windowRule identifier="backdrop" serverDecoration="no"><action name="ToggleFullscreen"/></windowRule></windowRules>
</labwc_config>
XML
export XDG_RUNTIME_DIR="$rt" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=${WLR_RENDERER:-pixman}
export WLR_HEADLESS_OUTPUTS=1 XDG_CURRENT_DESKTOP=labwc XDG_SESSION_TYPE=wayland
unset WAYLAND_DISPLAY DISPLAY
labwc -C "$cfg" >"$rt/labwc.log" 2>&1 & lab=$!
cleanup() { kill "${app:-}" 2>/dev/null || true; kill $lab 2>/dev/null || true; sleep 0.2; rm -rf "$rt"; }
trap cleanup EXIT
for _ in $(seq 50); do sock=$(ls "$rt" | grep -E '^wayland-[0-9]+$' | head -1 || true); [ -n "$sock" ] && break; sleep 0.1; done
[ -n "${sock:-}" ] || { echo "labwc did not start"; cat "$rt/labwc.log"; exit 1; }
export WAYLAND_DISPLAY="$sock"
wlr-randr --output HEADLESS-1 --custom-mode "${res}@60" 2>/dev/null || true
if [ $backdrop = 1 ]; then foot --app-id backdrop -e sh -c 'while :; do printf "\033[44m%*s\033[0m\n" 400 " game window "; sleep 1; done' >/dev/null 2>&1 & sleep 0.6; fi
"$@" & app=$!
sleep "$wait"
[ -n "$extra" ] && eval "$extra"
[ -n "$shot" ] && grim "$shot"
kill $app 2>/dev/null || true; wait $app 2>/dev/null || true
