# Sextant

Sextant is an in-game overlay for **Path of Exile** and **Path of Exile 2** on Linux.
Hover over an item and press **Ctrl+D** to compare it with listings in your league.
You can also answer trade whispers, follow a build through the campaign and flag map
mods your character can't run.

[Download a release](https://github.com/crowquillx/sextant/releases/latest) ·
[Getting started](#getting-started) · [Default shortcuts](#default-shortcuts) ·
[Wayland setup](docs/WAYLAND.md) · [Known limits](#known-limits)

| PoE 1 · Price check | PoE 2 · Market history |
|:---:|:---:|
| ![Carcass Jack listings and a poe.ninja estimate](docs/screenshots/price-check.png) | ![Currency prices and seven-day trends](docs/screenshots/history-poe2.png) |

## Getting started

Download the package for your distribution and run the matching command from your
download directory.

```sh
sudo pacman -U sextant-bin-*.pkg.tar.zst  # Arch
sudo apt install ./sextant_*_amd64.deb    # Debian or Ubuntu
sudo dnf install ./sextant-*.x86_64.rpm   # Fedora
```

Other distributions can use the [Linux tarball](packaging/README.md).
Sextant is developed and tested on Wayland. The [Windows build](docs/WINDOWS.md)
is **experimental**: it is built and started on Windows in CI, but nobody has used it
with the game yet.

1. Run `sextant`. On first launch, **Settings → System** shows whether hotkeys, focus
   tracking and clipboard access work on your desktop. You can reopen settings from the tray
   or with the gear button on the panel.
2. Under **Settings → General**, choose which games you play. The overlay size, a colour-blind
   palette and a switch to turn off animations are here too. Then check your league on the
   game's own page (**Settings → Path of Exile** or **Path of Exile 2**). Sextant usually
   finds `Client.txt` automatically. Set its path there if trade whispers or zone changes
   aren't showing up.
3. Use **windowed fullscreen**. Hover over an item and press **Ctrl+D**. Click back in the
   game to close the panel. Item text in other game languages is read too (see Known limits).

If a shortcut doesn't work, run `sextant doctor` and check the [Wayland guide](docs/WAYLAND.md).
To add Sextant to your application menu and start it at login, run `sextant install --autostart`.
Omit `--autostart` for just the menu entry. `sextant uninstall` removes both.

## Default shortcuts

| Keys | Action |
|---|---|
| Ctrl+D | Price check the item under the cursor |
| Alt+V | Inspect the item under the cursor: modifier tiers, map warnings, crafting odds |
| Alt+M | Open the market |
| Alt+F | Search the stash for the hovered item |
| Ctrl+scroll | Switch stash tabs |
| F5 / F6 | Send `/hideout` or `/dnd` |
| Alt+F6 | Show or hide the HUD |
| Alt+F7 | Open settings |
| Alt+F8 | Show or hide all overlays |

Use **Settings → Hotkeys** to change bindings or assign a key to the wiki, PoEDB
or a custom chat command. In commands, `{last}` expands to the last player who
whispered you and `{char}` to your character name.

## Trading

**Price checks.** Start with a quick search, then tick the stats that matter or loosen
the bounds with Broad. Open **Why this price?** to see how Sextant calculated the estimate
and test how much each filter changes it. **Copy price note** gives you a stash listing
such as `~b/o 55 chaos`. Items with a reliable poe.ninja price, such as currency, are not searched
until you press **Search**. Checking the same item again within two minutes shows the same
listings, and **Search** gets new ones.

**Market.** Enter an item name or paste a trade URL. For bulk trades, compare the unit
price and how much stock each seller has. Save searches, share them by code or watch up
to five at once when signed in. Market history shows seven-day changes from poe.ninja.

**Prices.** poe.ninja's prices are refreshed every 15 minutes. They come through
[Sextant's price service](price-service/README.md), because poe.ninja asks desktop apps not to
call it from every player's computer. The service passes poe.ninja's lists on unchanged.
[Privacy](#privacy) says what it counts.

**Whispers.** Trade cards let you invite a buyer, start a trade and send quick replies.
When the buyer arrives, Sextant highlights the stash cell from the whisper. You can
export trades as CSV or forward notifications to Telegram or Discord. Sextant only
sends keys to the game when you press a key or click a button.

**Stash and sales.** Track merchant sales in either game. In PoE 1 you can also compare
stash snapshots, see which items gained value and export prices. Stash highlights use
the last snapshot, so open the same tab and refresh after moving items.

## Builds and levelling

Import a Path of Building code, a build link or a PoE 2 `.build` file. Compare passive
tree stages and see which gems and passives to take next. The campaign guide follows
your character from zone to zone and remembers where you left off.

Mobalytics guides work too: paste the guide's link. When the author attached a Path of
Building code, Sextant reads the build from it. Otherwise a PoE 2 guide is read from the
build files Mobalytics makes for each of its variants (Leveling, Endgame and so on), which
become the build's stages. These have no calculated numbers, and their items are hints
rather than full items. PoE 1 guides without a code can't be imported.

Use **Inspect** to check modifier tiers and roll ranges. For maps and waystones, set
rules per build and generate a stash search for maps you can run. **Tools** also has
reference sheets and a session log with map times, deaths and act splits.

With a build imported, Inspect also puts the item beside what the build wears in that slot:
weapon damage, defences, life, resistances, attributes and movement speed, with the change for
each. Rings meet both rings, and weapons meet both weapon sets. These are the items' own
numbers, not your character's: more damage per second is no gain if your skill doesn't use the
weapon. The build's weapon damage and defences are worked out from its base, as Path of
Building does, so they show once the game's modifier data has downloaded.

If you have Path of Building installed and the build came from it, Inspect also shows what the
item would do to the whole character: damage, life, effective hit pool, resistances and the rest,
slot by slot, exactly as PoB's own item tooltip works it out. Sextant runs your own copy without its
window, in a separate process with its updates, downloads and file writes switched off. The first
item takes a few seconds; PoB stops again after 10 minutes unused. Sextant finds it under Windows,
Wine, Proton, Bottles, rusty-path-of-building or the Flathub app, and uses the copy in the PoB Redux
Linux package if there is no other; set the folder on the game's settings page if it is elsewhere, or
turn it off under **Settings → Widgets → Builds**. From a terminal:
`sextant pob check build.xml item.txt`.

Inspect (**Alt+V**) also has **Craft with**. Pick a currency to see which modifiers it can add or
remove, the chance of each and what it costs. PoE 1 also covers the crafting bench, essences,
fossils, Harvest, beasts, influences and Eldritch currency; PoE 2 covers essences, alloys,
abyssal bones and omens. It only shows the odds: Sextant never uses currency for you.

**AI assistants.** `sextant mcp` lets an AI assistant such as Claude compare your character
with a better build, test upgrades in your Path of Building and price them. It can also use
Sextant's price checks, modifier tiers, crafting odds, map check, sheets and campaign guide. It
never signs in.
See [Using Sextant from an AI assistant](docs/MCP.md).

<details>
<summary>More screenshots from Sextant's sample data</summary>

| Inspect | Build | Campaign guide |
|:---:|:---:|:---:|
| ![Armour rolls and possible modifiers](docs/screenshots/modref-sample.png) | ![Ice Shot Deadeye skill gems](docs/screenshots/build-sample.png) | ![Quest steps for the Broken Bridge](docs/screenshots/guide-sample.png) |

| Stash | Sales | Session |
|:---:|:---:|:---:|
| ![Changes since the last stash snapshot](docs/screenshots/stash-sample.png) | ![PoE 2 merchant income by day](docs/screenshots/sales-sample.png) | ![Time spent mapping and in the hideout](docs/screenshots/session-sample.png) |

![Raider passive tree with suggested next passives](docs/screenshots/tree-sample.png)

</details>

## Switching games

Sextant follows the focused game window. Each game keeps its own league, log, searches,
trade history and session stats. Switch manually from the panel, the tray or with
`sextant game 1` or `sextant game 2`. The next time you focus the other game, Sextant
switches back. If you only play one, disable the other under **Settings → General → Games**.

## Account and your session

Price checks, public searches and trade cards work signed out. Live searches, private
leagues, sales, stash tracking, character import and trade-site actions such as travel
and whispering require a website session.

**Treat `POESESSID` like a password.** Sextant uses this session cookie because it
isn't registered for Grinding Gear Games OAuth. If you choose to sign in, copy it from
your browser's developer tools (the steps are in **Settings → General**) and press
**Paste from clipboard**. Sextant picks the value out of a copied cookie row or `Cookie`
header, and reads your account name from the site if you leave it empty.

- Sextant sends the cookie only to `https://www.pathofexile.com` and refuses redirects.
  It checks the session before saving it. If the site refuses it later, Sextant asks your
  account page first and only stops using it when that says you're signed out.
- Sextant shares the session with the browser you copied it from: logging out there ends it here
  too. To keep them apart, log in in a private window, copy the cookie and close the window without
  logging out.
- There is no better way to sign in for now. Grinding Gear Games isn't accepting new OAuth
  applications, and OAuth covers neither the trade site nor PoE 2 stashes.
- The cookie stays in the system keyring or, if unavailable, in memory until Sextant exits.
  Sextant excludes it from configuration, history, caches and logs.
- Signing out removes the local cookie. Log out on the website to invalidate the session.
- Telegram tokens and Discord webhooks also use the keyring. Without one, Sextant stores
  them in your user-only configuration file.

## Privacy

Sextant has no accounts of its own and no tracking. It talks directly to the sites it gets data
from, such as pathofexile.com, and they see your IP address as they would in a browser.

**The price service** gets your game and league with each price request. It counts requests, how
many copies of Sextant are open at once and how often it asks poe.ninja, as totals per day. These
totals are deleted after 25 months. The service doesn't read or store your IP address, and it
doesn't record who asked for what. [Cloudflare](https://www.cloudflare.com/privacypolicy/) runs the
servers, so it handles your IP address to answer each request.

**Anonymous usage counts are off unless you turn them on** under **Settings → General**. Once a
day, Sextant then tells the price service that one more player was here, whether that was the first
time this week or month, and how many requests it made to each site. The settings page shows the
exact text it will send. There is no ID in it, so reports can't be linked to you or to each other.
Turning it off deletes the counts on your computer. Reports already sent are part of the totals and
can't be picked out again.

[How the service counts](price-service/README.md#what-it-counts)

## Known limits

- **Signed-in features haven't been tested with a real account.** Live search was tested
  with a stand-in server. Discord forwarding hasn't been tested with a real webhook.
- The log reader supports English, German, French, Portuguese, Spanish, Russian, Thai
  and Korean. Japanese, Chinese and Turkish logs support area changes only.
- **Item text in other languages** is put into English on your computer, using the game's own
  names and modifier texts. It works for German, French, Spanish, Portuguese, Russian, Thai,
  Korean, Japanese and Traditional Chinese in both games. The first item in a language downloads
  that language's texts (7 files for PoE 1 from RePoE, 5 for PoE 2 from RePoE and Exiled Exchange
  2 on raw.githubusercontent.com). They are kept as one 1–4 MB file per language for a week. Item
  text is never sent anywhere. If a line can't be read, or a number would be lost, Sextant shows
  the lines instead of guessing. Flavour text, help text, the modifier names and tags of the
  advanced copy, and properties nothing is priced by are left out. PoE 1 property names in German,
  French, Spanish, Portuguese, Thai and Japanese come from PoE 2's texts, so some PoE 1 lines, such
  as map properties, may not be read. A few modifier texts that read the same for two different
  English modifiers are refused.
- PoE 2 has no stash API. poe.ninja doesn't provide PoE 2 skill gem prices.
- PoE 2's experience penalty follows formulas from before 1.0, so its percentages are approximate.
- The PoE 2 guide for Acts 5–6 is a first pass and has no recommended levels yet.
  To add zone layout images, choose your own folder under **Settings → Widgets**.
- Importing poe.ninja character pages is unavailable. The tree shows timeless jewel
  sockets without recalculating affected passives.
- **PoE 2 crafting odds are community data.** The weights are what players measured, as
  poe2db lists them. They ship with Sextant, so they can lag behind a game patch. Swords, axes,
  daggers, claws, flails, traps, some body armours and some shields use weights estimated from
  other items; jewels, flasks, waystones, tablets and abyssal desecration show no chances.
  Neither does a side of an item on which more than a quarter of the modifiers are unmeasured,
  such as the prefixes of wands and staves. A “≤” marks chances that leave a few out.
- **PoE 1 crafting odds use the game's own weights**, downloaded with the modifier data. How
  many modifiers a reforge gives, what a Vaal Orb does and how strongly Harvest favours a type
  are what players measured. Awakener's Orbs, the Orb of Conflict, recombinators, tainted
  currency, Harvest's resistance swaps, Tangled Fossils and Orbs of Chance aren't covered.
- Path of Building comparisons use the main skill and configuration saved with the build. On Windows
  the PoB process has a time limit but no memory limit.
- Review suggested map warnings for your build before relying on them.
- **poeprices.info is off by default.** The domain showed a parking page in December
  2026. Enabling it sends copied item text to whoever controls the domain.

## Configuration and data

| Linux path | Contents |
|---|---|
| `~/.config/sextant/config.toml` | Settings |
| `~/.cache/sextant/` | Trade data, prices, passive trees, artwork and the game's texts in other languages |
| `~/.local/state/sextant/` | Logs, history, saved searches, builds, guide progress, snapshots, CSV exports and the site's rate limits (`rate-limits.json`) |

If Sextant can't read the configuration, it keeps the original as `config.toml.bad-<time>`.

## Building from source

Use stable Rust. On Debian or Ubuntu, install `libwayland-dev`, `libxkbcommon-dev`,
`libasound2-dev`, `libdbus-1-dev` and `pkg-config`.

```sh
cargo build --release -p sextant
install -Dm755 target/release/sextant ~/.local/bin/sextant
cargo test --workspace
```

Sextant uses [Rune](https://github.com/anomalyco/rune) for its UI.
Run `sextant check item.txt` to price an item from a file, or render a sample panel with
`sextant preview panel --scene build --scale 2 --snap build.png`.

The two market screenshots above come from [the headless test](scripts/e2e.sh), which
uses a stand-in game window, a simulated log and live trade and poe.ninja data.
Run `cargo build -p sextant` followed by `scripts/e2e.sh out/` to capture a new set.

## Licence and credits

Sextant is an independent project released under the [MIT licence](LICENSE).
It is unaffiliated with Grinding Gear Games. See [third-party notices](NOTICE.md) for
campaign routes, reference sheets, Path of Building data and their licences.

One exception to the MIT licence: the bandit, labyrinth, vendor recipe and quest reward
sheets come from the Path of Exile wikis and are licensed
[CC BY-NC-SA 3.0](https://creativecommons.org/licenses/by-nc-sa/3.0/). They are compiled into
every release, so the released program can't be used commercially as it is. To build without
them, add `default-features = false` to the `sextant-core` dependency in
`crates/sextant/Cargo.toml`.
