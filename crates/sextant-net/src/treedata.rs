//! Passive skill tree data, downloaded once per version and cached in reduced form.
//!
//! Sources (checked in December 2026):
//!
//! * **Path of Exile 1**: Grinding Gear Games' export, one git tag per patch,
//!   `https://raw.githubusercontent.com/grindinggear/skilltree-export/{tag}/data.json`
//!   (5 to 7 MB). Tags are named after the patch: `3.25.0`, `3.25.3d`, `3.27.0g`,
//!   `3.19.0-rc1`. Tags from `3.10.0` on hold `data.json`; older ones hold a `data.txt`,
//!   the script the official web tree of the time loaded (`var passiveSkillTreeData = {…};`
//!   with short keys), which [`PassiveTree::from_json`] reads as well (checked against the
//!   `3.9.0` and `3.1.0` tags). `ruthless.json` exists from `3.25.0`, `alternate.json` and
//!   `ruthless-alternate.json` from `3.25.3d`. The repository carries no licence file;
//!   it is the data GGG publish for third-party tools (see
//!   `https://www.pathofexile.com/developer/docs`).
//! * **Path of Exile 2 from 1.0**: Grinding Gear Games' export, one git tag per patch,
//!   `https://raw.githubusercontent.com/grindinggear/poe2-skilltree-export/{tag}/data.json`
//!   (5 MB). Its node ids are the ones build codes and `.build` files use. No licence file.
//! * **Path of Exile 2 before 1.0**: Path of Building 2 (MIT),
//!   `https://raw.githubusercontent.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/dev/src/TreeData/{version}/tree.json`
//!   (1 to 2 MB), one directory per league version: `0_1` … `0_5`. GGG's export only goes
//!   back to 0.4.0, so early-access builds keep these.
//!
//! Path of Building names tree versions `3_25`, `3_25_ruthless`, `3_25_alternate`,
//! `3_25_ruthless_alternate` and `0_5`; [`TreeClient::fetch`] accepts those as well as
//! dotted forms and maps them to a tag or directory, falling back to the newest tree
//! when the requested one does not exist.
//!
//! **Art.** The tree files only describe the art: PoE1 files name sprite sheets on GGG's CDN
//! (`https://web.poecdn.com/image/passive-skill/…`), GGG's PoE2 export keeps sprite sheets and
//! their indexes in its `assets` directory, and Path of Building 2's files name zstd-compressed
//! DDS texture arrays kept beside its `tree.json`. The pictures are Grinding Gear
//! Games' artwork: nothing here bundles them. [`TreeClient::sprite_sheet`] and
//! [`TreeClient::texture_array`] download a sheet at run time from where the official web tree
//! and Path of Building load it, into a directory the caller owns, exactly as item icons are
//! handled. Path of Building 2's MIT licence covers its code and data files; it does not make
//! GGG's art free to redistribute, which is why the files are fetched and not shipped.
//!
//! No cookie or session is ever sent with these requests.

use crate::cache::DataCache;
use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport};
use crate::trade::ClientConfig;
use sextant_core::game::Game;
use sextant_core::tree::{PassiveTree, SpriteSheet, TextureArray};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Origin the tree files are downloaded from.
pub const TREE_RAW_ORIGIN: &str = "https://raw.githubusercontent.com";
/// Origin of the GitHub API used to list the available versions.
pub const TREE_API_ORIGIN: &str = "https://api.github.com";
/// Largest tree file accepted (the PoE1 3.30.0 file is 6.7 MB).
pub const MAX_TREE_BYTES: u64 = 32 * 1024 * 1024;
/// Largest sprite sheet or texture array accepted.
pub const MAX_TREE_ART_BYTES: u64 = 24 * 1024 * 1024;
/// Maximum age of a cached PoE2 tree from before 1.0, which comes from a directory on Path of
/// Building 2's `dev` branch. Every other tree comes from an immutable tag and never expires.
pub const TREE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Maximum age of the cached list of available versions.
pub const TREE_VERSIONS_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// PoE1 tags known when this was written, used when the tag list cannot be downloaded.
pub const POE1_KNOWN_TAGS: &[&str] = &[
    "3.1.0", "3.9.0", "3.10.0", "3.11.0", "3.12.0", "3.13.0", "3.14.0", "3.15.0", "3.16.0", "3.17.0", "3.18.0", "3.18.1", "3.19.0", "3.20.0", "3.20.1", "3.21.0", "3.22.0",
    "3.22.0b", "3.23.0", "3.24.0", "3.25.0", "3.25.3d", "3.26.0", "3.27.0", "3.27.0g", "3.28.0", "3.29.0", "3.29.1", "3.30.0",
];
/// PoE2 trees known when this was written: Path of Building 2's directories for the versions
/// before 1.0, which no longer grow, and GGG's tags from 1.0 on.
pub const POE2_KNOWN_VERSIONS: &[&str] = &["0_1", "0_2", "0_3", "0_4", "0_5", "1.0.0"];

const POE1_REPO: &str = "grindinggear/skilltree-export";
/// GGG's PoE2 export, used from [`POE2_FIRST_EXPORT`] on.
const POE2_REPO: &str = "grindinggear/poe2-skilltree-export";
/// First PoE2 version read from GGG's export rather than from Path of Building 2.
const POE2_FIRST_EXPORT: (u32, u32) = (1, 0);
/// The icon atlases of GGG's PoE2 export: `assets/{name}.json` describes `assets/{name}.webp`.
const POE2_ATLASES: [&str; 2] = ["skills", "skills-disabled"];
/// Path of Building 2, for the PoE2 trees before that.
const POB2_REPO: &str = "PathOfBuildingCommunity/PathOfBuilding-PoE2";
const POE2_BRANCH: &str = "dev";
const POE2_TREE_DIR: &str = "src/TreeData";
/// First PoE1 minor version whose tag holds a `data.json`.
const POE1_FIRST_JSON_MINOR: u32 = 10;
const MAX_INDEX_BYTES: u64 = 2 * 1024 * 1024;

/// A tag of GGG's exports split into comparable parts: `3.25.3d` is `(3, 25, 3, "d")`.
/// Pre-releases (`3.19.0-rc1`) and anything else unparsable give `None`.
fn parse_tag(tag: &str) -> Option<(u32, u32, u32, &str)> {
    let mut parts = tag.splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let rest = parts.next()?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let patch = rest[..digits].parse().ok()?;
    let suffix = &rest[digits..];
    suffix.chars().all(|c| c.is_ascii_lowercase()).then_some((major, minor, patch, suffix))
}

