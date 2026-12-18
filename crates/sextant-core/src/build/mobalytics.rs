//! Mobalytics build guides: `mobalytics.gg/poe/builds/<slug>`, `mobalytics.gg/poe-2/builds/<slug>`
//! and the same under `…/profile/<author>/builds/<slug>`.
//!
//! The pages sit behind a bot check that only a browser passes, but the GraphQL API they are
//! built from answers plain requests (`https://mobalytics.gg/api/<poe|poe-2>/v1/graphql/query`).
//! A guide takes at most two requests:
//!
//! 1. [`document_request`] asks for the guide: title, author, class tags, the Path of Building
//!    code the author attached (`pobCode`: a code, or a link to pobb.in and the like) and the
//!    ids and titles of its variants, the stages the page offers (`Leveling`, `Endgame`, …).
//! 2. When the guide has a code, the build is read from it ([`MobalyticsDocument::pob`]); a link
//!    there costs one download from that site. A Path of Exile 2 guide without a usable code is
//!    read from the Build Planner files the page's "Download build file" button makes, one per
//!    variant, all asked for in one request ([`MobalyticsDocument::stages_request`],
//!    [`MobalyticsDocument::read_stages`]). Path of Exile guides have no such files.
//!
//! The API is undocumented and has no introspection. The queries below were worked out against
//! it in December 2026; they are what breaks first when Mobalytics changes it, and then the
//! answer is a GraphQL validation error, reported as such.

use serde_json::{Map, Value, json};

use super::{
    Build, BuildError, BuildExtras, BuildInput, BuildSource, ItemSet, RemoteFormat, SkillSet, TreeSpec, classify, json_text,
    parse_build_file, title_level_ranges,
};
use crate::game::Game;

/// Most variants read from one guide; guides seldom have more than ten.
pub const MAX_STAGES: usize = 24;

/// The host of every Mobalytics link.
pub const HOST: &str = "mobalytics.gg";

/// The fields asked for about a guide. `content` is the page's widgets; only the variant
/// switcher (`NgfDocumentCmWidgetContentVariantsV1`) is of interest, for the variants' titles.
const DOCUMENT_FIELDS: &str = "error errorMessage data { id author { name } tags { data { groupSlug name } } \
     data { name pobCode buildVariants { values { id } } } \
     content { ... on NgfDocumentCmWidgetContentVariantsV1 { data { childrenVariants { id title } } } } }";

/// How Mobalytics names a game: in its paths, its GraphQL types and the query's root field.
fn names(game: Game) -> (&'static str, &'static str, &'static str) {
    match game {
        Game::Poe1 => ("poe", "Poe", "poe"),
        Game::Poe2 => ("poe-2", "Poe2", "poe2"),
    }
}

/// Which guide a page link names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Lookup {
    /// `/builds/<slug>`: guides published on the site's build list.
    Slug(String),
    /// `/profile/<author>/builds/<slug>`: a guide on its author's profile.
    Profile { author: String, slug: String },
}

/// The page and API links of a Mobalytics guide, from the path segments after the host (an
/// optional locale such as `de_de` first). `None` when the path is not a build guide.
pub(super) fn links(segs: &[&str]) -> Option<(String, String)> {
    let segs = match segs.first() {
        Some(first) if first.len() == 5 && first.as_bytes()[2] == b'_' => &segs[1..],
        _ => segs,
    };
    let (section, rest) = segs.split_first()?;
    if !matches!(*section, "poe" | "poe-2") {
        return None;
    }
    let page = match rest {
        ["builds", slug] => format!("https://{HOST}/{section}/builds/{slug}"),
        ["profile", author, "builds", slug] => format!("https://{HOST}/{section}/profile/{author}/builds/{slug}"),
        _ => return None,
    };
    Some((format!("https://{HOST}/api/{section}/v1/graphql/query"), page))
}

/// The game and guide of a page link made by [`links`].
fn locate(page_url: &str) -> Option<(Game, Lookup)> {
    let path = page_url.strip_prefix("https://")?.strip_prefix(HOST)?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let game = match *segs.first()? {
        "poe" => Game::Poe1,
        "poe-2" => Game::Poe2,
        _ => return None,
    };
    match segs[1..] {
        ["builds", slug] => Some((game, Lookup::Slug(slug.to_string()))),
        ["profile", author, "builds", slug] => Some((game, Lookup::Profile { author: author.to_string(), slug: slug.to_string() })),
        _ => None,
    }
}

