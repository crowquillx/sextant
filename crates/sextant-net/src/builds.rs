//! Importing builds: one download per pasted link, the user's own characters, and the PoE2 Build
//! Planner directory on disk.
//!
//! * [`BuildFetcher`] turns a pasted string into a [`Build`]. Codes and `.build` documents are
//!   parsed locally; a link to a known site (see [`sextant_core::build::classify`]) costs exactly
//!   one document, a Mobalytics guide at most two. Requests carry a `User-Agent` and an `Accept`
//!   header (and a `Content-Type` for Mobalytics' API) and nothing else: no cookie, no session.
//! * [`find_build_planner_dirs_for_user`], [`planner_build_files`] and [`write_build_file_with`]
//!   handle the game's `BuildPlanner` directory, which PoE2 watches for `*.build` files.
//! * [`CharacterImporter`] reads the user's own characters from the official site (the only
//!   part that sends a session cookie, and only to that site).

use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport, url_encode};
use crate::trade::ClientConfig;
use serde::{Deserialize, Serialize};
use crate::ratelimit::{RateLimiter, retry_after};
use crate::secrets::{Secret, valid_poesessid};
use crate::stash::{CHARACTER_ENDPOINT, STASH_ORIGIN, stash_limiter};
use sextant_core::build::{
    Build, BuildError, BuildFileExport, BuildInput, CharacterEntry, RemoteBuild, RemoteFormat, classify, mobalytics, parse_build_file,
    parse_character, parse_character_list, parse_pob_code, parse_pob_xml, parse_remote, to_build_file_with,
};
use sextant_core::tree::PassiveTree;
use sextant_core::game::Game;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Largest document downloaded for a build link, in bytes.
pub const MAX_BUILD_BYTES: u64 = 4 * 1024 * 1024;

/// Largest `.build` file read from disk, in bytes.
pub const MAX_BUILD_FILE_BYTES: u64 = 4 * 1024 * 1024;

fn build_error(e: BuildError) -> NetError {
    match e {
        BuildError::Empty | BuildError::Unsupported(_) | BuildError::WrongGame(_) | BuildError::NeedsFetch(_) => {
            NetError::InvalidInput(e.to_string())
        }
        other => NetError::Decode(other.to_string()),
    }
}

/// Downloads and parses builds from pasted codes and links.
#[derive(Clone)]
pub struct BuildFetcher {
    transport: Arc<dyn Transport>,
    user_agent: String,
}

impl BuildFetcher {
    /// Fetcher on the real network. Uses only `cfg.user_agent`, `cfg.proxy` and `cfg.timeout`;
    /// the session cookie is ignored. The transport does not follow redirects by itself.
    pub fn new(cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_transport(transport, &cfg.user_agent))
    }

    /// Fetcher on a custom transport, which must implement [`Transport::execute_bytes`] and
    /// must not follow redirects.
    pub fn with_transport(transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self {
            transport,
            user_agent: user_agent.to_string(),
        }
    }

    /// Imports a build from whatever was pasted: a Path of Building code or XML document, a
    /// `.build` JSON document (all parsed without any request), or an `https` link to pobb.in,
    /// pastebin.com, poe.ninja, maxroll.gg, app.solvedexile.com, mobalytics.gg and the other
    /// sites [`classify`] lists.
    ///
    /// A link downloads one document of at most [`MAX_BUILD_BYTES`]. A redirect is followed once
    /// and only to the same host over `https`; any other redirect is an error. A Mobalytics guide
    /// costs two requests when the first does not hold the build itself (see
    /// [`BuildFetcher::fetch_remote`]).
    ///
    /// Fails with [`NetError::InvalidInput`] when the input is not a supported kind (the message
    /// lists what is), [`NetError::Decode`] when the document is not a readable build, and
    /// [`NetError::Http`] / [`NetError::Offline`] / [`NetError::RateLimited`] for transport problems.
    pub fn fetch(&self, input: &str) -> Result<Build, NetError> {
        match classify(input).map_err(build_error)? {
            BuildInput::PobCode(code) => parse_pob_code(&code).map_err(build_error),
            BuildInput::PobXml(xml) => parse_pob_xml(&xml).map_err(build_error),
            BuildInput::BuildFile(json) => parse_build_file(&json).map_err(build_error),
            BuildInput::Remote(remote) => self.fetch_remote(&remote),
        }
    }

    /// Downloads the document behind a classified link and parses it.
    ///
    /// A Mobalytics guide is asked for through the site's GraphQL API (see
    /// [`sextant_core::build::mobalytics`]): first the guide itself, then, unless it carries a
    /// Path of Building code, either the pobb.in (or similar) link the author gave or, for Path of
    /// Exile 2, the Build Planner files of all its variants in one request. When the linked
    /// build cannot be downloaded the variants are read instead.
    pub fn fetch_remote(&self, remote: &RemoteBuild) -> Result<Build, NetError> {
        if remote.format == RemoteFormat::Mobalytics {
            return self.fetch_mobalytics(remote);
        }
        let body = self.download(&remote.fetch_url, &remote.host)?;
        parse_remote(remote, &body).map_err(build_error)
    }

    fn fetch_mobalytics(&self, remote: &RemoteBuild) -> Result<Build, NetError> {
        let request = mobalytics::document_request(remote).map_err(build_error)?;
        let body = self.post(&remote.fetch_url, request, &remote.host)?;
        let doc = mobalytics::parse_document(remote, &body).map_err(build_error)?;
        let linked = match doc.pob() {
            Some(BuildInput::PobCode(code)) => Some(parse_pob_code(&code).map_err(build_error)),
            Some(BuildInput::PobXml(xml)) => Some(parse_pob_xml(&xml).map_err(build_error)),
            // Only sites that serve a code: a guide cannot send Sextant round in circles.
            Some(BuildInput::Remote(pob)) if pob.format == RemoteFormat::PobCode => {
                Some(self.download(&pob.fetch_url, &pob.host).and_then(|body| parse_remote(&pob, &body).map_err(build_error)))
            }
            _ => None,
        };
        match (linked, doc.stages_request()) {
            (Some(Ok(build)), _) => Ok(doc.with_pob(build)),
            (Some(Err(e)), None) => Err(e),
            (_, Some(request)) => {
                let body = self.post(&remote.fetch_url, request, &remote.host)?;
                doc.read_stages(&body).map_err(build_error)
            }
            (None, None) => Err(build_error(doc.nothing_to_read())),
        }
    }

    /// Downloads a build again from where it came from: its page link, else the link Path of
    /// Building imported it from ([`Build::refresh_source`]). The result is a fresh [`Build`];
    /// the caller decides what of the old entry (its name, the user's notes) to keep.
    /// [`NetError::InvalidInput`] when the build has no link that can be downloaded.
    pub fn refresh(&self, build: &Build) -> Result<Build, NetError> {
        let remote = build
            .refresh_source()
            .ok_or_else(|| NetError::InvalidInput("this build was pasted as a code or read from a file, so there is no link to download it from again".into()))?;
        self.fetch_remote(&remote)
    }

    fn get(&self, url: &str) -> Result<crate::http::HttpBytes, NetError> {
        // Deliberately no Cookie header: build sites never see a session.
        let req = HttpRequest::get(url)
            .header("User-Agent", self.user_agent.clone())
            .header("Accept", "text/plain, text/html;q=0.9, */*;q=0.5");
        self.transport.execute_bytes(&req, MAX_BUILD_BYTES)
    }

    /// A `POST` of a JSON body to an API: no redirects. A `400` is passed on as a body, since a
    /// GraphQL API answers a query it does not understand with one, and says why in it.
    fn post(&self, url: &str, body: String, host: &str) -> Result<String, NetError> {
        let req = HttpRequest::post_json(url, body).header("User-Agent", self.user_agent.clone()).header("Accept", "application/json");
        let resp = self.transport.execute_bytes(&req, MAX_BUILD_BYTES)?;
        match resp.status {
            400 => String::from_utf8(resp.body).map_err(|_| NetError::Decode(format!("{host} did not answer with text"))),
            _ => answer(resp, host),
        }
    }

    fn download(&self, url: &str, host: &str) -> Result<String, NetError> {
        let mut resp = self.get(url)?;
        if (300..400).contains(&resp.status) {
            let location = resp.header("location").map(|v| v.trim().to_string());
            let target = location
                .as_deref()
                .and_then(|l| same_host_redirect(l, host))
                .ok_or_else(|| NetError::Http {
                    status: resp.status,
                    message: format!("{host} redirected the build link to another site; it was not followed"),
                })?;
            resp = self.get(&target)?;
        }
        answer(resp, host)
    }
}