/// A PoE2 version split into comparable parts: a directory of Path of Building 2 before 1.0
/// (`0_5`), a tag of GGG's export from then on (`1.0.0`).
fn parse_poe2(version: &str) -> Option<(u32, u32, u32, &str)> {
    if let Some((major, minor)) = version.split_once('_') {
        let (major, minor) = (major.parse().ok()?, minor.parse().ok()?);
        return ((major, minor) < POE2_FIRST_EXPORT).then_some((major, minor, 0, ""));
    }
    parse_tag(version).filter(|t| (t.0, t.1) >= POE2_FIRST_EXPORT)
}

/// The first two numbers of a requested version in any spelling (`3_25`, `3.25.3d`, `0.5`).
fn major_minor(version: &str) -> Option<(u32, u32)> {
    let mut numbers = version.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(str::parse::<u32>);
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

/// One place a tree may be downloaded from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    /// Version label returned to the caller and used in the cache key.
    label: String,
    /// Path below [`TREE_RAW_ORIGIN`].
    path: String,
    /// The tag of GGG's PoE2 export this is, whose icons are described in files of their own.
    poe2_tag: Option<String>,
    /// The file never changes.
    immutable: bool,
}

fn poe1_candidate(tag: &str, variant: &str) -> Candidate {
    let (label, file) = match variant {
        // Before 3.10 the tag holds the web tree's script instead of a JSON file.
        "" if parse_tag(tag).is_some_and(|t| (t.0, t.1) < (3, POE1_FIRST_JSON_MINOR)) => (tag.to_string(), "data.txt".to_string()),
        "" => (tag.to_string(), "data.json".to_string()),
        v => (format!("{tag}-{v}"), format!("{v}.json")),
    };
    Candidate { label, path: format!("/{POE1_REPO}/{tag}/{file}"), poe2_tag: None, immutable: true }
}

fn poe2_candidate(version: &str) -> Candidate {
    let label = version.to_string();
    if version.contains('_') {
        Candidate { label, path: format!("/{POB2_REPO}/{POE2_BRANCH}/{POE2_TREE_DIR}/{version}/tree.json"), poe2_tag: None, immutable: false }
    } else {
        Candidate { label, path: format!("/{POE2_REPO}/{version}/data.json"), poe2_tag: Some(version.to_string()), immutable: true }
    }
}

/// Where to look for `requested`, best match first, ending with the newest tree.
/// `versions` is sorted oldest to newest.
fn candidates(game: Game, requested: Option<&str>, versions: &[String]) -> Vec<Candidate> {
    let requested = requested.map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty());
    let latest = versions.last();
    let mut out: Vec<Candidate> = Vec::new();
    match game {
        Game::Poe1 => {
            let variant = requested.as_deref().map_or("", |v| match (v.contains("ruthless"), v.contains("alternate")) {
                (true, true) => "ruthless-alternate",
                (true, false) => "ruthless",
                (false, true) => "alternate",
                (false, false) => "",
            });
            let base = requested.as_deref().map(|v| v.replace("ruthless", "").replace("alternate", "").replace('_', "."));
            let base = base.as_deref().map(|v| v.trim_matches(['.', '-', ' ']));
            let wanted = base.and_then(major_minor);
            let tag = match (base, wanted) {
                // An exact tag, else the newest patch of that minor version.
                (Some(b), _) if versions.iter().any(|t| t == b) => Some(b.to_string()),
                (_, Some((major, minor))) => {
                    let newest_known = latest.and_then(|t| parse_tag(t)).map(|t| (t.0, t.1));
                    versions
                        .iter()
                        .rev()
                        .find(|t| parse_tag(t).is_some_and(|p| (p.0, p.1) == (major, minor)))
                        .cloned()
                        // Newer than anything listed (the list may be the built-in one): try the release tag.
                        .or_else(|| (Some((major, minor)) > newest_known && minor >= POE1_FIRST_JSON_MINOR).then(|| format!("{major}.{minor}.0")))
                }
                _ => None,
            };
            // A variant file missing from a tag falls back to that tag's main tree.
            for tag in tag.iter().chain(latest) {
                if !variant.is_empty() && parse_tag(tag).is_none_or(|t| (t.0, t.1) >= (3, POE1_FIRST_JSON_MINOR)) {
                    out.push(poe1_candidate(tag, variant));
                }
                out.push(poe1_candidate(tag, ""));
            }
        }
        Game::Poe2 => {
            let version = requested.as_deref().and_then(|r| {
                if versions.iter().any(|v| v == r) {
                    return Some(r.to_string());
                }
                // The newest patch of that minor version, or the release tag of one newer than anything listed.
                let wanted = major_minor(r)?;
                let newest_known = latest.and_then(|v| parse_poe2(v)).map(|p| (p.0, p.1));
                let known = versions.iter().rev().find(|v| parse_poe2(v).is_some_and(|p| (p.0, p.1) == wanted));
                known.cloned().or_else(|| (Some(wanted) > newest_known && wanted >= POE2_FIRST_EXPORT).then(|| format!("{}.{}.0", wanted.0, wanted.1)))
            });
            out.extend(version.iter().chain(latest).map(|v| poe2_candidate(v)));
        }
    }
    let mut unique: Vec<Candidate> = Vec::new();
    for c in out {
        if !unique.contains(&c) {
            unique.push(c);
        }
    }
    unique
}

/// Usable versions out of a raw list of names, oldest to newest.
fn usable_versions(game: Game, names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut list: Vec<String> = names
        .into_iter()
        .filter(|n| match game {
            Game::Poe1 => parse_tag(n).is_some(),
            Game::Poe2 => parse_poe2(n).is_some(),
        })
        .collect();
    match game {
        Game::Poe1 => list.sort_by(|a, b| parse_tag(a).cmp(&parse_tag(b))),
        Game::Poe2 => list.sort_by(|a, b| parse_poe2(a).cmp(&parse_poe2(b))),
    }
    list.dedup();
    list
}

