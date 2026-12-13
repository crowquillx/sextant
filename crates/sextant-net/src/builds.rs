//! Importing builds: one download per pasted link, poe.ninja's "what is popular" index, and the
//! PoE2 Build Planner directory on disk.
//!
//! * [`BuildFetcher`] turns a pasted string into a [`Build`]. Codes and `.build` documents are
//!   parsed locally; a link to a known site (see [`sextant_core::build::classify`]) costs exactly
//!   one document. Requests carry a `User-Agent` and an `Accept` header and nothing else: no
//!   cookie, no session.
//! * [`MetaBuilds`] reads `https://poe.ninja/{poe1|poe2}/api/data/build-index-state`.
//! * [`find_build_planner_dirs_for_user`], [`planner_build_files`] and [`write_build_file_with`]
//!   handle the game's `BuildPlanner` directory, which PoE2 watches for `*.build` files.
//! * [`CharacterImporter`] reads the user's own characters from the official site (the only
//!   part that sends a session cookie, and only to that site).

use crate::cache::DataCache;
use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport, url_encode};
use crate::trade::ClientConfig;
use serde::{Deserialize, Serialize};
use crate::ratelimit::RateLimiter;
use crate::secrets::{Secret, valid_poesessid};
use crate::stash::{CHARACTER_ENDPOINT, STASH_ORIGIN, stash_limiter};
use sextant_core::build::{
    Build, BuildError, BuildFileExport, BuildInput, CharacterEntry, NINJA_VERSION_PLACEHOLDER, RemoteBuild, RemoteFormat, classify, ninja_snapshot_version, parse_build_file,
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
    /// pastebin.com, poe.ninja, maxroll.gg or app.solvedexile.com.
    ///
    /// A link downloads one document of at most [`MAX_BUILD_BYTES`]. A redirect is followed once
    /// and only to the same host over `https`; any other redirect is an error.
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
    pub fn fetch_remote(&self, remote: &RemoteBuild) -> Result<Build, NetError> {
        let mut url = remote.fetch_url.clone();
        if remote.format == RemoteFormat::NinjaCharacter && url.contains(NINJA_VERSION_PLACEHOLDER) {
            // poe.ninja's character API is addressed by the snapshot version of the league.
            let game = if url.contains("/poe2/") { "poe2" } else { "poe1" };
            let league = url.split("overview=").nth(1).and_then(|l| l.split('&').next()).unwrap_or_default().to_string();
            let index = self.download(&format!("https://poe.ninja/{game}/api/data/index-state"), &remote.host)?;
            let version = ninja_snapshot_version(&index, &league).ok_or_else(|| {
                NetError::InvalidInput(format!(
                    "poe.ninja does not say which snapshot its character pages of \"{league}\" are served from, so this page cannot be imported directly; \
                     use the page's Path of Building export and paste that link or code instead"
                ))
            })?;
            url = url.replace(NINJA_VERSION_PLACEHOLDER, &url_encode(&version));
        }
        let body = self.download(&url, &remote.host)?;
        parse_remote(remote, &body).map_err(build_error)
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

    fn download(&self, url: &str, host: &str) -> Result<String, NetError> {
        let mut resp = self.get(url)?;
        if (300..400).contains(&resp.status) {
            let location = resp
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .map(|(_, v)| v.trim().to_string());
            let target = location
                .as_deref()
                .and_then(|l| same_host_redirect(l, host))
                .ok_or_else(|| NetError::Http {
                    status: resp.status,
                    message: format!("{host} redirected the build link to another site; it was not followed"),
                })?;
            resp = self.get(&target)?;
        }
        match resp.status {
            200..=299 => String::from_utf8(resp.body).map_err(|_| NetError::Decode(format!("{host} did not answer with text"))),
            429 => {
                let secs = resp
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
                    .and_then(|(_, v)| v.trim().parse().ok());
                Err(NetError::RateLimited {
                    retry_after: Duration::from_secs(secs.unwrap_or(60)),
                    policy: Some(host.to_string()),
                    local: false,
                })
            }
            404 | 410 => Err(NetError::Http {
                status: resp.status,
                message: format!("no build was found at this {host} link (it may be mistyped, private or expired)"),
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
        self.limiter.acquire(CHARACTER_ENDPOINT)?;
        let resp = self.transport.execute(&req)?;
        let blocked = self.limiter.update(CHARACTER_ENDPOINT, &resp);
        match resp.status {
            429 => Err(NetError::RateLimited { retry_after: blocked.unwrap_or(Duration::from_secs(60)), policy: resp.header("x-rate-limit-policy").map(str::to_string), local: false }),
            // A redirect here means "go to the login page".
            401 | 403 | 300..=399 => Err(NetError::SessionExpired),
            _ if !resp.is_success() => Err(NetError::Http { status: resp.status, message: resp.body.chars().take(200).collect() }),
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
    /// discriminator (`Name#1234`); `jewel_slots` is [`PassiveTree::jewel_slots`] of the current
    /// tree, needed to tell which socket each jewel is in.
    pub fn import(&self, game: Game, account: &str, character: &str, jewel_slots: &[u32]) -> Result<Build, NetError> {
        let (account, character) = (account.trim(), character.trim());
        if account.is_empty() || character.is_empty() {
            return Err(NetError::InvalidInput("account name and character name are required".into()));
        }
        let query = format!("accountName={}&character={}&realm={}", url_encode(account), url_encode(character), url_encode(self.realm_for(game)));
        let items = self.send(&format!("/character-window/get-items?{query}"))?;
        let passives = self.send(&format!("/character-window/get-passive-skills?{query}"))?;
        let mut build = parse_character(game, Some(&items), Some(&passives), jewel_slots).map_err(build_error)?;
        if build.name.is_empty() {
            build.name = character.to_string();
        }
        Ok(build)
    }
}

// ---------------------------------------------------------------------------------------------
// poe.ninja build index
// ---------------------------------------------------------------------------------------------

/// One popular archetype of a league on poe.ninja.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetaEntry {
    /// Class or ascendancy as poe.ninja names it (`Elementalist`, `Gemling Legionnaire`).
    pub class: String,
    /// Main skill. poe.ninja lists it for PoE1 only; PoE2 entries are per class.
    pub skill: Option<String>,
    /// Share of the league's indexed characters, in percent.
    pub share_percent: f64,
    /// poe.ninja's trend marker: `1` rising, `-1` falling, `0` steady.
    pub trend: i32,
}

/// The builds overview of one league on poe.ninja.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeagueMeta {
    /// Which game the league belongs to.
    pub game: Game,
    /// League name (`Hardcore Covens`).
    pub league: String,
    /// poe.ninja's URL slug of the league (`covenshc`).
    pub url: String,
    /// Number of indexed characters.
    pub total: u64,
    /// Whether it is a hardcore league.
    pub hardcore: bool,
    /// poe.ninja's league category: `0` for the current challenge leagues, `1` for permanent
    /// leagues and `2` for private or event leagues, as observed in the live data.
    pub category: i64,
    /// Most played archetypes, most popular first. Empty for leagues poe.ninja gives no statistics for.
    pub entries: Vec<MetaEntry>,
}

/// Parses a `build-index-state` document.
pub fn parse_build_index(game: Game, json: &str) -> Result<Vec<LeagueMeta>, NetError> {
    #[derive(Deserialize)]
    struct State {
        #[serde(default, rename = "leagueBuilds")]
        league_builds: Option<Vec<League>>,
    }
    #[derive(Deserialize)]
    struct League {
        #[serde(default, rename = "leagueName")]
        league_name: String,
        #[serde(default, rename = "leagueUrl")]
        league_url: String,
        #[serde(default)]
        total: u64,
        #[serde(default)]
        hardcore: bool,
        #[serde(default)]
        category: i64,
        #[serde(default)]
        statistics: Option<Vec<Stat>>,
    }
    #[derive(Deserialize)]
    struct Stat {
        #[serde(default)]
        class: String,
        #[serde(default)]
        skill: Option<String>,
        #[serde(default)]
        percentage: f64,
        #[serde(default)]
        trend: i32,
    }
    let state: State = serde_json::from_str(json)?;
    let leagues = state
        .league_builds
        .ok_or_else(|| NetError::Decode("the poe.ninja build index has no \"leagueBuilds\"".into()))?;
    Ok(leagues
        .into_iter()
        .filter(|l| !l.league_name.is_empty())
        .map(|l| LeagueMeta {
            game,
            league: l.league_name,
            url: l.league_url,
            total: l.total,
            hardcore: l.hardcore,
            category: l.category,
            entries: l
                .statistics
                .unwrap_or_default()
                .into_iter()
                .filter(|s| !s.class.is_empty() || s.skill.is_some())
                .map(|s| MetaEntry {
                    class: s.class,
                    skill: s.skill.filter(|k| !k.trim().is_empty()),
                    share_percent: s.percentage,
                    trend: s.trend,
                })
                .collect(),
        })
        .collect())
}

/// The poe.ninja builds page of a league, optionally filtered to one archetype:
/// `https://poe.ninja/poe1/builds/covens?class=Elementalist&skills=Ethereal%20Knives`.
///
/// The league page itself is confirmed to exist; the `class` and `skills` filter parameters are
/// the ones poe.ninja's own build pages use, but the page is rendered in the browser, so their
/// effect could not be checked from here. An unknown parameter only leaves the list unfiltered.
pub fn ninja_builds_url(league: &LeagueMeta, entry: Option<&MetaEntry>) -> String {
    let slug = if league.url.is_empty() {
        url_encode(&league.league.to_lowercase().replace(' ', ""))
    } else {
        url_encode(&league.url)
    };
    let mut url = format!("https://poe.ninja/{}/builds/{slug}", league.game.short());
    let mut params = Vec::new();
    if let Some(entry) = entry {
        if !entry.class.is_empty() {
            params.push(format!("class={}", url_encode(&entry.class)));
        }
        if let Some(skill) = &entry.skill {
            params.push(format!("skills={}", url_encode(skill)));
        }
    }
    if !params.is_empty() {
        url.push('?');
        url.push_str(&params.join("&"));
    }
    url
}

/// Client for poe.ninja's build index: which classes and skills are popular in each league.
#[derive(Clone)]
pub struct MetaBuilds {
    transport: Arc<dyn Transport>,
    user_agent: String,
    base_url: String,
}

impl MetaBuilds {
    /// Client on the real network (uses `cfg.user_agent`, `cfg.proxy`, `cfg.timeout`; no cookie is sent).
    pub fn new(cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::new(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_transport(transport, &cfg.user_agent))
    }

    /// Client on a custom transport.
    pub fn with_transport(transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self {
            transport,
            user_agent: user_agent.to_string(),
            base_url: "https://poe.ninja".into(),
        }
    }

    /// URL of the build index of a game.
    pub fn index_url(&self, game: Game) -> String {
        format!("{}/{}/api/data/build-index-state", self.base_url, game.short())
    }

    /// Raw build index JSON of a game.
    pub fn index_raw(&self, game: Game) -> Result<String, NetError> {
        let resp = self
            .transport
            .execute(&HttpRequest::get(self.index_url(game)).header("User-Agent", self.user_agent.clone()))?;
        if resp.status == 429 {
            let secs = resp.header("retry-after").and_then(|s| s.trim().parse().ok()).unwrap_or(60);
            return Err(NetError::RateLimited {
                retry_after: Duration::from_secs(secs),
                policy: Some("poe.ninja".into()),
                local: false,
            });
        }
        if !resp.is_success() {
            return Err(NetError::Http {
                status: resp.status,
                message: resp.body.chars().take(200).collect(),
            });
        }
        Ok(resp.body)
    }

    /// Popular builds of every league poe.ninja indexes for a game.
    pub fn leagues(&self, game: Game) -> Result<Vec<LeagueMeta>, NetError> {
        parse_build_index(game, &self.index_raw(game)?)
    }

    /// Like [`MetaBuilds::leagues`] but cached on disk under `cache`'s maximum age. Returns the
    /// leagues and whether they are stale (served from an expired copy because refreshing failed).
    pub fn leagues_cached(&self, cache: &DataCache, game: Game) -> Result<(Vec<LeagueMeta>, bool), NetError> {
        let key = format!("ninja_{}_build_index", game.short());
        let cached = cache.get_or_fetch(&key, || {
            let body = self.index_raw(game)?;
            // Never store a document that does not parse.
            parse_build_index(game, &body)?;
            Ok(body)
        })?;
        match parse_build_index(game, &cached.body) {
            Ok(leagues) => Ok((leagues, cached.stale)),
            Err(_) if cached.from_cache => {
                // Corrupt cache file: download once more.
                cache.invalidate(&key);
                let body = self.index_raw(game)?;
                let leagues = parse_build_index(game, &body)?;
                let _ = cache.write(&key, &body);
                Ok((leagues, false))
            }
            Err(e) => Err(e),
        }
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
    /// The `BuildPlanner` directory. It may not exist yet; [`write_build_file`] creates it.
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

fn find_planner_dirs(home: &Path, chosen: &[PathBuf], wine_prefixes: &[PathBuf]) -> Vec<PlannerDir> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<PlannerDir> = Vec::new();
    // `planner` is false for a folder to use as it is, true for the game's document folder.
    let mut add_dir = |dir: PathBuf, planner: bool, origin: PlannerOrigin, out: &mut Vec<PlannerDir>| {
        // `.steam/steam` is usually a symlink to `.local/share/Steam`: report each real directory once.
        let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(real) {
            let path = if planner { dir.join("BuildPlanner") } else { dir };
            out.push(PlannerDir { exists: path.is_dir(), path, origin });
        }
    };
    macro_rules! add {
        ($documents:expr, $origin:expr, $out:expr) => {
            add_dir($documents, true, $origin, $out)
        };
    }

    // What the user named: the BuildPlanner folder itself, the game's document folder, or a prefix.
    for path in chosen {
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("BuildPlanner")) {
            if let Some(parent) = path.parent() {
                add!(parent.to_path_buf(), PlannerOrigin::Chosen, &mut out);
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some("Path of Exile 2") {
            add!(path.clone(), PlannerOrigin::Chosen, &mut out);
        } else {
            let found = documents_in_prefix(path);
            if found.is_empty() {
                // Not a prefix: taken as the folder to use.
                add_dir(path.clone(), false, PlannerOrigin::Chosen, &mut out);
            }
            for documents in found {
                add!(documents, PlannerOrigin::Chosen, &mut out);
            }
        }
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
        add!(documents, PlannerOrigin::Steam, &mut out);
    }

    // Heroic: its default prefix folder and the prefixes its game settings name.
    let mut heroic: Vec<PathBuf> = sub_dirs(&home.join("Games/Heroic/Prefixes")).into_iter().flat_map(|d| std::iter::once(d.clone()).chain(sub_dirs(&d))).collect();
    for config in [".config/heroic/GamesConfig", ".var/app/com.heroicgameslauncher.hgl/config/heroic/GamesConfig"] {
        heroic.extend(configured_prefixes(&home.join(config), "winePrefix"));
    }
    for prefix in heroic {
        for documents in documents_in_prefix(&prefix) {
            add!(documents, PlannerOrigin::Heroic, &mut out);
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
            add!(documents, PlannerOrigin::Lutris, &mut out);
        }
    }

    // Bottles (native and Flatpak).
    for bottles in [".local/share/bottles/bottles", ".var/app/com.usebottles.bottles/data/bottles/bottles"] {
        for bottle in sub_dirs(&home.join(bottles)) {
            for documents in documents_in_prefix(&bottle) {
                add!(documents, PlannerOrigin::Bottles, &mut out);
            }
        }
    }

    // Plain Wine.
    for prefix in wine_prefixes.iter().cloned().chain([home.join(".wine")]) {
        for documents in documents_in_prefix(&prefix) {
            add!(documents, PlannerOrigin::Wine, &mut out);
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
    find_planner_dirs(home, chosen, &[])
}

/// [`find_build_planner_dirs`] for the current user (`$HOME`), also looking in `$WINEPREFIX`.
pub fn find_build_planner_dirs_for_user(chosen: &[PathBuf]) -> Vec<PlannerDir> {
    let wine: Vec<PathBuf> = std::env::var_os("WINEPREFIX").filter(|p| !p.is_empty()).map(PathBuf::from).into_iter().collect();
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => find_planner_dirs(Path::new(&home), chosen, &wine),
        _ => find_planner_dirs(Path::new("/nonexistent"), chosen, &wine),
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

/// Candidate `BuildPlanner` directories of Path of Exile 2 for the current user: the paths of
/// [`find_build_planner_dirs_for_user`] without a chosen folder.
pub fn build_planner_dirs() -> Vec<PathBuf> {
    find_build_planner_dirs_for_user(&[]).into_iter().map(|d| d.path).collect()
}

/// Candidate `BuildPlanner` directories under a home directory: the paths of
/// [`find_build_planner_dirs`] without a chosen folder (Steam first, then Heroic, Lutris,
/// Bottles and plain Wine).
pub fn build_planner_dirs_in(home: &Path) -> Vec<PathBuf> {
    find_build_planner_dirs(home, &[]).into_iter().map(|d| d.path).collect()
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
pub fn write_build_file(dir: &Path, build: &Build) -> Result<PathBuf, String> {
    write_build_file_with(dir, build, None, None).map(|(path, _)| path)
}

/// [`write_build_file`] with the passive tree data, so the passives of a Path of Building build
/// are written too ([`sextant_core::build::to_build_file_with`]). Also returns the account of
/// what was written, left out and assumed, for showing to the user.
///
/// `earlier` is the file an earlier export of this build wrote, with the fingerprint of what it
/// wrote there: that file is replaced too while it still holds exactly that, so a changed build
/// goes back into its own file rather than a new one each time.
pub fn write_build_file_with(dir: &Path, build: &Build, tree: Option<&PassiveTree>, earlier: Option<(&Path, &str)>) -> Result<(PathBuf, BuildFileExport), String> {
    let export = to_build_file_with(build, tree).map_err(|e| e.to_string())?;
    if !dir.is_dir() {
        fs::create_dir(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let stem = file_stem(&build.name);
    // The build as it will read back from the file.
    let written = parse_build_file(&export.json).map_err(|e| e.to_string())?;
    let print = written.fingerprint();
    let target = (1..=50)
        .map(|n| dir.join(if n == 1 { format!("{stem}.build") } else { format!("{stem}-{n}.build") }))
        .find(|path| match fs::symlink_metadata(path) {
            Err(_) => true,
            Ok(meta) => {
                meta.is_file()
                    && read_build_file(path).is_ok_and(|existing| {
                        let held = existing.fingerprint();
                        (existing.name == written.name && held == print) || earlier.is_some_and(|(at, was)| at == path.as_path() && held == was)
                    })
            }
        })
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
    const POE1_INDEX: &str = include_str!("../../../testdata/builds/ninja_poe1_build_index_state.json");
    const POE2_INDEX: &str = include_str!("../../../testdata/builds/ninja_poe2_build_index_state.json");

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
    fn parses_the_build_index_of_both_games() {
        let poe1 = parse_build_index(Game::Poe1, POE1_INDEX).unwrap();
        assert_eq!(poe1.len(), 4);
        let covens = &poe1[0];
        assert_eq!(
            (
                covens.league.as_str(),
                covens.url.as_str(),
                covens.total,
                covens.hardcore,
                covens.category
            ),
            ("Covens", "covens", 124452, false, 0)
        );
        assert_eq!(covens.entries.len(), 4);
        let top = &covens.entries[0];
        assert_eq!(
            (top.class.as_str(), top.skill.as_deref(), top.trend),
            ("Elementalist", Some("Ethereal Knives of the Massacre"), 1)
        );
        assert!((top.share_percent - 5.5306).abs() < 0.001);
        assert!(poe1[1].hardcore);

        // PoE2 statistics carry no skill.
        let poe2 = parse_build_index(Game::Poe2, POE2_INDEX).unwrap();
        let rites = &poe2[0];
        assert_eq!((rites.game, rites.league.as_str()), (Game::Poe2, "Forbidden Rites"));
        assert_eq!(
            (rites.entries[0].class.as_str(), rites.entries[0].skill.as_deref()),
            ("Gemling Legionnaire", None)
        );
        assert!(poe2.iter().any(|l| l.entries.is_empty()));

        assert!(matches!(
            parse_build_index(Game::Poe1, "{\"economyLeagues\":[]}"),
            Err(NetError::Decode(_))
        ));
        assert!(matches!(parse_build_index(Game::Poe1, "<html>"), Err(NetError::Decode(_))));
    }

    #[test]
    fn builds_urls() {
        let poe1 = parse_build_index(Game::Poe1, POE1_INDEX).unwrap();
        assert_eq!(ninja_builds_url(&poe1[0], None), "https://poe.ninja/poe1/builds/covens");
        assert_eq!(
            ninja_builds_url(&poe1[0], Some(&poe1[0].entries[0])),
            "https://poe.ninja/poe1/builds/covens?class=Elementalist&skills=Ethereal%20Knives%20of%20the%20Massacre"
        );
        let poe2 = parse_build_index(Game::Poe2, POE2_INDEX).unwrap();
        assert_eq!(
            ninja_builds_url(&poe2[0], Some(&poe2[0].entries[0])),
            "https://poe.ninja/poe2/builds/forbiddenrites?class=Gemling%20Legionnaire"
        );
    }

    #[test]
    fn build_index_is_cached() {
        let mock = Arc::new(Mock::default());
        let meta = MetaBuilds::with_transport(mock.clone(), "");
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        mock.push(200, &[], POE2_INDEX.as_bytes());
        let (first, stale) = meta.leagues_cached(&cache, Game::Poe2).unwrap();
        assert!(!stale && !first.is_empty());
        let (second, stale) = meta.leagues_cached(&cache, Game::Poe2).unwrap();
        assert!(!stale);
        assert_eq!(second, first);
        let sent = mock.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, "https://poe.ninja/poe2/api/data/build-index-state");
        assert_eq!(sent[0].headers, [("User-Agent".to_string(), DEFAULT_USER_AGENT.to_string())]);

        // An error page is never stored; the other game has its own entry.
        mock.push(200, &[], b"<html>maintenance</html>");
        assert!(meta.leagues_cached(&cache, Game::Poe1).is_err());
        mock.push(200, &[], POE1_INDEX.as_bytes());
        assert_eq!(meta.leagues_cached(&cache, Game::Poe1).unwrap().0[0].league, "Covens");
        mock.push(429, &[("Retry-After", "30")], b"");
        assert_eq!(meta.leagues(Game::Poe1).unwrap_err().retry_after(), Some(Duration::from_secs(30)));

        // A corrupt cache file is replaced by a fresh download.
        cache.write("ninja_poe2_build_index", "garbage").unwrap();
        mock.push(200, &[], POE2_INDEX.as_bytes());
        assert_eq!(meta.leagues_cached(&cache, Game::Poe2).unwrap().0, first);
    }

    #[test]
    fn finds_build_planner_dirs() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        assert!(build_planner_dirs_in(home).is_empty());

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

        let dirs = build_planner_dirs_in(home);
        assert_eq!(dirs.len(), 3, "{dirs:?}");
        assert!(dirs.iter().all(|d| d.ends_with("My Games/Path of Exile 2/BuildPlanner")));
        assert!(dirs[0].to_string_lossy().contains("2694490") && dirs[1].to_string_lossy().contains("2694490"));
        assert!(dirs[2].starts_with(&steam) && dirs[2].to_string_lossy().contains("2315204395"));
        assert!(dirs.contains(&docs(&external, POE2_STEAM_APP_ID).join("BuildPlanner")));
        assert!(dirs.contains(&docs(&flatpak, POE2_STEAM_APP_ID).join("BuildPlanner")));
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
        assert_eq!(build_planner_dirs_in(home).len(), 8);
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
    fn poe_ninja_character_pages() {
        let page = "https://poe.ninja/poe2/builds/dawn/character/Some-1234/Zap";
        // The snapshot version comes from the index; then one request for the character.
        let (mock, first) = fetcher();
        mock.push(200, &[], br#"{"snapshotVersions":[{"url":"dawn","version":"0412-20261201-1","name":"Dawn"}]}"#);
        mock.push(200, &[], serde_json::json!({"account": "Some-1234", "name": "Zap", "league": "Dawn", "pathOfBuildingExport": POB2_CODE.trim()}).to_string().as_bytes());
        let build = first.fetch(page).unwrap();
        assert_eq!((build.name.as_str(), build.author.as_deref(), build.link.as_deref()), ("Zap", Some("Some-1234"), Some(page)));
        let sent = mock.sent();
        assert_eq!(sent[0].url, "https://poe.ninja/poe2/api/data/index-state");
        assert_eq!(sent[1].url, "https://poe.ninja/poe2/api/builds/0412-20261201-1/character?account=Some-1234&name=Zap&overview=dawn");
        assert!(sent.iter().all(|r| !r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cookie"))));
        // An index that does not name the snapshot: explained, and no guess is requested.
        let (mock, second) = fetcher();
        mock.push(200, &[], br#"{"economyLeagues":[],"buildLeagues":[{"name":"Dawn","url":"dawn"}]}"#);
        let err = second.fetch(page).unwrap_err();
        assert!(matches!(&err, NetError::InvalidInput(m) if m.contains("Path of Building export")), "{err:?}");
        assert_eq!(mock.sent().len(), 1);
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
        let build = importer.import(Game::Poe1, "Some#1234", "Zap", &[]).unwrap();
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
        assert!(importer.import(Game::Poe1, "Some#1234", "Zap", &[]).is_err());
        assert!(matches!(importer.import(Game::Poe1, " ", "Zap", &[]), Err(NetError::InvalidInput(_))));
    }
}
