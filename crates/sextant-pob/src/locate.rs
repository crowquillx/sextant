//! Finding the Path of Building the player has installed.
//!
//! Path of Building Community (Path of Exile 1) and Path of Building PoE2 are separate programs
//! with the same layout. An install is recognised by its `manifest.xml`, which names the
//! project's repository, and by PoB's `Launch.lua`. Repackaged copies such as PoB Redux leave the
//! repository out; `GameVersions.lua` tells their game. Two layouts exist:
//!
//! - the installed one, made by PoB's Windows installer and by rusty-path-of-building:
//!   `manifest.xml`, `Launch.lua`, `Modules/`, … in one folder, PoB's Lua libraries in `lua/`;
//! - a copy of the repository (the AUR package, a developer checkout): `manifest.xml` at the top,
//!   the program in `src/`, the libraries in `runtime/lua/`.
//!
//! Looked for, in this order: the folder set in Sextant's settings; on Windows `%APPDATA%`,
//! `%LOCALAPPDATA%\Programs` and the program folders; on Linux and macOS rusty-path-of-building
//! (also as the Flathub app `community.pathofbuilding.PathOfBuilding`), packages in `/opt`, and
//! the Windows program inside Wine prefixes: `$WINEPREFIX`, `~/.wine`, Lutris and Heroic games in
//! `~/Games`, Bottles (also as a Flatpak) and Steam's Proton prefixes (also Flatpak Steam). Last,
//! and only used when none of those is there, the copies inside the PoB Redux package.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use sextant_core::Game;

/// Where an install was found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallKind {
    /// The folder set in Sextant's settings.
    Configured,
    /// Installed on Windows itself.
    Windows,
    /// The Windows program inside a Wine or Proton prefix.
    Wine { prefix: PathBuf },
    /// Downloaded by rusty-path-of-building, natively or as its Flatpak.
    Rusty,
    /// A distribution package such as the AUR's, or another copy of the repository.
    Package,
    /// The copy inside PoB Redux, a separate program built on a changed Path of Building.
    Redux,
}

/// One Path of Building on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub game: Game,
    /// The folder with `manifest.xml`.
    pub root: PathBuf,
    /// The folder with `Launch.lua`: `root` itself or its `src`.
    pub script_dir: PathBuf,
    /// PoB's Lua libraries (`xml.lua`, `dkjson.lua`, …), when they are not next to `Launch.lua`.
    pub lua_dir: Option<PathBuf>,
    /// The version in `manifest.xml`, such as `2.69.1`.
    pub version: String,
    pub kind: InstallKind,
}

/// Why a folder is not a Path of Building to use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAnInstall {
    Missing,
    /// No `manifest.xml` with `Launch.lua` beside it or in `src`.
    NotPob,
    /// It is the Path of Building for the other game.
    OtherGame(Game),
}

impl std::fmt::Display for NotAnInstall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotAnInstall::Missing => f.write_str("the folder does not exist"),
            NotAnInstall::NotPob => f.write_str("there is no Path of Building in it (no manifest.xml with Launch.lua)"),
            NotAnInstall::OtherGame(Game::Poe1) => f.write_str("it is Path of Building for Path of Exile 1"),
            NotAnInstall::OtherGame(Game::Poe2) => f.write_str("it is Path of Building for Path of Exile 2"),
        }
    }
}

/// Reads a folder the player chose. It may be PoB's own folder, a repository copy or its `src`.
pub fn inspect(dir: &Path, game: Game) -> Result<Install, NotAnInstall> {
    if !dir.is_dir() {
        return Err(NotAnInstall::Missing);
    }
    let install = read_install(dir, InstallKind::Configured).ok_or(NotAnInstall::NotPob)?;
    if install.game != game {
        return Err(NotAnInstall::OtherGame(install.game));
    }
    Ok(install)
}

/// Every Path of Building for `game` on this computer, the configured folder first, then the
/// newest version first. PoB Redux's changed copies come after all others, whatever their version.
pub fn find(game: Game, configured: Option<&Path>) -> Vec<Install> {
    find_in(game, configured, &Places::from_env())
}

/// The folders searched, so that tests can point them at a made-up home.
#[derive(Clone, Debug, Default)]
pub struct Places {
    pub home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, `~/.local/share` when unset.
    pub data_home: Option<PathBuf>,
    pub wine_prefix: Option<PathBuf>,
    /// Windows' known folders: `%APPDATA%`, `%LOCALAPPDATA%`, `%ProgramFiles%`, `%ProgramFiles(x86)%`.
    pub app_data: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub program_files: Vec<PathBuf>,
    /// Folders that hold packages, such as `/opt`.
    pub package_roots: Vec<PathBuf>,
    /// PoB Redux's folder, with PoE 2 in `pob` and PoE 1 in `pob1`.
    pub redux: Option<PathBuf>,
}