fn builtin_versions(game: Game) -> Vec<String> {
    let known = match game {
        Game::Poe1 => POE1_KNOWN_TAGS,
        Game::Poe2 => POE2_KNOWN_VERSIONS,
    };
    usable_versions(game, known.iter().map(|s| s.to_string()))
}

/// Downloads and caches passive trees.
#[derive(Clone)]
pub struct TreeClient {
    transport: Arc<dyn Transport>,
    user_agent: String,
    max_bytes: u64,
}

impl TreeClient {
    /// Client on the real network. Uses only `cfg.user_agent`, `cfg.proxy` and
    /// `cfg.timeout`; the session cookie is ignored.
    pub fn new(cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::new(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_transport(transport, &cfg.user_agent))
    }

    /// Client on a custom transport, which must implement [`Transport::execute_bytes`].
    pub fn with_transport(transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self { transport, user_agent: user_agent.to_string(), max_bytes: MAX_TREE_BYTES }
    }

    /// Lowers (or raises) the size cap of one tree file; [`MAX_TREE_BYTES`] by default.
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// URL of the version list of a game (GitHub API: the tags of GGG's export).
    pub fn versions_url(game: Game) -> String {
        let repo = match game {
            Game::Poe1 => POE1_REPO,
            Game::Poe2 => POE2_REPO,
        };
        format!("{TREE_API_ORIGIN}/repos/{repo}/tags?per_page=100")
    }

    /// URLs [`TreeClient::fetch`] would try for `version`, in order, given the
    /// available `versions` (see [`TreeClient::versions`]).
    pub fn tree_urls(game: Game, version: Option<&str>, versions: &[String]) -> Vec<String> {
        candidates(game, version, versions).into_iter().map(|c| format!("{TREE_RAW_ORIGIN}{}", c.path)).collect()
    }

    fn get(&self, url: &str, accept: &str, max_bytes: u64) -> Result<String, NetError> {
        String::from_utf8(self.get_bytes(url, accept, max_bytes)?).map_err(|_| NetError::Decode("response is not UTF-8 text".into()))
    }

