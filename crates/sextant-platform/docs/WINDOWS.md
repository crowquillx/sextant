# sextant-platform on Windows

This crate builds for Windows (`x86_64-pc-windows-msvc`) with the same
public API the application uses on Linux. The Windows backends talk to Win32
directly through `windows-sys`.

The application itself on Windows (building, the control pipe, file ACLs,
Start Menu and autostart, overlays and DPI, and its own tester checklist) is
described in [`docs/WINDOWS.md`](../../../docs/WINDOWS.md) at the workspace
root.

**Status: experimental.** The release workflow builds the application on Windows and
starts it with `--version`, but none of the code below has been exercised against a real
desktop or the game. Everything below was written and compiled on Linux:

```sh
cargo check  -p sextant-platform --target x86_64-pc-windows-msvc --all-targets
cargo clippy -p sextant-platform --target x86_64-pc-windows-msvc --all-targets
```

Both pass with no warnings. No line of the Windows code has executed yet.
Until someone works through the [tester checklist](#tester-checklist) on a
real Windows machine, treat every Win32 behaviour listed under
[Unverified assumptions](#unverified-assumptions) as a hypothesis.

## What is implemented

| Area | Linux | Windows |
| --- | --- | --- |
| Focus tracking (`FocusWatcher`, `FocusTracker`) | compositor IPC, wlr foreign toplevel, XWayland | `FocusBackend::Win32`: WinEvent hooks plus a 100 ms poll |
| Key sending (`KeySender`, `ResilientSender`, `input::connect`) | virtual keyboard, uinput, libei | `InputBackend::SendInput` (`SendInputSender`) |
| Physical modifier state (`ModifierProbe`) | evdev, XWayland | `AsyncKeyStateProbe` (`GetAsyncKeyState`) |
| Clipboard (`Clipboard`) | wlr/ext data-control, X11 | `ClipboardProtocol::Win32` |
| Global hotkeys (`HotkeyListener`) | evdev (observe only) | `WH_KEYBOARD_LL` + `WH_MOUSE_LL` (observe, or swallow on request) |
| Keyboard layout (`Layout`) | XKB keymaps | the foreground window's `HKL` (`VkKeyScanExW` / `MapVirtualKeyExW`) |
| Doctor report (`env::Capabilities`) | Wayland globals, portals, uinput, evdev | Windows version, elevation, foreground privileges, fullscreen state |
| Umbriel IPC, Hyprland IPC, portals | yes | report `Error::Unsupported` (none of them exist on Windows) |

### Focus tracking (`src/windows/win32.rs`)

A dedicated thread runs a message loop and installs these out-of-context
WinEvent hooks. Out-of-context means no DLL is injected into any process,
including the game.

- `EVENT_SYSTEM_FOREGROUND` and `EVENT_SYSTEM_MINIMIZESTART..END`, globally.
- `EVENT_OBJECT_LOCATIONCHANGE..NAMECHANGE` for moves, resizes and title
  changes. This hook covers only the foreground window's thread and is
  re-installed whenever the foreground changes.

Callbacks only mark the state dirty. The loop then re-reads
`GetForegroundWindow` and does not trust the event's window handle. A 100 ms
poll is the safety net, and `IsHungAppWindow` ghost windows are skipped.
electron-overlay-window, used by Awakened PoE Trade and Exiled Exchange 2,
works the same way: `src/lib/windows.c`, `foreground_timer_proc` with an
83 ms timer.

Each `WindowInfo` carries:

- **`app_id`**: the executable's file name (`QueryFullProcessImageNameW`).
  When the executable cannot be read, it is the window class. A
  `POEWindowClass` window whose executable name the built-in rules do not
  know also reports the class (`win32_logic::app_id`), so a renamed client
  is still recognised.
- **`title`**, `pid`, and **`id`** (the `HWND` in hex).
- **`geometry`**: the **client area** in screen coordinates
  (`GetClientRect` + `ClientToScreen`). This is the game's picture without
  the title bar and borders. electron-overlay-window reports the same thing
  (`get_content_bounds`). If the client area cannot be read, the frame is
  used instead.
- **`output`**, **`output_geometry`** and **`dpi`**: the monitor's
  `szDevice` (`\\.\DISPLAY1`), `rcMonitor`, and
  `GetDpiForMonitor(MDT_EFFECTIVE_DPI)`.
- **`fullscreen`**: true when the frame covers the monitor. The frame is
  `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`, else
  `GetWindowRect`. Borderless and exclusive fullscreen are not told apart
  here; the doctor report does that.

The thread is made per-monitor DPI aware (v2) with
`SetThreadDpiAwarenessContext`, so **all coordinates are physical pixels**.
On Linux the same fields are in logical (compositor) units. `WindowInfo.dpi`
gives the factor (96 = 100 %). On Windows older than 10 1703 that call
fails, and the backend reports `Degraded` with the reason.

### Game recognition (`is_game_window`)

On Windows these rules apply, besides the shared ones:

- The window class `POEWindowClass`, which both games register. The title
  "Path of Exile 2" identifies the second game.
- Executables named `PathOfExile*.exe`.

The generic Linux rule "any `*.exe` class titled *Path of Exile*" (Wine,
Proton) is **off** on Windows. Otherwise an Explorer window showing the
install folder (`explorer.exe`, title "Path of Exile") would count as the
game.

Sources:

- **Exile UI** (`modules/_functions.ahk`, `CheckClient`): uses
  `ahk_class POEWindowClass` for both games, and recognises PoE 2 by "2"
  in the title or path.
- **Sidekick** (`src/Sidekick.Common.Platform/Windows/Processes/WindowsProcessProvider.cs`):
  lists the process names `PathOfExile`, `PathOfExile_x64`,
  `PathOfExile_KG`, `PathOfExile_x64_KG`, `PathOfExileSteam` and
  `PathOfExile_x64Steam`, and accepts any name starting with
  "PathOfExile".
- **Awakened PoE Trade / Exiled Exchange 2**: attach by exact title,
  "Path of Exile" and "Path of Exile 2" respectively
  (`renderer/src/web/Config.ts`, `windowTitle`).
- **MouseTracks** (`AppList.txt`): PoE 2 runs as
  `PathOfExile_x64Steam.exe` / `PathOfExileSteam.exe` with the title
  "Path of Exile 2". So **the executable does not tell the games apart**;
  the title does.

### Key sending (`src/input/send_input.rs`)

**How keys are sent.** Keys go through `SendInput` by scan code
(`KEYEVENTF_SCANCODE`, plus `KEYEVENTF_EXTENDEDKEY` for `E0` keys). Games
read keys by physical key, and Windows derives the virtual key from the scan
code with the receiving thread's layout. Pause and keys without a scan code
fall back to the virtual key.

**Finding the right key.** Before every operation, the sender looks up the
key for a character in the **foreground window's** layout
(`GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow()))`), so
a layout switched with Win+Space is followed. If the layout has no such key
(`ctrl+c` on a Cyrillic-only layout), the US key position is used.

**Typing text.**

- Characters a key produces with at most Shift are typed as keys.
- Anything else goes out as `KEYEVENTF_UNICODE` packets (`VK_PACKET`, which
  arrives as `WM_CHAR`), one UTF-16 unit at a time, down then up.
- Control characters other than newline and tab are `Error::Unmappable`.
- A chord whose key needs AltGr is `Error::Unmappable`.
- The whole text is planned before anything is typed, so an impossible
  character means nothing is sent.

**Modifiers.** Windows keeps one key state per input desktop, so a modifier
the user physically holds stays down for the game:

- `can_release_foreign_modifiers()` is `false`.
- `release_modifiers` / `tap_clean` first release Sextant's own presses.
- They then **wait** (bounded, default 750 ms) until `GetAsyncKeyState`
  shows that the user let go.
- If the user still holds them, the result is `Error::Timeout`, not a chord
  with a stray modifier.

This is the same contract as the uinput and libei senders on Linux.

**Privileges (UIPI).** `SendInput` into a higher-integrity window (a game
started as administrator) is dropped silently, and Microsoft documents that
neither the return value nor `GetLastError` reports this. So every
operation first checks the foreground window and fails with
`Error::PermissionDenied`, which carries the remedy. `state()` then reports
`Unavailable`. The check posts a registered message and looks for
`ERROR_ACCESS_DENIED`, as electron-overlay-window's `has_uipi_access` does.

**Secure desktop.** When `SendInput` fails with `ERROR_ACCESS_DENIED`
(UAC prompt, lock screen), the result is `Error::PermissionDenied`.

**Marking our own input.** Every injected event carries
`win32::INJECTED_MARK` in `dwExtraInfo`, so Sextant's own hotkey hook
ignores it.

### Clipboard (`src/clipboard/win32.rs`)

- **Opening.** `OpenClipboard` is retried for up to 500 ms while another
  program holds the clipboard open.
- **Reading.** Sextant reads `CF_UNICODETEXT` and turns CR LF into LF.
  Other formats are reported as `ClipboardContent::NonText`; an empty
  clipboard as `ClipboardContent::Empty`.
- **Writing.** Sextant writes `CF_UNICODETEXT`, turning LF into CR LF. It
  adds three registered formats that tell Windows to keep its transient
  writes away from clipboard history (Win+V), cloud sync and clipboard
  monitors:
  - `ExcludeClipboardContentFromMonitorProcessing`
  - `CanIncludeInClipboardHistory` = 0
  - `CanUploadToCloudClipboard` = 0

  Source: Microsoft's "Clipboard Formats" page, section "Cloud Clipboard
  and Clipboard History Formats".
- **Noticing changes.** A message-only window registered with
  `AddClipboardFormatListener` wakes the loop on `WM_CLIPBOARDUPDATE`. The
  loop compares `GetClipboardSequenceNumber` with the last number it read,
  so a missed message only costs latency, never a change.
  - If the listener cannot be registered, the state is `Degraded` and
    changes are found by polling every 250 ms.
  - If a reader keeps the clipboard busy past `READ_TIMEOUT`, the content
    is published as `NonText`, the same as a silent selection owner on
    Linux.
- **`with_restored`.** Works as on Linux: the previous text is put back
  afterwards.

### Global hotkeys (`src/hotkeys_win32.rs`)

**Why not `RegisterHotKey`.** `RegisterHotKey` has no mouse buttons and no
wheel, reports no release, always swallows the key, and fails for chords
another program has registered. The listener instead uses `WH_KEYBOARD_LL`
and `WH_MOUSE_LL` on its own thread with a message loop. It feeds the
**same `ChordMatcher`** as Linux, so matching is identical:

- **Exact modifiers.** `ctrl+d` does not fire with Shift held.
- **Wheel bindings** (`Binding::Wheel`). `WM_MOUSEWHEEL` deltas add up in
  steps of 120, so high-resolution wheels work.
- **Mouse buttons.** Left, right and middle map to `BTN_LEFT`,
  `BTN_RIGHT` and `BTN_MIDDLE`. `XBUTTON1` and `XBUTTON2` map to
  `BTN_SIDE` and `BTN_EXTRA` (`mouse4`, `mouse5`).
- **Key codes.** A key is identified by its scan code plus
  `LLKHF_EXTENDED`, translated to its evdev code (`vk::hook_key_evdev`).
  Special cases:
  - Pause and Num Lock are told apart by virtual key.
  - The "fake Shift" that Windows wraps around navigation keys while Num
    Lock is on (`E0 2A`) is ignored.
  - AltGr's synthesized Left Ctrl (scan code `0x21D`) is ignored, so AltGr
    counts as Alt, as Right Alt does under evdev.
- **Layout.** Chords are resolved through the foreground window's layout
  and re-resolved when the user switches layouts. If a chord cannot be
  typed on the new layout, the old keys are kept and the state says so.
- **Auto-repeat.** A key that is already down is a repeat; it never
  re-fires.
- **Own input.** Sextant's own injected events are skipped. Input injected
  by other tools (AutoHotkey remaps, for example) is deliberately treated
  as real.

**Swallowing (`HotkeyOptions { swallow: true }`).** Use
`HotkeyListener::spawn_with_options`. The hook then drops:

- a hotkey's press, its auto-repeats and its release;
- wheel movement that a binding matches.

If a swallowed key was pressed with Alt or Win held, the listener sends the
unassigned key `vkE8`. Without it, releasing Alt or Win alone would open
the window menu or the Start menu. AutoHotkey's `#MenuMaskKey` does the
same, with the same default. The default is `swallow: false`, which only
observes, like Linux. On Linux, `spawn_with_options` with `swallow: true`
is refused with `Error::Unsupported`.

**Watchdog.** Every 250 ms, on the hook thread:

- **Privileges.** If the foreground window is UIPI-blocked, `state()` is
  `Degraded`, with the elevation remedy: the hooks are not called for that
  window.
- **Resync.** If nothing reached the hooks for 250 ms, or the foreground is
  blocked, modifier state is re-synced from `GetAsyncKeyState`. Hotkeys
  whose key is no longer down get their `Released` event, so a release
  missed while an elevated window had focus does not leave a stuck hotkey.
- **Silent hook removal.** Windows removes a low-level hook without notice
  when it exceeds `LowLevelHooksTimeout`. If `GetLastInputInfo` shows input
  more than 1.5 s newer than the last event the hooks saw, the hooks are
  reinstalled. `state()` stays `Degraded` for 60 s afterwards, with the
  count.

**Other entry points.**

- `input_access()` is always `Granted { readable: 2, denied: 0 }` (the two
  hooks).
- `can_read_input_devices()` is `true`.
- `device_count()` and `open_devices()` count hooks: 2, or 0 once the
  thread has ended.

### Doctor report (`src/env_win32.rs`, `src/env_win32_eval.rs`)

`Capabilities::detect()` reports:

- the Windows version, from the registry (`ProductName`, `DisplayVersion`,
  `CurrentBuildNumber`, `UBR`). Build 22000 and later is called Windows 11,
  because `ProductName` still says Windows 10 there;
- whether Sextant is elevated (`TokenElevation`);
- `SHQueryUserNotificationState`, where `QUNS_RUNNING_D3D_FULL_SCREEN` means
  an exclusive-fullscreen application is running;
- whether the foreground window is UIPI-blocked.

These give the verdicts for overlay surfaces, synthetic input, global
hotkeys, focus tracking, clipboard and privileges. The verdict logic is
plain code and is unit tested on Linux as well.

## Tester checklist

Do these in order on a real Windows 10 or 11 machine with the MSVC
toolchain. Each step names what to look for, and what to report if it
differs.

1. **Build and unit tests.**
   `cargo test -p sextant-platform` should pass.
   - The Windows-only tests need an interactive desktop session (not a
     service or SSH session without a desktop):
     `win32::tests`, `windows::win32::tests::*`,
     `clipboard::win32::tests::*`, `hotkeys_win32::tests::hooks_install_and_stop`,
     `input::send_input::tests::nothing_held_means_no_wait`,
     `layout_win32::tests::foreground_layout_finds_letters` and
     `env::tests::detects_the_running_system`.
   - The clipboard test leaves the clipboard as it found it.
2. **Doctor.** Run `cargo run -p sextant-platform --example probe -- env`.
   Expect "Compositor: Windows", the right Windows version and build, and
   every line `ok`.
3. **Status.** Run `... --example probe -- status`.
   - Expect focus "Win32 WinEvents: working", the clipboard working, and
     keys "SendInput: working".
   - The hotkeys line shows 2 "devices", which are the two hooks.
4. **Focus tracking, windowed.** Start Path of Exile in **windowed** mode,
   then run `... --example probe -- focus 30` and click between the game
   and other windows.
   - Every switch should print within about 100 ms.
   - The game's line should show the app id (`PathOfExile_x64Steam.exe` or
     similar) and `Poe1` or `Poe2`.
   - `geometry` should equal the game's picture without the title bar.
     Compare with a screenshot tool that shows pixel coordinates.
   - Moving and resizing the window should update the geometry.
5. **Focus, borderless and DPI.** Switch the game to "Windowed Fullscreen".
   - Expect `fullscreen=true` and `geometry` equal to the monitor rectangle.
   - Repeat on a monitor scaled to 125 % or 150 %. Geometry must be in
     **physical** pixels, and `dpi` must be 120 or 144.
   - With two monitors, move the game between them: `output` should
     change.
6. **Exclusive fullscreen** (if the game still offers it). Expect `probe env`
   to show "overlay surfaces: degraded". Note whether the focus events
   still arrive.
7. **PoE 2 recognition.** With Path of Exile 2 running (Steam and
   standalone if possible), the focus line must say `Poe2`. Also check that
   an Explorer window opened on the game's install folder is **not**
   recognised as the game.
8. **Clipboard.**
   - `probe clip-get`: shows text you copied.
   - `probe clip-set "a\nb"` (literal newline), then paste into Notepad:
     two lines.
   - `probe clip-wait 10000`: copy something in another app and it should
     print immediately.
   - `probe clip-restore x`: the previous text comes back.
   - Press Win+V afterwards: **none** of Sextant's writes should appear in
     clipboard history.
9. **Key sending.**
   - Focus Notepad. `probe type "Hello, wörld €"` must type exactly that on
     a US layout and on a German (or other non-US) layout. Switch the
     layout with Win+Space between runs.
   - `probe tap ctrl+a`, `probe tap enter` and `probe clean alt ctrl+c`:
     run the last one while holding Alt, and let go within 0.75 s. Expect
     Ctrl+C without Alt. Holding Alt longer must give a timeout error, not a
     Ctrl+Alt+C.
10. **Keys in the game.** Focus PoE's chat (Enter), then
    `probe type "/hideout"` and `probe tap enter`. Report whether the game
    accepts scan-code keys, and whether characters typed as Unicode
    packets (try `é` on a US layout) arrive in the chat box.
11. **Hotkeys.** Run `probe hotkeys 30`.
    - Alt+D must print a press and a release. Ctrl+wheel must print one
      event per detent. Try a high-resolution wheel or touchpad too.
    - Mouse4 and mouse5 bindings print when changed in the probe source
      (`Binding::Key("mouse4".parse()?)`).
    - Holding D must not fire repeatedly.
    - Bind `alt+q` on an AZERTY layout: it must fire on the key labelled Q.
    - With AltGr held, `alt+x` must fire and `ctrl+alt+x` must not.
12. **Swallowing.** In a test program, call
    `HotkeyListener::spawn_with_options(.., HotkeyOptions { swallow: true })`
    with `alt+d` and `super+z`.
    - Notepad must not receive the `d`.
    - Releasing Alt must not focus Notepad's menu bar.
    - Releasing Win after Win+Z must not open the Start menu.
13. **Elevation.** Start the game (or Notepad) **as administrator**, with
    Sextant not elevated. Expect:
    - `probe env`: synthetic input MISSING, with the remedy;
    - `probe type x`: `PermissionDenied`, and no keys typed;
    - hotkeys: no events while that window is focused, and the state
      reports `Degraded`;
    - after switching back to a normal window, no stuck modifiers or
      hotkeys.

    Then start Sextant elevated too: everything must work again.
14. **Hook timeout recovery.** Optional. Set
    `HKCU\Control Panel\Desktop\LowLevelHooksTimeout` to a small value
    (e.g. 1), log off and on, and stress the CPU. Check whether hotkeys
    recover by themselves and whether the state mentions the reinstall.
    Restore the value afterwards.
15. **Secure desktop.** Trigger a UAC prompt and run `probe type x`: expect
    `PermissionDenied` (not a crash and not a hang).

## Known limits

- **Exclusive fullscreen.**
  - No ordinary window can be drawn above an exclusive-fullscreen Direct3D
    application. The overlay needs the game in "Windowed Fullscreen" or
    windowed mode. The doctor reports exclusive fullscreen when Windows
    says so (`QUNS_RUNNING_D3D_FULL_SCREEN`).
  - Focus tracking also cannot tell exclusive from borderless by geometry:
    both set `fullscreen`.
- **Elevated game.** A game running as administrator, while Sextant is
  not, blocks Sextant's keys (UIPI) and hides its input from Sextant's
  hooks. Both are reported with the remedy: start the game without
  administrator rights (check the compatibility settings of the game and
  its launcher), or run Sextant elevated too.
- **Secure desktop.** On the UAC prompt, the lock screen and
  Ctrl+Alt+Del, no synthetic input is possible. Hooks see nothing there
  either.
- **AltGr chords** cannot be *sent* (`Error::Unmappable`). Characters that
  need AltGr are *typed* through Unicode packets instead.
- **Horizontal wheel** is not bindable (as on Linux).
- **Umbriel and Hyprland IPC, and the desktop portals** do not exist.
  Their functions return `Error::Unsupported`, and
  `UmbrielClient::detect()` returns `None`.

### Anti-cheat stance

- **What Sextant does.** It uses only documented, user-mode Win32 APIs that
  every desktop automation and accessibility tool uses:
  - out-of-context WinEvent hooks;
  - low-level keyboard and mouse hooks;
  - `SendInput`;
  - the clipboard.
- **What it does not do.** It does not:
  - inject a DLL into the game;
  - open the game's process for anything other than
    `QueryFullProcessImageNameW` with
    `PROCESS_QUERY_LIMITED_INFORMATION`;
  - read or write the game's memory;
  - read the game's network traffic.

  This is the same footprint as Awakened PoE Trade, Exiled Exchange 2,
  Sidekick and Exile UI (AutoHotkey).
- **What it cannot promise.** This crate cannot make any guarantee about
  how Grinding Gear Games' rules treat a given feature. Their published
  guidance on macros, as commonly cited by these trade tools, allows **one
  server action per key press**. Features built on this crate should keep
  to that, and the current wording should be checked before release. It
  was not verified for this document.

## Unverified assumptions

Each of these was chosen from documentation or other tools' source and
could not be executed here. The tester checklist covers them.

1. **Low-level hooks and UIPI.** A non-elevated process's
   `WH_KEYBOARD_LL` and `WH_MOUSE_LL` callbacks are not called while a
   higher-integrity window is in the foreground. The listener's
   "elevated" state relies on this. (Checklist 13.)
2. **`GetAsyncKeyState`** reflects the physical keyboard even while an
   elevated window is focused. Keys swallowed by a low-level hook do not
   change the async key state, which is why swallowed keys are excluded
   from the resync. (13, 12.)
3. **`GetLastInputInfo`** is session-wide and counts input that went to
   elevated windows and the secure desktop. A false positive only causes a
   harmless hook reinstall. (14.)
4. **UIPI probe.** `PostMessageW` of a registered message to a
   higher-integrity window fails with `ERROR_ACCESS_DENIED`
   (electron-overlay-window `has_uipi_access`). (13.)
5. **`KEYEVENTF_SCANCODE`** input gets its virtual key from the
   **receiving** thread's layout, so scan codes from the foreground
   window's layout arrive as the intended characters. (9.)
6. **Unicode packets in Path of Exile.** PoE accepts
   `KEYEVENTF_UNICODE` / `VK_PACKET` (`WM_CHAR`) in its chat box. Plain
   characters avoid this path; only characters the layout lacks use it.
   (10.)
7. **Scan-code mapping.** `MapVirtualKeyExW(MAPVK_VK_TO_VSC_EX)` returns
   `E0`-prefixed scan codes for extended keys, and
   `MAPVK_VSC_TO_VK_EX` accepts them (Windows Vista and later). (9, 11.)
8. **`VkKeyScanExW` shift state.** Bit 1 is Shift, 2 is Ctrl and 4 is Alt;
   anything above means the character cannot be typed by sending keys.
   (9.)
9. **Hook reports.** Pause arrives as scan `0x45` not extended, and Num
   Lock as scan `0x45` extended. The "fake Shift" is `E0 2A` / `E0 36`.
   AltGr's synthesized Left Ctrl reports scan code `0x21D`, as AutoHotkey's
   source treats it. (11.)
10. **Menu mask.** Sending the unassigned `vkE8`, posted to the hook
    thread and sent right after the hook returns, is enough to stop Alt
    and Win from acting alone (AutoHotkey `#MenuMaskKey`). (12.)
11. **Hook module handle.** `GetModuleHandleW(NULL)` is an acceptable
    `hMod` for global low-level hooks from an executable. (1, 11.)
12. **Clipboard messages.** `WM_CLIPBOARDUPDATE` is delivered to a
    message-only (`HWND_MESSAGE`) window. If not, the sequence-number poll
    still catches every change within 250 ms. (8.)
13. **Clipboard sequence number.** `GetClipboardSequenceNumber`, read while
    Sextant still holds the clipboard open after `SetClipboardData`, is
    the number of the final content. If Windows increments it only at
    `CloseClipboard`, Sextant reads its own write back once, which is
    harmless. (8.)
14. **History and cloud exclusion.** The exclusion formats take effect
    with an empty `ExcludeClipboardContentFromMonitorProcessing` and a
    `DWORD` 0 for the other two. (8, Win+V.)
15. **DPI.** With the thread at `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`,
    `GetClientRect`, `ClientToScreen`, `GetWindowRect` and `rcMonitor` give
    physical pixels for other processes' windows.
    `DWMWA_EXTENDED_FRAME_BOUNDS` is physical in any case. (5.)
16. **Client area.** The client area is the right geometry for the
    overlay, as in electron-overlay-window. The frame is only used for
    fullscreen detection. (4, 5.)
17. **Window class.** `POEWindowClass` is the class of both games' main
    windows (Exile UI), and the title "Path of Exile 2" is exact. (7.)
18. **Location events.** `EVENT_OBJECT_LOCATIONCHANGE` from the foreground
    thread covers moves and resizes. Where a game does not raise it, the
    100 ms poll does. (4.)
19. **Exclusive fullscreen detection.** `SHQueryUserNotificationState`
    returns `QUNS_RUNNING_D3D_FULL_SCREEN` while an exclusive-fullscreen D3D
    application runs. (6.)
20. **Windows version.** The registry values `ProductName`,
    `DisplayVersion`, `CurrentBuildNumber` and `UBR` exist and are
    readable without elevation. (2.)
21. **Message queue.** `PostThreadMessageW(WM_QUIT)` reaches the hook and
    focus threads. The hook thread creates its queue (`PeekMessageW`)
    before reporting ready. Both also check a stop flag at least every
    250 ms, so a lost `WM_QUIT` only delays shutdown. The clipboard thread
    is stopped through its command channel and an event. (1.)
22. **`SendInput` and the secure desktop.** `SendInput` fails with
    `ERROR_ACCESS_DENIED` while the secure desktop is shown, and does not
    silently succeed. (15.)

## Public API differences between Linux and Windows

The application (`crates/sextant`) uses none of the items that exist on
only one system. A compile-only mirror of every call it makes into this
crate type-checks for both targets.

Exist on **both**, with Windows-specific behaviour as described above:
every item the application uses, plus `Layout::{us, find_char, find_key,
find_key_or_us_position}` and `KeyPosition::evdev`.

**Linux only:**

- `pub mod x11` (the whole module).
- `input::{LibeiSender, UinputSender, VirtualKeyboard, UINPUT_HINT,
  seat_keymap, EvdevProbe, X11Probe}` and the root re-export
  `LibeiSender`.
- `env::{classify_compositor, WaylandGlobals, wayland_globals,
  uinput_access}`. `env::Facts` has the Linux fields `globals`,
  `portal_global_shortcuts`, `uinput`, `evdev_readable`, `input_access`,
  `xwayland`, `portal_remote_desktop` and `umbriel_socket`.
- `layout::ModMasks`, plus these `Layout` methods:
  - `from_keymap_string(&str) -> Result<Layout>`
  - `named(&str, &str) -> Result<Layout>`
  - `for_text(&[char]) -> Result<Layout>`
  - `keymap_text(&self) -> &str`
  - `masks(&self) -> ModMasks`
  - `find_keysym_name(&self, &str) -> Option<KeyPosition>`
  - `is_complete(&self) -> bool`
  - `modifier_keycodes(&self, Modifiers) -> Vec<u32>`
- `layout::KeyPosition { keycode: u32, group: u32, level_mods: u32 }`
  (XKB fields).
- `umbriel::Subscription::try_clone_stream(&self) -> Result<UnixStream>`
  (Unix only).
- `impl From<rustix::io::Errno> for Error`.

**Windows only:**

- `input::SendInputSender`, also re-exported at the root:
  - `SendInputSender::connect() -> Result<SendInputSender>`
  - `SendInputSender::modifier_probe_name(&self) -> Option<&'static str>`
- `input::AsyncKeyStateProbe` (`ModifierProbe`, unit struct, `Default`).
- `Layout` methods:
  - `Layout::foreground() -> Result<Layout>`
  - `Layout::is_us_fallback(&self) -> bool`
  - `Layout::language_id(&self) -> Option<u16>`
- `KeyPosition { vk: u16, scancode: u16, shift: bool, ctrl: bool, alt: bool }`,
  plus `KeyPosition::needs_more_than_shift(&self) -> bool`.
- `env::Facts { compositor, windows_version: Option<String>, elevated:
  Option<bool>, notification_state: Option<i32>, foreground_blocked:
  Option<bool> }`.

**Same signature, different behaviour:**

- `input::LibeiOptions`: same fields, inert on Windows.
- `input::connect_with_libei(&LibeiOptions)`: equals `connect()` on
  Windows.
- `env::{global_shortcuts_portal, remote_desktop_portal}`: always
  `Err(Unsupported)` on Windows.
- `keybinds::{hyprland_binds, hyprland_global_shortcuts,
  hyprland_missing_binds}`: `Err(Unsupported)`.
- `UmbrielClient::detect()`: `None`. Other `UmbrielClient` requests:
  `Err(Unsupported)`.
- `FocusWatcher::spawn_umbriel`: `Err(Unsupported)`.
- `input::connect_with(backend)` accepts only `InputBackend::SendInput` on
  Windows, and refuses `SendInput` on Linux.
- `Clipboard::connect_with(Option<ClipboardProtocol>)`: on Windows, `None`
  or `Some(ClipboardProtocol::Win32)`; every other protocol is
  `Err(Unsupported)`. Linux refuses `Win32`.
- `HotkeyListener::spawn_with_options` with `swallow: true` is
  `Err(Unsupported)` on Linux.
- `hotkeys::INPUT_GROUP_HINT`: different text.
- `input_access()`: always granted on Windows.
- `WindowInfo` geometry: in physical pixels on Windows.

**Added on both systems** (additive changes made for the port):

- `WindowInfo::dpi: Option<u32>`, which is `None` on Linux backends.
- Enum variants: `FocusBackend::Win32`, `InputBackend::SendInput`,
  `ClipboardProtocol::Win32` and `Compositor::Windows`.
- `hotkeys::HotkeyOptions { swallow: bool }` (also at the root) and
  `HotkeyListener::spawn_with_options`.
- `HotkeyListener::set_swallowing(&self, on: bool)` and
  `HotkeyListener::swallow_switch() -> SwallowSwitch` (a cloneable, `Sync`
  handle with the same `set_swallowing`, also at the root): pause or resume
  swallowing for a listener spawned with `swallow: true`, so the application
  keeps hotkeys from the game only while the game has focus. A key whose
  press was swallowed keeps its repeats and release swallowed. On Linux it
  does nothing (the evdev listener never swallows).
- Key-code methods: `NamedKey::windows_vk`, `NamedKey::windows_scancode`
  and `MouseButton::windows_vk`.

The variants make **exhaustive** `match`es on these enums outside this
crate need an extra arm. The application's matches have `_` arms or do not
match on them.
