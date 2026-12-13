//! Finding `Client.txt` for both games.
//!
//! On Linux: Steam libraries (native, Flatpak, Snap), Wine prefixes (Lutris, Bottles,
//! Heroic, plain Wine) and launcher game folders below `$HOME`.
//!
//! On Windows: Steam (registry `SteamPath`/`InstallPath`, then every library in
//! `libraryfolders.vdf`, the folder named by `appmanifest_<appid>.acf`), the standalone
//! clients (registry `Software\GrindingGearGames\<game>` `InstallLocation`, then the
//! folders below `%ProgramFiles(x86)%\Grinding Gear Games`), the Kakao Games client
//! (`Software\Kakaogames\POE{,2}` or `Software\DaumGames\POE{,2}` `InstallPath`, log
//! `KakaoClient.txt`) and the Epic Games Store (launcher manifests in
//! `%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests`). The registry is read once by
//! [`windows_hints`]; [`locate_logs_windows`] does the rest from those values and the file
//! system, so it can be tested anywhere.

use sextant_core::game::Game;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How an install was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LocationSource {
    /// Explicit path given by the user.
    Override,
    /// A Steam library (native, Flatpak or Snap Steam).
    Steam,
    /// A standalone client inside a Wine prefix (Lutris, Bottles, plain Wine).
    WinePrefix,
    /// A game directory found under a launcher's install folder (Heroic, Lutris).
    GamesDir,
    /// Windows: the standalone client from Grinding Gear Games (registry or default folder).
    Standalone,
    /// Windows: the Kakao Games (Korean) client, which writes `KakaoClient.txt`.
    Kakao,
    /// Windows: an Epic Games Store install (launcher manifest or default folder).
    Epic,
}

/// A discovered log file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLocation {
    /// Which game writes this log.
    pub game: Game,
    /// Path of `Client.txt`.
    pub path: PathBuf,
    /// How it was found.
    pub source: LocationSource,
    /// Whether the log file exists already (an installed but never started game has none).
    pub exists: bool,
    /// When the log was last written to (`None` when it does not exist).
    pub modified: Option<SystemTime>,
    /// Size of the log in bytes.
    pub size: Option<u64>,
}

impl LogLocation {
    fn new(game: Game, path: PathBuf, source: LocationSource) -> Self {
        let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file());
        Self { game, path, source, exists: meta.is_some(), modified: meta.as_ref().and_then(|m| m.modified().ok()), size: meta.as_ref().map(|m| m.len()) }
    }

    /// Reads the file's size and modification time again (the list returned by
    /// [`locate_logs`] is a snapshot).
    pub fn refresh(&mut self) {
        *self = Self::new(self.game, std::mem::take(&mut self.path), self.source);
    }
}

/// The log to follow for a game when several installs were found: an explicit override
/// if there is one, otherwise the log written to most recently (the install actually
/// being played), otherwise the first install without a log yet.
pub fn pick_log(locations: &[LogLocation], game: Game) -> Option<&LogLocation> {
    let of_game = || locations.iter().filter(move |l| l.game == game);
    of_game()
        .find(|l| l.source == LocationSource::Override)
        .or_else(|| of_game().filter(|l| l.exists).max_by_key(|l| l.modified))
        .or_else(|| of_game().next())
}

/// The log written to most recently among all games: the game being played right now.
pub fn most_recent_log(locations: &[LogLocation]) -> Option<&LogLocation> {
    locations.iter().filter(|l| l.exists).max_by_key(|l| l.modified)
}

const STEAM_ROOTS: &[&str] = &[
    ".steam/steam",
    ".steam/root",
    ".steam/debian-installation",
    ".local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.steam/steam",
    ".var/app/com.valvesoftware.Steam/data/Steam",
    "snap/steam/common/.local/share/Steam",
    "snap/steam/common/.steam/steam",
];

/// Directory name of each game inside `steamapps/common` and `Grinding Gear Games`.
fn game_dir_name(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "Path of Exile",
        Game::Poe2 => "Path of Exile 2",
    }
}

/// Log file of the international clients.
pub const CLIENT_LOG: &str = "Client.txt";
/// Log file of the Kakao Games (Korean) client.
pub const KAKAO_CLIENT_LOG: &str = "KakaoClient.txt";

/// Steam app id of each game (`steamapps/appmanifest_<id>.acf`, `steamapps/compatdata/<id>`).
pub fn steam_app_id(game: Game) -> u32 {
    match game {
        Game::Poe1 => 238_960,
        Game::Poe2 => 2_694_490,
    }
}

/// `<install>/logs/<file>`, built component by component so it uses the platform separator.
fn log_path(install: &Path, file: &str) -> PathBuf {
    install.join("logs").join(file)
}