/// The body of the first request: a GraphQL query for the guide behind `remote`, to be sent as
/// JSON by `POST` to [`RemoteBuild::fetch_url`](super::RemoteBuild::fetch_url).
pub fn document_request(remote: &super::RemoteBuild) -> Result<String, BuildError> {
    let (game, lookup) = locate(&remote.page_url)
        .filter(|_| remote.format == RemoteFormat::Mobalytics)
        .ok_or_else(|| BuildError::Unsupported("this is not a Mobalytics build guide link".into()))?;
    let (_, prefix, root) = names(game);
    let (field, input_type, input) = match lookup {
        Lookup::Slug(slug) => ("userGeneratedDocumentBySlug", format!("{prefix}UserGeneratedDocumentInputBySlug"), json!({ "slug": slug, "type": "builds" })),
        Lookup::Profile { author, slug } => (
            "userGeneratedDocumentBySlugifiedName",
            "NgfUserGeneratedDocumentInputBySlugifiedName".to_string(),
            json!({ "authorProfileName": author, "slugifiedName": slug }),
        ),
    };
    let query = format!("query SextantBuild($input: {input_type}!) {{ {root} {{ documents {{ document: {field}(input: $input) {{ {DOCUMENT_FIELDS} }} }} }} }}");
    Ok(json!({ "operationName": "SextantBuild", "query": query, "variables": { "input": input } }).to_string())
}

/// What Mobalytics says about a guide (the answer to [`document_request`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobalyticsDocument {
    /// The game of the guide, from its link.
    pub game: Game,
    /// The page a person would open.
    pub page_url: String,
    /// Mobalytics' id of the guide, which the second request needs.
    pub id: String,
    /// The guide's title.
    pub name: String,
    /// Author's display name.
    pub author: Option<String>,
    /// Class and ascendancy from the guide's tags (`Ranger`, `Deadeye`).
    pub class: Option<String>,
    pub ascendancy: Option<String>,
    /// The patch tag (`0.3 TTE`, `3.30 CoU`).
    pub patch: Option<String>,
    /// What the author put in the Path of Building field: a code or a link, as written.
    pub pob_code: Option<String>,
    /// The variants in page order: `(id, title)`. The title is empty when the page has none.
    pub stages: Vec<(String, String)>,
}

/// The answer to a GraphQL request, or why it is not one: Mobalytics answers a query it no longer
/// understands with `errors` (and HTTP 400), and an unknown guide with `error: NOT_FOUND`.
fn answer<'a>(value: &'a Value, root: &str) -> Result<&'a Map<String, Value>, BuildError> {
    if let Some(first) = value.get("errors").and_then(Value::as_array).and_then(|e| e.first()) {
        let message = first.get("message").and_then(Value::as_str).unwrap_or("no reason given");
        return Err(BuildError::Page(format!(
            "Mobalytics did not accept Sextant's question ({message}); its site has probably changed, so Mobalytics links need a newer Sextant"
        )));
    }
    let node = value.pointer(&format!("/data/{root}/documents/document")).and_then(Value::as_object).ok_or_else(|| {
        BuildError::Page("Mobalytics answered without the guide; its site has probably changed".into())
    })?;
    match node.get("error").and_then(Value::as_str) {
        Some("NOT_FOUND") => Err(BuildError::Page(format!("no build was found at this {HOST} link (it may be mistyped, private or deleted)"))),
        Some(other) => {
            let detail = node.get("errorMessage").and_then(Value::as_str).filter(|m| !m.is_empty());
            Err(BuildError::Page(format!("Mobalytics could not serve the guide ({})", detail.unwrap_or(other))))
        }
        None => node.get("data").and_then(Value::as_object).ok_or_else(|| BuildError::Page("Mobalytics answered without the guide".into())),
    }
}