/// The body of a build site's answer, or what went wrong.
fn answer(resp: crate::http::HttpBytes, host: &str) -> Result<String, NetError> {
    match resp.status {
        200..=299 => String::from_utf8(resp.body).map_err(|_| NetError::Decode(format!("{host} did not answer with text"))),
        429 => {
            let asked = resp.header("retry-after").and_then(retry_after);
            Err(NetError::RateLimited {
                retry_after: asked.unwrap_or(Duration::from_secs(60)),
                policy: Some(host.to_string()),
                local: false,
            })
        }
        404 | 410 => Err(NetError::Http {
            status: resp.status,
            message: format!("no build was found at this {host} link (it may be mistyped, private or expired)"),
        }),
        // Cloudflare's bot check answers so, with a page meant for a browser.
        403 => Err(NetError::Http {
            status: resp.status,
            message: format!("{host} refused the request; its bot protection may be blocking programs like Sextant"),
        }),
        300..=399 => Err(NetError::Http {
            status: resp.status,
            message: format!("{host} keeps redirecting the build link"),
        }),
        status => Err(NetError::Http {
            status,
            message: format!("{host} could not serve the build"),
        }),
    }
}

/// The absolute URL of a redirect target when it stays on `host` over `https`.
fn same_host_redirect(location: &str, host: &str) -> Option<String> {
    if location.len() > 2048 || location.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return None;
    }
    if location.starts_with('/') && !location.starts_with("//") {
        return Some(format!("https://{host}{location}"));
    }
    let rest = location.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Exact match: user info, ports and look-alike suffixes all fail here.
    (authority == host || authority.strip_prefix("www.") == Some(host)).then(|| location.to_string())
}

// ---------------------------------------------------------------------------------------------
// Characters of the user's own account
// ---------------------------------------------------------------------------------------------

/// Imports the user's own characters from the official site, as Path of Building's
/// "Import from website" does: `character-window/get-characters`, `get-items` and
/// `get-passive-skills`, authenticated by the `POESESSID` cookie.
///
/// The cookie is sent to `https://www.pathofexile.com` and nowhere else, and the requests go
/// through the shared [`stash_limiter`]. The answers are parsed by
/// [`sextant_core::build::parse_character`], which was written against Path of Building's
/// `ImportTab.lua`; none of this could be run against the live site without a session.
#[derive(Clone)]
pub struct CharacterImporter {
    session: Secret,
    user_agent: String,
    realm: String,
    transport: Arc<dyn Transport>,
    limiter: Arc<RateLimiter>,
}

impl std::fmt::Debug for CharacterImporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CharacterImporter").field("session", &self.session).field("realm", &self.realm).finish_non_exhaustive()
    }
}

impl CharacterImporter {
    /// Importer on the real network. `session` is the `POESESSID` value; `cfg.poesessid` is not
    /// used. Fails with [`NetError::InvalidInput`] when `cfg.base_url` is not the official site
    /// or the session id is malformed.
    pub fn new(cfg: &ClientConfig, session: Secret) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout)?);
        Self::with_parts(cfg, session, transport, stash_limiter())
    }

    /// Importer from explicit parts (mock transport, custom limiter); the same checks apply.
    pub fn with_parts(cfg: &ClientConfig, session: Secret, transport: Arc<dyn Transport>, limiter: Arc<RateLimiter>) -> Result<Self, NetError> {
        if cfg.base_url.trim_end_matches('/') != STASH_ORIGIN {
            return Err(NetError::InvalidInput("characters can only be read from https://www.pathofexile.com; refusing to send the session elsewhere".into()));
        }
        if !valid_poesessid(session.expose()) {
            return Err(NetError::InvalidInput("POESESSID must be 32 hexadecimal characters".into()));
        }
        let realm = cfg.realm.clone().filter(|r| !r.trim().is_empty()).unwrap_or_else(|| "pc".into());
        let user_agent = if cfg.user_agent.is_empty() { DEFAULT_USER_AGENT.to_string() } else { cfg.user_agent.clone() };
        Ok(Self { session, user_agent, realm, transport, limiter })
    }

    fn realm_for(&self, game: Game) -> &str {
        if game == Game::Poe2 { "poe2" } else { &self.realm }
    }

    fn send(&self, path_and_query: &str) -> Result<String, NetError> {
        debug_assert!(path_and_query.starts_with('/'));
        // The cookie goes to the official HTTPS host or nowhere: the origin is a constant.
        let req = HttpRequest::get(format!("{STASH_ORIGIN}{path_and_query}"))
            .header("User-Agent", self.user_agent.clone())
            .header("Accept", "application/json")
            .header("Cookie", format!("POESESSID={}", self.session.expose()));
        let resp = self.limiter.run(CHARACTER_ENDPOINT, || self.transport.execute(&req))?;
        let blocked = self.limiter.update(CHARACTER_ENDPOINT, &resp);
        match resp.status {
            429 => Err(NetError::RateLimited { retry_after: blocked.unwrap_or(Duration::from_secs(60)), policy: resp.header("x-rate-limit-policy").map(str::to_string), local: false }),
            _ if !resp.is_success() => Err(crate::trade::session_error(&resp)),
            _ => Ok(resp.body),
        }
    }

    /// The account's characters of a game.
    pub fn characters(&self, game: Game) -> Result<Vec<CharacterEntry>, NetError> {
        let body = self.send(&format!("/character-window/get-characters?realm={}", url_encode(self.realm_for(game))))?;
        parse_character_list(&body).map_err(build_error)
    }

    /// One character as a [`Build`]: equipment and socketed gems from `get-items`, the passive
    /// tree and its jewels from `get-passive-skills`. `account` is the account name with its
    /// discriminator (`Name#1234`); `tree` is the current tree, which tells the class of an
    /// ascended character and which socket each jewel is in.
    pub fn import(&self, game: Game, account: &str, character: &str, tree: Option<&PassiveTree>) -> Result<Build, NetError> {
        let (account, character) = (account.trim(), character.trim());
        if account.is_empty() || character.is_empty() {
            return Err(NetError::InvalidInput("account name and character name are required".into()));
        }
        let query = format!("accountName={}&character={}&realm={}", url_encode(account), url_encode(character), url_encode(self.realm_for(game)));
        let items = self.send(&format!("/character-window/get-items?{query}"))?;
        let passives = self.send(&format!("/character-window/get-passive-skills?{query}"))?;
        let mut build = parse_character(game, Some(&items), Some(&passives), tree).map_err(build_error)?;
        if build.name.is_empty() {
            build.name = character.to_string();
        }
        Ok(build)
    }
}

// ---------------------------------------------------------------------------------------------
// Local .build files
// ---------------------------------------------------------------------------------------------

/// Steam installations relative to the home directory (native, Flatpak, Snap).
const STEAM_ROOTS: &[&str] = &[
    ".local/share/Steam",
    ".steam/steam",
    ".steam/root",
    ".steam/debian-installation",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam",
    ".var/app/com.valvesoftware.Steam/.steam/steam",
    ".var/app/com.valvesoftware.Steam/data/Steam",
    "snap/steam/common/.local/share/Steam",
    "snap/steam/common/.steam/steam",
];

/// Library paths from the text of Steam's `libraryfolders.vdf` (`"path" "<dir>"` lines).
fn library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('"').collect();
            match parts.as_slice() {
                [_, key, _, value, ..] if key.eq_ignore_ascii_case("path") && value.starts_with('/') => {
                    Some(PathBuf::from(value.replace("\\\\", "\\")))
                }
                _ => None,
            }
        })
        .collect()
}

