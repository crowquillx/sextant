# Sextant

A Path of Exile 1 and 2 overlay for Linux, built for Wayland. Price checks, trade
notifications, map mod warnings, market search, chat commands, a campaign guide and session
statistics, drawn as layer-shell overlays above the game.

Written in Rust with [Rune](https://github.com/anomalyco/rune). Umbriel is the compositor it is
developed for; Hyprland, niri, Sway, labwc and other wlroots compositors are supported through
the same standard protocols, and portals are used wherever one exists.

## Screenshots

Taken from the headless end-to-end run (`scripts/e2e.sh`): the real binary with live trade-site
and poe.ninja data, and a blank terminal standing in for the game.

| | |
|---|---|
| ![Price check](docs/screenshots/price-check.png) Price check, with the guide top left | ![Inspect](docs/screenshots/inspect.png) Inspect |
| ![Trade notifications](docs/screenshots/trades.png) Trade notifications and stash highlight | ![Market](docs/screenshots/market.png) Market search |
| ![Market history, PoE 1](docs/screenshots/history-poe1.png) Market history, Path of Exile 1 | ![Market history, PoE 2](docs/screenshots/history-poe2.png) Market history, Path of Exile 2 |
| ![Stash tracker](docs/screenshots/stash-sample.png) Stash tracker (sample data) | ![Path of Exile settings](docs/screenshots/account.png) The Path of Exile settings page |

## What it does

| Feature | How |
|---|---|
| **Price check** (`alt+d`) | Copies the hovered item, suggests filters (Quick price, Exact, Broad, Crafting base), searches the official trade site, shows listings, a price histogram, and estimates from poe.ninja and poeprices.info. Whisper a seller with one click. |
| **Inspect** (`alt+q`) | Mod tiers and roll ranges, DPS and defence totals, and warnings for dangerous map / waystone mods. Links to the wiki, PoEDB and Craft of Exile. |
| **Market** (`alt+m`) | Search the trade site by name, or get bulk exchange rates, without leaving the game. Any search can be saved and run again with one click. |
| **Market history** | The History tab lists what currency, fragments, cards, uniques and more are worth on poe.ninja, with the 7-day change and a sparkline. |
| **Stash tracker** (PoE 1) | Reads your stash tabs, values them with poe.ninja, and tracks the total over time, per tab and per item. Needs you to sign in; see [Account](#account-and-your-session). |
| **Trade notifications** | Whispers in `Client.txt` become cards: invite, trade, thank, kick, "still interested?", custom quick replies. The stash cell named in the whisper is framed when the buyer arrives. History is kept and exported as CSV. Optional Telegram forwarding. |
| **Chat commands** | `/hideout`, `/dnd`, `/kick`, anything you like, on hotkeys. `{last}` is the last player who whispered you. |
| **Stash** | `alt+f` searches the stash for the hovered item; Ctrl+wheel switches tabs. |
| **Guide and session** | Campaign route for every act of both games, one zone at a time with its tasks, advancing as you enter zones; time in area, maps per hour, deaths. |
| **Wiki / PoEDB** (`alt+w`, `alt+g`) | Opens the hovered item's page. |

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
- **Its own settings page**, with its league, `Client.txt` and (for Path of Exile) account.
- **Its own data**: trade history, prices, currency art, campaign route and session statistics.

The active game follows the focused game window. You can also switch from the game bar, the
tray menu, the `switch-game` hotkey action or `sextant game 1|2`; a manual switch lasts until
the other game's window takes focus.

If you play only one, choose it under Settings → General → Games. The other game then
disappears from the overlay altogether: no game bar switch, no log watching, no downloads.

## Account and your session

Only the stash tracker needs an account. Grinding Gear Games offers OAuth sign-in only to
registered applications, which Sextant is not, so the tracker uses your website session cookie
(`POESESSID`), entered under Settings → Account. That cookie is as good as a login to the
website, so Sextant treats it accordingly:

- It is stored in the system keyring (freedesktop Secret Service: GNOME Keyring, KWallet,
  KeePassXC). Without a keyring it is held in memory only and asked for again after a restart.
  It is never written to the configuration, cache, history or log.
- It is sent only to `https://www.pathofexile.com`, redirects are not followed, and it is
  checked against the site before being kept.
- A session the site refuses is deleted. Sign out deletes it too; to invalidate it everywhere,
  log out on the website.
- The Telegram bot token is kept in the keyring as well when there is one; otherwise it stays
  in the configuration file, which is readable only by you.
- The control socket accepts connections only from your own user.

The stash is read only when you press Refresh, one tab per request, within the site's rate
limits. Path of Exile 2 has no stash API, so there is no tracker for it.

## Build

```sh
cargo build --release -p sextant
install -Dm755 target/release/sextant ~/.local/bin/sextant
```

Needs a recent stable Rust, plus the usual Wayland development packages (on Debian/Ubuntu:
`libwayland-dev libxkbcommon-dev libasound2-dev libdbus-1-dev pkg-config`).

Run `sextant`. It lives in the tray; `sextant settings` opens the settings window.
`sextant doctor` reports what your compositor supports and how to fix what is missing.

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
| Sending keys to the game | `zwp_virtual_keyboard_v1` | `/dev/uinput` |
| Clipboard | `ext-data-control` | `wlr-data-control` |
| Focused window | Umbriel, Hyprland, niri, Sway IPC | `wlr-foreign-toplevel`; otherwise the game is assumed focused |

If your compositor has no hotkey backend that suits you, set the backend to Off in settings and
bind keys in the compositor:

```
sextant trigger price-check
sextant trigger command:hideout
```

`sextant actions` lists every action. `sextant show market|history|stash` opens the panel on a
tab and `sextant game 1|2` switches game.

GNOME and KDE do not offer layer-shell (GNOME) or a virtual keyboard protocol to ordinary
clients; there Sextant falls back to `/dev/uinput` for key input. The RemoteDesktop portal
(libei) backend is not implemented yet.

## Game setup

- Run the game in **windowed fullscreen**. Exclusive fullscreen generally works on Umbriel
  because overlay-layer surfaces are drawn above fullscreen windows, but windowed fullscreen is
  the safe choice everywhere.
- The game client must be in **English**: item text and log lines are parsed in English.
- `Client.txt` is found automatically for Steam (native and Flatpak) and common Wine prefixes.
  Set the path in settings if yours is elsewhere.

## Configuration

`~/.config/sextant/config.toml`, edited through the settings window or by hand. Downloaded
trade data and price indexes are cached in `~/.cache/sextant`; trade history, saved searches and
stash value history are in `~/.local/state/sextant`.

## Being a good citizen

Sextant only uses the trade site's public API, obeys its rate-limit headers (and keeps a margin
below them), and never automates gameplay: every key it sends is a direct result of a key or
button you pressed, one action per press.

## Development

```
crates/sextant-core      item parsing, stat matching, trade queries, map mod rules
crates/sextant-net       trade API, rate limiter, poe.ninja, poeprices.info, stash, keyring, icons, disk cache
crates/sextant-log       Client.txt tailing, trade tracker, session and campaign tracking
crates/sextant-platform  Wayland: key injection, clipboard, focus tracking, hotkeys, Umbriel IPC
crates/sextant           the app: engine thread, Rune overlays, settings, CLI
```

- `cargo test --workspace`
- `sextant preview panel --snap out.png --scene unique` renders a view with sample data.
- `scripts/e2e.sh out/` runs the real binary in a headless labwc session with a stand-in game
  window and a fake `Client.txt`, and saves screenshots.
- `sextant check item.txt` price checks item text from a file, as if it had been copied in game.

The campaign routes are generated from [exile-leveling](https://github.com/HeartofPhos/exile-leveling)
(Path of Exile 1) and [Exile UI](https://github.com/Lailloken/Exile-UI) (Path of Exile 2), both
MIT licensed; see `NOTICE.md`. Item and currency images are downloaded from Grinding Gear Games'
CDN and poe.ninja at run time and are not part of this repository.

Sextant is released under the MIT licence; see `LICENSE`.

This is an independent project. It is not affiliated with Grinding Gear Games or with any other
overlay.