/// The game a folder, registry key or store entry is named after (`Path of Exile 2 -
/// poe2_production`, `PathOfExile`, `poe2`), if any.
fn game_from_name(name: &str) -> Option<Game> {
    let squashed: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if squashed.contains("pathofexile2") || squashed == "poe2" {
        Some(Game::Poe2)
    } else if squashed.contains("pathofexile") || squashed == "poe" || squashed == "poe1" {
        Some(Game::Poe1)
    } else {
        None
    }
}

/// Whether a `libraryfolders.vdf` value is an absolute path (Unix, `X:\` drive or UNC).
fn is_absolute_library(value: &str) -> bool {
    let b = value.as_bytes();
    value.starts_with('/') || value.starts_with("\\\\") || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

/// Extracts the library paths from the text of Steam's `libraryfolders.vdf`.
/// Supports both the current (`"path" "<dir>"`) and the legacy (`"1" "<dir>"`) layout.
pub fn parse_library_folders(vdf: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in vdf.lines() {
        let mut quoted = Vec::new();
        let mut rest = line;
        while let Some(start) = rest.find('"') {
            let after = &rest[start + 1..];
            // Find the closing quote, skipping escaped ones.
            let mut end = None;
            let mut escaped = false;
            for (i, c) in after.char_indices() {
                match c {
                    '\\' if !escaped => escaped = true,
                    '"' if !escaped => {
                        end = Some(i);
                        break;
                    }
                    _ => escaped = false,
                }
            }
            let Some(end) = end else { break };
            quoted.push(after[..end].replace("\\\\", "\\").replace("\\\"", "\""));
            rest = &after[end + 1..];
        }
        if let [key, value] = quoted.as_slice() {
            let legacy = !key.is_empty() && key.chars().all(|c| c.is_ascii_digit()) && is_absolute_library(value);
            if (key.eq_ignore_ascii_case("path") || legacy) && !value.is_empty() {
                out.push(PathBuf::from(value));
            }
        }
    }
    out
}

struct Finder {
    found: Vec<LogLocation>,
    seen: HashSet<PathBuf>,
}

impl Finder {
    fn overrides(&mut self, overrides: &[(Game, PathBuf)]) {
        for (game, path) in overrides {
            let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            if self.seen.insert(key) {
                self.found.push(LogLocation::new(*game, path.clone(), LocationSource::Override));
            }
        }
    }

    fn add(&mut self, game: Game, path: PathBuf, source: LocationSource, require_install: bool) {
        let exists = path.is_file();
        // `<install>/logs/Client.txt`: the install directory must exist.
        let install = path.parent().and_then(Path::parent);
        if !exists && (require_install && !install.is_some_and(Path::is_dir)) {
            return;
        }
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or(CLIENT_LOG);
        let key = std::fs::canonicalize(&path)
            .or_else(|_| install.map(std::fs::canonicalize).unwrap_or_else(|| Ok(path.clone())).map(|d| log_path(&d, file)))
            .unwrap_or_else(|_| path.clone());
        if self.seen.insert(key) {
            self.found.push(LogLocation::new(game, path, source));
        }
    }

    fn steam_library(&mut self, library: &Path) {
        for game in Game::ALL {
            let path = log_path(&library.join("steamapps").join("common").join(game_dir_name(game)), CLIENT_LOG);
            self.add(game, path, LocationSource::Steam, true);
        }
    }

    fn wine_prefix(&mut self, prefix: &Path) {
        let drive_c = prefix.join("drive_c");
        if !drive_c.is_dir() {
            return;
        }
        for program_files in ["Program Files (x86)", "Program Files"] {
            let ggg = drive_c.join(program_files).join("Grinding Gear Games");
            for game in Game::ALL {
                let path = log_path(&ggg.join(game_dir_name(game)), CLIENT_LOG);
                self.add(game, path, LocationSource::WinePrefix, true);
            }
            // Other folder names, as on Windows: the PoE2 installer's default is
            // `Path of Exile 2 - poe2_production`.
            for dir in subdirs(&ggg) {
                if let Some(game) = dir.file_name().and_then(|n| n.to_str()).and_then(game_from_name) {
                    self.add(game, log_path(&dir, CLIENT_LOG), LocationSource::WinePrefix, true);
                }
            }
        }
    }

    /// A directory that may itself be a game install (`<dir>/logs/Client.txt`).
    fn game_dir(&mut self, dir: &Path) {
        let Some(game) = dir.file_name().and_then(|n| n.to_str()).and_then(game_from_name) else { return };
        let path = log_path(dir, CLIENT_LOG);
        if path.is_file() {
            self.add(game, path, LocationSource::GamesDir, false);
        }
    }

    /// A Windows install folder: its main log (listed even before the first start, when the
    /// folder exists) and the other client's log when one is there too.
    fn windows_install(&mut self, game: Game, install: &Path, source: LocationSource) {
        let (main, other) = if source == LocationSource::Kakao { (KAKAO_CLIENT_LOG, CLIENT_LOG) } else { (CLIENT_LOG, KAKAO_CLIENT_LOG) };
        self.add(game, log_path(install, main), source, true);
        let other = log_path(install, other);
        if other.is_file() {
            self.add(game, other, source, false);
        }
    }

    /// A Steam library on Windows: the game folder named by the app manifest, else the default name.
    fn windows_steam_library(&mut self, library: &Path) {
        let steamapps = library.join("steamapps");
        for game in Game::ALL {
            let dir = std::fs::read_to_string(steamapps.join(format!("appmanifest_{}.acf", steam_app_id(game))))
                .ok()
                .and_then(|acf| parse_app_manifest_installdir(&acf))
                .unwrap_or_else(|| game_dir_name(game).to_string());
            self.windows_install(game, &steamapps.join("common").join(dir), LocationSource::Steam);
        }
    }
}

/// The `installdir` of a Steam `appmanifest_<appid>.acf`: the game's folder name inside
/// `steamapps/common`.
pub fn parse_app_manifest_installdir(acf: &str) -> Option<String> {
    acf.lines().find_map(|line| {
        let mut parts = line.split('"').skip(1).step_by(2);
        match (parts.next(), parts.next()) {
            (Some(key), Some(value)) if key.eq_ignore_ascii_case("installdir") && !value.is_empty() => Some(value.replace("\\\\", "\\")),
            _ => None,
        }
    })
}

/// An install recorded by the Epic Games Launcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpicInstall {
    /// `DisplayName`, e.g. `Path of Exile 2`.
    pub display_name: String,
    /// `InstallLocation`: the game folder.
    pub install_location: PathBuf,
}