/// Reads the answer to [`document_request`].
pub fn parse_document(remote: &super::RemoteBuild, body: &str) -> Result<MobalyticsDocument, BuildError> {
    let (game, _) = locate(&remote.page_url).ok_or_else(|| BuildError::Unsupported("this is not a Mobalytics build guide link".into()))?;
    let value: Value = serde_json::from_str(body.trim()).map_err(|_| BuildError::Page("Mobalytics did not answer with JSON".into()))?;
    let doc = answer(&value, names(game).2)?;
    let id = json_text(doc, "id").ok_or_else(|| BuildError::Page("the guide has no id".into()))?;
    let empty = Map::new();
    let data = doc.get("data").and_then(Value::as_object).unwrap_or(&empty);
    let tag = |group: &str| {
        doc.get("tags")
            .and_then(|t| t.get("data"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .find(|t| t.get("groupSlug").and_then(Value::as_str) == Some(group))
            .and_then(|t| json_text(t, "name"))
    };
    let (class, ascendancy, patch) = (tag("class"), tag("ascendancy"), tag("patch"));
    // Titles live in the page's variant switcher, keyed by the variant's id.
    let titles: Vec<(String, String)> = doc
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|w| w.pointer("/data/childrenVariants")?.as_array())
        .flatten()
        .filter_map(|v| Some((json_text(v.as_object()?, "id")?, json_text(v.as_object()?, "title").unwrap_or_default())))
        .collect();
    let stages = data
        .get("buildVariants")
        .and_then(|v| v.get("values"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| json_text(v.as_object()?, "id"))
        .map(|id| {
            let title = titles.iter().find(|(t, _)| *t == id).map(|(_, title)| title.clone()).unwrap_or_default();
            (id, title)
        })
        .collect();
    Ok(MobalyticsDocument {
        game,
        page_url: remote.page_url.clone(),
        id,
        name: json_text(data, "name").unwrap_or_default(),
        author: doc.get("author").and_then(Value::as_object).and_then(|a| json_text(a, "name")),
        class,
        ascendancy,
        patch,
        pob_code: json_text(data, "pobCode"),
        stages,
    })
}

impl MobalyticsDocument {
    /// The Path of Building build the author attached, when it is something Sextant reads: a
    /// code, an XML document or a link to a site that serves codes (pobb.in, poe.ninja, …).
    pub fn pob(&self) -> Option<BuildInput> {
        match classify(self.pob_code.as_deref()?) {
            Ok(input @ (BuildInput::PobCode(_) | BuildInput::PobXml(_))) => Some(input),
            Ok(BuildInput::Remote(r)) if r.format == RemoteFormat::PobCode => Some(BuildInput::Remote(r)),
            _ => None,
        }
    }

    /// `build`, read from the attached Path of Building code, with what the page says laid over
    /// it: the guide's title, its author, its patch and the page as its link.
    pub fn with_pob(&self, mut build: Build) -> Build {
        if !self.name.is_empty() {
            build.name.clone_from(&self.name);
        }
        build.author = self.author.clone().or(build.author);
        build.link = Some(self.page_url.clone());
        self.lay_over(&mut build);
        build
    }

    fn lay_over(&self, build: &mut Build) {
        if build.class.is_empty()
            && let Some(class) = &self.class
        {
            build.class.clone_from(class);
        }
        if build.ascendancy.is_none() {
            build.ascendancy.clone_from(&self.ascendancy);
        }
        if let Some(patch) = &self.patch {
            super::set_summary(&mut build.summary, "Patch", patch.clone());
        }
    }

    /// The body of the second request for a Path of Exile 2 guide: the Build Planner file of
    /// every variant (at most [`MAX_STAGES`]), in one query. `None` for Path of Exile guides and
    /// guides without variants.
    pub fn stages_request(&self) -> Option<String> {
        if self.game != Game::Poe2 || self.stages.is_empty() {
            return None;
        }
        let stages = &self.stages[..self.stages.len().min(MAX_STAGES)];
        let params: Vec<String> = (0..stages.len()).map(|i| format!(", $v{i}: String!")).collect();
        let fields: Vec<String> = (0..stages.len()).map(|i| format!("s{i}: exportToGame(variantId: $v{i})")).collect();
        let query = format!(
            "query SextantStages($input: Poe2UserGeneratedDocumentInputById!{}) {{ poe2 {{ documents {{ document: userGeneratedDocumentById(input: $input) {{ error errorMessage data {{ {} }} }} }} }} }}",
            params.concat(),
            fields.join(" ")
        );
        let mut variables = Map::new();
        variables.insert("input".into(), json!({ "id": self.id }));
        for (i, (id, _)) in stages.iter().enumerate() {
            variables.insert(format!("v{i}"), json!(id));
        }
        Some(json!({ "operationName": "SextantStages", "query": query, "variables": variables }).to_string())
    }

    /// Reads the answer to [`MobalyticsDocument::stages_request`]: one stage per variant that
    /// has a Build Planner file (see [`parse_mobalytics_stages`] for what a stage holds).
    pub fn read_stages(&self, body: &str) -> Result<Build, BuildError> {
        let value: Value = serde_json::from_str(body.trim()).map_err(|_| BuildError::Page("Mobalytics did not answer with JSON".into()))?;
        let data = answer(&value, names(Game::Poe2).2)?;
        let mut stages = Vec::new();
        for (i, (_, title)) in self.stages.iter().take(MAX_STAGES).enumerate() {
            let Some(text) = data.get(&format!("s{i}")).and_then(Value::as_str) else { continue };
            let Ok(file) = serde_json::from_str::<Value>(text) else { continue };
            let title = if title.is_empty() { stage_title(&file, i) } else { title.clone() };
            stages.push(json!({ "title": title, "build": file }));
        }
        if stages.is_empty() {
            return Err(BuildError::Page(format!("the guide at {} has neither a Path of Building code nor a build file", self.page_url)));
        }
        let raw = json!({ "stages": stages }).to_string();
        let mut build = parse_mobalytics_stages(&raw)?;
        if !self.name.is_empty() {
            build.name.clone_from(&self.name);
        }
        build.author.clone_from(&self.author);
        build.link = Some(self.page_url.clone());
        self.lay_over(&mut build);
        Ok(build)
    }

    /// Why the guide gave no build when it has no code and no stages to read.
    pub fn nothing_to_read(&self) -> BuildError {
        BuildError::Page(match (self.game, &self.pob_code) {
            (_, Some(code)) => format!("the guide's Path of Building field holds something Sextant cannot read ({})", code.chars().take(60).collect::<String>()),
            (Game::Poe1, None) => "the guide has no Path of Building code, and Mobalytics makes build files for Path of Exile 2 only".to_string(),
            (Game::Poe2, None) => "the guide has neither a Path of Building code nor a build file".to_string(),
        })
    }
}

/// A variant's title from its Build Planner file, whose name Mobalytics writes as
/// `<variant> - <guide>`; `Stage <n>` when it does not.
fn stage_title(file: &Value, index: usize) -> String {
    file.get("name")
        .and_then(Value::as_str)
        .and_then(|n| n.split_once(" - "))
        .map(|(t, _)| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| format!("Stage {}", index + 1))
}

/// A build from the stages of a Mobalytics guide, as [`MobalyticsDocument::read_stages`] keeps
/// them in [`BuildExtras::raw`]: `{"stages": [{"title": …, "build": <Build Planner file>}, …]}`.
///
/// Each stage is a whole build of its own, not a step of one passive list as in a single
/// `.build` file, so each becomes one tree, one item set and one skill set titled like the
/// variant, the first of them active (the variant the page opens on). A title that names levels
/// gives all three a level range (see [`title_level_ranges`]). Passives keep the Build Planner's
/// ids, their order and their weapon set ([`TreeSpec::planner_weapon_sets`]). Name, author and
/// link are not part of it: the caller lays the page's over it.
pub fn parse_mobalytics_stages(raw: &str) -> Result<Build, BuildError> {
    let value: Value = serde_json::from_str(raw).map_err(|e| BuildError::Json(format!("the Mobalytics stages are not valid JSON ({e})")))?;
    let stages = value.get("stages").and_then(Value::as_array).ok_or_else(|| BuildError::Json("no Mobalytics stages".into()))?;
    let titles: Vec<String> = stages.iter().enumerate().map(|(i, s)| s.get("title").and_then(Value::as_str).map_or_else(|| format!("Stage {}", i + 1), str::to_string)).collect();
    let ranges = title_level_ranges(&titles.iter().map(String::as_str).collect::<Vec<_>>(), Game::Poe2);
    let mut build = Build {
        game: Game::Poe2,
        name: String::new(),
        author: None,
        link: None,
        class: String::new(),
        ascendancy: None,
        level: None,
        source: BuildSource::Mobalytics,
        notes: String::new(),
        skill_groups: Vec::new(),
        item_sets: Vec::new(),
        trees: Vec::new(),
        summary: Vec::new(),
        extras: BuildExtras { raw: Some(raw.to_string()), ..BuildExtras::default() },
    };
    for (i, stage) in stages.iter().enumerate() {
        let Some(file) = stage.get("build") else { continue };
        let stage_build = match parse_build_file(&file.to_string()) {
            Ok(b) => b,
            Err(e) => {
                build.extras.other.push((format!("stages[{i}]"), format!("not read: {e}")));
                continue;
            }
        };
        let (title, range) = (titles[i].clone(), ranges[i]);
        let active = build.trees.is_empty();
        if build.class.is_empty() {
            build.class.clone_from(&stage_build.class);
            build.ascendancy.clone_from(&stage_build.ascendancy);
        }
        if build.name.is_empty() {
            build.name.clone_from(&stage_build.name);
        }

        // The file's trees are its passives split by weapon set; put them back in file order.
        let mut entries: Vec<(usize, &String, Option<u32>)> = Vec::new();
        let mut notes: Vec<&str> = Vec::new();
        for t in &stage_build.trees {
            entries.extend(t.nodes.iter().enumerate().map(|(k, n)| (t.positions.get(k).copied().unwrap_or(usize::MAX), n, t.weapon_set)));
            notes.extend(t.notes.lines());
        }
        entries.sort_by_key(|(position, _, _)| *position);
        let nodes: Vec<String> = entries.iter().map(|(_, n, _)| (*n).clone()).collect();
        build.trees.push(TreeSpec {
            title: title.clone(),
            active,
            node_count: nodes.len(),
            positions: (0..nodes.len()).collect(),
            planner_weapon_sets: entries.iter().filter_map(|(_, n, set)| Some(((*n).clone(), (*set)?))).collect(),
            nodes,
            notes: notes.join("\n"),
            level_range: range,
            ..TreeSpec::default()
        });

        let slots = stage_build.item_sets.into_iter().next().map(|s| s.slots).unwrap_or_default();
        build.item_sets.push(ItemSet { title: title.clone(), active, slots, level_range: range, ..ItemSet::default() });

        let first = build.skill_groups.len();
        build.skill_groups.extend(stage_build.skill_groups.into_iter().map(|mut g| {
            g.set = Some(title.clone());
            g.active = active;
            g
        }));
        build.extras.skill_sets.push(SkillSet { id: None, title, active, level_range: range, groups: (first..build.skill_groups.len()).collect() });
        build.extras.other.extend(stage_build.extras.other.into_iter().map(|(k, v)| (format!("stages[{i}].{k}"), v)));
    }
    if build.trees.is_empty() {
        return Err(BuildError::Json("none of the Mobalytics stages could be read".into()));
    }
    Ok(build)
}

/// The Build Planner file of the active stage of a build read by [`parse_mobalytics_stages`],
/// for writing it back to the game unchanged.
pub(super) fn active_stage_file(build: &Build) -> Option<String> {
    let value: Value = serde_json::from_str(build.extras.raw.as_deref()?).ok()?;
    let stages = value.get("stages")?.as_array()?;
    let title = &build.trees.iter().find(|t| t.active).or(build.trees.first())?.title;
    let stage = stages.iter().find(|s| s.get("title").and_then(Value::as_str) == Some(title.as_str())).or(stages.first())?;
    Some(stage.get("build")?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::{RemoteBuild, parse_remote};

    const DOCUMENT: &str = include_str!("../../../../testdata/builds/mobalytics_poe2_document.json");
    const STAGES: &str = include_str!("../../../../testdata/builds/mobalytics_poe2_stages.json");
    const LINKED: &str = include_str!("../../../../testdata/builds/mobalytics_poe2_pobb_link.json");
    const POE1: &str = include_str!("../../../../testdata/builds/mobalytics_poe1_document.json");

    fn remote(link: &str) -> RemoteBuild {
        match classify(link).unwrap() {
            BuildInput::Remote(r) => r,
            other => panic!("{link}: {other:?}"),
        }
    }

    #[test]
    fn links_are_classified() {
        for (link, api, page) in [
            ("https://mobalytics.gg/poe-2/builds/twister-gemling-legionnaire", "https://mobalytics.gg/api/poe-2/v1/graphql/query", "https://mobalytics.gg/poe-2/builds/twister-gemling-legionnaire"),
            ("mobalytics.gg/poe/builds/fubgun-winter-orb-elementalist?ref=x#gear", "https://mobalytics.gg/api/poe/v1/graphql/query", "https://mobalytics.gg/poe/builds/fubgun-winter-orb-elementalist"),
            ("https://www.mobalytics.gg/de_de/poe-2/profile/perra/builds/0-3-crit-la/", "https://mobalytics.gg/api/poe-2/v1/graphql/query", "https://mobalytics.gg/poe-2/profile/perra/builds/0-3-crit-la"),
        ] {
            let r = remote(link);
            assert_eq!((r.host.as_str(), r.fetch_url.as_str(), r.page_url.as_str(), r.format), (HOST, api, page, RemoteFormat::Mobalytics), "{link}");
        }
        for link in ["https://mobalytics.gg/poe-2/builds", "https://mobalytics.gg/poe-2/guides/x", "https://mobalytics.gg/diablo-4/builds/x", "https://mobalytics.gg/poe-2/profile/x/builds"] {
            assert!(matches!(classify(link), Err(BuildError::Unsupported(m)) if m.contains("mobalytics.gg")), "{link}");
        }
    }

    #[test]
    fn requests_name_the_guide_and_its_game() {
        let body: Value = serde_json::from_str(&document_request(&remote("https://mobalytics.gg/poe-2/builds/twister")).unwrap()).unwrap();
        assert_eq!(body["variables"]["input"], json!({ "slug": "twister", "type": "builds" }));
        let query = body["query"].as_str().unwrap();
        assert!(query.contains("$input: Poe2UserGeneratedDocumentInputBySlug!") && query.contains("poe2 { documents { document: userGeneratedDocumentBySlug"), "{query}");

        let body: Value = serde_json::from_str(&document_request(&remote("https://mobalytics.gg/poe/profile/someone/builds/a-b")).unwrap()).unwrap();
        assert_eq!(body["variables"]["input"], json!({ "authorProfileName": "someone", "slugifiedName": "a-b" }));
        let query = body["query"].as_str().unwrap();
        assert!(query.contains("NgfUserGeneratedDocumentInputBySlugifiedName!") && query.starts_with("query SextantBuild") && query.contains("{ poe { documents { document: userGeneratedDocumentBySlugifiedName"), "{query}");
    }

    #[test]
    fn a_guide_without_a_code_is_read_from_its_stages() {
        let r = remote("https://mobalytics.gg/poe-2/profile/perra/builds/0-3-eravin-s-crit-lightning-arrow-deadeye");
        let doc = parse_document(&r, DOCUMENT).unwrap();
        assert_eq!(doc.name, "0.3 Eravin's Crit Lightning Arrow Deadeye");
        assert_eq!((doc.author.as_deref(), doc.class.as_deref(), doc.ascendancy.as_deref(), doc.patch.as_deref()), (Some("Perra"), Some("Ranger"), Some("Deadeye"), Some("0.3 TTE")));
        assert_eq!(doc.pob_code, None);
        assert_eq!(doc.pob(), None);
        assert_eq!(doc.stages.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>(), ["Leveling", "Endgame", "Late Endgame", "Live Gear"]);

        let request: Value = serde_json::from_str(&doc.stages_request().unwrap()).unwrap();
        assert_eq!(request["variables"]["input"]["id"], "fa7a43e2-b34a-4e5c-923f-6c947d3cae81");
        assert_eq!(request["variables"]["v3"], "450f9155-546e-4cd8-b15a-676d3b739d4b");
        assert!(request["query"].as_str().unwrap().contains("s3: exportToGame(variantId: $v3)"));

        let b = doc.read_stages(STAGES).unwrap();
        assert_eq!((b.game, b.source, b.name.as_str(), b.author.as_deref()), (Game::Poe2, BuildSource::Mobalytics, "0.3 Eravin's Crit Lightning Arrow Deadeye", Some("Perra")));
        assert_eq!(b.link.as_deref(), Some(r.page_url.as_str()));
        assert_eq!((b.class.as_str(), b.ascendancy.as_deref()), ("Ranger", Some("Ranger1")));
        assert_eq!(b.summary, [("Patch".to_string(), "0.3 TTE".to_string())]);
        assert_eq!(b.trees.iter().map(|t| (t.title.as_str(), t.active)).collect::<Vec<_>>(), [("Leveling", true), ("Endgame", false), ("Late Endgame", false), ("Live Gear", false)]);
        assert_eq!(b.item_sets.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Leveling", "Endgame", "Late Endgame", "Live Gear"]);
        assert_eq!(b.extras.skill_sets.iter().map(|s| (s.title.as_str(), s.groups.len())).collect::<Vec<_>>(), [("Leveling", 8), ("Endgame", 7), ("Late Endgame", 9), ("Live Gear", 8)]);
        // The first stage lists 113 passives, 15 of them bound to a weapon set, in file order.
        let leveling = &b.trees[0];
        assert_eq!((leveling.nodes.len(), leveling.planner_weapon_sets.len()), (113, 15));
        assert_eq!(leveling.positions, (0..113).collect::<Vec<_>>());
        let file: Value = serde_json::from_str(serde_json::from_str::<Value>(STAGES).unwrap()["data"]["poe2"]["documents"]["document"]["data"]["s0"].as_str().unwrap()).unwrap();
        let first = &file["passives"][0];
        assert_eq!(leveling.nodes[0], first.as_str().or(first["id"].as_str()).unwrap());
        // Items are the planner's hints: the base and the modifiers to look for.
        let (slot, bow) = &b.item_sets[0].slots[0];
        assert_eq!(slot, "Weapon1");
        assert!(bow.note.as_deref().unwrap().starts_with("Dualstring Bow\n1. Adds 1 to 36 Lightning Damage"), "{:?}", bow.note);
        assert_eq!(bow.level_range, Some((28, 100)));
        let skill = &b.skill_groups[0];
        assert_eq!((skill.set.as_deref(), skill.active, skill.gems[0].name.as_str()), (Some("Leveling"), true, "Lightning Arrow"));
        assert!(skill.gems[1..].iter().all(|g| g.support));
        assert!(b.skill_groups.iter().filter(|g| g.set.as_deref() == Some("Live Gear")).all(|g| !g.active));

        // Read again from what it keeps: the same build, less what the page said.
        let again = parse_mobalytics_stages(b.extras.raw.as_deref().unwrap()).unwrap();
        assert_eq!((again.trees.clone(), again.item_sets.clone(), again.skill_groups.clone()), (b.trees.clone(), b.item_sets.clone(), b.skill_groups.clone()));
        let kept = b.read_again().unwrap();
        assert_eq!(kept, b);

        // The game gets the active stage's own file back.
        let file = active_stage_file(&b).unwrap();
        assert!(file.contains("\"name\":\"Leveling - 0.3 Eravin's Crit Lightning A\""), "{}", &file[..200]);
        assert_eq!(b.pob_code(), None);
    }

    #[test]
    fn titles_naming_levels_give_stages_their_levels() {
        let file = |name: &str| json!({ "name": name, "ascendancy": "Warrior1", "passives": ["strength89"], "skills": [], "inventory_slots": [] });
        let raw = json!({ "stages": [{ "title": "Act 1 (Lv1-12)", "build": file("a") }, { "title": "Levels 13 to 40", "build": file("b") }, { "title": "Maps", "build": file("c") }] }).to_string();
        let b = parse_mobalytics_stages(&raw).unwrap();
        assert_eq!(b.trees.iter().map(|t| t.level_range).collect::<Vec<_>>(), [Some((1, 12)), Some((13, 40)), Some((65, 100))]);
        assert_eq!(b.extras.skill_sets.iter().map(|s| s.level_range).collect::<Vec<_>>(), [Some((1, 12)), Some((13, 40)), Some((65, 100))]);
        assert_eq!(b.class, "Warrior");
        // A stage that is not a build file is noted and left out.
        let raw = json!({ "stages": [{ "title": "Broken", "build": { "x": 1 } }, { "title": "Fine", "build": file("f") }] }).to_string();
        let b = parse_mobalytics_stages(&raw).unwrap();
        assert_eq!(b.trees.iter().map(|t| (t.title.as_str(), t.active)).collect::<Vec<_>>(), [("Fine", true)]);
        assert!(b.extras.other.iter().any(|(k, v)| k == "stages[0]" && v.starts_with("not read")));
    }

    /// Each stage is drawn on its own, with the weapon sets its file gives, and written back to
    /// the game as that file.
    #[test]
    fn stages_are_whole_trees_of_planner_ids() {
        let tree = crate::tree::PassiveTree::from_json(Game::Poe2, include_str!("../../../../testdata/tree/poe2_pob_0_5_titan_trimmed.json")).unwrap();
        let raw = json!({ "stages": [
            { "title": "Early", "build": { "name": "Early - T", "ascendancy": "Warrior1", "passives": ["melee17", { "id": "melee18", "weapon_set": 1 }] } },
            { "title": "Late", "build": { "name": "Late - T", "ascendancy": "Warrior1", "passives": ["melee17", "melee25"] } },
        ] })
        .to_string();
        let b = parse_mobalytics_stages(&raw).unwrap();
        assert!(b.planner_ids());
        let early = b.allocation_in(0, &tree);
        assert_eq!(early.nodes, ["melee17", "melee18"]);
        assert!(early.ordered);
        assert_eq!(early.weapon_sets, [(tree.resolve_node("melee18").unwrap(), 1)]);
        let late = b.allocation_in(1, &tree);
        assert_eq!(late.nodes, ["melee17", "melee25"]);
        assert!(late.weapon_sets.is_empty());

        let export = crate::build::to_build_file_with(&Build { link: Some("https://mobalytics.gg/poe-2/builds/t".into()), ..b.clone() }, Some(&tree)).unwrap();
        let v: Value = serde_json::from_str(&export.json).unwrap();
        assert_eq!((v["name"].as_str(), v["link"].as_str()), (Some("Early - T"), Some("https://mobalytics.gg/poe-2/builds/t")));
        assert_eq!(v["passives"], json!(["melee17", { "id": "melee18", "weapon_set": 1 }]));
    }

    #[test]
    fn an_attached_code_or_link_is_preferred() {
        let r = remote("https://mobalytics.gg/poe/builds/fubgun-winter-orb-elementalist");
        let doc = parse_document(&r, POE1).unwrap();
        assert_eq!((doc.game, doc.author.as_deref(), doc.patch.as_deref()), (Game::Poe1, Some("Fubgun"), Some("3.30 CoU")));
        assert!(matches!(doc.pob(), Some(BuildInput::PobCode(_))));
        assert_eq!(doc.stages_request(), None);
        // A code needs no second request, so the generic reader handles it.
        let b = parse_remote(&r, POE1).unwrap();
        assert_eq!((b.game, b.source, b.name.as_str(), b.author.as_deref()), (Game::Poe1, BuildSource::PathOfBuilding, "Fubgun Winter Orb Elementalist/Occultist", Some("Fubgun")));
        assert_eq!(b.link.as_deref(), Some("https://mobalytics.gg/poe/builds/fubgun-winter-orb-elementalist"));
        assert!(!b.trees.is_empty() && !b.skill_groups.is_empty() && !b.item_sets.is_empty());
        // The tags say Elementalist; the code, which the guide's title also names, wins.
        assert_eq!((doc.ascendancy.as_deref(), b.ascendancy.as_deref()), (Some("Elementalist"), Some("Occultist")));
        assert!(b.pob_code().is_some());

        let r = remote("https://mobalytics.gg/poe-2/builds/twister-gemling-legionnaire");
        let doc = parse_document(&r, LINKED).unwrap();
        match doc.pob() {
            Some(BuildInput::Remote(pobb)) => assert_eq!(pobb.fetch_url, "https://pobb.in/_5iO6e8NbC0l/raw"),
            other => panic!("{other:?}"),
        }
        assert_eq!(doc.stages.len(), 10);
        assert_eq!(doc.stages[0].1, "Campaign Start");
        // The link needs another download, which only the caller can make.
        assert!(matches!(parse_remote(&r, LINKED), Err(BuildError::NeedsFetch(url)) if url == "https://pobb.in/_5iO6e8NbC0l/raw"));
    }

    #[test]
    fn errors_say_what_went_wrong() {
        let r = remote("https://mobalytics.gg/poe-2/builds/no-such-build");
        let missing = r#"{"data":{"poe2":{"documents":{"document":{"error":"NOT_FOUND","errorMessage":null,"data":null}}}}}"#;
        assert!(matches!(parse_document(&r, missing), Err(BuildError::Page(m)) if m.starts_with("no build was found")));
        let changed = r#"{"errors":[{"message":"Cannot query field \"pobCode\" on type \"Poe2Build\".","extensions":{"code":"GRAPHQL_VALIDATION_FAILED"}}]}"#;
        assert!(matches!(parse_document(&r, changed), Err(BuildError::Page(m)) if m.contains("probably changed") && m.contains("pobCode")));
        assert!(matches!(parse_document(&r, "<!DOCTYPE html><title>Just a moment...</title>"), Err(BuildError::Page(m)) if m.contains("JSON")));
        let bare = r#"{"data":{"poe2":{"documents":{"document":{"error":null,"data":{"id":"x","data":{"name":"Bare","pobCode":"not a build","buildVariants":{"values":[]}}}}}}}}"#;
        let doc = parse_document(&r, bare).unwrap();
        assert_eq!((doc.pob(), doc.stages_request()), (None, None));
        assert!(doc.nothing_to_read().to_string().contains("not a build"));
        // A stages answer where no variant has a file.
        let empty = r#"{"data":{"poe2":{"documents":{"document":{"error":null,"data":{"s0":null}}}}}}"#;
        let doc = MobalyticsDocument { stages: vec![("1".into(), "Only".into())], ..doc };
        assert!(matches!(doc.read_stages(empty), Err(BuildError::Page(m)) if m.contains("neither")));
    }
}
