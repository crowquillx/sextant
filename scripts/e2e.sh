#!/usr/bin/env bash
# End-to-end run without a real game: a headless labwc session, a fullscreen terminal posing as
# the game window, a fake Client.txt, and the real Sextant binary talking to the real trade API.
#
#   scripts/e2e.sh OUT_DIR [item.txt]
#
# E2E_SCALE=2 takes the screenshots at twice the resolution. E2E_WAIT is how long the price check
# gets to load, E2E_MARKET what the market is asked for, E2E_HOVER the item file under the mouse,
# E2E_LEAGUE the league the whispers name, E2E_GAME the `game` setting; E2E_ONLY_PRICE=1 stops
# after the price check.
#
# Writes screenshots and sextant.log to OUT_DIR. Makes a handful of trade API requests.
set -euo pipefail
out=$(realpath "${1:?output directory}"); mkdir -p "$out"
root=$(cd "$(dirname "$0")/.." && pwd)
item=$(realpath "${2:-$root/testdata/items/poe1/bodyarmour_carcass_jack.txt}")
bin="$root/target/debug/sextant"
rt=$(mktemp -d /tmp/sextant-e2e.XXXXXX); chmod 700 "$rt"
mkdir -p "$rt/labwc" "$rt/config/sextant" "$rt/state" "$rt/game/logs"
# The downloaded trade data is kept between runs so repeated tests do not hammer the API.
cache="${SEXTANT_E2E_CACHE:-$root/target/e2e-cache}"; mkdir -p "$cache"
log="$rt/game/logs/Client.txt"; : > "$log"
cat > "$rt/labwc/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config><core><decoration>server</decoration></core>
<windowRules><windowRule identifier="steam_app_238960" serverDecoration="no"><action name="ToggleFullscreen"/></windowRule></windowRules>
</labwc_config>
XML
cat > "$rt/config/sextant/config.toml" <<TOML
[general]
poe1_log = "$log"
game = "${E2E_GAME:-auto}"
[hotkeys]
backend = "none"
[hud]
guide = true
session = true
[stash]
show_grid = true
TOML
export XDG_RUNTIME_DIR="$rt" XDG_CONFIG_HOME="$rt/config" XDG_STATE_HOME="$rt/state" XDG_CACHE_HOME="$cache"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=${WLR_RENDERER:-pixman} WLR_HEADLESS_OUTPUTS=1
# Never touch the real keyring from a test run.
export SEXTANT_NO_KEYRING=1
export XDG_CURRENT_DESKTOP=labwc XDG_SESSION_TYPE=wayland
unset WAYLAND_DISPLAY DISPLAY
labwc -C "$rt/labwc" >"$rt/labwc.log" 2>&1 & lab=$!
cleanup() { "$bin" quit >/dev/null 2>&1 || true; kill "${app:-}" "${game:-}" 2>/dev/null || true; kill $lab 2>/dev/null || true; sleep 0.3; rm -rf "$rt"; }
trap cleanup EXIT
for _ in $(seq 50); do sock=$(ls "$rt" | grep -E '^wayland-[0-9]+$' | head -1 || true); [ -n "$sock" ] && break; sleep 0.1; done
export WAYLAND_DISPLAY="$sock"
scale="${E2E_SCALE:-1}"
wlr-randr --output HEADLESS-1 --custom-mode "$((1920 * scale))x$((1080 * scale))@60" --scale "$scale" 2>/dev/null || true
# The "game": whatever is typed or pasted into it lands in game-input.txt, and Ctrl+C (the
# terminal's interrupt) copies the hovered "item" to the clipboard, as the real game does.
hover=$(realpath "${E2E_HOVER:-$root/testdata/items/poe1/map_blight_ravaged_map_tier16.txt}")
: > "$out/game-input.txt"
foot -o key-bindings.clipboard-paste=Control+v --app-id steam_app_238960 --title "Path of Exile" -e sh -c "trap 'wl-copy < \"$hover\"' INT; stty -echo; printf '\033[?25l'; while :; do cat >> '$out/game-input.txt'; done" >/dev/null 2>&1 & game=$!
sleep 1
"$bin" >"$out/sextant.log" 2>&1 & app=$!
stamp() { date '+%Y/%m/%d %H:%M:%S'; }
say() { printf '%s 1000 cff945b9 [INFO Client 4242] %s\n' "$(stamp)" "$1" >> "$log"; }
dbg() { printf '%s 1000 1186a0e0 [DEBUG Client 4242] %s\n' "$(stamp)" "$1" >> "$log"; }
# Wait for the trade data (first run downloads a few megabytes).
for _ in $(seq 60); do sleep 1; "$bin" check "$item" >/dev/null 2>&1 || continue; grep -q "Still loading" "$out/sextant.log" 2>/dev/null || true; [ -n "$(ls "$cache/sextant" 2>/dev/null | grep -c stats || true)" ] && break; done
sleep 6
"$bin" check "$item" || true
sleep ${E2E_WAIT:-7}; grim "$out/1-price.png"
[ -n "${E2E_ONLY_PRICE:-}" ] && exit 0
# The real path: the hotkey action copies from the "game" and opens the Inspect tab.
echo "previous clipboard" | wl-copy
"$bin" trigger inspect; sleep 3; grim "$out/1b-inspect.png"
echo "clipboard after inspect: $(wl-paste -n)"
dbg 'Generating level 2 area "1_1_2" with seed 4242'
league="${E2E_LEAGUE:-Standard}"
say ': You have entered The Coast.'
say '@From <ÆON> Buyer_One: Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in '"$league"' (stash tab "HANDEL"; position: left 5, top 3)'
say '@From Second_Buyer: Hi, I would like to buy your Carcass Jack Varnished Coat listed for 2 divine in '"$league"' (stash tab "HANDEL"; position: left 11, top 9)'
say '@To Seller_Guy: Hi, I would like to buy your Headhunter Leather Belt listed for 90 divine in '"$league"' (stash tab "~b/o"; position: left 1, top 1)'
sleep 2
say ': Buyer_One has joined the area.'
sleep 2; grim "$out/2-trades.png"
"$bin" trigger trade-invite; sleep 1.5
"$bin" trigger command:hideout; sleep 1.5
"$bin" trigger market; sleep 1.5
wtype "${E2E_MARKET:-Headhunter}"; sleep 0.5; wtype -k Return
sleep 7; grim "$out/3-market.png"
"$bin" trigger dismiss; sleep 0.5
"$bin" show history; sleep 5; grim "$out/5-history.png"
"$bin" show stash; sleep 1; grim "$out/6-stash.png"
"$bin" game 2; sleep 1; "$bin" show history; sleep 12; grim "$out/7-history-poe2.png"
# Back to the first game: its panel must be where it was left (the History tab).
"$bin" game 1; sleep 2; grim "$out/9-back-to-poe1.png"
"$bin" trigger dismiss; sleep 0.5
ls -l "$rt/sextant.sock" "$rt/config/sextant/config.toml"
"$bin" trigger settings; sleep 2; grim "$out/4-settings.png"
"$bin" show account; sleep 1.5; grim "$out/8-account.png"
"$bin" quit || true; sleep 0.5
echo "--- game input ---"; cat -A "$out/game-input.txt" | head -20
echo "--- sextant log ---"; cat "$out/sextant.log" | head -60