/// Parses one Epic Games Launcher manifest (`<ProgramData>\Epic\EpicGamesLauncher\Data\Manifests\*.item`,
/// JSON). `None` when it is not JSON or names no install folder.
pub fn parse_epic_manifest(json: &str) -> Option<EpicInstall> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let location = v.get("InstallLocation")?.as_str().filter(|s| !s.is_empty())?;
    let display_name = v.get("DisplayName").and_then(|d| d.as_str()).unwrap_or_default().to_string();
    Some(EpicInstall { display_name, install_location: PathBuf::from(location) })
}

/// What Windows discovery needs from the registry and the environment, gathered by
/// [`windows_hints`] (or written by hand in tests).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowsHints {
    /// Steam's install folder: `HKCU\Software\Valve\Steam` `SteamPath`, then
    /// `HKLM\SOFTWARE\WOW6432Node\Valve\Steam` and `HKLM\SOFTWARE\Valve\Steam` `InstallPath`.
    pub steam_roots: Vec<PathBuf>,
    /// Standalone clients: the subkey name under `Software\GrindingGearGames` (HKCU, HKLM,
    /// and their `WOW6432Node`), e.g. `Path of Exile 2`, with its `InstallLocation`.
    pub standalone: Vec<(String, PathBuf)>,
    /// Kakao Games clients: `HKCU\Software\Kakaogames\POE{,2}`, then `...\DaumGames\POE{,2}`, `InstallPath`.
    pub kakao: Vec<(Game, PathBuf)>,
    /// `%ProgramFiles(x86)%` and `%ProgramFiles%`: default install folders.
    pub program_files: Vec<PathBuf>,
    /// `%ProgramData%`: where the Epic Games Launcher keeps its manifests.
    pub program_data: Option<PathBuf>,
}