impl Places {
    pub fn from_env() -> Places {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = var("HOME").or_else(|| var("USERPROFILE"));
        Places {
            data_home: var("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/share"))),
            home,
            wine_prefix: var("WINEPREFIX"),
            app_data: var("APPDATA"),
            local_app_data: var("LOCALAPPDATA"),
            program_files: ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"].iter().filter_map(|k| var(k)).collect(),
            package_roots: if cfg!(unix) { vec!["/opt".into(), "/usr/share".into(), "/usr/local/share".into()] } else { Vec::new() },
            redux: cfg!(target_os = "linux").then(|| "/usr/lib/PoB Redux".into()),
        }
    }
}

/// Folder names that are worth opening: PoB's installer uses `Path of Building Community` and
/// `Path of Building Community (PoE2)`, packages `PathOfBuildingCommunity` and the like.
fn looks_like_pob(name: &str) -> bool {
    let n: String = name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    n.contains("pathofbuilding") || n.starts_with("pob")
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    out.sort();
    out
}

fn pob_children(dir: &Path) -> impl Iterator<Item = PathBuf> {
    children(dir).into_iter().filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(looks_like_pob))
}

/// Wine prefixes: folders with a `drive_c`.
fn wine_prefixes(p: &Places) -> Vec<PathBuf> {
    let mut out = Vec::new();
    out.extend(p.wine_prefix.clone());
    let Some(home) = &p.home else { return out };
    out.push(home.join(".wine"));
    // Lutris installs each game in its own prefix in ~/Games; Heroic keeps them in Prefixes.
    out.extend(children(&home.join("Games")));
    out.extend(children(&home.join("Games/Heroic/Prefixes")));
    for bottles in [".local/share/bottles/bottles", ".var/app/com.usebottles.bottles/data/bottles/bottles"] {
        out.extend(children(&home.join(bottles)));
    }
    for steam in [
        ".steam/steam",
        ".local/share/Steam",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ".var/app/com.valvesoftware.Steam/data/Steam",
    ] {
        out.extend(children(&home.join(steam).join("steamapps/compatdata")).into_iter().map(|d| d.join("pfx")));
    }
    out.retain(|d| d.join("drive_c").is_dir());
    out
}

/// Where Windows programs put themselves, under a Windows user folder or a `drive_c`.
fn windows_dirs(drive_c: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for user in children(&drive_c.join("users")) {
        for sub in ["AppData/Roaming", "Application Data", "AppData/Local/Programs", "AppData/Local", "Desktop", "Documents"] {
            out.push(user.join(sub));
        }
    }
    for sub in ["Program Files", "Program Files (x86)", "Games", ""] {
        out.push(drive_c.join(sub));
    }
    out
}

/// The folders that may be an install, with how they were found.
fn candidates(p: &Places) -> Vec<(PathBuf, InstallKind)> {
    let mut out = Vec::new();
    let mut windows: Vec<PathBuf> = Vec::new();
    windows.extend(p.app_data.clone());
    windows.extend(p.local_app_data.as_ref().map(|d| d.join("Programs")));
    windows.extend(p.program_files.iter().cloned());
    for dir in windows {
        out.extend(pob_children(&dir).map(|d| (d, InstallKind::Windows)));
    }
    for game in ["1", "2"] {
        let name = format!("RustyPathOfBuilding{game}");
        out.extend(p.data_home.as_ref().map(|d| (d.join(&name), InstallKind::Rusty)));
        out.extend(p.home.as_ref().map(|h| (h.join(".var/app/community.pathofbuilding.PathOfBuilding/data").join(&name), InstallKind::Rusty)));
    }
    for root in &p.package_roots {
        out.extend(pob_children(root).map(|d| (d, InstallKind::Package)));
    }
    for prefix in wine_prefixes(p) {
        for dir in windows_dirs(&prefix.join("drive_c")) {
            out.extend(pob_children(&dir).map(|d| (d, InstallKind::Wine { prefix: prefix.clone() })));
        }
    }
    if let Some(redux) = &p.redux {
        out.extend(["pob", "pob1"].map(|d| (redux.join(d), InstallKind::Redux)));
    }
    out
}

