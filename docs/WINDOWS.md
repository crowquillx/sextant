# Sextant on Windows

Sextant was written for Linux first. This page covers the **application** (`crates/sextant`) on
Windows: how to build it, what it does there, what it cannot do, every assumption nobody has
checked on a real Windows machine yet, and a checklist for the first tester. The platform layer
(focus tracking, key sending, clipboard, hotkey hooks, the doctor report) has its own page:
[`crates/sextant-platform/docs/WINDOWS.md`](../crates/sextant-platform/docs/WINDOWS.md).

**Status: experimental. Built and started (`sextant.exe --version`) on Windows in CI, never
used with the game.** See [How this was checked](#how-this-was-checked). Until
someone works through the [tester checklist](#tester-checklist), treat everything under
[Unverified assumptions](#unverified-assumptions) as a hypothesis.

## Building

You need, on Windows 10 (1703 or later) or 11, x64:

1. **Rust** with the MSVC toolchain: `rustup default stable-x86_64-pc-windows-msvc`.
2. **Visual Studio Build Tools** (2019 or later) with the workload "Desktop development with
   C++" (the MSVC compiler, `link.exe` and a Windows SDK). Several dependencies compile C or
   assembly: `blake3` and `psm` (through Rune), `ring` and `aws-lc-sys` (through rustls).
3. **NASM** on `PATH`, for `aws-lc-sys` (<https://www.nasm.us/>), unless you set
   `AWS_LC_SYS_PREBUILT_NASM=1` to use the objects the crate ships. **CMake** is not needed for
   the default `aws-lc-sys` build on MSVC; if its build script asks for it, install CMake too.

Then, from a "Developer PowerShell for VS" (or any shell where `cl.exe` is found):

```powershell
cargo build --release -p sextant
cargo test -p sextant
.\target\release\sextant.exe install --autostart   # Start Menu shortcut + start at sign-in
.\target\release\sextant.exe                       # start it
```

The program icon is drawn in code and embedded by `crates/sextant/build.rs` (see
`src/winres.rs`): it writes a compiled resource file and passes it to `link.exe`. No resource
compiler, no image files. With the GNU toolchain (`x86_64-pc-windows-gnu`) the build prints a
warning and the executable keeps the default icon.

Sextant is a GUI program that also has a command line (`sextant doctor`, `sextant trigger …`).
It is built as a console program. Started from the Start Menu or at sign-in, Windows gives it a
console window of its own; Sextant closes that window at once (`FreeConsole` when it is the
console's only process), so it only flashes. Started from a terminal, it keeps the terminal.

## Where things are

| What | Linux | Windows |
| --- | --- | --- |
| Settings (`config.toml`) | `$XDG_CONFIG_HOME/sextant` | `%APPDATA%\Sextant` (roams with the profile) |
| Downloads, price indexes, icons | `$XDG_CACHE_HOME/sextant` | `%LOCALAPPDATA%\Sextant\cache` |
| Trade history, progress, tokens | `$XDG_STATE_HOME/sextant` | `%LOCALAPPDATA%\Sextant\state` |
| Secrets (POESESSID, bot token) | Secret Service | Windows Credential Manager (`dev.sextant.Sextant/<name>`) |
| Control channel | `$XDG_RUNTIME_DIR/sextant.sock` | named pipe `\\.\pipe\sextant-<your SID>` |
| Menu entry | `~/.local/share/applications/dev.sextant.Sextant.desktop` | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Sextant.lnk` |
| Autostart | `~/.config/autostart/dev.sextant.Sextant.desktop` | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, value `Sextant` |

If `APPDATA`, `LOCALAPPDATA` or `USERPROFILE` is missing or not an absolute path, the shell's
known folders (`SHGetKnownFolderPath`) answer instead (`src/os.rs`, `windows_dirs`).

## What the application does on Windows

### Control pipe (`src/ipc.rs`)

`sextant trigger <action>`, `sextant settings`, `sextant check` and the single-instance check
talk to the running Sextant over a named pipe. It carries commands that type into the game, so
it is locked down at least as tightly as the Linux socket (mode 0600 plus a `SO_PEERCRED` uid
check):

- **Name**: `\\.\pipe\sextant-<SID>`, where the SID is the user's (`S-1-5-21-…`). Two people
  signed in to one PC each get their own pipe and their own Sextant.
- **DACL**: `O:<SID>D:P(D;;GA;;;NU)(A;;GA;;;<SID>)S:(ML;;NW;;;ME)`.
  - Protected (`P`): nothing is inherited.
  - The only allow entry is the user's own SID. The default pipe DACL would also let Everyone
    and Anonymous read; here nobody else is named, so nobody else can open it.
  - Network logons are denied outright (`NU`).
  - A medium mandatory label with no-write-up: a sandboxed low-integrity process of the same
    user (a browser renderer, for example) cannot write to it. If Windows refuses the label,
    the pipe is created with the DACL alone.
- **`PIPE_REJECT_REMOTE_CLIENTS`**: no connections from other machines.
- **`FILE_FLAG_FIRST_PIPE_INSTANCE`** and **one instance** (`nMaxInstances = 1`): if the name
  exists, creating it fails, which is the "already running" check. Nobody, not even the same
  user, can add a second instance beside Sextant's to intercept clients.
- **Peer check, server side**: after reading the client's line, before acting on it, the client
  process's user (`GetNamedPipeClientProcessId` → `OpenProcess` → `OpenProcessToken` →
  `TokenUser`) must equal Sextant's own (`EqualSid`). If the client process cannot be opened
  (it runs elevated and Sextant does not), Sextant impersonates the client at identification
  level (`ImpersonateNamedPipeClient`, read its thread token, `RevertToSelf`; a failed revert
  aborts the process). A refused peer is counted in Settings → System → Status.
- **Peer check, client side**: before sending anything, the client checks that the pipe's
  server process runs as the same user (`GetNamedPipeServerProcessId`), or, if that process
  cannot be opened, that the pipe object is owned by the user. It connects with
  `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`, so a program squatting on the name could
  at most learn who connected, never act as them.
- **Timeouts**: every read, write and wait has a 3-second limit (overlapped I/O), the same as the
  socket's. A line longer than 64 KiB is refused.

### Files that hold secrets (`src/config.rs`, `src/os.rs`)

`config::write_private` (used for `config.toml`, its temporary and "bad" copies, the store's
private files and `sextant check`'s temporary file) opens the file with `WRITE_DAC` and replaces
its DACL with `D:P(A;;FA;;;SY)(A;;FA;;;<SID>)` (`SetSecurityInfo`) **before** writing any byte.
The DACL is protected, so the profile folder's inherited Administrators entry no longer applies;
SYSTEM keeps access as it does on every profile file. `MoveFileEx` (the atomic rename) keeps
the file's own DACL. A hand-edited `config.toml` that holds a Telegram token gets the same DACL
when it is loaded, as `chmod 600` does on Linux.

### Hotkeys (`src/engine/mod.rs`, `src/desktop.rs`, `src/main.rs`)

The setting values stay the same on both systems, so a `config.toml` can move between them;
what they mean differs:

| Setting | Linux | Windows |
| --- | --- | --- |
| `auto` | GlobalShortcuts portal, else evdev | keyboard and mouse hooks |
| `evdev` (shown as **Hook** on Windows) | read `/dev/input` | keyboard and mouse hooks (`WH_KEYBOARD_LL`, `WH_MOUSE_LL`) |
| `portal` (shown as **RegisterHotKey**) | GlobalShortcuts portal | Rune's `RegisterHotKey` backend; mouse-button chords and Ctrl+wheel still use the hooks |
| `none` | nothing; compositor keybinds call `sextant trigger` | nothing; other tools (AutoHotkey) call `sextant trigger` |

- **Swallowing** (`[hotkeys] swallow = true`, the default; Settings → Hotkeys → "Keep hotkeys
  from the game", shown on Windows only): the hook keeps a hotkey's keys, and a bound
  Ctrl+wheel, from reaching the game, like a desktop shortcut does on Linux. It does this
  **only while the game has focus**: the engine's focus state is forwarded to the listener
  (`HotkeyListener::swallow_switch`, a `SwallowSwitch` added to sextant-platform for this). In other windows the
  hooks only observe, so Ctrl+D still bookmarks in a browser and Ctrl+wheel still zooms. The setting
  applies after a restart.
- The Linux "shadow" watchdog (notice portal shortcuts that are never delivered) is off on
  Windows: `RegisterHotKey` reports a refused chord immediately (`take_shortcut_errors`), which
  becomes an error row in Settings → System.

### Keys, clipboard, focus

The engine uses the platform crate as on Linux; on Windows that means `SendInput` (through the
same `ResilientSender`), the Win32 clipboard and the WinEvent focus tracker. The RemoteDesktop
portal fallback is skipped because `input::connect()` succeeds.

- **Sextant's own windows**: on Linux overlays are layer surfaces that the focus tracker never
  reports. On Windows, clicking the price panel or the passive tree makes that overlay the
  foreground window. A focus change to a window of Sextant's own process is therefore treated
  as "no window" (`desktop::ignore_own_windows`), so the game is not considered unfocused and
  the panel is not closed.
- **Elevated game / exclusive fullscreen**: each time the game gains focus, Sextant probes the
  foreground (`Capabilities::detect()` on a helper thread) and sets two status rows:
  - "Game runs as administrator" (error) when the game's integrity level is above Sextant's:
    Windows then drops Sextant's keys and hides the game's input from the hooks. The remedy names
    the Compatibility tab, or starting Sextant elevated too.
  - "Exclusive fullscreen" (warning) when `SHQueryUserNotificationState` says an exclusive
    Direct3D application runs: no window can draw above it. The remedy is Windowed Fullscreen.

  Both rows clear themselves when the condition is gone at the next focus.

### Overlays and DPI (`src/engine/mod.rs` `game_rect`, `src/desktop.rs` `to_points`)

The platform crate reports the game window in **physical pixels** on Windows, with the monitor's
DPI (`WindowInfo::dpi`). Rune places overlays in **logical points** relative to the chosen
display's top-left and multiplies them by that display's scale factor (DPI / 96); winit makes
the process per-monitor-v2 DPI aware. `game_rect` therefore divides the game's rectangle on its
monitor by DPI / 96 before the panel and the stash grid are placed. Linux backends report no DPI,
so nothing changes there. The target display is chosen by name, which is `\\.\DISPLAYn` on both
sides (the platform's `szDevice`, winit's monitor name).

### Start Menu and autostart (`src/install.rs`)

- `sextant install` writes `Sextant.lnk` through `IShellLinkW` + `IPersistFile` on a
  short-lived thread of its own (single-threaded COM apartment): target and working directory
  are the executable and its folder, the icon is the executable's first icon group.
- `sextant install --autostart` (or the switch in Settings → System) writes the Run value as
  `"C:\path\to\sextant.exe"`: always quoted, so a path with spaces is one argument; a verbatim
  `\\?\` prefix is dropped.
- `sextant uninstall` removes both; settings and history stay.
- `sextant install --root-setup` explains that Windows needs no system setup and names the two
  things that can block keys and overlays.

### What changed in wording

Settings → Hotkeys, the account page ("Windows Credential Manager"), Settings → System, the
status rows and `sextant --help` use Windows terms on Windows (`src/desktop.rs` holds the text);
no `/dev/input`, `input` group, Wayland, portal or compositor wording is shown there.

## What Rune gives on Windows, and what is missing

Read from Rune's source at the revision the workspace pins (`96326c69`). Overlays are real
top-level windows there: `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`, transparent through
a DirectComposition (DX12) swap chain, kept out of the taskbar, shown with `SW_SHOWNOACTIVATE`.
Click-through is `WS_EX_TRANSPARENT`; for `OverlayInput::Regions` a `WM_NCHITTEST` subclass plus
a mouse hook switch it per hit region. The tray uses `Shell_NotifyIconW`; global shortcuts use
`RegisterHotKey`.

Missing or different, and what Sextant does about it:

1. **`.wayland_layer(...)`** compiles on Windows and is documented as ignored there. Sextant
   keeps the call; the overlay level is Rune's topmost window instead. Nothing is faked.
2. **`KeyPolicy::Exclusive` is `OnDemand` on Windows**: no exclusive keyboard grab. Showing the
   price panel or the tree with keys calls `SetForegroundWindow`, which Windows' foreground lock
   may refuse (it allows it when the process received the last input, which a hotkey press
   through Sextant's own hook should satisfy; not verified). Keys typed while the game keeps the
   foreground go to the game.
3. **`release_keys()` does nothing on Windows.** When the panel closes it is hidden, and Windows
   activates the next window (normally the game). If a panel is left open after typing in it,
   the game gets keys back only when the user clicks it.
4. **Clicking a hit region of an overlay that takes keys activates it** (no `WS_EX_NOACTIVATE`
   for those). The focus filter above keeps that from closing the panel, but the game is not the
   foreground window while the panel is.
5. **`RunOptions { accessory: true }`, `App::app_id` and `tooling::set_app_id` are ignored on
   Windows**: no AppUserModelID is set, so taskbar grouping and toast notifications cannot be
   tied to the Start Menu shortcut.
6. **Transparency needs the DX12 path.** On a system where Rune falls back to Vulkan, overlays
   are opaque rectangles (Rune has a CPU layered-window fallback; when it is chosen was not
   traced).
7. A `Rect` placement is exact only on the display it targets; `Rect` and full-screen overlays
   are not clamped to the work area (the taskbar). Sextant places the panel inside the game's
   rectangle, so this matters only with the taskbar over the game.
8. The settings window's icon: Rune sets no window icon on Windows that was found; the
   executable's embedded icon shows in Explorer, the Start Menu and Alt+Tab only where Windows
   falls back to it.

## Known limits

- **Console flash.** Started from the shortcut or at sign-in, a console window appears for a
  moment before Sextant closes it. Avoiding even that needs a GUI-subsystem executable with
  `AttachConsole` for the command line, which changes how the CLI prints; not done.
- **Exclusive fullscreen**: no overlay at all; use Windowed Fullscreen (status row).
- **Elevated game**: keys and hotkeys blocked unless Sextant is elevated too (status row).
- **Task Manager's "Startup apps"** can disable the Run entry
  (`…\Explorer\StartupApproved\Run`); Sextant still shows autostart as on, because that key is
  undocumented and not read.
- **Compositor keybind help, Umbriel and Hyprland** sections of the settings stay empty on
  Windows (their probes return nothing there).

## How this was checked

- `cargo test -p sextant` on Linux: the platform-independent logic below runs there.
- `cargo check -p sextant --target x86_64-pc-windows-msvc --all-targets` on Linux, with a stub C
  compiler that lets the C build scripts finish without producing code (type-checking only; the
  wrapper script is described below). Result on 2026-12-07: no errors, and no warnings from
  the files this port touched (the remaining dead-code warnings come from features other
  people were wiring at the time, and appear on Linux too). Rune and all its Windows-only
  dependencies type-check this way; nothing had to be isolated in a throwaway crate.

Unit tests that run on every system: pipe name and SDDL (`ipc::tests`), the owner-only file
SDDL and SID validation, Windows directory resolution from environment values and known
folders, home-directory fallback (`os::tests`), Run-key quoting and verbatim-prefix stripping
(`install::tests`), DPI conversion, own-window filtering, the game-window status rows and the
hotkey wording (`desktop::tests`), the icon drawing and the ICO/RES encoders (`winres::tests`).

Windows-only unit tests (need a desktop session): `os::win::tests` (owner-only DACL on a real
file, current-user SID, known folders, local time offset) and, in sextant-platform,
`hotkeys_win32::tests::paused_swallowing_observes_but_finishes_a_swallowed_key`.

The type-check wrapper sets, for the `x86_64-pc-windows-msvc` target, `CC`/`CXX` to a script
that writes empty object files and `AR` to one that writes an empty archive, plus
`AWS_LC_SYS_PREBUILT_NASM=1`. It is only good for `cargo check`; never use it to build.

## Unverified assumptions

Each was chosen from Microsoft's documentation or Rune's source and could not be executed here.
The checklist step that covers it is in brackets.

1. `FILE_FLAG_FIRST_PIPE_INSTANCE` fails with `ERROR_ACCESS_DENIED` when the name exists, which
   Sextant reports as "another Sextant is running". [3]
2. A `S:(ML;;NW;;;ME)` label in the `SECURITY_ATTRIBUTES` of `CreateNamedPipeW` is accepted from
   a medium-integrity process without a privilege; if not, the retry without it applies. [2]
3. A non-elevated `sextant trigger` can open the pipe of an elevated Sextant (the pipe's label is
   medium, not high) and passes the server check through the pipe owner. [10]
4. `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `OpenProcessToken(TOKEN_QUERY)` on a
   same-user, same-integrity process succeeds, so the PID path is the normal case and
   impersonation the exception. [2]
5. `ImpersonateNamedPipeClient` works after the server has read the client's line, with the
   client connected at `SECURITY_IDENTIFICATION`, and `OpenThreadToken(…, OpenAsSelf = TRUE)`
   can then read the token. [10]
6. Overlapped `ReadFile` on the server's pipe end returns `ERROR_BROKEN_PIPE` once the client
   closes its handle, so waiting for it before `DisconnectNamedPipe` lets the client read the
   whole answer. [2]
7. `SetSecurityInfo(…, DACL | PROTECTED_DACL)` on a handle opened with `WRITE_DAC` by the file's
   owner succeeds, and `MoveFileEx` keeps the moved file's DACL. [6]
8. `SHGetKnownFolderPath(FOLDERID_Programs)` is the per-user Start Menu Programs folder, and a
   `.lnk` saved there appears in Start without a restart. [5]
9. The Run value is honoured with the path in quotes and no arguments. [5]
10. `link.exe` accepts the generated `.res` file given as a plain linker argument (the
    `embed-resource` crate does the same), and the resource layout written by `winres.rs` is
    what `cvtres` expects (`RT_ICON` 1..7, `RT_GROUP_ICON` 1, language 0x0409). [1]
11. Rune's overlay scale factor on Windows equals `WindowInfo::dpi / 96` for the same monitor
    (both come from the monitor's effective DPI). [8]
12. Rune's display names on Windows are `\\.\DISPLAYn`, the same as `WindowInfo::output`. [8]
13. The low-level hook sees a key before `RegisterHotKey` consumes it, and swallowing a key in the
    hook does not upset Windows' own hotkey processing for other programs. [7]
14. A hotkey pressed in the game counts as "the last input" for Sextant, so Windows lets
    `SetForegroundWindow` give the price panel the keyboard. [9]
15. `SystemTimeToTzSpecificLocalTime` with a null zone uses the active time zone, with the
    daylight-saving rule for that date. [11]

## Tester checklist

Do these in order on Windows 10 or 11 with the MSVC toolchain, with Path of Exile installed.
Report the step number and what you saw when something differs.

1. **Build.** `cargo build -p sextant`. Expect no warnings from `sextant`. In Explorer, the
   executable shows the gold compass icon (small and large icon views). [10]
2. **Unit tests.** `cargo test -p sextant` and `cargo test -p sextant-platform` from a normal
   (non-elevated) desktop session. All pass. Then start `sextant.exe` and run
   `sextant settings` from another console: the settings window opens. [2, 4, 6]
3. **Single instance.** Start `sextant.exe` twice. The second prints "already running; opening
   its settings" and exits. With one instance running, `sextant trigger nope` answers "unknown
   action". [1]
4. **Pipe security.** With Sextant running, in PowerShell:
   `Get-ChildItem \\.\pipe\ | Where-Object Name -like 'sextant-*'` shows one pipe named after
   your SID (`whoami /user`). With Sysinternals `accesschk -l \\.\pipe\sextant-<SID>`: one
   allow entry (you), a deny for NETWORK, a medium label, no Everyone/Administrators. From a
   **second user account** (fast user switching) running `sextant trigger settings`: it starts
   that user's own instance or reports it is not running; it never reaches yours.
5. **Install.** `sextant install --autostart`. Start → "Sextant" appears with the compass icon
   and starts it. `reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v Sextant`
   shows the quoted path. Sign out and in: Sextant starts. `sextant uninstall` removes both.
   Repeat from a folder with a space in its path. [8, 9]
6. **Files.** After saving settings once: `icacls "%APPDATA%\Sextant\config.toml"` lists only
   you and SYSTEM, no inherited entries. Same for a file in `%LOCALAPPDATA%\Sextant\state` that
   holds a token, if any. [7]
7. **Hotkeys (Hook, swallowing on).** Game in Windowed Fullscreen, focused. Hover an item and
   press the price-check hotkey: the panel opens and the game does **not** receive the key
   (e.g. Ctrl+D does nothing in game). Ctrl+wheel switches stash tabs and the game does not
   scroll. Switch to a browser: Ctrl+D and Ctrl+wheel reach the browser (bookmark dialog, zoom). Turn
   "Keep hotkeys from the game" off, restart: the game receives the keys too. [13]
8. **DPI.** Set the monitor to 150 % scaling, game windowed and then Windowed Fullscreen. The
   price panel sits beside the inventory inside the game's picture, at the right size; the stash
   grid lines up with the stash. Repeat with two monitors of different scaling, game on each. [11, 12]
9. **Panel keys.** Open the price panel (with keys, e.g. the market search). Type: the text
   goes into the panel, not the game. Press Escape or the hotkey to close: the game gets the
   keyboard back without a click. Click inside the panel while it shows: it stays open. [14]
10. **Elevated cases.** a) Start the game as administrator, Sextant not: Settings → System
    shows "Game runs as administrator"; hotkeys do not fire in the game; nothing is typed. b)
    Start Sextant as administrator, then run `sextant trigger settings` from a normal console:
    it works (the elevated instance answers). [3, 5]
11. **Exclusive fullscreen.** If the game offers it, switch to it: Settings → System shows
    "Exclusive fullscreen" with the Windowed Fullscreen remedy; switching back clears it at the
    next focus. [15 is separate]
12. **RegisterHotKey backend.** Settings → Hotkeys → Backend → RegisterHotKey, restart. Hotkeys
    work; a chord another program holds (e.g. register it first in AutoHotkey) appears as a
    "Hotkey registration" error naming Windows. Ctrl+wheel still works (hook).
13. **Clock.** The log status line in Settings shows the local time of the last log line; sales
    times on the sales page match the local clock (including daylight saving). [15]
14. **Credential Manager.** Sign in on the account page: the text names Windows Credential
    Manager; `cmdkey /list` shows a `dev.sextant.Sextant/…` entry; after a restart you are still
    signed in.
15. **Tray.** The compass appears in the notification area; its menu items work; Quit stops
    Sextant and the pipe disappears (step 4's listing is empty).
