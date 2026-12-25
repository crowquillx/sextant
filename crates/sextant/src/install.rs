//! Putting Sextant where the desktop finds it: an application-menu entry and an autostart entry.
//!
//! - Linux: plain freedesktop `.desktop` files in the user's own directories; nothing here needs
//!   root. What does need root (the udev rule for `/dev/uinput`, the `input` group) is printed as
//!   text for the user to apply.
//! - Windows: a Start Menu shortcut (`Sextant.lnk`, written through `IShellLinkW`) in the user's
//!   own Programs folder, and the value `Sextant` under
//!   `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. Nothing needs administrator rights.
//!   The icon both show is embedded in the executable by the build script (`winres.rs`).

use std::path::PathBuf;
#[cfg(not(windows))]
use std::path::Path;

#[cfg(not(windows))]
use crate::config::APP_ID;

fn exe() -> Result<PathBuf, String> {
    crate::os::current_exe().map_err(|e| format!("cannot tell where the sextant binary is: {e}"))
}

#[cfg(not(windows))]
fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(not(windows))]
fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(fallback))
}

#[cfg(not(windows))]
pub fn menu_entry_path() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("applications").join(format!("{APP_ID}.desktop"))
}

#[cfg(not(windows))]
pub fn autostart_path() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("autostart").join(format!("{APP_ID}.desktop"))
}

/// Quotes one argument for a desktop entry's `Exec` key.
///
/// The key is a string, so its backslash escapes are undone before the quoting is read: a
/// character the quoting reserves takes two backslashes in the file (`\\$`), and a backslash
/// four (as the Desktop Entry Specification spells out).
#[cfg(not(windows))]
fn exec_quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '\\' => out.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                out.push_str(r"\\");
                out.push(c);
            }
            // A literal percent sign is a field code in Exec.
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The desktop entry for the binary at `exe`.
#[cfg(not(windows))]
pub fn desktop_entry(exe: &Path, autostart: bool) -> String {
    let exec = exec_quote(&exe.display().to_string());
    let mut text = format!(
        "[Desktop Entry]\nType=Application\nName=Sextant\nGenericName=Path of Exile overlay\nComment=Price checks, trade notifications, builds and guides for Path of Exile 1 and 2\nExec={exec}\nIcon={APP_ID}\nTerminal=false\nCategories=Game;Utility;\nKeywords=poe;path of exile;overlay;trade;price;\nStartupNotify=false\nStartupWMClass={APP_ID}\n"
    );
    if autostart {
        text.push_str("X-GNOME-Autostart-enabled=true\nX-KDE-autostart-after=panel\n");
    } else {
        text.push_str(&format!(
            "Actions=settings;quit;\n\n[Desktop Action settings]\nName=Settings\nExec={exec} settings\n\n[Desktop Action quit]\nName=Quit\nExec={exec} quit\n"
        ));
    }
    text
}

#[cfg(not(windows))]
fn write(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn menu_entry_installed() -> bool {
    menu_entry_path().exists()
}

#[cfg(not(windows))]
pub fn autostart_enabled() -> bool {
    autostart_path().exists()
}

#[cfg(not(windows))]
pub fn icon_path() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("icons/hicolor/scalable/apps").join(format!("{APP_ID}.svg"))
}

/// The tray's gold compass point, as the launcher icon.
#[cfg(not(windows))]
pub const ICON_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\"><rect width=\"64\" height=\"64\" rx=\"14\" fill=\"#14130f\"/><circle cx=\"32\" cy=\"32\" r=\"14\" fill=\"none\" stroke=\"#e6b450\" stroke-width=\"2.5\"/><path d=\"M32 4Q34 30 60 32Q34 34 32 60Q30 34 4 32Q30 30 32 4Z\" fill=\"#e6b450\"/></svg>\n";

#[cfg(not(windows))]
pub fn install_menu_entry() -> Result<PathBuf, String> {
    let path = menu_entry_path();
    write(&path, &desktop_entry(&exe()?, false))?;
    // The entry works without its icon; a failure here is not worth failing the install.
    let _ = write(&icon_path(), ICON_SVG);
    Ok(path)
}

#[cfg(not(windows))]
pub fn set_autostart(on: bool) -> Result<PathBuf, String> {
    let path = autostart_path();
    if on {
        write(&path, &desktop_entry(&exe()?, true))?;
    } else if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(path)
}

#[cfg(not(windows))]
pub fn remove_menu_entry() -> Result<(), String> {
    let path = menu_entry_path();
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let _ = std::fs::remove_file(icon_path());
    Ok(())
}