/// Steam app ids whose Proton prefix holds Path of Exile 2, in the order they are listed: the
/// Steam release, then the id GGG's Build Planner documentation names for SteamOS.
const POE2_STEAM_APP_IDS: &[&str] = &["2694490", "2315204395"];

/// Which launcher a Build Planner folder belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannerOrigin {
    /// A folder the user named.
    Chosen,
    /// The user's own document folder (Windows).
    Documents,
    /// A Proton prefix of a Steam library.
    Steam,
    /// A Lutris prefix.
    Lutris,
    /// A Bottles bottle.
    Bottles,
    /// A Heroic Games Launcher prefix.
    Heroic,
    /// A plain Wine prefix (`~/.wine` or `$WINEPREFIX`).
    Wine,
}

impl PlannerOrigin {
    /// Name for display.
    pub fn label(self) -> &'static str {
        match self {
            PlannerOrigin::Chosen => "Chosen folder",
            PlannerOrigin::Documents => "Documents",
            PlannerOrigin::Steam => "Steam",
            PlannerOrigin::Lutris => "Lutris",
            PlannerOrigin::Bottles => "Bottles",
            PlannerOrigin::Heroic => "Heroic",
            PlannerOrigin::Wine => "Wine",
        }
    }
}

/// A `BuildPlanner` folder of Path of Exile 2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannerDir {
    /// The `BuildPlanner` directory. It may not exist yet; [`write_build_file_with`] creates it.
    pub path: PathBuf,
    /// Where it was found.
    pub origin: PlannerOrigin,
    /// Whether the directory exists.
    pub exists: bool,
}

/// The game's document folders inside a Wine prefix (`<prefix>` or `<prefix>/pfx`), for every
/// Windows user of the prefix.
fn documents_in_prefix(prefix: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in [prefix.to_path_buf(), prefix.join("pfx")] {
        let mut users: Vec<PathBuf> = fs::read_dir(base.join("drive_c/users")).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        users.retain(|u| u.file_name().and_then(|n| n.to_str()) != Some("Public"));
        users.sort();
        for user in users {
            for documents in ["Documents", "My Documents"] {
                let dir = user.join(documents).join("My Games/Path of Exile 2");
                if dir.is_dir() {
                    out.push(dir);
                }
            }
        }
    }
    out
}

fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    out.sort();
    out
}

/// Prefix paths named in launcher configuration files: Lutris game files (`prefix: /path`) and
/// Heroic game settings (`"winePrefix": "/path"`).
fn configured_prefixes(dir: &Path, key: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut files: Vec<PathBuf> = fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    files.sort();
    for file in files.into_iter().filter(|f| f.is_file() && fs::metadata(f).is_ok_and(|m| m.len() < 1024 * 1024)) {
        let Ok(text) = fs::read_to_string(&file) else { continue };
        for line in text.lines() {
            let line = line.trim().trim_end_matches(',');
            let Some(rest) = line.strip_prefix(key).or_else(|| line.strip_prefix(&format!("\"{key}\""))) else { continue };
            let value = rest.trim_start().strip_prefix(':').unwrap_or("").trim().trim_matches(['"', '\'']);
            if value.starts_with('/') {
                out.push(PathBuf::from(value));
            }
        }
    }
    out
}

fn find_planner_dirs(home: &Path, chosen: &[PathBuf], documents: Option<&Path>, wine_prefixes: &[PathBuf]) -> Vec<PlannerDir> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<PlannerDir> = Vec::new();
    // `planner` is false for a folder to use as it is, true for the game's document folder.
    let mut add_dir = |dir: PathBuf, planner: bool, origin: PlannerOrigin| {
        // `.steam/steam` is usually a symlink to `.local/share/Steam`: report each real directory once.
        let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(real) {
            let path = if planner { dir.join("BuildPlanner") } else { dir };
            out.push(PlannerDir { exists: path.is_dir(), path, origin });
        }
    };

    // What the user named: the BuildPlanner folder itself, the game's document folder, or a prefix.
    for path in chosen {
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("BuildPlanner")) {
            if let Some(parent) = path.parent() {
                add_dir(parent.to_path_buf(), true, PlannerOrigin::Chosen);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some("Path of Exile 2") {
            add_dir(path.clone(), true, PlannerOrigin::Chosen);
        } else {
            let found = documents_in_prefix(path);
            if found.is_empty() {
                // Not a prefix: taken as the folder to use.
                add_dir(path.clone(), false, PlannerOrigin::Chosen);
            }
            for documents in found {
                add_dir(documents, true, PlannerOrigin::Chosen);
            }
        }
    }

    // Windows: the game runs without a prefix and uses the user's own documents.
    if let Some(dir) = documents.map(|d| d.join("My Games").join("Path of Exile 2")).filter(|d| d.is_dir()) {
        add_dir(dir, true, PlannerOrigin::Documents);
    }

    // Steam: every installation, every library folder, every prefix.
    let mut libraries: Vec<PathBuf> = Vec::new();
    for root in STEAM_ROOTS.iter().map(|r| home.join(r)) {
        if !root.is_dir() {
            continue;
        }
        for vdf in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            if let Ok(text) = fs::read_to_string(root.join(vdf)) {
                libraries.extend(library_paths(&text));
            }
        }
        libraries.push(root);
    }
    let mut steam: Vec<(usize, PathBuf)> = Vec::new();
    for library in libraries {
        for prefix in sub_dirs(&library.join("steamapps/compatdata")) {
            let rank = prefix.file_name().and_then(|n| n.to_str()).and_then(|n| POE2_STEAM_APP_IDS.iter().position(|id| *id == n)).unwrap_or(POE2_STEAM_APP_IDS.len());
            steam.extend(documents_in_prefix(&prefix).into_iter().map(|d| (rank, d)));
        }
    }
    // The game's own prefix first, wherever it was found; a non-Steam shortcut gets another id.
    steam.sort_by_key(|(rank, _)| *rank);
    for (_, documents) in steam {
        add_dir(documents, true, PlannerOrigin::Steam);
    }

    // Heroic: its default prefix folder and the prefixes its game settings name.
    let mut heroic: Vec<PathBuf> = sub_dirs(&home.join("Games/Heroic/Prefixes")).into_iter().flat_map(|d| std::iter::once(d.clone()).chain(sub_dirs(&d))).collect();
    for config in [".config/heroic/GamesConfig", ".var/app/com.heroicgameslauncher.hgl/config/heroic/GamesConfig"] {
        heroic.extend(configured_prefixes(&home.join(config), "winePrefix"));
    }
    for prefix in heroic {
        for documents in documents_in_prefix(&prefix) {
            add_dir(documents, true, PlannerOrigin::Heroic);
        }
    }

    // Lutris: prefixes named in its game files, and its default `~/Games/<game>` folders.
    let mut lutris: Vec<PathBuf> = Vec::new();
    for config in [".config/lutris/games", ".local/share/lutris/games", ".var/app/net.lutris.Lutris/config/lutris/games", ".var/app/net.lutris.Lutris/data/lutris/games"] {
        lutris.extend(configured_prefixes(&home.join(config), "prefix"));
    }
    for game in sub_dirs(&home.join("Games")).into_iter().filter(|g| g.file_name().and_then(|n| n.to_str()) != Some("Heroic")) {
        lutris.extend(sub_dirs(&game));
        lutris.push(game);
    }
    for prefix in lutris {
        for documents in documents_in_prefix(&prefix) {
            add_dir(documents, true, PlannerOrigin::Lutris);
        }
    }

    // Bottles (native and Flatpak).
    for bottles in [".local/share/bottles/bottles", ".var/app/com.usebottles.bottles/data/bottles/bottles"] {
        for bottle in sub_dirs(&home.join(bottles)) {
            for documents in documents_in_prefix(&bottle) {
                add_dir(documents, true, PlannerOrigin::Bottles);
            }
        }
    }

    // Plain Wine.
    for prefix in wine_prefixes.iter().cloned().chain([home.join(".wine")]) {
        for documents in documents_in_prefix(&prefix) {
            add_dir(documents, true, PlannerOrigin::Wine);
        }
    }
    out
}