/// See [`find`].
pub fn find_in(game: Game, configured: Option<&Path>, places: &Places) -> Vec<Install> {
    let mut found: Vec<Install> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |i: Install, found: &mut Vec<Install>| {
        if i.game == game && seen.insert(fs::canonicalize(&i.root).unwrap_or_else(|_| i.root.clone())) {
            found.push(i);
        }
    };
    if let Some(dir) = configured
        && let Ok(i) = inspect(dir, game)
    {
        add(i, &mut found);
    }
    let first = found.len();
    for (dir, kind) in candidates(places) {
        if let Some(i) = read_install(&dir, kind) {
            add(i, &mut found);
        }
    }
    // Newest first, PoB Redux last; the search order breaks ties. The configured one stays first.
    found[first..].sort_by_key(|i| (i.kind == InstallKind::Redux, std::cmp::Reverse(version_key(&i.version))));
    found
}

fn version_key(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect()
}

/// Reads `dir` as one of the two layouts, or as the `src` folder of a repository copy.
fn read_install(dir: &Path, kind: InstallKind) -> Option<Install> {
    let launch = |d: &Path| d.join("Launch.lua").is_file() && d.join("Modules/Main.lua").is_file();
    let (root, script_dir, lua_dir) = if dir.join("manifest.xml").is_file() && launch(dir) {
        (dir.to_path_buf(), dir.to_path_buf(), Some(dir.join("lua")))
    } else if dir.join("manifest.xml").is_file() && launch(&dir.join("src")) {
        (dir.to_path_buf(), dir.join("src"), Some(dir.join("runtime/lua")))
    } else if launch(dir) && let Some(parent) = dir.parent().filter(|p| p.join("manifest.xml").is_file()) {
        (parent.to_path_buf(), dir.to_path_buf(), Some(parent.join("runtime/lua")))
    } else {
        return None;
    };
    let manifest = fs::read_to_string(root.join("manifest.xml")).ok()?;
    let game = manifest_game(&manifest).or_else(|| tree_game(&script_dir)).or_else(|| name_game(&root))?;
    Some(Install { game, version: manifest_version(&manifest).unwrap_or_default(), lua_dir: lua_dir.filter(|d| d.is_dir()), script_dir, root, kind })
}

/// The game from the repository the manifest downloads updates from.
fn manifest_game(manifest: &str) -> Option<Game> {
    if manifest.contains("PathOfBuilding-PoE2") {
        Some(Game::Poe2)
    } else if manifest.contains("PathOfBuildingCommunity/PathOfBuilding/") || manifest.contains("/PathOfBuilding/{branch}") {
        Some(Game::Poe1)
    } else {
        None
    }
}

/// A manifest without its download sources: told by the oldest passive tree PoB lists in
/// `GameVersions.lua`, `0_1` for Path of Exile 2 and `2_6` for Path of Exile 1.
fn tree_game(script_dir: &Path) -> Option<Game> {
    let text = fs::read_to_string(script_dir.join("GameVersions.lua")).ok()?;
    let list = text.lines().find_map(|l| l.trim_start().strip_prefix("treeVersionList")?.trim_start().strip_prefix('='))?;
    let (major, _) = list.split('"').nth(1)?.split_once('_')?;
    Some(if major.parse::<u32>().ok()? == 0 { Game::Poe2 } else { Game::Poe1 })
}

/// Neither says: guessed from the folder's name.
fn name_game(root: &Path) -> Option<Game> {
    let name = root.file_name()?.to_str()?.to_lowercase();
    if name.contains("poe2") || name.ends_with('2') {
        Some(Game::Poe2)
    } else if looks_like_pob(&name) || name.ends_with('1') {
        Some(Game::Poe1)
    } else {
        None
    }
}

