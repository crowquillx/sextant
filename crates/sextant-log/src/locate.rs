//! Finding `Client.txt` for both games on a Linux machine.

use sextant_core::game::Game;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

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
            let legacy = !key.is_empty() && key.chars().all(|c| c.is_ascii_digit()) && value.starts_with('/');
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
    fn add(&mut self, game: Game, path: PathBuf, source: LocationSource, require_install: bool) {
        let exists = path.is_file();
        // `<install>/logs/Client.txt`: the install directory must exist.
        let install = path.parent().and_then(Path::parent);
        if !exists && (require_install && !install.is_some_and(Path::is_dir)) {
            return;
        }
        let key = std::fs::canonicalize(&path)
            .or_else(|_| install.map(std::fs::canonicalize).unwrap_or_else(|| Ok(path.clone())).map(|d| d.join("logs/Client.txt")))
            .unwrap_or_else(|_| path.clone());
        if self.seen.insert(key) {
            self.found.push(LogLocation { game, path, source, exists });
        }
    }

    fn steam_library(&mut self, library: &Path) {
        for game in Game::ALL {
            let path = library.join("steamapps/common").join(game_dir_name(game)).join("logs/Client.txt");
            self.add(game, path, LocationSource::Steam, true);
        }
    }

    fn wine_prefix(&mut self, prefix: &Path) {
        let drive_c = prefix.join("drive_c");
        if !drive_c.is_dir() {
            return;
        }
        for program_files in ["Program Files (x86)", "Program Files"] {
            for game in Game::ALL {
                let path = drive_c.join(program_files).join("Grinding Gear Games").join(game_dir_name(game)).join("logs/Client.txt");
                self.add(game, path, LocationSource::WinePrefix, true);
            }
        }
    }

    /// A directory that may itself be a game install (`<dir>/logs/Client.txt`).
    fn game_dir(&mut self, dir: &Path) {
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { return };
        let squashed: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        let game = if squashed.contains("pathofexile2") || squashed == "poe2" {
            Game::Poe2
        } else if squashed.contains("pathofexile") || squashed == "poe" || squashed == "poe1" {
            Game::Poe1
        } else {
            return;
        };
        let path = dir.join("logs/Client.txt");
        if path.is_file() {
            self.add(game, path, LocationSource::GamesDir, false);
        }
    }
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
    for (game, path) in overrides {
        let exists = path.is_file();
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
        if f.seen.insert(key) {
            f.found.push(LogLocation { game: *game, path: path.clone(), source: LocationSource::Override, exists });
        }
    }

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
    match std::env::var_os("HOME") {
        Some(home) => locate_logs_in(Path::new(&home), overrides),
        None => locate_logs_in(Path::new("/nonexistent"), overrides),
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
}