/// Every `BuildPlanner` folder of Path of Exile 2 under a home directory, with where it was found.
///
/// * `chosen`: folders the user named, listed first whether or not anything is there yet. Each
///   may be the `BuildPlanner` folder itself, the game's `Path of Exile 2` document folder, or a
///   Wine prefix; any other folder is used as it is.
/// * Steam: every installation (native, Flatpak, Snap), every library folder of its
///   `libraryfolders.vdf`, every Proton prefix under `steamapps/compatdata`. The game's own
///   prefixes (app 2694490, then 2315204395) come before others; a non-Steam shortcut has its
///   own id and is found too.
/// * Heroic: `~/Games/Heroic/Prefixes` and the `winePrefix` of its game settings (native and Flatpak).
/// * Lutris: the `prefix` of its game files (native and Flatpak) and `~/Games/<game>`.
/// * Bottles: every bottle (native and Flatpak).
/// * Plain Wine: `~/.wine`.
///
/// Inside a prefix the game's documents are looked for under every Windows user's `Documents`
/// (and `My Documents`) as `My Games/Path of Exile 2`; a prefix counts once that folder exists.
/// Each real directory is reported once, however many links lead to it.
pub fn find_build_planner_dirs(home: &Path, chosen: &[PathBuf]) -> Vec<PlannerDir> {
    find_planner_dirs(home, chosen, None, &[])
}

/// [`find_build_planner_dirs`] for the current user (`$HOME`), also looking in `$WINEPREFIX`
/// and, on Windows, in `documents`, the user's own document folder.
pub fn find_build_planner_dirs_for_user(chosen: &[PathBuf], documents: Option<&Path>) -> Vec<PlannerDir> {
    let wine: Vec<PathBuf> = std::env::var_os("WINEPREFIX").filter(|p| !p.is_empty()).map(PathBuf::from).into_iter().collect();
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => find_planner_dirs(Path::new(&home), chosen, documents, &wine),
        _ => find_planner_dirs(Path::new("/nonexistent"), chosen, documents, &wine),
    }
}

/// A `.build` file found in one of the game's folders.
#[derive(Clone, Debug)]
pub struct PlannerBuildFile {
    /// The folder it is in.
    pub dir: PlannerDir,
    /// The file.
    pub path: PathBuf,
    /// The build, or why the file could not be read.
    pub build: Result<Build, String>,
}

/// Every `.build` file of every folder in `dirs` (see [`find_build_planner_dirs_for_user`]):
/// the builds the game itself would list. What the app shows as "builds in the game's folder".
pub fn planner_build_files(dirs: &[PlannerDir]) -> Vec<PlannerBuildFile> {
    dirs.iter().flat_map(|dir| list_build_files(&dir.path).into_iter().map(move |(path, build)| PlannerBuildFile { dir: dir.clone(), path, build })).collect()
}

/// Every `*.build` file directly inside `dir`, sorted by path, each parsed or with the reason
/// it could not be read. A missing or unreadable directory gives an empty list.
pub fn list_build_files(dir: &Path) -> Vec<(PathBuf, Result<Build, String>)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    paths.retain(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("build")) && p.is_file());
    paths.sort();
    paths
        .into_iter()
        .map(|p| {
            let parsed = read_build_file(&p);
            (p, parsed)
        })
        .collect()
}

fn read_build_file(path: &Path) -> Result<Build, String> {
    let size = fs::metadata(path).map_err(|e| format!("cannot read the file: {e}"))?.len();
    if size > MAX_BUILD_FILE_BYTES {
        return Err(format!("the file is larger than {} MB", MAX_BUILD_FILE_BYTES / (1024 * 1024)));
    }
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read the file: {e}"))?;
    parse_build_file(&text).map_err(|e| e.to_string())
}

