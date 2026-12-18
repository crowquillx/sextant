# Sextant on Wayland

Open **Settings → System** or run `sextant doctor` to check which desktop features are available.
The same diagnostics appear in `~/.local/state/sextant/sextant.log`.

## Umbriel

Start Sextant and approve the shortcut request when it appears.

- **Hotkeys** go through the GlobalShortcuts portal. Rebind them in Umbriel's
  configuration under `[global_shortcuts."dev.sextant.Sextant"]`; entries in `[keybinds]` win
  over them.
- **Focus tracking** uses Umbriel's IPC socket, so overlays hide when the game is not focused
  and follow it across outputs.
- **Overlays** are overlay-layer surfaces with the namespaces `sextant-panel`,
  `sextant-trades`, `sextant-hud`, `sextant-grid` and `sextant-toast`, so they draw above a
  fullscreen game and can be targeted by layer rules.

`sextant umbriel-config` prints an optional snippet with shortcut overrides, layer rules and
keybind fallbacks. The settings window shows the same text under System.

## Desktop integration

| Need | First choice | Fallbacks |
|---|---|---|
| Overlays | `wlr-layer-shell` | XWayland / plain toplevel through Rune (GNOME) |
| Hotkeys | GlobalShortcuts portal | reading `/dev/input` (needs the `input` group); compositor keybinds running `sextant trigger <action>` |
| Sending keys to the game | `zwp_virtual_keyboard_v1` | `/dev/uinput`; the RemoteDesktop portal (libei) on GNOME and KDE, which asks for permission once |
| Clipboard | `ext-data-control` | `wlr-data-control`; the X11 clipboard through XWayland |
| Focused window | Umbriel, Hyprland, niri, Sway IPC | `wlr-foreign-toplevel`; XWayland's active window; otherwise unknown |
| Clicks in the game (close the panel) | reading `/dev/input` (needs the `input` group) | XInput 2 raw events, for a game under XWayland only |

Sextant reconnects after a compositor restart.

## Troubleshooting

- **When the focused window is unknown**, Sextant does not type into anything while "Only react
  while the game is focused" is on, and says so. Turn that setting off to use hotkeys anyway.
- **A portal that registers hotkeys but never delivers them** (Hyprland without `global` binds, a
  chord the desktop already uses) is noticed when the input devices can be read: after two presses
  that the portal swallowed, Sextant acts on the keys itself and tells you what to fix.
- **Hyprland, Sway and niri**: Settings → System shows the lines for your compositor's
  configuration, and on Hyprland which binds are still missing.
- **Mouse buttons** as hotkeys cannot go through a portal; they are read from the input devices.
- **Clicking the game does not close the panel** when the game is a native Wayland window (Wine's
  Wayland driver, `PROTON_ENABLE_WAYLAND=1`) and the input devices cannot be read: Wayland tells
  no other program of those clicks. Join the `input` group and log in again. A game under
  XWayland needs no permission.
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

On Umbriel, KDE and GNOME, the desktop remembers approved shortcuts. If an old binding still
fires after you change it in Sextant, update the desktop shortcut too.
