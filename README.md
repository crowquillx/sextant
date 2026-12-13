# Sextant

A Path of Exile 1 and 2 companion that draws over the game: price checks, trade search and
bulk exchange, trade notifications, stash and sales tracking, builds and the passive tree, a
levelling guide, session statistics, map warnings and reference sheets.

Linux on Wayland is where it is developed and tested. Written in Rust with
[Rune](https://github.com/anomalyco/rune). Umbriel is the compositor it is developed for;
Hyprland, niri, Sway, labwc and other wlroots compositors are supported through the same standard
protocols, portals are used wherever one exists, and GNOME and KDE work through XWayland and the
RemoteDesktop portal. A Windows build exists and type-checks, but **has never been run**; see
[docs/WINDOWS.md](docs/WINDOWS.md).

## Screenshots

Taken from the headless end-to-end run (`scripts/e2e.sh`) with live trade-site and poe.ninja data,
and from `sextant preview` where it says sample data.

| | | |
|---|---|---|
| ![Price check](docs/screenshots/price-check.png) Price check | ![Why this price](docs/screenshots/why-sample.png) Why this price (sample data) | ![Inspect](docs/screenshots/inspect.png) Inspect |
| ![Market](docs/screenshots/market.png) Market search | ![Market history, PoE 1](docs/screenshots/history-poe1.png) Market history, Path of Exile | ![Market history, PoE 2](docs/screenshots/history-poe2.png) Market history, Path of Exile 2 |
| ![Search editor](docs/screenshots/editor-sample.png) Search editor (sample data) | ![Build](docs/screenshots/build-sample.png) A build from the library (sample data) | ![Guide](docs/screenshots/guide-sample.png) Levelling guide (sample data) |
| ![Stash tracker](docs/screenshots/stash-sample.png) Stash tracker (sample data) | ![Sales](docs/screenshots/sales-sample.png) Sales (sample data) | ![Settings](docs/screenshots/settings.png) Settings |

![Trade notifications](docs/screenshots/trades.png)
Trade notifications on the right, and the stash cell the buyer asked for on the left. A blank
terminal stands in for the game.

![Passive tree](docs/screenshots/tree-sample.png)
The passive tree of a build, with the next passives for the character's level (sample data).

## What it does

| Feature | How |
|---|---|
| **Price check** (`ctrl+d`) | Copies the hovered item and builds a search: Quick, Exact, Broad or Crafting base. Every stat shows the item's value, its roll range and tier; any stat or any filter the trade site knows can be added, stats can be grouped (and, count, weighted sum, …), and price, currency, seller status, listing age and sale type are editable. Listings expand to the full item. One button per listing does what the site allows: travel to the seller's hideout, whisper through the site, paste the whisper, or open the page. Marks beside the checkboxes show which stats usually set the price; what an item is rarely searched by is folded away so that the listings fit on screen. An unidentified unique lists what it can be and what each is worth. Armour and weapon bounds are set at the 20% quality the trade site compares at. Each kind of item (uniques, corrupted gear, white bases, rares, …) can start with its own preset, and Broad keeps the ticked rows and only lowers the item's numbers. Estimates from poe.ninja (and poeprices.info, off by default: see Known limits) sit beside the listings, with their age and caveats; the trade estimate copies as a stash price note (`~b/o 55 chaos`) to paste on the item; the last dozen items checked are listed under the clock button, with what each was worth, to check again without copying them; and “Why this price?” says how the number came about, how sure it is, and can test on the market what each ticked box is worth. |
| **Bulk exchange** | Currency, fragments and other stackables are priced as exchange offers: lots, what you pay and receive, unit price, and whether the seller's stock covers the quantity you want. |
| **Inspect** (unbound; a thumb button suits it) | Mod tiers and roll ranges, DPS and defence totals, what a Path of Exile 1 unique disenchants for, links to the wiki, PoEDB and Craft of Exile. |
| **Map check** | Dangerous, good, recognised and unknown mods of a map or waystone, from built-in rules plus your own (text or `/regex/`). Each build can carry its own profile (cannot run, ignore, wanted), suggested from the build's keystones and skills. A regex tool writes the stash search string for the mods you want and avoid, and for minimums of item quantity, rarity, pack size and the other numbers above the mods; Save keeps it among your search strings, to use again. |
| **Market** (`alt+m`) | Type a name: Sextant works out whether that is an exchange item, a unique or an item search. A search link copied from the trade site works too, in the league you play. Searches can be saved, renamed, ordered and run again with one click, and passed to a friend as a code they paste into the search box. Signed in, up to five saved searches can be watched live: a new listing makes a sound and a notice, and nothing is bought or whispered for you. |
| **Market history** | What currency, fragments, cards, uniques and more are worth on poe.ninja, with the 7-day change and a sparkline. Sort by worth or by what is rising or falling, and star what you follow. |
| **Trade notifications** | Whispers in `Client.txt` (English, German, French, Portuguese, Spanish, Russian, Thai and Korean clients) become cards: invite, trade, thank, kick, "still interested?", whois, ignore, your own quick replies. The stash cell named in the whisper is framed when the buyer arrives. AFK and DND are shown. A price is also shown in chaos (exalts in Path of Exile 2). Hotkeys can move between cards. History is kept and exported as CSV. Optional forwarding to Telegram or a Discord webhook, always or only while you are away. |
| **Stash tracker** (PoE 1) | Reads your stash tabs and, if you like, your characters; values them with poe.ninja; tracks the total over time per tab and per item, and lists what could not be priced and why. The list narrows by kind of item and by worth, and “Mark” on a tab draws what its items are worth over the open stash. A reading's priced items export as CSV. Can refresh on a timer while the game runs. Needs you to sign in; see [Account](#account-and-your-session). |
| **Sales** | Your merchant-tab sale history for both games, with a notification for new sales, income per day in one currency, and CSV export. Needs you to sign in. |
| **Builds** | Import from a Path of Building code, a link (pobb.in, pastebin, pob.codes, poe.ninja, rentry, poedb, Solved Exile, `pob://`), a Path of Exile 2 `.build` planner file, or one of your own characters. The library has folders, duplicate detection and "check for update". Skill sets follow your character's level and say which gems to pick up next. Builds export to `.build` files with a report of what could not be expressed. |
| **Passive tree** | The build's tree, stage by stage, with search, keyboard control, a comparison between two stages, cluster jewels, and lists of keystones, notables, masteries and the next passives to take. |
| **Guide** | Campaign route for both games (Path of Exile 2: Acts 1 to 4 in full, the zones of Acts 5 and 6), per class, bandit choice and league-start or twink variant, with quest rewards for your class, vendor gems and recipes. It follows you through the zones, shows on the HUD only in the campaign's zones and towns, and remembers its place per character. Guides of your own add notes and objectives per area, hide or reorder the route's, filter quest rewards by kind, and pass to others as a code; the shipped route stays as it is. |
| **Session** | Time per area and per map, maps with their tier and side areas, deaths, level history, act splits, monsters remaining; kept across restarts, and copied as one line to share. Earlier sessions stay listed, each as its one line. |
| **Reference sheets** | Anoints, essences, timeless jewels, Sanctum and trial relics, eldritch altars, Betrayal rewards, vendor recipes, lab trials, bandits and more, searchable across both games. |
| **Chat commands** | `/hideout`, `/dnd`, `/kick`, anything you like, on hotkeys. `{last}` is the last player who whispered you, `{char}` your character. |
| **Stash keys** | `alt+f` searches the stash for the hovered item; Ctrl+wheel switches tabs. |
| **Wiki / PoEDB** (unbound) | Opens the hovered item's page. |

The panel closes when you click in the game (the click still reaches the game; Settings → Price
check can turn this off), when you switch to another window, or with Escape once it has the
keyboard.

Default keys stay off the WASD keys and off Alt+letter, which Path of Exile 2 players hold for
item labels while they move and cast: price check is `ctrl+d` (the key other overlays use too),
market `alt+m`, stash search `alt+f`, `/hideout` and `/dnd` on F5 and F6; everything else is
unbound. Settings → Hotkeys can put price check and inspect on the mouse's thumb buttons
(`mouse4`, `mouse5`). A config written with the older defaults (`alt+d`, `alt+q`, `alt+w`,
`alt+g`) is moved over once; keys you chose yourself are kept. On Umbriel, KDE and GNOME a
shortcut you already approved keeps the key the desktop stored, so rebind it there.

Settings → System lists every part of Sextant and whether it is working right now, with what to
do about what is not. The same goes to `~/.local/state/sextant/sextant.log`.

### Known limits

Stated here rather than discovered in play:

- Much of this was built without the game: on a machine with no Path of Exile and no login.
  Everything is tested against recorded data, and the price check, market and settings were run
  against the live trade site and poe.ninja without a session. **Anything that needs a session was
  never run for real**: stash and character reading, sales, hideout travel and whispering through
  the site, character import.
- Live search's connection was tried against the real site only as far as its refusal of a made-up
  session; what a signed-in session receives was tested against a stand-in server. It does not go
  through a proxy. Discord forwarding was not sent to a real webhook.
- The marks over the stash show the tab as it was last read. Sextant cannot see which tab is open,
  so open the one you marked; items moved since are marked where they were.
- Japanese and Chinese clients: only area changes are understood in the log. Item text must be
  English in every client.
- poe.ninja has no prices for Path of Exile 2 skill gems; the panel says so where a price
  would be.
- Timeless jewels in builds saved by current Path of Building are shown on their socket only; the
  passives they change are not computed. Blight-ravaged cluster jewels are not laid out.
- poe.ninja character pages are recognised but cannot be imported at present; the reason is shown.
- The Path of Exile 2 guide covers Acts 1 to 4. Of Acts 5 and 6, new in 1.0, it has the zones in
  the order they connect, with their levels, waypoints and bosses, but no quests; those steps are
  marked unverified.
- The guide's zone-layout pictures are not bundled. Point Settings → Widgets at a folder of your
  own to have them shown.
- Map-mod severities and build-profile suggestions are judgement calls; edit them.
- poeprices.info's address showed a domain parking page in December 2026, so its estimate is off
  by default and was turned off once in existing settings: the item text would go to whoever holds
  the domain. It can be turned on again in Settings → Price check; when the address answers with a
  web page, Sextant stops asking it until restart.

## Two games, kept apart

Sextant treats Path of Exile and Path of Exile 2 as two workspaces that share one program:

- **Its own look.** Path of Exile is gold on warm black, Path of Exile 2 crimson on
  red-black, after the games' logos. Every overlay, including trade cards and the guide, takes the active
  game's colours, so a glance says which game it is speaking for.
- **Its own panel.** The bar at the top of the panel names both games and their leagues. Each
  game keeps its own tab, price check, market results, history view and saved searches;
  switching puts one aside and brings the other back exactly as it was left. Nothing of one game
  is ever shown under the other's name. Path of Exile 2 has no Stash tab, because it has no
  stash API.
- **Its own settings page**, with its league, `Client.txt`, character and hideout.
- **Its own data**: trade history, prices, currency art, campaign route and session statistics.

The active game follows the focused game window. You can also switch from the game bar, the
tray menu, the `switch-game` hotkey action or `sextant game 1|2`; a manual switch lasts until
the other game's window takes focus.

If you play only one, choose it under Settings → General → Games. The other game then
disappears from the overlay altogether: no game bar switch, no log watching, no downloads.

## Account and your session

The stash tracker, sales, character import, private leagues, and travelling or whispering
through the trade site need an account. Everything else works signed out. Grinding Gear Games
offers OAuth sign-in only to registered applications, which Sextant is not, so these features use
your website session cookie (`POESESSID`), entered under Settings → General. That cookie is as good
as a login to the website, so Sextant treats it accordingly:

- It is stored in the system keyring (freedesktop Secret Service: GNOME Keyring, KWallet,
  KeePassXC; Windows Credential Manager on Windows). Without a keyring it is held in memory only
  and asked for again after a restart. It is never written to the configuration, cache, history,
  status list or log, and error messages are scrubbed of it before they are shown.
- It is sent only to `https://www.pathofexile.com`, redirects are not followed, and it is
  checked against the site before being kept.
- A session the site refuses is no longer sent anywhere, and you are told to sign in again. Sign
  out deletes it; to invalidate it everywhere, log out on the website.
- The Telegram bot token and the Discord webhook are kept in the keyring as well when there is
  one; otherwise they stay in the configuration file, which is readable only by you.
- The control socket accepts connections only from your own user.
- State files are written atomically with the previous version kept as `.bak`; a damaged file is
  moved aside, never overwritten.

The stash and sales are read within the site's rate limits, one tab per request. Path of Exile 2
has no stash API, so there is no stash tracker for it; sales work for both games.

## Install

Releases carry ready-made packages, all built from one binary so nothing has to be compiled:
an Arch package (`sextant-bin`, with a `PKGBUILD` that downloads the release binary), a `.deb`,
an `.rpm`, a plain tarball for any other distribution, and for Windows a zip and an installer.
[packaging/README.md](packaging/README.md) says how each is made and installed.

```sh
sudo pacman -U sextant-bin-*.pkg.tar.zst     # Arch
sudo apt install ./sextant_*_amd64.deb       # Debian, Ubuntu
sudo dnf install ./sextant-*.x86_64.rpm      # Fedora
```

## Build

```sh
cargo build --release -p sextant
install -Dm755 target/release/sextant ~/.local/bin/sextant
```

Needs a recent stable Rust, plus the usual Wayland development packages (on Debian/Ubuntu:
`libwayland-dev libxkbcommon-dev libasound2-dev libdbus-1-dev pkg-config`).

Run `sextant`. It lives in the tray; the first start opens the settings window on the System page,
which says what works on your desktop. `sextant install [--autostart]` adds it to the application
menu (and to your session's autostart); `sextant uninstall` removes both. `sextant doctor` reports
what your compositor supports and how to fix what is missing.

For Windows, see [docs/WINDOWS.md](docs/WINDOWS.md): it needs the MSVC build tools and has not
been tested on a real machine.

## Umbriel

Nothing is required beyond starting Sextant, for example from `autostart`.

- **Hotkeys** go through the GlobalShortcuts portal. The first time, Umbriel asks you to approve
  the bindings (press Enter on the dialog). After that they are yours to rebind in Umbriel's
  configuration under `[global_shortcuts."dev.sextant.Sextant"]`; entries in `[keybinds]` win
  over them.
- **Focus tracking** uses Umbriel's IPC socket, so overlays hide when the game is not focused
  and follow it across outputs.
- **Overlays** are overlay-layer surfaces with the namespaces `sextant-panel`,
  `sextant-trades`, `sextant-hud`, `sextant-grid` and `sextant-toast`, so they draw above a
  fullscreen game and can be targeted by layer rules.

`sextant umbriel-config` prints an optional snippet with shortcut overrides, layer rules and
keybind fallbacks. The settings window shows the same text under System.

## Other compositors

| Need | First choice | Fallbacks |
|---|---|---|
| Overlays | `wlr-layer-shell` | XWayland / plain toplevel through Rune (GNOME) |
| Hotkeys | GlobalShortcuts portal | reading `/dev/input` (needs the `input` group); compositor keybinds running `sextant trigger <action>` |
| Sending keys to the game | `zwp_virtual_keyboard_v1` | `/dev/uinput`; the RemoteDesktop portal (libei) on GNOME and KDE, which asks for permission once |
| Clipboard | `ext-data-control` | `wlr-data-control`; the X11 clipboard through XWayland |
| Focused window | Umbriel, Hyprland, niri, Sway IPC | `wlr-foreign-toplevel`; XWayland's active window; otherwise unknown |

Each of these reconnects by itself after a compositor restart, and its state is a row in
Settings → System.

- **When the focused window is unknown**, Sextant does not type into anything while "Only react
  while the game is focused" is on, and says so. Turn that setting off to use hotkeys anyway.
- **A portal that registers hotkeys but never delivers them** (Hyprland without `global` binds, a
  chord the desktop already uses) is noticed when the input devices can be read: after two presses
  that the portal swallowed, Sextant acts on the keys itself and tells you what to fix.
- **Hyprland, Sway and niri**: Settings → System shows the lines for your compositor's
  configuration, and on Hyprland which binds are still missing.
- **Mouse buttons** as hotkeys cannot go through a portal; they are read from the input devices.
- **A game window Sextant does not recognise** (a renamed launcher, a streaming client) can be
  described under Settings → System → Game window.

If no hotkey backend suits you, set the backend to Off in settings and bind keys in the
compositor:

```
sextant trigger price-check
sextant trigger command:hideout
```

`sextant actions` lists every action. `sextant show market|history|stash|tree|guide|session|trades`
opens the panel on a tab and `sextant game 1|2` switches game.

## Game setup

- Run the game in **windowed fullscreen**. Exclusive fullscreen generally works on Umbriel
  because overlay-layer surfaces are drawn above fullscreen windows, but windowed fullscreen is
  the safe choice everywhere.
- Item text is parsed in **English**. The log is read in English, German, French, Portuguese,
  Spanish, Russian, Thai and Korean.
- `Client.txt` is found automatically for Steam (native and Flatpak), Heroic, Lutris, Bottles and
  common Wine prefixes, also when the game is installed after Sextant was started. Set the path in
  settings if yours is elsewhere.

## Configuration

`~/.config/sextant/config.toml`, edited through the settings window or by hand. Downloaded
trade data, price indexes, passive trees and their art are cached in `~/.cache/sextant`; trade
history, saved searches, the build library, guide positions, session state, stash snapshots, sale
logs and CSV exports are in `~/.local/state/sextant`. A settings file that cannot be read is kept
beside the new one as `config.toml.bad-<time>`.

## Being a good citizen

Sextant uses the trade site's public API and, when you sign in, the website's own stash,
character and merchant pages; it obeys their rate-limit headers and keeps a margin below them. It
does not automate gameplay: every key it sends is a direct result of a key or button you pressed,
never of a timer, the log or the screen.

## Development

```
crates/sextant-core      item parsing, stat matching, trade queries and filters, map rules, builds, passive tree, reference sheets
crates/sextant-net       trade API, rate limiter, poe.ninja, poeprices.info, stash, sales, build and character import, keyring, icons, disk cache
crates/sextant-log       Client.txt discovery and tailing, trade tracker, session, levels, campaign guide
crates/sextant-platform  key injection, clipboard, focus tracking, hotkeys, Umbriel IPC (Wayland, XWayland, Windows)
crates/sextant           the app: engine thread, Rune overlays, settings, CLI
```

- `cargo test --workspace`
- `sextant preview panel --snap out.png --scene unique` renders a view with sample data.
- `scripts/e2e.sh out/` runs the real binary in a headless labwc session with a stand-in game
  window and a fake `Client.txt`, and saves screenshots.
- `sextant check item.txt` price checks item text from a file, as if it had been copied in game.

The campaign routes are generated from [exile-leveling](https://github.com/HeartofPhos/exile-leveling)
(Path of Exile 1) and [Exile UI](https://github.com/Lailloken/Exile-UI) (Path of Exile 2), both
MIT licensed. Reference sheets come from Exile UI and, under CC BY-NC-SA, the community wikis;
cluster-jewel tables and test builds from Path of Building. `NOTICE.md` has the full list. Item and currency images are downloaded from Grinding Gear Games'
CDN and poe.ninja at run time and are not part of this repository.

Sextant is released under the MIT licence; see `LICENSE`.

This is an independent project. It is not affiliated with Grinding Gear Games or with any other
overlay.