/// The one-time system setup that needs root, as text. Only needed where the compositor offers
/// neither a virtual keyboard nor the GlobalShortcuts portal.
#[cfg(not(windows))]
pub const ROOT_SETUP: &str = "\
# Only needed when `sextant doctor` says key sending or hotkeys are unavailable.
#
# 1. Let your user create a virtual keyboard (sending keys to the game):
echo 'KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\", OPTIONS+=\"static_node=uinput\"' | sudo tee /etc/udev/rules.d/70-sextant-uinput.rules
sudo udevadm control --reload-rules && sudo udevadm trigger
#
# 2. Let your user read the keyboard and mouse (hotkeys and Ctrl+wheel without a portal):
sudo usermod -aG input \"$USER\"
#
# Log out and back in afterwards. Membership in the `input` group lets every program you run read
# your keyboard, so skip step 2 if the GlobalShortcuts portal works on your compositor.
";

/// What Windows needs instead of a root setup: nothing, with the two situations that do need
/// the user's attention.
#[cfg(windows)]
pub const ROOT_SETUP: &str = "\
No system setup is needed on Windows. Sextant sends keys with SendInput and reads hotkeys with
keyboard and mouse hooks; neither needs administrator rights or a driver.

Two things to check if keys or hotkeys do nothing in the game:

1. The game must not run as administrator while Sextant does not. Windows blocks Sextant from
   sending keys to a window with higher privileges and hides that window's key presses from it.
   Check the Compatibility tab on the shortcuts for the game and its launcher (\"Run this program
   as an administrator\"), or start Sextant as administrator too.

2. Overlays cannot draw above a game in exclusive fullscreen. In Path of Exile choose
   Options → Graphics → Display Mode → Windowed Fullscreen.

`sextant doctor` reports both.
";

/// Words that differ between the two systems in [`cli`].
#[cfg(not(windows))]
mod words {
    pub const MENU: &str = "Application menu entry";
    pub const AUTOSTART: &str = "Starts with your session";
    pub const NOT_AUTOSTART: &str = "Not started automatically. Add --autostart, or turn it on in Settings → System.";
    pub const REMOVED: &str = "Removed the application menu and autostart entries.";
    pub const NEXT: &str = "Run `sextant doctor` to see what this compositor supports; `sextant install --root-setup` prints the optional system setup.";
}

#[cfg(windows)]
mod words {
    pub const MENU: &str = "Start Menu shortcut";
    pub const AUTOSTART: &str = "Starts when you sign in";
    pub const NOT_AUTOSTART: &str = "Not started automatically. Add --autostart, or turn it on in Settings → System.";
    pub const REMOVED: &str = "Removed the Start Menu shortcut and the sign-in entry.";
    pub const NEXT: &str = "Run `sextant doctor` to see what works on this PC; `sextant install --root-setup` explains the two things that can block keys and overlays.";
}

/// `sextant install [--autostart] [--no-menu]` and `sextant uninstall`.
pub fn cli(args: &[String], uninstall: bool) -> i32 {
    if uninstall {
        let mut code = 0;
        for result in [remove_menu_entry(), set_autostart(false).map(|_| ())] {
            if let Err(e) = result {
                eprintln!("sextant: {e}");
                code = 1;
            }
        }
        if code == 0 {
            println!("{} Settings and history are untouched:\n  {}\n  {}", words::REMOVED, crate::config::Config::dir().display(), crate::config::Config::state_dir().display());
        }
        return code;
    }
    let autostart = args.iter().any(|a| a == "--autostart");
    let menu = !args.iter().any(|a| a == "--no-menu");
    if let Some(bad) = args.iter().find(|a| !["--autostart", "--no-menu", "--root-setup"].contains(&a.as_str())) {
        eprintln!("sextant: unknown option “{bad}” (install [--autostart] [--no-menu] [--root-setup])");
        return 2;
    }
    if args.iter().any(|a| a == "--root-setup") {
        print!("{ROOT_SETUP}");
        return 0;
    }
    let mut code = 0;
    if menu {
        match install_menu_entry() {
            Ok(p) => println!("{}: {}", words::MENU, p.display()),
            Err(e) => {
                eprintln!("sextant: {e}");
                code = 1;
            }
        }
    }
    if autostart {
        match set_autostart(true) {
            Ok(p) => println!("{}: {}", words::AUTOSTART, p.display()),
            Err(e) => {
                eprintln!("sextant: {e}");
                code = 1;
            }
        }
    } else {
        println!("{}", words::NOT_AUTOSTART);
    }
    println!("{}", words::NEXT);
    code
}

// ---------------------------------------------------------------------------------------------
// Windows

/// The registry key Windows starts programs from at sign-in, for the current user.
#[cfg(any(windows, test))]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The value name under [`RUN_KEY`].
#[cfg(any(windows, test))]
const RUN_VALUE: &str = "Sextant";

/// A path as people and the shell write it: without the `\\?\` prefix that marks a verbatim
/// path (`\\?\UNC\server\share` becomes `\\server\share`).
#[cfg(any(windows, test))]
fn plain_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

/// The command line stored in the Run key: the executable, always in double quotes so a path
/// with spaces (`C:\Program Files\…`) is one argument and the shell cannot split it into a
/// different program (`C:\Program.exe`). Windows paths cannot contain `"`, so nothing needs
/// escaping inside the quotes.
#[cfg(any(windows, test))]
fn run_command(exe: &str) -> String {
    format!("\"{}\"", plain_path(exe))
}

/// Where the Run value is, as text for messages.
#[cfg(windows)]
fn run_location() -> PathBuf {
    PathBuf::from(format!(r"HKEY_CURRENT_USER\{RUN_KEY}\{RUN_VALUE}"))
}

/// The Start Menu shortcut: `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Sextant.lnk`.
#[cfg(windows)]
pub fn menu_entry_path() -> PathBuf {
    let programs = crate::os::win::known_folder("Programs").map(PathBuf::from).unwrap_or_else(|| {
        let roaming = crate::os::windows_user_dirs().config;
        roaming.parent().map(|p| p.join(r"Microsoft\Windows\Start Menu\Programs")).unwrap_or_default()
    });
    programs.join("Sextant.lnk")
}

#[cfg(windows)]
pub fn autostart_enabled() -> bool {
    win::read_run_value().is_some()
}

#[cfg(windows)]
pub fn install_menu_entry() -> Result<PathBuf, String> {
    let path = menu_entry_path();
    let exe = exe()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    win::write_shortcut(&path, &exe).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(windows)]
pub fn set_autostart(on: bool) -> Result<PathBuf, String> {
    if on {
        let exe = exe()?;
        win::write_run_value(&run_command(&exe.to_string_lossy())).map_err(|e| format!("{}: {e}", run_location().display()))?;
    } else {
        win::delete_run_value().map_err(|e| format!("{}: {e}", run_location().display()))?;
    }
    Ok(run_location())
}

#[cfg(windows)]
pub fn remove_menu_entry() -> Result<(), String> {
    let path = menu_entry_path();
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use std::io;
    use std::path::Path;

    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface as _};
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};

    use super::{RUN_KEY, RUN_VALUE};
    use crate::os::win::wide;

    /// Writes the shortcut on a short-lived thread of its own, so COM is initialised the way the
    /// shell objects want (single-threaded apartment) whatever thread asked.
    pub fn write_shortcut(path: &Path, exe: &Path) -> io::Result<()> {
        let (path, exe) = (path.to_owned(), exe.to_owned());
        std::thread::Builder::new()
            .name("sextant-shortcut".into())
            .spawn(move || -> windows::core::Result<()> {
                // SAFETY: initialised and uninitialised on this thread only.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok()?;
                let result = (|| {
                    // SAFETY: COM is initialised on this thread; the strings outlive the calls.
                    unsafe {
                        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                        let exe_text = super::plain_path(&exe.to_string_lossy());
                        link.SetPath(&HSTRING::from(exe_text.as_str()))?;
                        if let Some(dir) = exe.parent() {
                            link.SetWorkingDirectory(&HSTRING::from(super::plain_path(&dir.to_string_lossy()).as_str()))?;
                        }
                        link.SetDescription(&HSTRING::from("Path of Exile overlay: price checks, trades, builds and guides"))?;
                        // The first icon group embedded by the build script.
                        link.SetIconLocation(&HSTRING::from(exe_text.as_str()), 0)?;
                        let file: IPersistFile = link.cast()?;
                        file.Save(&HSTRING::from(path.as_os_str()), true)
                    }
                })();
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
                result
            })?
            .join()
            .map_err(|_| io::Error::other("the shortcut writer panicked"))?
            .map_err(|e| io::Error::other(e.message()))
    }

    fn check(rc: u32) -> io::Result<()> {
        if rc == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(rc as i32)) }
    }

    pub fn write_run_value(command: &str) -> io::Result<()> {
        let (key, name, data) = (wide(RUN_KEY), wide(RUN_VALUE), wide(command));
        // SAFETY: NUL-terminated strings; the data length counts the terminating NUL in bytes.
        check(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) })
    }

    pub fn delete_run_value() -> io::Result<()> {
        let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
        // SAFETY: NUL-terminated strings.
        let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
        if rc == ERROR_FILE_NOT_FOUND { Ok(()) } else { check(rc) }
    }

    /// The command line stored in the Run value, if there is one.
    pub fn read_run_value() -> Option<String> {
        let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
        let mut buf = vec![0u16; 1024];
        loop {
            let mut len = (buf.len() * 2) as u32;
            // SAFETY: `buf` holds `len` bytes; RRF_RT_REG_SZ guarantees NUL termination.
            let rc = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
            if rc == ERROR_MORE_DATA && buf.len() < 64 * 1024 {
                buf.resize(buf.len() * 4, 0);
                continue;
            }
            if rc != 0 {
                return None;
            }
            let chars = (len as usize / 2).saturating_sub(1);
            return Some(String::from_utf16_lossy(&buf[..chars]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    /// The distribution packages ship these two files; they must be what `sextant install` writes.
    #[test]
    fn packaged_entry_and_icon_match_the_program() {
        assert_eq!(include_str!("../../../packaging/linux/dev.sextant.Sextant.desktop"), desktop_entry(Path::new("sextant"), false));
        assert_eq!(include_str!("../../../packaging/linux/dev.sextant.Sextant.svg"), ICON_SVG);
    }

    #[cfg(unix)]
    #[test]
    fn entries_are_valid_desktop_files() {
        let menu = desktop_entry(Path::new("/usr/bin/sextant"), false);
        assert!(menu.starts_with("[Desktop Entry]\n"));
        assert!(menu.contains("\nExec=/usr/bin/sextant\n"));
        assert!(menu.contains("[Desktop Action quit]"));
        let auto = desktop_entry(Path::new("/home/a b/bin/sextant"), true);
        assert!(auto.contains("\nExec=\"/home/a b/bin/sextant\"\n"));
        assert!(!auto.contains("Desktop Action"));
        // Every non-blank line is a group header or a key=value pair.
        for line in menu.lines().chain(auto.lines()).filter(|l| !l.is_empty()) {
            assert!(line.starts_with('[') || line.contains('='), "{line}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn exec_quoting_escapes_what_the_spec_reserves() {
        assert_eq!(exec_quote("/opt/sextant/sextant"), "/opt/sextant/sextant");
        assert_eq!(exec_quote("/opt/my $apps/100%/sextant"), r#""/opt/my \\$apps/100%%/sextant""#);
        assert_eq!(exec_quote(r#"/opt/a "b" `c`/sextant"#), r#""/opt/a \\"b\\" \\`c\\`/sextant""#);
        assert_eq!(exec_quote(r"/opt/back\slash/sextant"), r#""/opt/back\\\\slash/sextant""#);
    }

    #[test]
    fn run_key_command_is_one_quoted_argument() {
        assert_eq!(run_command(r"C:\Program Files\Sextant\sextant.exe"), r#""C:\Program Files\Sextant\sextant.exe""#);
        assert_eq!(run_command(r"D:\games\sextant.exe"), r#""D:\games\sextant.exe""#);
        // Verbatim prefixes from current_exe are dropped; the shell does not need them.
        assert_eq!(run_command(r"\\?\C:\Tools\sextant.exe"), r#""C:\Tools\sextant.exe""#);
        assert_eq!(run_command(r"\\?\UNC\nas\apps\sextant.exe"), r#""\\nas\apps\sextant.exe""#);
        // A device path that is not a drive is left alone.
        assert_eq!(plain_path(r"\\?\Volume{1234}\sextant.exe"), r"\\?\Volume{1234}\sextant.exe");
        assert_eq!(RUN_KEY, r"Software\Microsoft\Windows\CurrentVersion\Run");
        assert_eq!(RUN_VALUE, "Sextant");
    }

    #[test]
    fn root_setup_matches_the_system() {
        if cfg!(windows) {
            assert!(!ROOT_SETUP.contains("sudo"));
            assert!(ROOT_SETUP.contains("Windowed Fullscreen"));
        } else {
            assert!(ROOT_SETUP.contains("uinput"));
        }
    }
}