/// Discovers Windows installs from `hints` (see [`windows_hints`]). `overrides` come first,
/// as in [`locate_logs_in`]. Pure apart from reading the file system, so it runs (and is
/// tested) on any platform.
pub fn locate_logs_windows(hints: &WindowsHints, overrides: &[(Game, PathBuf)]) -> Vec<LogLocation> {
    let mut f = Finder { found: Vec::new(), seen: HashSet::new() };
    f.overrides(overrides);

    // Steam: the install folder is a library and lists the others.
    for root in &hints.steam_roots {
        if !root.is_dir() {
            continue;
        }
        f.windows_steam_library(root);
        for vdf in [["steamapps", "libraryfolders.vdf"], ["config", "libraryfolders.vdf"]] {
            if let Ok(text) = std::fs::read_to_string(root.join(vdf[0]).join(vdf[1])) {
                for lib in parse_library_folders(&text) {
                    f.windows_steam_library(&lib);
                }
            }
        }
    }

    // Standalone client: the registry first, then the folders below `Grinding Gear Games`
    // (the PoE2 installer's default folder is `Path of Exile 2 - poe2_production`).
    for (key, install) in &hints.standalone {
        let game = game_from_name(key).or_else(|| install.file_name().and_then(|n| n.to_str()).and_then(game_from_name));
        if let Some(game) = game {
            f.windows_install(game, install, LocationSource::Standalone);
        }
    }
    for pf in &hints.program_files {
        for dir in subdirs(&pf.join("Grinding Gear Games")) {
            if let Some(game) = dir.file_name().and_then(|n| n.to_str()).and_then(game_from_name) {
                f.windows_install(game, &dir, LocationSource::Standalone);
            }
        }
    }

    for (game, install) in &hints.kakao {
        f.windows_install(*game, install, LocationSource::Kakao);
    }

    // Epic: the launcher's manifests, then its default folders.
    if let Some(data) = &hints.program_data {
        let manifests = data.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
        let mut items: Vec<PathBuf> = std::fs::read_dir(&manifests)
            .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("item"))).collect())
            .unwrap_or_default();
        items.sort();
        for item in items {
            let Some(install) = std::fs::read_to_string(&item).ok().and_then(|t| parse_epic_manifest(&t)) else { continue };
            let folder = install.install_location.file_name().and_then(|n| n.to_str()).and_then(game_from_name);
            if let Some(game) = game_from_name(&install.display_name).or(folder) {
                f.windows_install(game, &install.install_location, LocationSource::Epic);
            }
        }
    }
    for pf in &hints.program_files {
        for (game, dir) in [(Game::Poe1, "PathOfExile"), (Game::Poe2, "PathOfExile2")] {
            f.windows_install(game, &pf.join("Epic Games").join(dir), LocationSource::Epic);
        }
    }
    f.found
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

/// Guesses the game from an explicit path (`…/Path of Exile 2/logs/Client.txt`).
pub fn guess_game(path: &Path) -> Game {
    let squashed: String = path.to_string_lossy().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if squashed.contains("pathofexile2") || squashed.contains("poe2") { Game::Poe2 } else { Game::Poe1 }
}

/// Discovers log files below the given home directory. `overrides` are explicit
/// `Client.txt` paths (with the game they belong to) that are always returned first.
pub fn locate_logs_in(home: &Path, overrides: &[(Game, PathBuf)]) -> Vec<LogLocation> {
    let mut f = Finder { found: Vec::new(), seen: HashSet::new() };
    f.overrides(overrides);

    // Steam: every root is a library itself and lists further libraries.
    for root in STEAM_ROOTS {
        let root = home.join(root);
        if !root.is_dir() {
            continue;
        }
        f.steam_library(&root);
        for vdf in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            if let Ok(text) = std::fs::read_to_string(root.join(vdf)) {
                for lib in parse_library_folders(&text) {
                    f.steam_library(&lib);
                }
            }
        }
    }

    // Wine prefixes: plain Wine, Lutris (~/Games/<name>), Bottles (native + Flatpak), Heroic.
    let mut prefixes = vec![home.join(".wine")];
    for parent in [
        "Games",
        "Games/Heroic/Prefixes",
        "Games/Heroic/Prefixes/default",
        ".local/share/bottles/bottles",
        ".var/app/com.usebottles.bottles/data/bottles/bottles",
        ".local/share/lutris/runners/wine/prefixes",
    ] {
        prefixes.extend(subdirs(&home.join(parent)));
    }
    for prefix in &prefixes {
        f.wine_prefix(prefix);
    }

    // Game folders installed directly by a launcher (Heroic/Epic, manual copies).
    for parent in ["Games", "Games/Heroic", ".var/app/com.heroicgameslauncher.hgl/Games/Heroic"] {
        for dir in subdirs(&home.join(parent)) {
            f.game_dir(&dir);
        }
    }
    f.found
}

/// Discovers log files for the current user (`$HOME`).
pub fn locate_logs() -> Vec<LogLocation> {
    locate_logs_with(&[])
}

/// Like [`locate_logs`] with explicit override paths listed first.
pub fn locate_logs_with(overrides: &[(Game, PathBuf)]) -> Vec<LogLocation> {
    #[cfg(windows)]
    {
        locate_logs_windows(&windows_hints(), overrides)
    }
    #[cfg(not(windows))]
    match std::env::var_os("HOME") {
        Some(home) => locate_logs_in(Path::new(&home), overrides),
        None => locate_logs_in(Path::new("/nonexistent"), overrides),
    }
}