/// A file name stem made from a build name: letters, digits, `-` and `_` are kept, runs of
/// anything else become one `_`; at most 60 characters; `build` when nothing is left.
fn file_stem(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_alphanumeric() || c == '-' || c == '_' {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
        if out.chars().count() >= 60 {
            break;
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() { "build".to_string() } else { out }
}

/// Writes a build into the game's `BuildPlanner` directory as `<name>.build` and returns the path.
///
/// * The build is converted with [`sextant_core::build::to_build_file`], so only PoE2 builds are
///   accepted and what the planner cannot express is left out.
/// * `dir` is created when only its last component is missing.
/// * **Overwrite rule:** an existing file is replaced only when it is a regular `.build` file
///   that holds this very build (the same name and [`Build::fingerprint`]). Any other existing
///   file (a different build of the same name, an unreadable file, a symlink) is left untouched
///   and `<name>-2.build`, `<name>-3.build`, … is tried instead, up to 50.
/// * The write is atomic: a hidden temporary file without the `.build` extension (so the game's
///   file watcher never sees a half-written build) is renamed into place.
/// * The passives of a Path of Building build are written too when `tree`, the passive tree data,
///   is given ([`sextant_core::build::to_build_file_with`]).
///
/// Also returns the account of what was written, left out and assumed, for showing to the user.
///
/// `earlier` is the file an earlier export of this build wrote, with the fingerprint of what it
/// wrote there: that file is replaced too while it still holds exactly that, so a changed build
/// goes back into its own file, whatever it is called now, rather than a new one each time.
pub fn write_build_file_with(dir: &Path, build: &Build, tree: Option<&PassiveTree>, earlier: Option<(&Path, &str)>) -> Result<(PathBuf, BuildFileExport), String> {
    let export = to_build_file_with(build, tree).map_err(|e| e.to_string())?;
    if !dir.is_dir() {
        fs::create_dir(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let stem = file_stem(&build.name);
    // The build as it will read back from the file.
    let written = parse_build_file(&export.json).map_err(|e| e.to_string())?;
    let print = written.fingerprint();
    let own = earlier.filter(|(at, was)| at.parent() == Some(dir) && fs::symlink_metadata(at).is_ok_and(|m| m.is_file()) && read_build_file(at).is_ok_and(|held| held.fingerprint() == *was));
    let free = || {
        (1..=50)
            .map(|n| dir.join(if n == 1 { format!("{stem}.build") } else { format!("{stem}-{n}.build") }))
            .find(|path| match fs::symlink_metadata(path) {
                Err(_) => true,
                Ok(meta) => meta.is_file() && read_build_file(path).is_ok_and(|existing| existing.name == written.name && existing.fingerprint() == print),
            })
    };
    let target = own
        .map(|(at, _)| at.to_path_buf())
        .or_else(free)
        .ok_or_else(|| format!("too many other files named {stem}.build in {}", dir.display()))?;
    let tmp = dir.join(format!(".{stem}.{}.tmp", std::process::id()));
    fs::write(&tmp, export.json.as_bytes()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot write {}: {e}", target.display()));
    }
    Ok((target, export))
}

#[cfg(test)]
mod tests {
    use super::*;

    const POE2_STEAM_APP_ID: &str = "2694490";
    const POE2_DOCUMENTS: &str = "pfx/drive_c/users/steamuser/Documents/My Games/Path of Exile 2";
    use crate::http::{HttpBytes, HttpResponse};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    const POB2_CODE: &str = include_str!("../../../testdata/builds/pob_poe2.code.txt");
    const TITAN: &str = include_str!("../../../testdata/builds/titan_warrior.build");
    const SOLVED: &str = include_str!("../../../testdata/builds/solved_exile_share.html");

    /// Scripted transport that also serves bytes and enforces the size cap.
    #[derive(Default)]
    struct Mock {
        responses: Mutex<VecDeque<HttpBytes>>,
        requests: Mutex<Vec<HttpRequest>>,
    }

    impl Mock {
        fn push(&self, status: u16, headers: &[(&str, &str)], body: &[u8]) {
            let headers = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            self.responses.lock().unwrap().push_back(HttpBytes {
                status,
                headers,
                body: body.to_vec(),
            });
        }
        fn sent(&self) -> Vec<HttpRequest> {
            self.requests.lock().unwrap().clone()
        }
        fn next(&self, req: &HttpRequest) -> Result<HttpBytes, NetError> {
            self.requests.lock().unwrap().push(req.clone());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| NetError::Offline("no scripted response".into()))
        }
    }

    impl Transport for Mock {
        fn execute(&self, req: &HttpRequest) -> Result<HttpResponse, NetError> {
            let HttpBytes { status, headers, body } = self.next(req)?;
            Ok(HttpResponse {
                status,
                headers,
                body: String::from_utf8_lossy(&body).into_owned(),
            })
        }
        fn execute_bytes(&self, req: &HttpRequest, max_bytes: u64) -> Result<HttpBytes, NetError> {
            let HttpBytes { status, headers, body } = self.next(req)?;
            if body.len() as u64 > max_bytes {
                return Err(NetError::Decode("response body too large".into()));
            }
            Ok(HttpBytes { status, headers, body })
        }
    }

    fn fetcher() -> (Arc<Mock>, BuildFetcher) {
        let mock = Arc::new(Mock::default());
        (mock.clone(), BuildFetcher::with_transport(mock, ""))
    }

    #[test]
    fn fetches_a_pobb_in_link_with_one_request() {
        let (mock, f) = fetcher();
        mock.push(200, &[("Content-Type", "text/plain")], POB2_CODE.as_bytes());
        let build = f.fetch(" https://pobb.in/AbC_123 ").unwrap();
        assert_eq!((build.game, build.ascendancy.as_deref()), (Game::Poe2, Some("Deadeye")));
        assert_eq!(build.link.as_deref(), Some("https://pobb.in/AbC_123"));
        let sent = mock.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, "https://pobb.in/AbC_123/raw");
        let names: Vec<&str> = sent[0].headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["User-Agent", "Accept"]);
        assert_eq!(sent[0].headers[0].1, DEFAULT_USER_AGENT);
    }

    #[test]
    fn fetches_each_host_from_its_raw_endpoint() {
        for (input, url) in [
            ("https://pastebin.com/a1B2c3D4", "https://pastebin.com/raw/a1B2c3D4"),
            ("https://poe.ninja/pob/abc12", "https://poe.ninja/poe1/pob/raw/abc12"),
            ("https://poe.ninja/poe2/pob/abc12", "https://poe.ninja/poe2/pob/raw/abc12"),
            ("https://maxroll.gg/poe/pob/xy12z0ab", "https://maxroll.gg/poe/api/pob/xy12z0ab"),
            ("https://maxroll.gg/poe2/pob/xy12z0ab", "https://maxroll.gg/poe2/api/pob/xy12z0ab"),
        ] {
            let (mock, f) = fetcher();
            mock.push(200, &[], POB2_CODE.as_bytes());
            assert_eq!(f.fetch(input).unwrap().class, "Ranger", "{input}");
            assert_eq!(mock.sent().iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), [url]);
        }
    }

    #[test]
    fn fetches_a_solved_exile_page() {
        let (mock, f) = fetcher();
        mock.push(200, &[("Content-Type", "text/html")], SOLVED.as_bytes());
        let build = f.fetch("https://app.solvedexile.com/b/titan-quake-demo").unwrap();
        assert_eq!(build.source, sextant_core::build::BuildSource::SolvedExile);
        assert_eq!(build.author.as_deref(), Some("example_exile"));
        assert_eq!(build.link.as_deref(), Some("https://app.solvedexile.com/b/titan-quake-demo"));
        assert_eq!(mock.sent()[0].url, "https://app.solvedexile.com/b/titan-quake-demo");
        assert!(mock.sent()[0].headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("cookie")));
    }

    const MOBA_DOC: &str = include_str!("../../../testdata/builds/mobalytics_poe2_document.json");
    const MOBA_STAGES: &str = include_str!("../../../testdata/builds/mobalytics_poe2_stages.json");
    const MOBA_LINKED: &str = include_str!("../../../testdata/builds/mobalytics_poe2_pobb_link.json");
    const MOBA_POE1: &str = include_str!("../../../testdata/builds/mobalytics_poe1_document.json");

    fn json_body(req: &HttpRequest) -> serde_json::Value {
        serde_json::from_str(req.body.as_deref().unwrap()).unwrap()
    }

    #[test]
    fn a_mobalytics_guide_with_a_code_takes_one_request() {
        let (mock, f) = fetcher();
        mock.push(200, &[("Content-Type", "application/json")], MOBA_POE1.as_bytes());
        let build = f.fetch("https://mobalytics.gg/poe/builds/fubgun-winter-orb-elementalist").unwrap();
        assert_eq!((build.game, build.name.as_str(), build.author.as_deref()), (Game::Poe1, "Fubgun Winter Orb Elementalist/Occultist", Some("Fubgun")));
        assert_eq!(build.link.as_deref(), Some("https://mobalytics.gg/poe/builds/fubgun-winter-orb-elementalist"));
        let sent = mock.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].method, sent[0].url.as_str()), (crate::http::Method::Post, "https://mobalytics.gg/api/poe/v1/graphql/query"));
        let names: Vec<&str> = sent[0].headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["Content-Type", "User-Agent", "Accept"]);
        assert_eq!(json_body(&sent[0])["variables"]["input"]["slug"], "fubgun-winter-orb-elementalist");
        // Refreshing asks the guide again, not the code it carried.
        assert_eq!(build.refresh_source().unwrap().fetch_url, "https://mobalytics.gg/api/poe/v1/graphql/query");
    }

    #[test]
    fn a_mobalytics_guide_without_a_code_is_read_from_its_variants() {
        let (mock, f) = fetcher();
        mock.push(200, &[], MOBA_DOC.as_bytes());
        mock.push(200, &[], MOBA_STAGES.as_bytes());
        let build = f.fetch("https://mobalytics.gg/poe-2/profile/perra/builds/0-3-eravin-s-crit-lightning-arrow-deadeye").unwrap();
        assert_eq!(build.source, sextant_core::build::BuildSource::Mobalytics);
        assert_eq!(build.trees.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Leveling", "Endgame", "Late Endgame", "Live Gear"]);
        let sent = mock.sent();
        assert_eq!(sent.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), ["https://mobalytics.gg/api/poe-2/v1/graphql/query"; 2]);
        assert_eq!(json_body(&sent[0])["variables"]["input"], serde_json::json!({ "authorProfileName": "perra", "slugifiedName": "0-3-eravin-s-crit-lightning-arrow-deadeye" }));
        assert_eq!(json_body(&sent[1])["variables"]["input"]["id"], "fa7a43e2-b34a-4e5c-923f-6c947d3cae81");
        assert!(sent.iter().all(|r| r.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("cookie"))));
    }

    #[test]
    fn a_mobalytics_guide_linking_to_pobb_in_downloads_the_link() {
        let (mock, f) = fetcher();
        mock.push(200, &[], MOBA_LINKED.as_bytes());
        mock.push(200, &[], POB2_CODE.as_bytes());
        let build = f.fetch("https://mobalytics.gg/poe-2/builds/twister-gemling-legionnaire").unwrap();
        assert_eq!((build.source, build.name.as_str(), build.author.as_deref()), (sextant_core::build::BuildSource::PathOfBuilding, "[0.5.5] Twister Gemling Legionnaire", Some("snoobae85")));
        assert_eq!(build.link.as_deref(), Some("https://mobalytics.gg/poe-2/builds/twister-gemling-legionnaire"));
        assert_eq!(build.summary.iter().find(|(l, _)| l == "Patch").map(|(_, v)| v.as_str()), Some("0.5.5 FR"));
        assert_eq!(mock.sent()[1].url, "https://pobb.in/_5iO6e8NbC0l/raw");

        // pobb.in has lost it: the guide's own variants stand in.
        let (mock, f) = fetcher();
        mock.push(200, &[], MOBA_LINKED.as_bytes());
        mock.push(404, &[], b"");
        mock.push(200, &[], MOBA_STAGES.as_bytes());
        let build = f.fetch("https://mobalytics.gg/poe-2/builds/twister-gemling-legionnaire").unwrap();
        assert_eq!(build.source, sextant_core::build::BuildSource::Mobalytics);
        assert_eq!(build.trees.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Campaign Start", "Early Campaign", "Campaign Progression", "Late Campaign"]);
        assert_eq!(mock.sent().len(), 3);
    }

    #[test]
    fn mobalytics_failures_are_explained() {
        let (mock, f) = fetcher();
        mock.push(200, &[], br#"{"data":{"poe2":{"documents":{"document":{"error":"NOT_FOUND","errorMessage":null,"data":null}}}}}"#);
        assert!(matches!(f.fetch("https://mobalytics.gg/poe-2/builds/gone").unwrap_err(), NetError::Decode(m) if m.contains("no build was found at this mobalytics.gg link")));
        assert_eq!(mock.sent().len(), 1);

        let (mock, f) = fetcher();
        mock.push(400, &[], br#"{"errors":[{"message":"Cannot query field \"pobCode\" on type \"Poe2Build\"."}]}"#);
        assert!(matches!(f.fetch("https://mobalytics.gg/poe-2/builds/x").unwrap_err(), NetError::Decode(m) if m.contains("probably changed")));

        let (mock, f) = fetcher();
        mock.push(403, &[("Content-Type", "text/html")], b"<!DOCTYPE html><title>Just a moment...</title>");
        assert!(matches!(f.fetch("https://mobalytics.gg/poe-2/builds/x").unwrap_err(), NetError::Http { status: 403, message } if message.contains("bot protection")));

        let (mock, f) = fetcher();
        mock.push(429, &[("Retry-After", "9")], b"");
        assert_eq!(f.fetch("https://mobalytics.gg/poe-2/builds/x").unwrap_err().retry_after(), Some(Duration::from_secs(9)));

        let (mock, f) = fetcher();
        mock.push(200, &[], &vec![b' '; MAX_BUILD_BYTES as usize + 1]);
        assert!(matches!(f.fetch("https://mobalytics.gg/poe-2/builds/x").unwrap_err(), NetError::Decode(m) if m.contains("too large")));

        // Only https, and only the guide pages.
        for input in ["http://mobalytics.gg/poe-2/builds/x", "https://mobalytics.gg/poe-2/tier-list", "https://mobalytics.gg.evil.example/poe-2/builds/x", "https://user@mobalytics.gg/poe-2/builds/x"] {
            assert!(matches!(f.fetch(input).unwrap_err(), NetError::InvalidInput(_)), "{input}");
        }
        assert!(mock.sent().len() == 1, "no request for refused links");
    }

    #[test]
    fn pasted_documents_need_no_request() {
        let (mock, f) = fetcher();
        assert_eq!(f.fetch(POB2_CODE).unwrap().class, "Ranger");
        assert_eq!(f.fetch(TITAN).unwrap().name, "Titan Warrior");
        assert!(mock.sent().is_empty());
    }

    #[test]
    fn unsupported_input_is_refused_before_any_request() {
        let (mock, f) = fetcher();
        for input in ["", "hello", "http://pobb.in/AbC", "https://example.com/AbC", "https://user@pobb.in/AbC"] {
            let err = f.fetch(input).unwrap_err();
            assert!(matches!(&err, NetError::InvalidInput(m) if m.contains("pobb.in")), "{input}: {err:?}");
        }
        assert!(mock.sent().is_empty());
    }

    #[test]
    fn http_failures_are_reported() {
        let (mock, f) = fetcher();
        mock.push(404, &[], b"<html>nope</html>");
        assert!(
            matches!(f.fetch("https://pobb.in/gone").unwrap_err(), NetError::Http { status: 404, message } if message.contains("no build was found"))
        );
        mock.push(429, &[("Retry-After", "7")], b"");
        assert_eq!(f.fetch("https://pobb.in/busy").unwrap_err().retry_after(), Some(Duration::from_secs(7)));
        mock.push(503, &[], b"");
        assert!(matches!(f.fetch("https://pobb.in/down").unwrap_err(), NetError::Http { status: 503, .. }));
        assert!(f.fetch("https://pobb.in/offline").unwrap_err().is_offline());
        // A 200 that is not a build (login wall, error page).
        mock.push(200, &[], b"<!doctype html><title>Sign in</title>");
        assert!(
            matches!(f.fetch("https://pastebin.com/a1B2c3D4").unwrap_err(), NetError::Decode(m) if m.contains("not a valid Path of Building code"))
        );
        mock.push(200, &[], &[0xff, 0xfe, 0x00]);
        assert!(matches!(f.fetch("https://pobb.in/binary").unwrap_err(), NetError::Decode(_)));
    }

    #[test]
    fn oversized_documents_are_refused() {
        let (mock, f) = fetcher();
        mock.push(200, &[], &vec![b'A'; MAX_BUILD_BYTES as usize + 1]);
        assert!(matches!(f.fetch("https://pobb.in/huge").unwrap_err(), NetError::Decode(m) if m.contains("too large")));
    }

    #[test]
    fn redirects_stay_on_the_same_host() {
        let (mock, f) = fetcher();
        mock.push(301, &[("Location", "/AbC2/raw")], b"");
        mock.push(200, &[], POB2_CODE.as_bytes());
        assert!(f.fetch("https://pobb.in/AbC").is_ok());
        assert_eq!(
            mock.sent().iter().map(|r| r.url.as_str()).collect::<Vec<_>>(),
            ["https://pobb.in/AbC/raw", "https://pobb.in/AbC2/raw"]
        );

        for location in [
            "https://evil.example/x",
            "http://pobb.in/x",
            "//evil.example/x",
            "https://pobb.in.evil.example/x",
            "https://pobb.in@evil.example/x",
        ] {
            let (mock, f) = fetcher();
            mock.push(302, &[("Location", location)], b"");
            let err = f.fetch("https://pobb.in/AbC").unwrap_err();
            assert!(
                matches!(&err, NetError::Http { status: 302, message } if message.contains("not followed")),
                "{location}: {err:?}"
            );
            assert_eq!(mock.sent().len(), 1, "{location}");
        }
        // No Location at all, and a second redirect in a row.
        let (mock, f) = fetcher();
        mock.push(302, &[], b"");
        assert!(matches!(f.fetch("https://pobb.in/AbC").unwrap_err(), NetError::Http { status: 302, .. }));
        mock.push(302, &[("Location", "https://pobb.in/a")], b"");
        mock.push(302, &[("Location", "https://pobb.in/b")], b"");
        assert!(
            matches!(f.fetch("https://pobb.in/AbC").unwrap_err(), NetError::Http { status: 302, message } if message.contains("keeps redirecting"))
        );
        assert_eq!(mock.sent().len(), 3);
    }

    #[test]
    fn finds_build_planner_dirs() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert!(find_build_planner_dirs(home, &[]).is_empty());

        let steam = home.join(".local/share/Steam");
        let external = home.join("mnt/games/SteamLibrary");
        let flatpak = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
        let docs = |library: &Path, id: &str| library.join("steamapps/compatdata").join(id).join(POE2_DOCUMENTS);
        fs::create_dir_all(docs(&steam, "2315204395")).unwrap();
        fs::create_dir_all(docs(&external, POE2_STEAM_APP_ID)).unwrap();
        fs::create_dir_all(docs(&flatpak, POE2_STEAM_APP_ID).join("BuildPlanner")).unwrap();
        // Another game's prefix, and PoE1's documents, are not candidates.
        fs::create_dir_all(steam.join("steamapps/compatdata/238960/pfx/drive_c/users/steamuser/Documents/My Games/Path of Exile")).unwrap();
        fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                steam.display(),
                external.display()
            ),
        )
        .unwrap();
        // The usual symlink must not produce duplicates.
        fs::create_dir_all(home.join(".steam")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&steam, home.join(".steam/steam")).unwrap();

        let dirs: Vec<PathBuf> = find_build_planner_dirs(home, &[]).into_iter().map(|d| d.path).collect();
        assert_eq!(dirs.len(), 3, "{dirs:?}");
        assert!(dirs.iter().all(|d| d.ends_with("My Games/Path of Exile 2/BuildPlanner")));
        assert!(dirs[0].to_string_lossy().contains("2694490") && dirs[1].to_string_lossy().contains("2694490"));
        assert!(dirs[2].starts_with(&steam) && dirs[2].to_string_lossy().contains("2315204395"));
        assert!(dirs.contains(&docs(&external, POE2_STEAM_APP_ID).join("BuildPlanner")));
        assert!(dirs.contains(&docs(&flatpak, POE2_STEAM_APP_ID).join("BuildPlanner")));
    }

    fn write_build_file(dir: &Path, build: &Build) -> Result<PathBuf, String> {
        write_build_file_with(dir, build, None, None).map(|(path, _)| path)
    }

    #[test]
    fn writes_and_lists_build_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("BuildPlanner");
        assert!(list_build_files(&dir).is_empty());
        let titan = parse_build_file(TITAN).unwrap();

        // The directory is created; the name is sanitised.
        let path = write_build_file(&dir, &titan).unwrap();
        assert_eq!(path, dir.join("Titan_Warrior.build"));
        // Writing the same build again replaces its own file.
        assert_eq!(write_build_file(&dir, &titan).unwrap(), path);

        // A different build that maps to the same file name gets a suffix; the first file is untouched.
        let mut other = titan.clone();
        other.name = "Titan: Warrior".into();
        other.author = Some("someone else".into());
        let before = fs::read_to_string(&path).unwrap();
        let second = write_build_file(&dir, &other).unwrap();
        assert_eq!(second, dir.join("Titan_Warrior-2.build"));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert_eq!(write_build_file(&dir, &other).unwrap(), second);

        // Another build of the same name (two Path of Building builds both called "Level 88
        // Deadeye", say) is not the same build: its file stays.
        let mut changed = titan.clone();
        changed.trees[0].nodes.pop();
        assert_ne!(changed.fingerprint(), titan.fingerprint());
        let third = write_build_file(&dir, &changed).unwrap();
        assert_eq!(third, dir.join("Titan_Warrior-3.build"));
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        // A newer version of the build that wrote a file goes back into it, while it is unchanged.
        let held = read_build_file(&path).unwrap().fingerprint();
        let (again, _) = write_build_file_with(&dir, &changed, None, Some((&path, &held))).unwrap();
        assert_eq!(again, path);
        assert_eq!(read_build_file(&path).unwrap().fingerprint(), changed.fingerprint());
        // ... but not once something else changed the file.
        let mut edited = changed.clone();
        edited.trees[0].nodes.pop();
        let (beside, _) = write_build_file_with(&dir, &edited, None, Some((&path, &held))).unwrap();
        assert_ne!(beside, path);
        assert_eq!(read_build_file(&path).unwrap().fingerprint(), changed.fingerprint());
        // The first file holds the first build again for what follows.
        for extra in [&third, &beside] {
            fs::remove_file(extra).unwrap();
        }
        assert_eq!(write_build_file_with(&dir, &titan, None, Some((&path, &changed.fingerprint()))).unwrap().0, path);

        // A file that is not a build is never overwritten.
        fs::write(dir.join("Notes.build"), "my own notes, not JSON").unwrap();
        let mut notes = titan.clone();
        notes.name = "Notes".into();
        assert_eq!(write_build_file(&dir, &notes).unwrap(), dir.join("Notes-2.build"));
        assert_eq!(fs::read_to_string(dir.join("Notes.build")).unwrap(), "my own notes, not JSON");

        fs::write(dir.join("readme.txt"), "ignored").unwrap();
        let listed = list_build_files(&dir);
        let names: Vec<String> = listed
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Notes-2.build", "Notes.build", "Titan_Warrior-2.build", "Titan_Warrior.build"]);
        assert!(listed[1].1.as_ref().unwrap_err().contains("not valid JSON"));
        // The same build; only the stored source text differs (the file was written by the export).
        let same = |b: &Build| {
            let mut b = b.clone();
            b.extras.raw = None;
            b
        };
        assert_eq!(same(listed[3].1.as_ref().unwrap()), same(&titan));
        assert_eq!(listed[2].1.as_ref().unwrap().name, "Titan: Warrior");
        // No temporary files are left behind.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 5);
    }

    #[test]
    fn a_changed_build_goes_back_into_its_own_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let titan = parse_build_file(TITAN).unwrap();
        let mut other = titan.clone();
        other.trees[0].nodes.pop();
        let first = write_build_file(dir, &titan).unwrap();
        let second = write_build_file(dir, &other).unwrap();
        assert_eq!(second, dir.join("Titan_Warrior-2.build"));
        let held = read_build_file(&second).unwrap().fingerprint();
        // A lower number that has become free is not taken instead, nor is the new name's file.
        fs::remove_file(first).unwrap();
        other.trees[0].nodes.pop();
        other.name = "Renamed".into();
        assert_eq!(write_build_file_with(dir, &other, None, Some((&second, &held))).unwrap().0, second);
        assert_eq!(read_build_file(&second).unwrap().name, "Renamed");
        assert_eq!(list_build_files(dir).len(), 1);
    }

    #[test]
    fn finds_the_planner_folder_in_the_users_own_documents() {
        let tmp = tempfile::tempdir().unwrap();
        let documents = tmp.path().join("Documents");
        let game = documents.join("My Games").join("Path of Exile 2");
        let find = || find_planner_dirs(Path::new("/nonexistent"), &[], Some(&documents), &[]);
        assert!(find().is_empty());
        fs::create_dir_all(&game).unwrap();
        assert_eq!(find(), [PlannerDir { path: game.join("BuildPlanner"), origin: PlannerOrigin::Documents, exists: false }]);
    }

    #[test]
    fn write_refuses_what_it_cannot_express() {
        let tmp = tempfile::tempdir().unwrap();
        let mut poe1 = parse_build_file(TITAN).unwrap();
        poe1.game = Game::Poe1;
        assert!(write_build_file(tmp.path(), &poe1).unwrap_err().contains("only in Path of Exile 2"));
        // A missing parent is not created.
        let deep = tmp.path().join("no/such/BuildPlanner");
        assert!(write_build_file(&deep, &parse_build_file(TITAN).unwrap()).is_err());
        assert!(!tmp.path().join("no").exists());
        assert_eq!(file_stem("  ../../etc/passwd  "), "etc_passwd");
        assert_eq!(file_stem("???"), "build");
        assert_eq!(file_stem(&"x".repeat(200)).len(), 60);
    }

    const GAME_DOCS: &str = "Documents/My Games/Path of Exile 2";

    #[test]
    fn finds_planner_folders_of_every_launcher() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let mk = |p: PathBuf| {
            fs::create_dir_all(&p).unwrap();
            p
        };
        let steam = mk(home.join(".local/share/Steam/steamapps/compatdata/2694490/pfx/drive_c/users/steamuser").join(GAME_DOCS));
        // A non-Steam shortcut has its own prefix id.
        let shortcut = mk(home.join(".local/share/Steam/steamapps/compatdata/3999999999/pfx/drive_c/users/steamuser").join(GAME_DOCS));
        let wine = mk(home.join(".wine/drive_c/users/tester").join(GAME_DOCS));
        let lutris_default = mk(home.join("Games/path-of-exile-2/drive_c/users/tester").join(GAME_DOCS));
        let lutris_configured = mk(home.join("prefixes/poe2/drive_c/users/tester").join(GAME_DOCS));
        fs::create_dir_all(home.join(".config/lutris/games")).unwrap();
        fs::write(home.join(".config/lutris/games/path-of-exile-2-1700000000.yml"), format!("game:\n  exe: /x/PathOfExile.exe\n  prefix: {}\nwine:\n  version: ge\n", home.join("prefixes/poe2").display())).unwrap();
        let bottle = mk(home.join(".var/app/com.usebottles.bottles/data/bottles/bottles/Gaming/drive_c/users/tester").join(GAME_DOCS));
        let heroic_default = mk(home.join("Games/Heroic/Prefixes/default/Path of Exile 2/pfx/drive_c/users/steamuser").join(GAME_DOCS));
        let heroic_configured = mk(home.join("elsewhere/heroic-poe2/drive_c/users/tester").join(GAME_DOCS));
        fs::create_dir_all(home.join(".config/heroic/GamesConfig")).unwrap();
        fs::write(home.join(".config/heroic/GamesConfig/abc.json"), format!("{{\n  \"abc\": {{\n    \"winePrefix\": \"{}\",\n    \"wineVersion\": {{}}\n  }}\n}}\n", home.join("elsewhere/heroic-poe2").display())).unwrap();
        // A prefix without the game, and the public user, are not candidates.
        mk(home.join("Games/other/drive_c/users/tester/Documents"));
        mk(home.join(".wine/drive_c/users/Public").join(GAME_DOCS));
        fs::create_dir_all(wine.join("BuildPlanner")).unwrap();

        let found = find_build_planner_dirs(home, &[]);
        let got: Vec<(PlannerOrigin, PathBuf, bool)> = found.iter().map(|d| (d.origin, d.path.clone(), d.exists)).collect();
        let planner = |docs: &Path| docs.join("BuildPlanner");
        assert_eq!(got, [
            (PlannerOrigin::Steam, planner(&steam), false),
            (PlannerOrigin::Steam, planner(&shortcut), false),
            (PlannerOrigin::Heroic, planner(&heroic_default), false),
            (PlannerOrigin::Heroic, planner(&heroic_configured), false),
            (PlannerOrigin::Lutris, planner(&lutris_configured), false),
            (PlannerOrigin::Lutris, planner(&lutris_default), false),
            (PlannerOrigin::Bottles, planner(&bottle), false),
            (PlannerOrigin::Wine, planner(&wine), true),
        ]);
        assert_eq!(PlannerOrigin::Lutris.label(), "Lutris");

        // What the user names comes first, in every form, and is not listed twice.
        let custom_prefix = mk(home.join("custom/prefix/drive_c/users/me").join(GAME_DOCS));
        let chosen = [
            home.join("somewhere/new/BuildPlanner"),
            home.join("custom/prefix"),
            wine.clone(),
            home.join("plain/folder"),
        ];
        let found = find_build_planner_dirs(home, &chosen);
        assert_eq!(found.len(), 11);
        assert_eq!(found[..4].iter().map(|d| (d.origin, d.path.clone(), d.exists)).collect::<Vec<_>>(), [
            (PlannerOrigin::Chosen, home.join("somewhere/new/BuildPlanner"), false),
            (PlannerOrigin::Chosen, planner(&custom_prefix), false),
            (PlannerOrigin::Chosen, planner(&wine), true),
            (PlannerOrigin::Chosen, home.join("plain/folder"), false),
        ]);
        assert!(!found[4..].iter().any(|d| d.path == planner(&wine)));

        // The builds in those folders, as the game would list them.
        fs::write(planner(&wine).join("Titan.build"), TITAN).unwrap();
        fs::write(planner(&wine).join("broken.build"), "{").unwrap();
        let files = planner_build_files(&found);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].dir.origin, PlannerOrigin::Chosen);
        assert_eq!(files[0].build.as_ref().unwrap().name, "Titan Warrior");
        assert!(files[1].build.is_err());
    }

    #[test]
    fn writes_passives_when_the_tree_is_given() {
        let tree = PassiveTree::from_json(Game::Poe2, include_str!("../../../testdata/tree/poe2_pob_0_5_titan_trimmed.json")).unwrap();
        let build = parse_pob_code(POB2_CODE).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (path, export) = write_build_file_with(dir.path(), &build, Some(&tree), None).unwrap();
        assert_eq!((export.passives, export.skipped_passives), (3, 0));
        let written = parse_build_file(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written.trees[0].nodes, ["crossbow1", "lightning37", "jewel_slot1972"]);
        assert_eq!(written.ascendancy.as_deref(), Some("Ranger1"));
        // Without the tree the passives are left out, and the account says so.
        let (_, blind) = write_build_file_with(dir.path(), &build, None, None).unwrap();
        assert_eq!(blind.passives, 0);
        assert!(blind.omitted.iter().any(|o| o.starts_with("passive tree")));
    }

    #[test]
    fn refreshes_a_build_from_its_link() {
        let (mock, fetcher) = fetcher();
        mock.push(200, &[], POB2_CODE.as_bytes());
        let first = fetcher.fetch("https://pobb.in/AbCd").unwrap();
        mock.push(200, &[], POB2_CODE.as_bytes());
        let again = fetcher.refresh(&first).unwrap();
        assert_eq!(again.fingerprint(), first.fingerprint());
        assert_eq!(mock.sent()[1].url, "https://pobb.in/AbCd/raw");
        // A pasted code has nowhere to be refreshed from.
        let pasted = parse_pob_code(POB2_CODE).unwrap();
        assert!(matches!(fetcher.refresh(&pasted), Err(NetError::InvalidInput(_))));
        assert_eq!(mock.sent().len(), 2);
    }

    #[test]
    fn imports_a_character_with_the_session_on_the_official_site_only() {
        use crate::ratelimit::LimiterConfig;
        let session = || Secret::new("0123456789abcdef0123456789abcdef");
        let limiter = || Arc::new(RateLimiter::new(LimiterConfig::default()));
        let mock = Arc::new(Mock::default());
        let elsewhere = ClientConfig { base_url: "https://example.invalid".into(), ..ClientConfig::default() };
        assert!(matches!(CharacterImporter::with_parts(&elsewhere, session(), mock.clone(), limiter()), Err(NetError::InvalidInput(_))));
        assert!(matches!(CharacterImporter::with_parts(&ClientConfig::default(), Secret::new("nope"), mock.clone(), limiter()), Err(NetError::InvalidInput(_))));

        let importer = CharacterImporter::with_parts(&ClientConfig::default(), session(), mock.clone(), limiter()).unwrap();
        assert!(!format!("{importer:?}").contains("0123456789abcdef"));
        mock.push(200, &[], br#"[{"name":"Zap","league":"Standard","class":"Juggernaut","classId":1,"ascendancyClass":1,"level":93}]"#);
        let list = importer.characters(Game::Poe1).unwrap();
        assert_eq!((list[0].name.as_str(), list[0].level), ("Zap", 93));
        mock.push(200, &[], br#"{"character":{"name":"Zap","league":"Standard","class":"Juggernaut","level":93},"items":[{"inventoryId":"Helm","x":0,"y":0,"frameType":3,"name":"Abyssus","typeLine":"Ezomyte Burgonet","ilvl":80}]}"#);
        mock.push(200, &[], br#"{"hashes":[47175,31628],"hashes_ex":[],"mastery_effects":{},"items":[]}"#);
        let build = importer.import(Game::Poe1, "Some#1234", "Zap", None).unwrap();
        assert_eq!((build.name.as_str(), build.level, build.trees[0].nodes.len()), ("Zap", Some(93), 2));
        assert_eq!(build.item_sets[0].slots[0].0, "Helmet");
        let sent = mock.sent();
        assert_eq!(sent.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), [
            "https://www.pathofexile.com/character-window/get-characters?realm=pc",
            "https://www.pathofexile.com/character-window/get-items?accountName=Some%231234&character=Zap&realm=pc",
            "https://www.pathofexile.com/character-window/get-passive-skills?accountName=Some%231234&character=Zap&realm=pc",
        ]);
        assert!(sent.iter().all(|r| r.headers.iter().any(|(k, v)| k == "Cookie" && v == "POESESSID=0123456789abcdef0123456789abcdef")));
        // A refused session is reported as such; a private profile is explained.
        mock.push(403, &[], b"");
        assert!(matches!(importer.characters(Game::Poe2), Err(NetError::SessionExpired)));
        assert!(mock.sent().last().unwrap().url.ends_with("realm=poe2"));
        mock.push(200, &[], b"false");
        mock.push(200, &[], b"false");
        assert!(importer.import(Game::Poe1, "Some#1234", "Zap", None).is_err());
        assert!(matches!(importer.import(Game::Poe1, " ", "Zap", None), Err(NetError::InvalidInput(_))));
    }
}