fn manifest_version(manifest: &str) -> Option<String> {
    let at = manifest.find("<Version")?;
    let rest = &manifest[at..manifest[at..].find('>').map_or(manifest.len(), |e| at + e)];
    let start = rest.find("number=")? + "number=".len();
    let quote = rest[start..].chars().next()?;
    let value = &rest[start + 1..];
    Some(value[..value.find(quote)?].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST1: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<PoBVersion>
	<Version number="2.69.1" branch="master" platform="win32" />
	<Source part="default" url="https://raw.githubusercontent.com/PathOfBuildingCommunity/PathOfBuilding/{branch}/" />
</PoBVersion>"#;
    const MANIFEST2: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<PoBVersion>
	<Version number='0.26.0' />
	<Source part="default" url="https://raw.githubusercontent.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/{branch}/" />
</PoBVersion>"#;

    fn file(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The installed layout: everything in one folder.
    fn installed(dir: &Path, manifest: &str) {
        file(&dir.join("manifest.xml"), manifest);
        file(&dir.join("Launch.lua"), "");
        file(&dir.join("Modules/Main.lua"), "");
        file(&dir.join("lua/xml.lua"), "");
    }

    /// A copy of the repository.
    fn checkout(dir: &Path, manifest: &str) {
        file(&dir.join("manifest.xml"), manifest);
        file(&dir.join("src/Launch.lua"), "");
        file(&dir.join("src/Modules/Main.lua"), "");
        file(&dir.join("runtime/lua/xml.lua"), "");
    }

    fn places(home: &Path) -> Places {
        Places { home: Some(home.into()), data_home: Some(home.join(".local/share")), package_roots: vec![home.join("opt")], ..Places::default() }
    }

    #[test]
    fn manifests_name_the_game_and_version() {
        assert_eq!(manifest_game(MANIFEST1), Some(Game::Poe1));
        assert_eq!(manifest_game(MANIFEST2), Some(Game::Poe2));
        assert_eq!(manifest_version(MANIFEST1).as_deref(), Some("2.69.1"));
        assert_eq!(manifest_version(MANIFEST2).as_deref(), Some("0.26.0"));
        assert_eq!(manifest_version("<PoBVersion/>"), None);
        assert!(version_key("2.69.1") > version_key("2.9.10"));
    }

    #[test]
    fn both_layouts_and_the_src_folder_are_read() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("Path of Building Community");
        installed(&a, MANIFEST1);
        let i = inspect(&a, Game::Poe1).unwrap();
        assert_eq!((i.script_dir.as_path(), i.lua_dir.as_deref()), (a.as_path(), Some(a.join("lua").as_path())));
        assert_eq!(i.version, "2.69.1");

        let b = t.path().join("PathOfBuilding-PoE2");
        checkout(&b, MANIFEST2);
        let i = inspect(&b, Game::Poe2).unwrap();
        assert_eq!((i.root.as_path(), i.script_dir.as_path()), (b.as_path(), b.join("src").as_path()));
        assert_eq!(i.lua_dir, Some(b.join("runtime/lua")));
        // Choosing src finds the same install.
        assert_eq!(inspect(&b.join("src"), Game::Poe2).unwrap().root, b);

        assert_eq!(inspect(&b, Game::Poe1), Err(NotAnInstall::OtherGame(Game::Poe2)));
        assert_eq!(inspect(t.path(), Game::Poe1), Err(NotAnInstall::NotPob));
        assert_eq!(inspect(&t.path().join("nowhere"), Game::Poe1), Err(NotAnInstall::Missing));
    }

    #[test]
    fn a_manifest_without_sources_is_told_by_the_trees() {
        // PoB Redux: PoE 2 in `pob`, PoE 1 in `pob1`, neither manifest naming a repository.
        let bare = r#"<PoBVersion><Version number="0.27.0" branch="release" platform="win32" /></PoBVersion>"#;
        let versions = |list: &str| format!("---@type string[]\ntreeVersionList = {{ {list} }}\nlatestTreeVersion = treeVersionList[#treeVersionList]\n");
        let t = tempfile::tempdir().unwrap();
        let (two, one) = (t.path().join("pob"), t.path().join("pob1"));
        installed(&two, bare);
        file(&two.join("GameVersions.lua"), &versions(r#""0_1", "0_2", "1_0""#));
        installed(&one, bare);
        file(&one.join("GameVersions.lua"), &versions(r#""2_6", "3_6", "3_30""#));
        assert_eq!(inspect(&two, Game::Poe2).unwrap().version, "0.27.0");
        assert_eq!(inspect(&two, Game::Poe1), Err(NotAnInstall::OtherGame(Game::Poe2)));
        assert!(inspect(&one, Game::Poe1).is_ok());

        // A repository copy keeps the file in `src`, and the trees win over the folder's name.
        let named = t.path().join("PathOfBuilding2");
        checkout(&named, bare);
        assert!(inspect(&named, Game::Poe2).is_ok());
        file(&named.join("src/GameVersions.lua"), &versions(r#""2_6", "3_6""#));
        assert!(inspect(&named, Game::Poe1).is_ok());
        // A list that cannot be read leaves the name to decide.
        file(&named.join("src/GameVersions.lua"), "treeVersionList = {}\n");
        assert!(inspect(&named, Game::Poe2).is_ok());
    }

    #[test]
    fn wine_proton_bottles_rusty_flatpak_and_packages_are_found() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        // PoB's installer in ~/.wine, the PoE2 one in a Proton prefix.
        installed(&home.join(".wine/drive_c/users/steamuser/AppData/Roaming/Path of Building Community"), MANIFEST1);
        let proton = home.join(".local/share/Steam/steamapps/compatdata/2694490/pfx");
        installed(&proton.join("drive_c/users/steamuser/AppData/Roaming/Path of Building Community (PoE2)"), MANIFEST2);
        // A Bottles bottle (Flatpak) with an older portable copy in Program Files.
        installed(&home.join(".var/app/com.usebottles.bottles/data/bottles/bottles/PoE/drive_c/Program Files/Path of Building"), &MANIFEST1.replace("2.69.1", "2.60.0"));
        // rusty-path-of-building's Flatpak and the AUR package's repository copy.
        installed(&home.join(".var/app/community.pathofbuilding.PathOfBuilding/data/RustyPathOfBuilding2"), &MANIFEST2.replace("0.26.0", "0.27.1"));
        checkout(&home.join("opt/PathOfBuildingCommunity"), &MANIFEST1.replace("2.69.1", "2.70.0"));
        // Folders that are not PoB are left alone.
        file(&home.join(".wine/drive_c/Program Files/Path of Building Notes/readme.txt"), "");
        installed(&home.join(".wine/drive_c/Program Files/SomethingElse"), MANIFEST1);

        let found = find_in(Game::Poe1, None, &places(home));
        let versions: Vec<_> = found.iter().map(|i| i.version.as_str()).collect();
        assert_eq!(versions, ["2.70.0", "2.69.1", "2.60.0"]);
        assert_eq!(found[0].kind, InstallKind::Package);
        assert_eq!(found[1].kind, InstallKind::Wine { prefix: home.join(".wine") });

        let found = find_in(Game::Poe2, None, &places(home));
        assert_eq!(found.iter().map(|i| i.version.as_str()).collect::<Vec<_>>(), ["0.27.1", "0.26.0"]);
        assert_eq!(found[0].kind, InstallKind::Rusty);
        assert_eq!(found[1].kind, InstallKind::Wine { prefix: proton });
    }

    #[test]
    fn the_configured_folder_comes_first_and_is_not_listed_twice() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        let old = home.join(".local/share/RustyPathOfBuilding1");
        installed(&old, &MANIFEST1.replace("2.69.1", "2.1.0"));
        installed(&home.join(".wine/drive_c/users/me/AppData/Roaming/Path of Building Community"), MANIFEST1);
        let found = find_in(Game::Poe1, Some(&old), &places(home));
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].version.as_str(), &found[0].kind), ("2.1.0", &InstallKind::Configured));
        // A configured folder for the other game is skipped, not used.
        let found = find_in(Game::Poe2, Some(&old), &places(home));
        assert!(found.is_empty());
    }

    #[test]
    fn pob_redux_is_used_only_without_a_regular_install() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        let redux = home.join("lib/PoB Redux");
        for (dir, version, tree) in [("pob", "9.0.0", "0_1"), ("pob1", "9.0.1", "2_6")] {
            installed(&redux.join(dir), &format!(r#"<PoBVersion><Version number="{version}" /></PoBVersion>"#));
            file(&redux.join(dir).join("GameVersions.lua"), &format!("treeVersionList = {{ \"{tree}\" }}\n"));
        }
        let places = Places { redux: Some(redux.clone()), ..places(home) };
        let versions = |game, configured| find_in(game, configured, &places).into_iter().map(|i| i.version).collect::<Vec<_>>();
        assert_eq!(versions(Game::Poe1, None), ["9.0.1"]);
        assert_eq!(versions(Game::Poe2, None), ["9.0.0"]);

        // Regular installs win, though they are older.
        installed(&home.join(".local/share/RustyPathOfBuilding1"), MANIFEST1);
        installed(&home.join(".wine/drive_c/users/me/AppData/Roaming/Path of Building Community (PoE2)"), MANIFEST2);
        assert_eq!(versions(Game::Poe1, None), ["2.69.1", "9.0.1"]);
        assert_eq!(versions(Game::Poe2, None), ["0.26.0", "9.0.0"]);
        // Chosen in the settings, it comes first.
        assert_eq!(versions(Game::Poe1, Some(&redux.join("pob1"))), ["9.0.1", "2.69.1"]);
    }

    #[test]
    fn windows_known_folders_are_searched() {
        let t = tempfile::tempdir().unwrap();
        let roaming = t.path().join("Roaming");
        installed(&roaming.join("Path of Building Community (PoE2)"), MANIFEST2);
        let places = Places { app_data: Some(roaming), ..Places::default() };
        let found = find_in(Game::Poe2, None, &places);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, InstallKind::Windows);
    }
}