/// Reads the Windows registry and environment for [`locate_logs_windows`]. Empty on other
/// platforms.
pub fn windows_hints() -> WindowsHints {
    #[cfg(windows)]
    {
        registry::hints()
    }
    #[cfg(not(windows))]
    {
        WindowsHints::default()
    }
}

#[cfg(windows)]
mod registry {
    //! Read-only registry access (`RegGetValueW`, `RegEnumKeyExW`). Missing keys and
    //! values are simply skipped.

    use super::WindowsHints;
    use sextant_core::game::Game;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> OsString {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        OsString::from_wide(&buf[..end])
    }

    /// A `REG_SZ` (or expanded `REG_EXPAND_SZ`) value; `None` when absent or empty.
    fn string(root: HKEY, subkey: &str, value: &str) -> Option<OsString> {
        let (subkey, value) = (wide(subkey), wide(value));
        let mut buf: Vec<u16> = vec![0; 260];
        for _ in 0..4 {
            let mut bytes = (buf.len() * 2) as u32;
            // SAFETY: the strings are NUL-terminated; `buf` has `bytes` writable bytes.
            let rc = unsafe { RegGetValueW(root, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, ptr::null_mut(), buf.as_mut_ptr().cast(), &mut bytes) };
            match rc {
                ERROR_SUCCESS => {
                    let s = from_wide(&buf[..(bytes as usize / 2).min(buf.len())]);
                    return (!s.is_empty()).then_some(s);
                }
                ERROR_MORE_DATA => buf.resize((bytes as usize).div_ceil(2) + 1, 0),
                _ => return None,
            }
        }
        None
    }

    /// Names of the direct subkeys.
    fn subkeys(root: HKEY, subkey: &str) -> Vec<String> {
        let path = wide(subkey);
        let mut key: HKEY = ptr::null_mut();
        // SAFETY: `path` is NUL-terminated; `key` receives a handle closed below.
        if unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut out = Vec::new();
        for index in 0.. {
            // Key names are at most 255 characters.
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            // SAFETY: `name` has `len` writable characters; the optional outputs are null.
            let rc = unsafe { RegEnumKeyExW(key, index, name.as_mut_ptr(), &mut len, ptr::null(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
            if rc != ERROR_SUCCESS {
                break; // ERROR_NO_MORE_ITEMS, or an error: stop either way.
            }
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        out
    }

    /// Steam writes `SteamPath` with forward slashes and lower case (`c:/program files (x86)/steam`).
    fn windows_path(s: OsString) -> PathBuf {
        match s.into_string() {
            Ok(s) => PathBuf::from(s.replace('/', "\\")),
            Err(s) => PathBuf::from(s),
        }
    }

    fn env_path(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
    }

    pub fn hints() -> WindowsHints {
        let mut h = WindowsHints::default();
        let push = |list: &mut Vec<PathBuf>, p: PathBuf| {
            if !list.contains(&p) {
                list.push(p);
            }
        };

        for (root, key, value) in [
            (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
        ] {
            if let Some(p) = string(root, key, value) {
                push(&mut h.steam_roots, windows_path(p));
            }
        }

        for (root, base) in [
            (HKEY_CURRENT_USER, r"Software\GrindingGearGames"),
            (HKEY_CURRENT_USER, r"Software\WOW6432Node\GrindingGearGames"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\GrindingGearGames"),
            (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\GrindingGearGames"),
        ] {
            for name in subkeys(root, base) {
                if let Some(p) = string(root, &format!(r"{base}\{name}"), "InstallLocation") {
                    let entry = (name, windows_path(p));
                    if !h.standalone.contains(&entry) {
                        h.standalone.push(entry);
                    }
                }
            }
        }

        for (game, leaf) in [(Game::Poe1, "POE"), (Game::Poe2, "POE2")] {
            // The current Kakao Games starter first, then the older Daum Games one.
            let found = [r"Software\Kakaogames", r"Software\DaumGames"].iter().find_map(|base| string(HKEY_CURRENT_USER, &format!(r"{base}\{leaf}"), "InstallPath"));
            if let Some(p) = found {
                h.kakao.push((game, windows_path(p)));
            }
        }

        let drive = std::env::var("SystemDrive").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "C:".into());
        for (var, fallback) in [("ProgramFiles(x86)", r"Program Files (x86)"), ("ProgramW6432", r"Program Files"), ("ProgramFiles", r"Program Files")] {
            let p = env_path(var).unwrap_or_else(|| PathBuf::from(format!(r"{drive}\{fallback}")));
            push(&mut h.program_files, p);
        }
        h.program_data = Some(env_path("ProgramData").unwrap_or_else(|| PathBuf::from(format!(r"{drive}\ProgramData"))));
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"").unwrap();
    }

    #[test]
    fn parses_library_folders_vdf() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/home/u/.local/share/Steam"
		"label"		""
		"contentid"		"123"
		"apps"
		{
			"238960"		"41234567890"
		}
	}
	"1"
	{
		"path"		"/mnt/games/Steam \"Library\""
	}
}
"#;
        assert_eq!(
            parse_library_folders(vdf),
            vec![PathBuf::from("/home/u/.local/share/Steam"), PathBuf::from("/mnt/games/Steam \"Library\"")]
        );
        let legacy = "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\"1700000000\"\n\t\"1\"\t\"/mnt/ssd/SteamLibrary\"\n}\n";
        assert_eq!(parse_library_folders(legacy), vec![PathBuf::from("/mnt/ssd/SteamLibrary")]);
    }

    #[test]
    fn finds_steam_installs_in_all_libraries() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let ext = tmp.path().join("mnt/SteamLibrary");
        let root = home.join(".local/share/Steam");
        touch(&root.join("steamapps/common/Path of Exile/logs/Client.txt"));
        // PoE2 installed in a second library but never started: no log yet.
        fs::create_dir_all(ext.join("steamapps/common/Path of Exile 2")).unwrap();
        fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n", root.display(), ext.display()),
        )
        .unwrap();
        // ~/.steam/steam is usually a symlink to the same root: must not duplicate.
        fs::create_dir_all(home.join(".steam")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, home.join(".steam/steam")).unwrap();

        let found = locate_logs_in(&home, &[]);
        assert_eq!(found.len(), 2, "{found:#?}");
        let poe1 = found.iter().find(|l| l.game == Game::Poe1).unwrap();
        assert!(poe1.exists && poe1.source == LocationSource::Steam);
        assert!(poe1.path.ends_with("steamapps/common/Path of Exile/logs/Client.txt"));
        let poe2 = found.iter().find(|l| l.game == Game::Poe2).unwrap();
        assert!(!poe2.exists);
        assert_eq!(poe2.path, ext.join("steamapps/common/Path of Exile 2/logs/Client.txt"));
    }