    /// The file keeps `name` with a short hash of `url` before its extension: a new tree can
    /// name a sheet of the same name at another address (the CDN tells versions apart by a
    /// query), and must not be drawn with the old one.
    fn art_file(&self, url: &str, dir: &Path, name: &str) -> Result<PathBuf, NetError> {
        let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
        if safe.is_empty() || safe.starts_with('.') {
            return Err(NetError::InvalidInput("the tree data names no usable file".into()));
        }
        let hash = blake3::hash(url.as_bytes()).to_hex();
        let tag = &hash.as_str()[..12];
        let safe = match safe.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{stem}-{tag}.{ext}"),
            _ => format!("{safe}-{tag}"),
        };
        let path = dir.join(safe);
        if fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Ok(path);
        }
        let bytes = self.get_bytes(url, "image/*, application/octet-stream;q=0.9", MAX_TREE_ART_BYTES)?;
        if bytes.is_empty() || bytes.starts_with(b"<") {
            return Err(NetError::Decode("the server did not answer with an image".into()));
        }
        fs::create_dir_all(dir).map_err(|e| NetError::Decode(format!("cannot create {}: {e}", dir.display())))?;
        // Written under another name first, so a reader never sees half a file.
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, &bytes).and_then(|()| fs::rename(&tmp, &path)).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            NetError::Decode(format!("cannot write {}: {e}", path.display()))
        })?;
        Ok(path)
    }

    /// Downloads one sprite sheet of a tree ([`PassiveTree::sprite_sheets`]) into `dir`
    /// and returns the file; a sheet already there is not downloaded again. Only
    /// `https://web.poecdn.com`, the host PoE1 tree files name, and GGG's PoE2 export are
    /// contacted. The file keeps the sheet's name with the zoom, or for PoE2 the tree's tag,
    /// prefixed and a hash of the address added (`0.3835-skills-3-<hash>.jpg`,
    /// `poe2-1.0.0-skills-<hash>.webp`).
    pub fn sprite_sheet(&self, sheet: &SpriteSheet, dir: &Path) -> Result<PathBuf, NetError> {
        let url = sheet.url();
        let export = format!("{TREE_RAW_ORIGIN}/{POE2_REPO}/");
        let (rest, prefix) = match (url.strip_prefix("https://web.poecdn.com/"), url.strip_prefix(&export)) {
            (Some(rest), _) => (rest, sheet.zoom.clone()),
            (None, Some(rest)) => (rest, format!("poe2-{}", rest.split('/').next().unwrap_or_default())),
            (None, None) => return Err(NetError::InvalidInput("sprite sheets are only downloaded from Grinding Gear Games".into())),
        };
        if rest.contains("..") || rest.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\' || c == '@') {
            return Err(NetError::InvalidInput("the sprite sheet address is malformed".into()));
        }
        let name = rest.split(['?', '#']).next().unwrap_or(rest).rsplit('/').next().unwrap_or_default();
        self.art_file(&url, dir, &format!("{prefix}-{name}"))
    }

    /// Downloads one texture array of a PoE2 tree from before 1.0 ([`PassiveTree::texture_arrays`]) into `dir`
    /// and returns the file: a zstd-compressed DDS texture array, as Path of Building 2 stores
    /// it beside `tree.json` of `version` (`0_5`). Decoding it is up to the caller.
    pub fn texture_array(&self, version: &str, texture: &TextureArray, dir: &Path) -> Result<PathBuf, NetError> {
        let ok = |s: &str| !s.is_empty() && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        if !ok(version) || !ok(&texture.file) {
            return Err(NetError::InvalidInput("the texture name is malformed".into()));
        }
        let url = format!("{TREE_RAW_ORIGIN}/{POB2_REPO}/{POE2_BRANCH}/{POE2_TREE_DIR}/{version}/{}", texture.file);
        self.art_file(&url, dir, &format!("{version}-{}", texture.file))
    }

    fn get_bytes(&self, url: &str, accept: &str, max_bytes: u64) -> Result<Vec<u8>, NetError> {
        // Deliberately no Cookie header.
        let req = HttpRequest::get(url).header("User-Agent", self.user_agent.clone()).header("Accept", accept);
        let resp = self.transport.execute_bytes(&req, max_bytes)?;
        let header = |name: &str| resp.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim());
        // GitHub answers 403 with `x-ratelimit-remaining: 0` once the anonymous quota is used up.
        if resp.status == 429 || (resp.status == 403 && header("x-ratelimit-remaining") == Some("0")) {
            let wait = header("retry-after").and_then(crate::ratelimit::retry_after).unwrap_or(Duration::from_secs(60));
            return Err(NetError::RateLimited { retry_after: wait, policy: Some("github".into()), local: false });
        }
        if !(200..300).contains(&resp.status) {
            let message = String::from_utf8_lossy(&resp.body).chars().take(200).collect();
            return Err(NetError::Http { status: resp.status, message });
        }
        if resp.body.len() as u64 > max_bytes {
            return Err(NetError::Decode("response body too large".into()));
        }
        Ok(resp.body)
    }

    fn download_versions(&self, game: Game) -> Result<String, NetError> {
        let body = self.get(&Self::versions_url(game), "application/vnd.github+json", MAX_INDEX_BYTES)?;
        let entries: Vec<serde_json::Value> = serde_json::from_str(&body)?;
        let names = entries.iter().filter_map(|e| e.get("name")?.as_str().map(str::to_string));
        let list = usable_versions(game, names);
        if list.is_empty() {
            return Err(NetError::Decode("the version list holds no usable tree version".into()));
        }
        Ok(serde_json::to_string(&list)?)
    }

    /// Tree versions available for a game, oldest to newest: tags of GGG's export
    /// (`3.25.3d`, `1.0.0`) and, for PoE2 before 1.0, directories of Path of Building 2 (`0_5`).
    ///
    /// The list is cached for [`TREE_VERSIONS_MAX_AGE`]; an old copy is used when it
    /// cannot be refreshed, and the built-in [`POE1_KNOWN_TAGS`] /
    /// [`POE2_KNOWN_VERSIONS`] when there is none, so this never fails. PoE2's built-in list
    /// always counts: the tags do not name the trees before 1.0.
    pub fn versions(&self, game: Game, cache: &DataCache) -> Vec<String> {
        let cache = cache.clone().with_max_age(TREE_VERSIONS_MAX_AGE);
        let key = format!("tree_{}_versions", game.short());
        cache
            .get_or_fetch(&key, || self.download_versions(game))
            .ok()
            .and_then(|c| serde_json::from_str::<Vec<String>>(&c.body).ok())
            .map(|mut names| {
                if game == Game::Poe2 {
                    names.extend(builtin_versions(game));
                }
                usable_versions(game, names)
            })
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| builtin_versions(game))
    }

    /// The passive tree of `game` for `version`, and the version actually used.
    ///
    /// `version` may be Path of Building's `treeVersion` (`3_25`, `3_25_ruthless`,
    /// `0_5`, `1_0`), a dotted version (`3.25`, `0.5.2`) or an exact tag (`3.25.3d`);
    /// `None` asks for the newest tree. A minor version maps to its newest patch
    /// tag. When the requested version does not exist (PoE1 before 3.10, a variant file
    /// missing from a tag, an unknown version) the newest tree is returned instead, and
    /// the returned label says so: a PoE1 tag with an optional `-ruthless`,
    /// `-alternate` or `-ruthless-alternate` suffix, a PoE2 tag (`1.0.0`), or a PoE2
    /// directory name (`0_5`).
    ///
    /// The reduced form ([`PassiveTree::to_compact_json`]) is what is stored in `cache`,
    /// under `tree_{game}_{label}`, and a cached tree is returned without any request.
    /// When the network fails, a cached copy of the requested or of the newest version
    /// is returned if there is one.
    pub fn fetch(&self, game: Game, version: Option<&str>, cache: &DataCache) -> Result<(PassiveTree, String), NetError> {
        let versions = self.versions(game, cache);
        let mut error: Option<NetError> = None;
        let mut network = true;
        for candidate in candidates(game, version, &versions) {
            let cache = cache.clone().with_max_age(if candidate.immutable { Duration::MAX } else { TREE_MAX_AGE });
            match self.load(game, &candidate, &cache, network) {
                Ok(tree) => return Ok((tree, candidate.label)),
                Err(e) => {
                    // "Not there" moves on to the next candidate; anything else means the
                    // network is unusable, so only cached copies are considered from here.
                    let missing = matches!(e, NetError::Http { status: 404, .. });
                    network &= missing;
                    if error.as_ref().is_none_or(|old| matches!(old, NetError::Http { status: 404, .. }) && !missing) {
                        error = Some(e);
                    }
                }
            }
        }
        Err(error.unwrap_or_else(|| NetError::InvalidInput("no passive tree version is available".into())))
    }

    fn load(&self, game: Game, candidate: &Candidate, cache: &DataCache, network: bool) -> Result<PassiveTree, NetError> {
        let key = format!("tree_{}_{}", game.short(), candidate.label);
        // A copy written by another format version, or damaged, simply does not parse.
        let cached = cache.read(&key).and_then(|c| Some((PassiveTree::from_compact_json(&c.body).ok().filter(|t| t.game() == game)?, c.stale)));
        match cached {
            Some((tree, stale)) if !stale || !network => return Ok(tree),
            None if !network => return Err(NetError::Offline("passive tree is not cached".into())),
            _ => {}
        }
        let downloaded = self.get(&format!("{TREE_RAW_ORIGIN}{}", candidate.path), "application/json", self.max_bytes).and_then(|body| {
            PassiveTree::from_json(game, &body).map_err(|e| NetError::Decode(e.to_string()))
        });
        match (downloaded, cached) {
            (Ok(mut tree), _) => {
                // Without its icons the tree is still good, but not for keeping.
                if candidate.poe2_tag.as_deref().is_none_or(|tag| self.add_icons(&mut tree, tag).is_ok()) {
                    // A failed write must not hide a successful download.
                    let _ = cache.write(&key, &tree.to_compact_json());
                }
                Ok(tree)
            }
            (Err(_), Some((tree, _))) => Ok(tree),
            (Err(e), None) => Err(e),
        }
    }

    /// Reads where the icons of GGG's PoE2 export `tag` are; the pictures are fetched when drawn.
    fn add_icons(&self, tree: &mut PassiveTree, tag: &str) -> Result<(), NetError> {
        for atlas in POE2_ATLASES {
            let base = format!("{TREE_RAW_ORIGIN}/{POE2_REPO}/{tag}/assets/{atlas}");
            let index = self.get(&format!("{base}.json"), "application/json", MAX_INDEX_BYTES)?;
            tree.add_sprite_atlas(&index, &format!("{base}.webp")).map_err(|e| NetError::Decode(e.to_string()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpBytes, HttpResponse};
    use std::collections::HashMap;
    use std::sync::Mutex;

    const POE1: &str = include_str!("../../../testdata/tree/poe1_3.30.0_trimmed.json");
    const POE2: &str = include_str!("../../../testdata/tree/poe2_pob_0_5_trimmed.json");
    const TAGS: &str = r#"[{"name":"3.30.0"},{"name":"3.27.0g"},{"name":"3.27.0"},{"name":"3.25.3d"},{"name":"3.25.0"},{"name":"3.22.0b"},{"name":"3.22.0"},{"name":"3.19.0-rc1"},{"name":"3.19.0"},{"name":"3.10.0"},{"name":"3.9.0"},{"name":"3.1.0"}]"#;
    const TAGS2: &str = r#"[{"name":"1.0.0"},{"name":"0.5.5"},{"name":"0.5.2"},{"name":"0.4.0"}]"#;
    const POE2_1_0: &str = include_str!("../../../testdata/tree/poe2_1.0.0_trimmed.json");
    const ATLAS: &str = include_str!("../../../testdata/tree/poe2_1.0.0_skills_trimmed.json");

    /// Transport answering by URL (404 for anything unknown) and recording requests.
    #[derive(Default)]
    struct Web {
        pages: Mutex<HashMap<String, (u16, String)>>,
        requests: Mutex<Vec<HttpRequest>>,
        offline: Mutex<bool>,
    }

    impl Web {
        fn serve(&self, url: &str, status: u16, body: &str) {
            self.pages.lock().unwrap().insert(url.to_string(), (status, body.to_string()));
        }
        fn urls(&self) -> Vec<String> {
            self.requests.lock().unwrap().iter().map(|r| r.url.clone()).collect()
        }
        fn clear(&self) {
            self.requests.lock().unwrap().clear();
        }
    }

    impl Transport for Web {
        fn execute(&self, _: &HttpRequest) -> Result<HttpResponse, NetError> {
            panic!("trees must be fetched with a size cap");
        }
        fn execute_bytes(&self, req: &HttpRequest, max_bytes: u64) -> Result<HttpBytes, NetError> {
            self.requests.lock().unwrap().push(req.clone());
            if *self.offline.lock().unwrap() {
                return Err(NetError::Offline("down".into()));
            }
            let (status, body) = self.pages.lock().unwrap().get(&req.url).cloned().unwrap_or((404, "404: Not Found".into()));
            if body.len() as u64 > max_bytes {
                return Err(NetError::Decode("response body too large".into()));
            }
            Ok(HttpBytes { status, headers: Vec::new(), body: body.into_bytes() })
        }
    }

    fn raw1(tag: &str, file: &str) -> String {
        format!("https://raw.githubusercontent.com/grindinggear/skilltree-export/{tag}/{file}")
    }

    fn raw2(dir: &str) -> String {
        format!("https://raw.githubusercontent.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/dev/src/TreeData/{dir}/tree.json")
    }

    fn export2(tag: &str, file: &str) -> String {
        format!("https://raw.githubusercontent.com/grindinggear/poe2-skilltree-export/{tag}/{file}")
    }

    fn setup() -> (TreeClient, Arc<Web>, tempfile::TempDir, DataCache) {
        let web = Arc::new(Web::default());
        web.serve(&TreeClient::versions_url(Game::Poe1), 200, TAGS);
        web.serve(&TreeClient::versions_url(Game::Poe2), 200, TAGS2);
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path().join("cache"));
        (TreeClient::with_transport(web.clone(), ""), web, dir, cache)
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_version_names() {
        assert_eq!(parse_tag("3.25.3d"), Some((3, 25, 3, "d")));
        assert_eq!(parse_tag("3.30.0"), Some((3, 30, 0, "")));
        assert_eq!(parse_tag("3.19.0-rc1"), None);
        assert_eq!(parse_tag("master"), None);
        assert_eq!(parse_poe2("0_5"), Some((0, 5, 0, "")));
        assert_eq!(parse_poe2("1.0.0b"), Some((1, 0, 0, "b")));
        assert_eq!(parse_poe2("legion"), None);
        // Each version has one source.
        assert_eq!((parse_poe2("0.5.5"), parse_poe2("1_0")), (None, None));
        assert_eq!(major_minor("3_25_ruthless_alternate"), Some((3, 25)));
        assert_eq!(major_minor("0.5.2"), Some((0, 5)));
        assert_eq!(major_minor("latest"), None);
        // Oldest to newest; pre-releases and junk are dropped.
        let tags = usable_versions(Game::Poe1, strings(&["3.30.0", "3.9.0", "3.25.3d", "3.19.0-rc1", "3.25.0", "3.27.0g", "3.27.0", "x", "3.10.0"]));
        assert_eq!(tags, ["3.9.0", "3.10.0", "3.25.0", "3.25.3d", "3.27.0", "3.27.0g", "3.30.0"]);
        assert_eq!(usable_versions(Game::Poe2, strings(&["1.0.1", "0_10", "legion", "1.0.0", "0_2", "0.5.5", "0_1"])), ["0_1", "0_2", "0_10", "1.0.0", "1.0.1"]);
        assert_eq!(builtin_versions(Game::Poe1).last().unwrap(), "3.30.0");
        assert_eq!(builtin_versions(Game::Poe1).len(), POE1_KNOWN_TAGS.len());
        assert_eq!(builtin_versions(Game::Poe2), POE2_KNOWN_VERSIONS);
    }

    #[test]
    fn maps_requested_versions_to_urls() {
        let tags = builtin_versions(Game::Poe1);
        let urls = |v: Option<&str>| TreeClient::tree_urls(Game::Poe1, v, &tags);
        assert_eq!(urls(None), [raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("")), [raw1("3.30.0", "data.json")]);
        // Path of Building's name maps to the newest patch tag of that version.
        assert_eq!(urls(Some("3_25")), [raw1("3.25.3d", "data.json"), raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("3.22")), [raw1("3.22.0b", "data.json"), raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("3.25.0")), [raw1("3.25.0", "data.json"), raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("3_30")), [raw1("3.30.0", "data.json")]);
        assert_eq!(
            urls(Some("3_25_ruthless_alternate")),
            [
                raw1("3.25.3d", "ruthless-alternate.json"),
                raw1("3.25.3d", "data.json"),
                raw1("3.30.0", "ruthless-alternate.json"),
                raw1("3.30.0", "data.json")
            ]
        );
        assert_eq!(urls(Some("3_30_ruthless")), [raw1("3.30.0", "ruthless.json"), raw1("3.30.0", "data.json")]);
        // Before 3.10 the tag holds data.txt, and there are no ruthless or alternate trees.
        assert_eq!(urls(Some("3_9")), [raw1("3.9.0", "data.txt"), raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("3_9_ruthless")), [raw1("3.9.0", "data.txt"), raw1("3.30.0", "ruthless.json"), raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("2_6")), [raw1("3.30.0", "data.json")]);
        // A hole in the list is not guessed; a version newer than the list is.
        assert_eq!(TreeClient::tree_urls(Game::Poe1, Some("3_26"), &strings(&["3.25.0", "3.30.0"])), [raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("3_31")), [raw1("3.31.0", "data.json"), raw1("3.30.0", "data.json")]);
        assert_eq!(urls(Some("nonsense")), [raw1("3.30.0", "data.json")]);

        let dirs = builtin_versions(Game::Poe2);
        let urls = |v: Option<&str>| TreeClient::tree_urls(Game::Poe2, v, &dirs);
        let newest = export2("1.0.0", "data.json");
        assert_eq!(urls(None), std::slice::from_ref(&newest));
        assert_eq!(urls(Some("1_0")), std::slice::from_ref(&newest));
        assert_eq!(urls(Some("1.0.0")), std::slice::from_ref(&newest));
        assert_eq!(urls(Some("0_1")), [raw2("0_1"), newest.clone()]);
        assert_eq!(urls(Some("0.5.2")), [raw2("0_5"), newest.clone()]);
        assert_eq!(urls(Some("0_6")), std::slice::from_ref(&newest));
        assert_eq!(urls(Some("1_1")), [export2("1.1.0", "data.json"), newest]);
        assert_eq!(TreeClient::tree_urls(Game::Poe2, Some("1_0"), &strings(&["1.0.0", "1.0.0b", "1.1.0"])), [export2("1.0.0b", "data.json"), export2("1.1.0", "data.json")]);
        assert_eq!(TreeClient::tree_urls(Game::Poe2, Some("0_3"), &strings(&["0_1", "0_5"])), [raw2("0_5")]);
        assert!(TreeClient::tree_urls(Game::Poe2, None, &[]).is_empty());
    }

    /// How a stored tree begins.
    fn compact_head() -> String {
        format!("{{\"v\":{},", sextant_core::tree::COMPACT_FORMAT)
    }

    #[test]
    fn fetches_once_and_caches_the_compact_form() {
        let (client, web, _dir, cache) = setup();
        web.serve(&raw1("3.25.3d", "data.json"), 200, POE1);
        let (tree, used) = client.fetch(Game::Poe1, Some("3_25"), &cache).unwrap();
        assert_eq!(used, "3.25.3d");
        assert_eq!(tree.node(31961).unwrap().name, "Resolute Technique");
        assert_eq!(web.urls(), [TreeClient::versions_url(Game::Poe1), raw1("3.25.3d", "data.json")]);

        let sent = web.requests.lock().unwrap().clone();
        for req in &sent {
            assert!(req.headers.iter().any(|(k, v)| k == "User-Agent" && v == DEFAULT_USER_AGENT));
            assert!(req.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("cookie") && !k.eq_ignore_ascii_case("authorization")));
        }

        // The cache holds the reduced form, not the download.
        let stored = cache.read("tree_poe1_3.25.3d").unwrap().body;
        assert!(stored.starts_with(&compact_head()) && stored.len() < POE1.len());
        assert_eq!(PassiveTree::from_compact_json(&stored).unwrap(), tree);
        assert_eq!(cache.read("tree_poe1_versions").unwrap().body, r#"["3.1.0","3.9.0","3.10.0","3.19.0","3.22.0","3.22.0b","3.25.0","3.25.3d","3.27.0","3.27.0g","3.30.0"]"#);

        // Second call, and any other spelling of the same version: no request at all.
        web.clear();
        *web.offline.lock().unwrap() = true;
        assert_eq!(client.fetch(Game::Poe1, Some("3_25"), &cache).unwrap(), (tree.clone(), "3.25.3d".to_string()));
        assert_eq!(client.fetch(Game::Poe1, Some("3.25.3d"), &cache).unwrap().1, "3.25.3d");
        assert!(web.urls().is_empty());
    }

    #[test]
    fn newest_tree_when_no_version_is_given() {
        let (client, web, _dir, cache) = setup();
        web.serve(&raw1("3.30.0", "data.json"), 200, POE1);
        web.serve(&raw2("0_5"), 200, POE2);
        web.serve(&export2("1.0.0", "data.json"), 200, POE2_1_0);
        web.serve(&export2("1.0.0", "assets/skills.json"), 200, ATLAS);
        web.serve(&export2("1.0.0", "assets/skills-disabled.json"), 200, ATLAS);
        assert_eq!(client.fetch(Game::Poe1, None, &cache).unwrap().1, "3.30.0");
        let (tree, used) = client.fetch(Game::Poe2, None, &cache).unwrap();
        assert_eq!((used.as_str(), tree.game()), ("1.0.0", Game::Poe2));
        assert_eq!(tree.node(52).unwrap().name, "Zealot's Oath");
        assert_eq!(client.versions(Game::Poe2, &cache), POE2_KNOWN_VERSIONS);
        assert!(cache.read("tree_poe2_1.0.0").is_some());
        // The same version asked for by Path of Building's name is the cached one, icons and all.
        web.clear();
        assert_eq!(client.fetch(Game::Poe2, Some("1_0"), &cache).unwrap(), (tree, "1.0.0".into()));
        assert!(web.urls().is_empty());
        // A build from early access stays on its own tree.
        assert_eq!(client.fetch(Game::Poe2, Some("0.5.2"), &cache).unwrap().1, "0_5");
        assert_eq!(web.urls(), [raw2("0_5")]);
        // A version list cached before 1.0 does not hide it.
        cache.write("tree_poe2_versions", r#"["0_1","0_4","0_5"]"#).unwrap();
        assert_eq!(client.versions(Game::Poe2, &cache), POE2_KNOWN_VERSIONS);
    }

    #[test]
    fn a_tree_whose_icons_are_out_of_reach_is_used_but_not_kept() {
        let (client, web, dir, cache) = setup();
        web.serve(&export2("1.0.0", "data.json"), 200, POE2_1_0);
        let (tree, _) = client.fetch(Game::Poe2, None, &cache).unwrap();
        assert!(tree.sprite_sheets().is_empty() && cache.read("tree_poe2_1.0.0").is_none());
        web.serve(&export2("1.0.0", "assets/skills.json"), 200, ATLAS);
        web.serve(&export2("1.0.0", "assets/skills-disabled.json"), 200, ATLAS);
        let (tree, _) = client.fetch(Game::Poe2, None, &cache).unwrap();
        assert!(cache.read("tree_poe2_1.0.0").is_some());
        // The sheet comes from the export and is kept under its tag: another patch has other icons.
        let sheet = &tree.sprite_sheets()[0];
        assert_eq!(sheet.url(), export2("1.0.0", "assets/skills.webp"));
        web.serve(&sheet.url(), 200, "WEBP");
        let file = client.sprite_sheet(sheet, &dir.path().join("art")).unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("poe2-1.0.0-skills-") && name.ends_with(".webp"), "{name}");
    }

    #[test]
    fn missing_versions_fall_back() {
        let (client, web, _dir, cache) = setup();
        web.serve(&raw1("3.30.0", "data.json"), 200, POE1);
        web.serve(&raw1("3.25.3d", "data.json"), 200, POE1);
        web.serve(&raw2("0_5"), 200, POE2);
        // No ruthless file in that tag: the tag's main tree.
        assert_eq!(client.fetch(Game::Poe1, Some("3_25_ruthless"), &cache).unwrap().1, "3.25.3d");
        assert_eq!(web.urls()[1..], [raw1("3.25.3d", "ruthless.json"), raw1("3.25.3d", "data.json")]);
        // A tag whose file is missing, an unreleased version: the newest.
        assert_eq!(client.fetch(Game::Poe1, Some("3_22"), &cache).unwrap().1, "3.30.0");
        assert_eq!(client.fetch(Game::Poe1, Some("3_9"), &cache).unwrap().1, "3.30.0");
        // A tree from before 3.10 is the web tree's script, read like any other.
        web.serve(&raw1("3.9.0", "data.txt"), 200, POE1_3_9);
        let (old, label) = client.fetch(Game::Poe1, Some("3_9"), &cache).unwrap();
        assert_eq!(label, "3.9.0");
        assert_eq!(old.node(1734).unwrap().name, "Unflinching");
        assert!(cache.read("tree_poe1_3.9.0").unwrap().body.starts_with(&compact_head()));
        assert_eq!(client.fetch(Game::Poe1, Some("3_31"), &cache).unwrap().1, "3.30.0");
        // PoE2: a directory that does not exist, and one that is listed but gone.
        web.serve(&export2("1.0.0", "data.json"), 200, POE2_1_0);
        assert_eq!(client.fetch(Game::Poe2, Some("0_7"), &cache).unwrap().1, "1.0.0");
        assert_eq!(client.fetch(Game::Poe2, Some("0_4"), &cache).unwrap().1, "1.0.0");
        // A variant that exists is kept in the label and cached separately.
        web.serve(&raw1("3.30.0", "ruthless.json"), 200, POE1);
        assert_eq!(client.fetch(Game::Poe1, Some("3_30_ruthless"), &cache).unwrap().1, "3.30.0-ruthless");
        assert!(cache.read("tree_poe1_3.30.0-ruthless").is_some());
        // Nothing anywhere: the 404 comes back.
        let (client, _web, _dir, cache) = setup();
        assert!(matches!(client.fetch(Game::Poe1, None, &cache), Err(NetError::Http { status: 404, .. })));
    }

    #[test]
    fn version_list_failures_use_the_built_in_list() {
        let (client, web, _dir, cache) = setup();
        web.serve(&TreeClient::versions_url(Game::Poe1), 403, r#"{"message":"API rate limit exceeded"}"#);
        web.serve(&TreeClient::versions_url(Game::Poe2), 200, "<html>");
        web.serve(&raw1("3.25.3d", "data.json"), 200, POE1);
        web.serve(&raw2("0_2"), 200, POE2);
        assert_eq!(client.versions(Game::Poe1, &cache), builtin_versions(Game::Poe1));
        assert_eq!(client.fetch(Game::Poe1, Some("3_25"), &cache).unwrap().1, "3.25.3d");
        assert_eq!(client.fetch(Game::Poe2, Some("0_2"), &cache).unwrap().1, "0_2");
        assert!(cache.read("tree_poe1_versions").is_none() && cache.read("tree_poe2_versions").is_none());
    }

    #[test]
    fn offline_serves_what_is_cached() {
        let (client, web, _dir, cache) = setup();
        web.serve(&raw1("3.30.0", "data.json"), 200, POE1);
        *web.offline.lock().unwrap() = true;
        assert!(client.fetch(Game::Poe1, Some("3_25"), &cache).unwrap_err().is_offline());
        // One attempt for the requested version, none for the fallback once the network is known to be down.
        assert_eq!(web.urls(), [TreeClient::versions_url(Game::Poe1), raw1("3.25.3d", "data.json")]);

        *web.offline.lock().unwrap() = false;
        client.fetch(Game::Poe1, None, &cache).unwrap();
        *web.offline.lock().unwrap() = true;
        // The requested version is unreachable, the newest one is on disk.
        assert_eq!(client.fetch(Game::Poe1, Some("3_25"), &cache).unwrap().1, "3.30.0");
    }

    #[test]
    fn expired_poe2_tree_is_refreshed_or_served_stale() {
        let (client, web, _dir, cache) = setup();
        let old = PassiveTree::from_json(Game::Poe2, POE2).unwrap();
        let expired = cache.clone().with_max_age(Duration::ZERO);
        cache.write("tree_poe2_0_5", &old.to_compact_json()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        // Reached through `load` so the test controls the maximum age.
        let candidate = poe2_candidate("0_5");
        *web.offline.lock().unwrap() = true;
        assert_eq!(client.load(Game::Poe2, &candidate, &expired, true).unwrap(), old);
        assert_eq!(web.urls(), [raw2("0_5")]);
        *web.offline.lock().unwrap() = false;
        web.serve(&raw2("0_5"), 200, &POE2.replace("Zealot's Oath", "Renamed Keystone"));
        assert_eq!(client.load(Game::Poe2, &candidate, &expired, true).unwrap().node(52).unwrap().name, "Renamed Keystone");
        assert!(cache.read("tree_poe2_0_5").unwrap().body.contains("Renamed Keystone"));
        // PoE1 trees never expire, whatever the cache's own maximum age.
        web.serve(&raw1("3.30.0", "data.json"), 200, POE1);
        client.fetch(Game::Poe1, None, &expired).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        web.clear();
        client.fetch(Game::Poe1, None, &expired).unwrap();
        assert!(!web.urls().contains(&raw1("3.30.0", "data.json")));
    }

    /// Real downloads (about 9 MB): `cargo test -p sextant-net live_trees -- --ignored --nocapture`.
    #[test]
    #[ignore = "uses the network"]
    fn live_trees() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let client = TreeClient::new(&ClientConfig::default()).unwrap();
        for (game, version) in [(Game::Poe1, Some("3_25")), (Game::Poe2, Some("0_5")), (Game::Poe2, None)] {
            let (tree, used) = client.fetch(game, version, &cache).unwrap();
            let stored = cache.read(&format!("tree_{}_{used}", game.short())).unwrap().body.len();
            println!("{game:?} {version:?} -> {used}: {} nodes, {stored} bytes cached; versions {:?}", tree.nodes().len(), client.versions(game, &cache));
            assert!(tree.nodes().len() > 2000);
            assert_eq!(client.fetch(game, version, &cache).unwrap().1, used);
        }
    }

    #[test]
    fn bad_downloads_and_bad_cache_entries() {
        let (client, web, _dir, cache) = setup();
        // Not a tree: reported, nothing stored.
        web.serve(&raw1("3.30.0", "data.json"), 200, "<html>captive portal</html>");
        assert!(matches!(client.fetch(Game::Poe1, None, &cache), Err(NetError::Decode(_))));
        assert!(cache.read("tree_poe1_3.30.0").is_none());
        // Over the size cap.
        web.serve(&raw1("3.30.0", "data.json"), 200, POE1);
        let small = client.clone().with_max_bytes(1000);
        assert!(matches!(small.fetch(Game::Poe1, None, &cache), Err(NetError::Decode(_))));
        assert!(cache.read("tree_poe1_3.30.0").is_none());
        // Rate limited by GitHub.
        web.serve(&raw1("3.30.0", "data.json"), 429, "");
        assert!(client.fetch(Game::Poe1, None, &cache).unwrap_err().retry_after().is_some());
        // A damaged or foreign cache entry is replaced by a fresh download.
        web.serve(&raw1("3.30.0", "data.json"), 200, POE1);
        cache.write("tree_poe1_3.30.0", "{\"v\":0}").unwrap();
        assert_eq!(client.fetch(Game::Poe1, None, &cache).unwrap().1, "3.30.0");
        assert!(cache.read("tree_poe1_3.30.0").unwrap().body.starts_with(&compact_head()));
        // A PoE2 tree stored under a PoE1 key is not served as PoE1.
        cache.write("tree_poe1_3.30.0", &PassiveTree::from_json(Game::Poe2, POE2).unwrap().to_compact_json()).unwrap();
        assert_eq!(client.fetch(Game::Poe1, None, &cache).unwrap().0.game(), Game::Poe1);
    }

    const POE1_3_9: &str = include_str!("../../../testdata/tree/poe1_3.9.0_sample.txt");

    #[test]
    fn art_is_fetched_once_from_where_the_tree_names_it() {
        let (client, web, dir, _cache) = setup();
        let tree = PassiveTree::from_json(Game::Poe1, include_str!("../../../testdata/tree/poe1_3.13.0_clusters_trimmed.json")).unwrap();
        let sheet = tree.sprite_sheets().iter().find(|s| s.category == "notableActive").unwrap();
        let url = sheet.url();
        assert!(url.starts_with("https://web.poecdn.com/image/passive-skill/"), "{url}");
        web.serve(&url, 200, "JPEGDATA");
        let art = dir.path().join("art");
        let file = client.sprite_sheet(sheet, &art).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"JPEGDATA");
        assert!(file.file_name().unwrap().to_str().unwrap().starts_with(&sheet.zoom));
        // The second time nothing is downloaded.
        web.clear();
        assert_eq!(client.sprite_sheet(sheet, &art).unwrap(), file);
        assert!(web.urls().is_empty());
        // A later tree's sheet of the same name at a new address is a new file.
        let mut newer = sheet.clone();
        newer.file = format!("{}?other", newer.file.split('?').next().unwrap());
        assert_ne!(newer.url(), url);
        web.serve(&newer.url(), 200, "NEWJPEG");
        let again = client.sprite_sheet(&newer, &art).unwrap();
        assert_ne!(again, file);
        assert_eq!(fs::read(&again).unwrap(), b"NEWJPEG");
        // Nothing but the CDN the tree names is contacted, and an error page is not kept.
        let mut elsewhere = sheet.clone();
        elsewhere.file = "https://example.invalid/skills.jpg".into();
        assert!(matches!(client.sprite_sheet(&elsewhere, &art), Err(NetError::InvalidInput(_))));
        let mut missing = sheet.clone();
        missing.zoom = "9".into();
        web.serve(&url, 200, "<html>blocked</html>");
        assert!(matches!(client.sprite_sheet(&missing, &art), Err(NetError::Decode(_))));

        let p2 = PassiveTree::from_json(Game::Poe2, include_str!("../../../testdata/tree/poe2_pob_0_5_titan_trimmed.json")).unwrap();
        let texture = &p2.texture_arrays()[0];
        let texture_url = format!("{TREE_RAW_ORIGIN}/PathOfBuildingCommunity/PathOfBuilding-PoE2/dev/src/TreeData/0_5/{}", texture.file);
        web.serve(&texture_url, 200, "ZSTD");
        let file = client.texture_array("0_5", texture, &art).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"ZSTD");
        assert!(matches!(client.texture_array("../x", texture, &art), Err(NetError::InvalidInput(_))));
    }
}