    #[test]
    fn finds_flatpak_steam_wine_prefixes_and_launcher_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        touch(&home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"));
        touch(&home.join("Games/path-of-exile/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile/logs/Client.txt"));
        touch(&home.join(".var/app/com.usebottles.bottles/data/bottles/bottles/PoE/drive_c/Program Files/Grinding Gear Games/Path of Exile 2/logs/Client.txt"));
        touch(&home.join("Games/Heroic/PathOfExile/logs/Client.txt"));
        touch(&home.join("Games/Heroic/SomethingElse/logs/Client.txt"));

        let found = locate_logs_in(home, &[]);
        let kinds: Vec<(Game, LocationSource)> = found.iter().map(|l| (l.game, l.source)).collect();
        assert_eq!(
            kinds,
            vec![
                (Game::Poe2, LocationSource::Steam),
                (Game::Poe1, LocationSource::WinePrefix),
                (Game::Poe2, LocationSource::WinePrefix),
                (Game::Poe1, LocationSource::GamesDir),
            ],
            "{found:#?}"
        );
        assert!(found.iter().all(|l| l.exists));
    }

    #[test]
    fn finds_the_poe2_installers_own_folder_name_in_a_wine_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let log = home.join("Games/path-of-exile/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile 2 - poe2_production/logs/Client.txt");
        touch(&log);
        let found = locate_logs_in(home, &[]);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!((found[0].game, found[0].source, found[0].exists), (Game::Poe2, LocationSource::WinePrefix, true));
        assert_eq!(found[0].path, log);
    }

    #[test]
    fn overrides_come_first_and_are_not_duplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let steam_log = home.join(".local/share/Steam/steamapps/common/Path of Exile/logs/Client.txt");
        touch(&steam_log);
        let custom = home.join("custom/Path of Exile 2/logs/Client.txt");
        let found = locate_logs_in(home, &[(Game::Poe1, steam_log.clone()), (guess_game(&custom), custom.clone())]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].source, LocationSource::Override);
        assert_eq!(found[0].path, steam_log);
        assert_eq!((found[1].game, found[1].exists), (Game::Poe2, false));
        assert_eq!(guess_game(Path::new("/x/Path of Exile/logs/Client.txt")), Game::Poe1);
    }

    #[test]
    fn empty_home_finds_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(locate_logs_in(tmp.path(), &[]).is_empty());
    }

    #[test]
    fn picks_the_log_written_most_recently() {
        let home = tempfile::tempdir().unwrap();
        let steam = home.path().join(".local/share/Steam/steamapps/common/Path of Exile/logs/Client.txt");
        let wine = home.path().join(".wine/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile/logs/Client.txt");
        let poe2 = home.path().join(".local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt");
        for p in [&steam, &wine, &poe2] {
            touch(p);
        }
        fs::write(&wine, b"played here").unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(86_400);
        fs::File::options().write(true).open(&steam).unwrap().set_modified(old).unwrap();
        fs::File::options().write(true).open(&poe2).unwrap().set_modified(old - std::time::Duration::from_secs(60)).unwrap();

        let found = locate_logs_in(home.path(), &[]);
        assert_eq!(found.len(), 3);
        // The Steam install is listed first, but the Wine one is the one in use.
        assert_eq!(found[0].path, steam);
        let picked = pick_log(&found, Game::Poe1).unwrap();
        assert_eq!((picked.path.clone(), picked.size), (wine.clone(), Some(11)));
        assert_eq!(pick_log(&found, Game::Poe2).unwrap().path, poe2);
        assert_eq!(most_recent_log(&found).unwrap().path, wine);
        // An override always wins, even when it does not exist yet.
        let custom = home.path().join("custom/Client.txt");
        let found = locate_logs_in(home.path(), &[(Game::Poe1, custom.clone())]);
        let picked = pick_log(&found, Game::Poe1).unwrap();
        assert_eq!((picked.path.clone(), picked.exists, picked.modified), (custom, false, None));
        // The snapshot can be refreshed.
        let mut loc = found.iter().find(|l| l.path == steam).unwrap().clone();
        fs::write(&steam, b"now this one").unwrap();
        loc.refresh();
        assert_eq!(loc.size, Some(12));
        assert!(pick_log(&[], Game::Poe1).is_none() && most_recent_log(&[]).is_none());
    }

    #[test]
    fn parses_windows_library_folders_and_app_manifests() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t\t\"apps\"\n\t\t{\n\t\t\t\"2694490\"\t\t\"1\"\n\t\t}\n\t}\n}\n";
        assert_eq!(parse_library_folders(vdf), vec![PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
        let legacy = "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\"1700000000\"\n\t\"ContentStatsID\"\t\"-1\"\n\t\"1\"\t\"E:\\\\Games\\\\Steam\"\n\t\"2\"\t\"\\\\\\\\nas\\\\steam\"\n}\n";
        assert_eq!(parse_library_folders(legacy), vec![PathBuf::from(r"E:\Games\Steam"), PathBuf::from(r"\\nas\steam")]);

        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"2694490\"\n\t\"name\"\t\t\"Path of Exile 2\"\n\t\"installdir\"\t\t\"Path of Exile 2\"\n}\n";
        assert_eq!(parse_app_manifest_installdir(acf).as_deref(), Some("Path of Exile 2"));
        assert_eq!(parse_app_manifest_installdir("\"AppState\"\n{\n\t\"installdir\"\t\t\"\"\n}"), None);
        assert_eq!((steam_app_id(Game::Poe1), steam_app_id(Game::Poe2)), (238_960, 2_694_490));
    }

    #[test]
    fn parses_epic_manifests() {
        let item = r#"{"FormatVersion": 0, "DisplayName": "Path of Exile 2", "AppName": "x", "InstallLocation": "C:\\Program Files\\Epic Games\\PathOfExile2", "LaunchExecutable": "PathOfExile.exe"}"#;
        assert_eq!(
            parse_epic_manifest(item),
            Some(EpicInstall { display_name: "Path of Exile 2".into(), install_location: PathBuf::from(r"C:\Program Files\Epic Games\PathOfExile2") })
        );
        assert_eq!(parse_epic_manifest(r#"{"DisplayName": "Other", "InstallLocation": ""}"#), None);
        assert_eq!(parse_epic_manifest("not json"), None);
    }

    #[test]
    fn game_names_are_recognised() {
        assert_eq!(game_from_name("Path of Exile 2 - poe2_production"), Some(Game::Poe2));
        assert_eq!(game_from_name("PathOfExile2"), Some(Game::Poe2));
        assert_eq!(game_from_name("Path of Exile"), Some(Game::Poe1));
        assert_eq!(game_from_name("PathOfExile"), Some(Game::Poe1));
        assert_eq!(game_from_name("Steam"), None);
    }

    /// Windows discovery from injected registry values, on a fake drive in a temp folder.
    #[test]
    fn finds_windows_installs_from_hints() {
        let tmp = tempfile::tempdir().unwrap();
        let c = tmp.path().join("C");
        let d = tmp.path().join("D");
        let steam = c.join("Program Files (x86)").join("Steam");
        let library = d.join("SteamLibrary");
        // Steam: PoE1 in the main library (log present); PoE2 in a second library under a
        // folder named by its app manifest, never started.
        touch(&log_path(&steam.join("steamapps").join("common").join("Path of Exile"), CLIENT_LOG));
        fs::create_dir_all(library.join("steamapps").join("common").join("PoE2 Custom")).unwrap();
        fs::write(library.join("steamapps").join("appmanifest_2694490.acf"), "\"AppState\"\n{\n\t\"installdir\"\t\t\"PoE2 Custom\"\n}\n").unwrap();
        fs::write(
            steam.join("steamapps").join("libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n", steam.display(), library.display()),
        )
        .unwrap();
        // Standalone PoE2 in the installer's default folder, found by the folder scan, and a
        // standalone PoE1 named only by the registry.
        let pf86 = c.join("Program Files (x86)");
        let poe2_standalone = pf86.join("Grinding Gear Games").join("Path of Exile 2 - poe2_production");
        touch(&log_path(&poe2_standalone, CLIENT_LOG));
        let poe1_registry = d.join("Games").join("PoE");
        touch(&log_path(&poe1_registry, CLIENT_LOG));
        // Kakao client (Korea): KakaoClient.txt.
        let kakao = c.join("Kakao Games").join("POE2");
        touch(&log_path(&kakao, KAKAO_CLIENT_LOG));
        // Epic: one manifest for PoE1, plus an unrelated game.
        let program_data = c.join("ProgramData");
        let manifests = program_data.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
        let epic_poe1 = c.join("Program Files").join("Epic Games").join("PathOfExile");
        touch(&log_path(&epic_poe1, CLIENT_LOG));
        fs::create_dir_all(&manifests).unwrap();
        fs::write(manifests.join("A.item"), serde_json::json!({"DisplayName": "Path of Exile", "InstallLocation": epic_poe1}).to_string()).unwrap();
        fs::write(manifests.join("B.item"), serde_json::json!({"DisplayName": "Fortnite", "InstallLocation": c.join("Fortnite")}).to_string()).unwrap();

        let hints = WindowsHints {
            steam_roots: vec![steam.clone(), c.join("missing Steam")],
            standalone: vec![("Path of Exile".into(), poe1_registry.clone()), ("Path of Exile 2".into(), poe2_standalone.clone())],
            kakao: vec![(Game::Poe2, kakao.clone())],
            program_files: vec![pf86.clone(), c.join("Program Files")],
            program_data: Some(program_data),
        };
        let custom = d.join("custom").join("Client.txt");
        let found = locate_logs_windows(&hints, &[(Game::Poe1, custom.clone())]);
        let got: Vec<(Game, LocationSource, PathBuf, bool)> = found.iter().map(|l| (l.game, l.source, l.path.clone(), l.exists)).collect();
        assert_eq!(
            got,
            vec![
                (Game::Poe1, LocationSource::Override, custom, false),
                (Game::Poe1, LocationSource::Steam, log_path(&steam.join("steamapps").join("common").join("Path of Exile"), CLIENT_LOG), true),
                (Game::Poe2, LocationSource::Steam, log_path(&library.join("steamapps").join("common").join("PoE2 Custom"), CLIENT_LOG), false),
                (Game::Poe1, LocationSource::Standalone, log_path(&poe1_registry, CLIENT_LOG), true),
                (Game::Poe2, LocationSource::Standalone, log_path(&poe2_standalone, CLIENT_LOG), true),
                (Game::Poe2, LocationSource::Kakao, log_path(&kakao, KAKAO_CLIENT_LOG), true),
                (Game::Poe1, LocationSource::Epic, log_path(&epic_poe1, CLIENT_LOG), true),
            ],
            "{found:#?}"
        );
        // A standalone install that also has a Kakao log lists both, and the two do not
        // collapse into one entry.
        touch(&log_path(&poe1_registry, KAKAO_CLIENT_LOG));
        let found = locate_logs_windows(&WindowsHints { standalone: vec![("Path of Exile".into(), poe1_registry.clone())], ..WindowsHints::default() }, &[]);
        assert_eq!(found.iter().map(|l| l.path.clone()).collect::<Vec<_>>(), vec![log_path(&poe1_registry, CLIENT_LOG), log_path(&poe1_registry, KAKAO_CLIENT_LOG)]);
        assert!(locate_logs_windows(&WindowsHints::default(), &[]).is_empty());
        #[cfg(not(windows))]
        assert_eq!(windows_hints(), WindowsHints::default());
    }
}
