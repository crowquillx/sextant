//! Game-data reference: what can roll on the inspected item, and the map search-string builder.
//! Both read the same modifier table, downloaded once per game and cached.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sextant_core::item::Affix;
use sextant_core::mapregex::{MapMod, RegexResult, at_least_term, build_regex_full, dangerous_mods_at_least, map_background, map_mods, map_numbers, mod_ratings, search_limit};
use sextant_core::modref::{BaseMods, ModTable, defence_tag, influence_tags, item_mod_lines, rune_tags, text_template};
use sextant_core::{Game, ParsedItem, Rarity, Severity};
use sextant_net::DataCache;
use sextant_net::repoe::{CachedModTable, RepoeClient};

use super::price::{Done, spawn};
use super::{Engine, Msg};
use crate::config::Config;
use crate::ui::model::*;

/// One game's modifier table with the map list derived from it.
pub struct Reference {
    table: ModTable,
    /// Rollable map modifiers, in the table's order.
    maps: Vec<MapMod>,
    /// Text the search string must not hit by accident (map names, header lines).
    background: Vec<String>,
    /// The table's age in days when it is past its time and could not be downloaded again.
    stale_days: Option<u64>,
    loaded: Instant,
}

/// How long after a failed download of the modifier data it is tried again, when something
/// asks for it: a session started offline gets the data once the network is back.
const REFERENCE_RETRY: Duration = Duration::from_secs(60);

/// How often a table past its time is downloaded again while it is in use.
const STALE_RETRY: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct ReferenceState {
    tables: [Option<Arc<Reference>>; 2],
    loading: [bool; 2],
    /// The last failed download and when it failed: it is tried again after [`REFERENCE_RETRY`].
    failed: [Option<(String, Instant)>; 2],
    /// What the user chose in the regex builder, by modifier id: 1 avoid, 2 want.
    chosen: [BTreeMap<String, u8>; 2],
    /// Minimums asked of the numbers above the modifiers, by [`map_numbers`] id.
    minimums: [BTreeMap<String, u32>; 2],
    /// Bumped when the minimums are cleared, for the fields showing them.
    minimums_rev: u64,
    loaded_choices: bool,
    /// The last expression built and what it was built from: the Tools tab is drawn again far
    /// more often than the choices change, and building one can take tens of milliseconds.
    built: Option<(BuiltFrom, RegexResult)>,
}

/// What a map search expression is built from.
struct BuiltFrom {
    table: Arc<Reference>,
    avoid: Vec<usize>,
    want: Vec<usize>,
    required: Vec<String>,
    limit: usize,
}

impl Reference {
    fn new(cached: CachedModTable) -> Self {
        let stale_days = cached.stale.then_some(cached.age.as_secs() / 86_400);
        let table = cached.table;
        let (maps, background) = maps_and_background(&table);
        Self { table, maps, background, stale_days, loaded: Instant::now() }
    }

    pub(super) fn table(&self) -> &ModTable {
        &self.table
    }
}

/// Brings a game's table: the copy on disk first, then a newer one when it is past its week or a
/// patch has come out. With a table in use already (`none_yet` unset) an old copy is no news.
fn find_table(client: &RepoeClient, cache: &DataCache, none_yet: bool, post: impl Fn(Result<Arc<Reference>, String>)) {
    let kept = match client.saved_table(cache).filter(|saved| none_yet || !saved.stale) {
        Some(saved) => saved,
        None => match client.mod_table(cache) {
            Ok(table) => return post(Ok(Arc::new(Reference::new(table)))),
            Err(e) => return post(Err(e.to_string())),
        },
    };
    let (stale, age) = (kept.stale, kept.age);
    // Called old only once a newer one could not be had.
    let kept = Arc::new(Reference::new(CachedModTable { stale: false, ..kept }));
    post(Ok(kept.clone()));
    if !stale {
        // The copy is good for a week, but a patch may have come out since: it serves meanwhile.
        if let Some(new) = client.update(cache, &kept.table) {
            post(Ok(Arc::new(Reference::new(new))));
        }
        return;
    }
    let new = client.renew(cache).unwrap_or_else(|_| CachedModTable { table: kept.table.clone(), age, stale: true, from_cache: true });
    post(Ok(Arc::new(Reference::new(new))));
}

impl BuiltFrom {
    fn same(&self, other: &BuiltFrom) -> bool {
        Arc::ptr_eq(&self.table, &other.table) && self.avoid == other.avoid && self.want == other.want && self.required == other.required && self.limit == other.limit
    }
}

fn choices_path() -> PathBuf {
    Config::state_dir().join("map-regex.json")
}

fn minimums_path() -> PathBuf {
    Config::state_dir().join("map-regex-minimums.json")
}

/// The short name the regex builder shows for a number of the map. The names only old maps
/// carry say so: a minimum on them finds no map of the current version.
fn number_label(id: &str, line: &str) -> String {
    match id {
        "atlas-drops" => "Atlas drops".to_owned(),
        "quantity" => "Quantity (old maps)".to_owned(),
        "rarity" => "Rarity".to_owned(),
        "pack-size" => "Pack size".to_owned(),
        "currency" => "Currency".to_owned(),
        "maps" => "Maps".to_owned(),
        "threads" => "Threads".to_owned(),
        "cards" => "Cards".to_owned(),
        "monster-rarity" => "Monster rarity".to_owned(),
        "effectiveness" => "Effectiveness".to_owned(),
        "waystones" => "Waystones".to_owned(),
        "rare-monsters" => "Rare monsters (old)".to_owned(),
        "magic-monsters" => "Magic monsters (old)".to_owned(),
        _ => line.to_owned(),
    }
}

/// Whether "what can roll here" means anything for this item.
pub fn has_affixes(item: &ParsedItem) -> bool {
    matches!(item.rarity, Rarity::Normal | Rarity::Magic | Rarity::Rare) && item.gem.is_none() && item.stack_size.is_none() && !item.base_type.is_empty()
}

fn families(list: &[sextant_core::modref::ModFamily], total: u64, weighted: bool) -> Vec<ModFamily> {
    let mut out: Vec<ModFamily> = list
        .iter()
        .filter(|f| !f.tiers.is_empty())
        .map(|f| {
            let best = f.best_allowed().or(f.tiers.first());
            // The share of the pool this family takes at this item level; meaningless where the
            // data has no real weights.
            let chance = if weighted && total > 0 && f.allowed_weight() > 0 { format!("{:.1}%", f.allowed_weight() as f64 * 100.0 / total as f64) } else { String::new() };
            ModFamily {
                text: best.map(|t| t.text.clone()).unwrap_or_else(|| f.template.clone()),
                have: f.present,
                have_tiers: f.present_between.or(f.present_tier.map(|t| (t, t))),
                chance,
                tiers: f.tiers.iter().map(|t| (format!("T{}", t.tier), t.required_level, t.text.clone(), t.allowed)).collect(),
            }
        })
        .collect();
    // What the item has first, then what it could still get, then what its level rules out.
    out.sort_by_key(|f| (!f.have, !f.tiers.iter().any(|t| t.3)));
    out
}

/// The map modifiers offered in the map search, and the text no term of it may match: besides
/// what [`map_background`] lists, the modifiers that no longer roll. Maps kept from earlier
/// leagues still carry them, and a term that hit one would mark such a map wrongly.
fn maps_and_background(table: &ModTable) -> (Vec<MapMod>, Vec<String>) {
    let (maps, retired): (Vec<MapMod>, Vec<MapMod>) = map_mods(table).into_iter().partition(|m| m.rollable);
    // A line a current modifier has too (another version of the same effect) is fair game.
    let current: std::collections::HashSet<String> = maps.iter().flat_map(|m| m.text.lines().map(text_template)).collect();
    let mut background = map_background(table);
    background.extend(retired.iter().flat_map(|m| m.text.lines()).filter(|l| !current.contains(&text_template(l))).map(str::to_owned));
    (maps, background)
}

/// The tag a PoE1 map of this tier carries, which decides which modifiers it can roll.
fn map_tier_tag(tier: u32) -> &'static str {
    match tier {
        0..=5 => "low_tier_map",
        6..=10 => "mid_tier_map",
        11..=16 => "top_tier_map",
        _ => "uber_tier_map",
    }
}

/// What can roll on the item's base, with the tags its influences, runes, map tier or cluster
/// enchantment add; and for a cluster jewel, what its small passives grant, when that was recognised.
pub(super) fn item_base_mods(table: &ModTable, item: &ParsedItem) -> Option<(BaseMods, Option<&'static str>)> {
    // A PoE1 map's modifiers depend on its tier: today's maps are bases of their own
    // (`Map (Tier 16)`); older named maps carry the tier as a tag.
    let map_tier = item.map.as_ref().and_then(|m| m.tier).filter(|_| table.game() == Game::Poe1);
    let tiered = map_tier.map(|t| format!("{} (Tier {t})", item.base_type)).filter(|name| table.base(name).is_some());
    let base = tiered.as_deref().unwrap_or(&item.base_type);
    // Bases that share a name (Two-Toned Boots) differ in their defences.
    let defence = defence_tag(&item.defences);
    // The influence tags are named after the base's item class (`Body Armour`), not the plural
    // class line of the copied text (`Body Armours`).
    let class = table.base(base).map(|b| b.item_class.as_str()).or(item.item_class.as_deref()).unwrap_or_default();
    let mut tags = influence_tags(class, &item.influences);
    tags.extend(rune_tags(item));
    if let Some(tier) = map_tier.filter(|_| tiered.is_none()) {
        tags.push(map_tier_tag(tier).to_owned());
    }
    // A cluster jewel's notables roll by the kind of small passive its enchantment adds.
    let cluster = item.base_type.ends_with("Cluster Jewel").then(|| sextant_core::tree::cluster_jewel_kind(&item.base_type, item.raw.lines())).flatten().filter(|_| table.game() == Game::Poe1);
    if let Some((tag, _)) = cluster {
        tags.push(tag.to_owned());
    }
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    // Of a named map's bases, the one of the item's tier.
    let prefer = defence.as_deref().or(map_tier.filter(|_| tiered.is_none()).map(map_tier_tag));
    Some((table.for_base_tagged(base, prefer, item.item_level, &tags)?, cluster.map(|(_, kind)| kind)))
}

/// The Inspect tab's "what can roll here" for one item.
pub fn modref_view(table: &ModTable, item: &ParsedItem) -> Option<ModRefView> {
    let version = table.game_version().map(|v| format!(" of version {v}")).unwrap_or_default();
    let Some((mut mods, cluster)) = item_base_mods(table, item) else {
        // Says so rather than nothing, where there is something to miss: not of a captured beast.
        let kind = item.category.as_deref().and_then(|c| c.split('.').next()).unwrap_or_default();
        let rolls = matches!(kind, "weapon" | "armour" | "accessory" | "jewel" | "flask" | "tincture" | "map");
        return rolls.then(|| ModRefView { note: format!("The game data{version} from RePoE does not know the base “{}”, so what can roll on it is not shown.", item.base_type), ..ModRefView::default() });
    };
    let marks = mods.mark_item(item);
    // Path of Exile 2's export gives every modifier the same weight, so odds would be invented.
    let weighted = table.game() == Game::Poe1;
    let prefixes = families(&mods.prefixes, mods.total_weight(Affix::Prefix), weighted);
    let suffixes = families(&mods.suffixes, mods.total_weight(Affix::Suffix), weighted);
    if prefixes.is_empty() && suffixes.is_empty() {
        return None;
    }
    let mut note = format!("Game data{version} from RePoE.");
    match item.item_level {
        Some(l) => note.push_str(&format!(" Greyed-out tiers need a higher item level than this item's {l}.")),
        None => note.push_str(" The item's level is unknown, so every tier is shown as reachable."),
    }
    if weighted {
        note.push_str(" Percentages are each modifier's share of the prefix or suffix pool on this base.");
    }
    let lines = item_mod_lines(item);
    if !lines.is_empty() && lines.iter().all(|l| l.affix.is_none()) {
        note.push_str(" This copy has no modifier details, so what the item has is read off its text: where a prefix and a suffix say the same, it can be the other one.");
    }
    for opened in rune_tags(item) {
        note.push_str(&format!(" The {opened} modifiers a rune lets this item roll are among these."));
    }
    if table.game() == Game::Poe1 && item.base_type.ends_with("Cluster Jewel") {
        match cluster {
            Some(kind) => note.push_str(&format!(" The notables are those a jewel whose small passives grant {kind} can roll.")),
            None => note.push_str(" This cluster jewel's enchantment was not recognised, so the notables it can roll are not listed, and the counts and percentages leave them out."),
        }
    }
    let others = marks
        .others
        .into_iter()
        .map(|o| {
            let side = o.affix.map(|a| if a == Affix::Prefix { "prefix" } else { "suffix" });
            (o.text, side.into_iter().chain(o.origin).collect::<Vec<_>>().join(" · "))
        })
        .collect();
    Some(ModRefView { prefixes, suffixes, have: (marks.prefixes, marks.suffixes), others, note })
}

impl Engine {
    /// The game's modifier table, if it is there; asking for it brings it.
    pub(super) fn reference(&mut self, game: Game) -> Option<Arc<Reference>> {
        let i = game as usize;
        if let Some(r) = self.reference.tables[i].clone() {
            // A table past its time (the download failed) serves until a new one arrives.
            let quiet = |at: &Instant| at.elapsed() >= STALE_RETRY;
            if r.stale_days.is_some() && quiet(&r.loaded) && !self.reference.loading[i] && self.reference.failed[i].as_ref().is_none_or(|(_, at)| quiet(at)) {
                self.load_reference(game);
            }
            return Some(r);
        }
        if !self.reference.loading[i] && self.reference.failed[i].as_ref().is_none_or(|(_, at)| at.elapsed() >= REFERENCE_RETRY) {
            self.load_reference(game);
        }
        None
    }

    pub(super) fn reference_if_loaded(&self, game: Game) -> Option<&Reference> {
        self.reference.tables[game as usize].as_deref()
    }

    /// Loads the game's modifier table on a worker: from the cache, or downloaded.
    fn load_reference(&mut self, game: Game) {
        self.reference.loading[game as usize] = true;
        let none_yet = self.reference.tables[game as usize].is_none();
        let (cfg, cache, bus) = (self.net_config(), self.cache.clone(), self.bus.clone());
        spawn("reference", move || {
            let post = |result: Result<Arc<Reference>, String>| bus.post(Msg::Done(Done::Reference { game, result }));
            match RepoeClient::new(game, &cfg) {
                Ok(client) => find_table(&client, &cache, none_yet, post),
                Err(e) => post(Err(e.to_string())),
            }
        });
    }

    pub(super) fn on_reference(&mut self, game: Game, result: Result<Arc<Reference>, String>) {
        let i = game as usize;
        self.reference.loading[i] = false;
        match result {
            Ok(r) => {
                if self.reference.failed[i].take().is_some() {
                    crate::status::clear("modref");
                }
                self.reference.tables[i] = Some(r);
            }
            // A table already in use is kept, and the download is tried again later.
            Err(e) if self.reference.tables[i].is_some() => self.reference.failed[i] = Some((e, Instant::now())),
            Err(e) => {
                crate::status::warn("modref", "Modifier reference", e.to_string(), "");
                self.reference.failed[i] = Some((e, Instant::now()));
            }
        }
        if game == self.active {
            self.refresh_modref();
            self.refresh_tools_view();
            // The names of a build's gems, there and in the overlay.
            self.refresh_build_view();
            self.refresh_hud();
            self.refresh_log_panel();
        }
    }

    fn reference_note(&self, game: Game) -> String {
        match &self.reference.failed[game as usize] {
            Some((e, _)) if !self.reference.loading[game as usize] => format!("The game's modifier data could not be downloaded: {e}"),
            _ => "Downloading the game's modifier data (once; it is kept for a week)…".to_owned(),
        }
    }

    /// Fills "what can roll here" and "craft with" for the item being inspected.
    pub(super) fn refresh_modref(&mut self) {
        let Some(item) = self.check.as_ref().map(|c| c.item.clone()).filter(has_affixes) else {
            return self.ui.update_panel(|s| {
                s.modref = ModRefView::default();
                s.craft = CraftView::default();
            });
        };
        let mut craft = CraftView::default();
        let view = match self.reference(item.game) {
            Some(r) => {
                // A table kept from an older version does not know what crafting asks of it.
                if !r.table.is_outdated() {
                    craft = self.craft_for(&r.table, &item);
                }
                let mut view = modref_view(&r.table, &item).unwrap_or_default();
                if let Some(days) = r.stale_days.filter(|_| !view.note.is_empty()) {
                    let age = match days {
                        0 => "out of date".to_owned(),
                        1 => "1 day old".to_owned(),
                        n => format!("{n} days old"),
                    };
                    view.note.push_str(&format!(" This copy of the data is {age}: a newer one could not be downloaded."));
                    if r.table.is_outdated() {
                        view.note.push_str(" “Craft with” needs the newer one.");
                    }
                }
                view
            }
            None => ModRefView { note: self.reference_note(item.game), ..ModRefView::default() },
        };
        self.ui.update_panel(move |s| {
            s.modref = view;
            s.craft = craft;
        });
    }

    fn load_choices(&mut self) {
        if std::mem::replace(&mut self.reference.loaded_choices, true) {
            return;
        }
        if choices_path().exists() {
            self.reference.chosen = crate::store::load(&choices_path(), "Map search choices");
        }
        if minimums_path().exists() {
            self.reference.minimums = crate::store::load(&minimums_path(), "Map search minimums");
        }
    }

    fn store_choices(&self) {
        crate::store::save_reporting(&choices_path(), "Map search choices", &self.reference.chosen, false);
        crate::store::save_reporting(&minimums_path(), "Map search minimums", &self.reference.minimums, false);
    }

    /// Asks a minimum of a number above the modifiers (0 asks none).
    pub(super) fn regex_minimum(&mut self, id: &str, min: u32) {
        self.load_choices();
        let game = self.active;
        if !map_numbers(game).iter().any(|n| n.id == id) {
            return;
        }
        let minimums = &mut self.reference.minimums[game as usize];
        let before = minimums.get(id).copied().unwrap_or(0);
        let min = min.min(9999);
        if before == min {
            return;
        }
        if min == 0 {
            minimums.remove(id);
        } else {
            minimums.insert(id.to_owned(), min);
        }
        self.store_choices();
        self.refresh_tools_view();
    }

    /// The map regex builder for the active game.
    pub(super) fn regex_view(&mut self) -> RegexView {
        self.load_choices();
        let game = self.active;
        let limit = search_limit(game);
        let Some(r) = self.reference(game) else {
            // A failed download is retried the next time the tab is opened.
            let note = self.reference_note(game);
            self.reference.failed[game as usize] = None;
            return RegexView { limit, note, ..RegexView::default() };
        };
        let chosen = &self.reference.chosen[game as usize];
        let rules = self.danger_rules(game);
        let ratings = mod_ratings(&r.maps, &rules);
        // "Info" is worth knowing, not worth skipping a map for.
        let dangerous: Vec<usize> = (0..r.maps.len()).filter(|i| ratings[*i].is_some_and(|s| s >= Severity::Warning)).collect();
        // What the settings or the build's map profile rate as good.
        let wanted: Vec<usize> = (0..r.maps.len()).filter(|i| ratings[*i] == Some(Severity::Good)).collect();
        let state = |m: &MapMod| chosen.get(&m.id).copied().unwrap_or(0);
        let avoid: Vec<usize> = (0..r.maps.len()).filter(|i| state(&r.maps[*i]) == 1).collect();
        let want: Vec<usize> = (0..r.maps.len()).filter(|i| state(&r.maps[*i]) == 2).collect();
        let minimums = &self.reference.minimums[game as usize];
        let numbers: Vec<RegexNumber> = map_numbers(game)
            .iter()
            .map(|n| RegexNumber { id: n.id.to_owned(), label: number_label(n.id, n.label), line: n.label.to_owned(), old: n.old, min: minimums.get(n.id).copied().unwrap_or(0) })
            .collect();
        let required: Vec<String> = map_numbers(game).iter().zip(&numbers).filter_map(|(n, v)| at_least_term(n, v.min)).collect();
        let from = BuiltFrom { table: r.clone(), avoid: avoid.clone(), want: want.clone(), required, limit };
        let built = match &self.reference.built {
            Some((was, built)) if was.same(&from) => built.clone(),
            _ => {
                let built = build_regex_full(&r.maps, &from.avoid, &from.want, limit, &r.background, &from.required);
                self.reference.built = Some((from, built.clone()));
                built
            }
        };
        let mut notes = Vec::new();
        // Modifier terms make way for the "at least" terms, which are never cut.
        if !built.fits {
            notes.push(format!(
                "The “at least” numbers alone are longer than the game's {limit}-character limit, so the game would cut the search short: clear one or more of them."
            ));
        }
        if !built.uncovered.is_empty() {
            let names: Vec<&str> = built.uncovered.iter().take(3).filter_map(|i| r.maps.get(*i)).map(|m| m.text.as_str()).collect();
            let more = built.uncovered.len().saturating_sub(names.len());
            let one = built.uncovered.len() == 1;
            notes.push(format!(
                "{} chosen modifier{} cannot be searched for within the game's {limit}-character limit or on {} own: {}{}.",
                built.uncovered.len(),
                if one { "" } else { "s" },
                if one { "its" } else { "their" },
                names.join("; "),
                if more > 0 { format!(" and {more} more") } else { String::new() }
            ));
        }
        let extra: Vec<&str> = built.also_matches.iter().filter(|i| !avoid.contains(i) && !want.contains(i)).take(3).filter_map(|i| r.maps.get(*i)).map(|m| m.text.as_str()).collect();
        if !extra.is_empty() {
            notes.push(format!("This also matches, because the game cannot tell them apart: {}.", extra.join("; ")));
        }
        RegexView {
            mods: r.maps.iter().enumerate().map(|(id, m)| RegexMod { id, text: m.text.clone(), state: state(m), dangerous: dangerous.contains(&id), wanted: wanted.contains(&id) }).collect(),
            len: built.text.chars().count(),
            result: built.text,
            limit,
            note: notes.join(" "),
            numbers,
            numbers_rev: self.reference.minimums_rev,
        }
    }

    /// Cycles a modifier through untouched → avoid → want.
    pub(super) fn regex_toggle(&mut self, id: usize) {
        self.load_choices();
        let game = self.active;
        let Some(key) = self.reference.tables[game as usize].as_ref().and_then(|r| r.maps.get(id)).map(|m| m.id.clone()) else { return };
        let chosen = &mut self.reference.chosen[game as usize];
        match chosen.get(&key).copied().unwrap_or(0) {
            0 => chosen.insert(key, 1),
            1 => chosen.insert(key, 2),
            _ => chosen.remove(&key),
        };
        self.store_choices();
        self.refresh_tools_view();
    }

    /// Clears the builder, or starts it from the map check: what it rates a warning or
    /// deadly is avoided. What it rates good stays marked but is not required, since asking
    /// for any one of them would hide every map that rolled none.
    pub(super) fn regex_reset(&mut self, dangerous: bool) {
        self.load_choices();
        let game = self.active;
        let mut chosen = BTreeMap::new();
        if !dangerous {
            self.reference.minimums[game as usize].clear();
            self.reference.minimums_rev += 1;
        }
        if dangerous && let Some(r) = self.reference.tables[game as usize].clone() {
            let rules = self.danger_rules(game);
            for i in dangerous_mods_at_least(&r.maps, &rules, Severity::Warning) {
                chosen.insert(r.maps[i].id.clone(), 1);
            }
        }
        self.reference.chosen[game as usize] = chosen;
        self.store_choices();
        self.refresh_tools_view();
    }

    /// Keeps the expression on screen as a search string (Tools → Search strings), named after
    /// what it asks, to use again without marking the modifiers.
    pub(super) fn regex_save(&mut self) {
        let game = self.active;
        let view = self.regex_view();
        if view.result.is_empty() {
            return self.toast("Nothing to save yet: mark modifiers to avoid or want first.", Tone::Warn, 3);
        }
        if let Some(n) = self.cfg.notes.iter().find(|n| n.body == view.result) {
            return self.toast(format!("Already saved as “{}”.", n.title), Tone::Neutral, 3);
        }
        let base = regex_title(game, &view);
        let title = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") }).find(|t| !self.cfg.notes.iter().any(|n| &n.title == t)).unwrap_or(base);
        self.cfg.notes.push(crate::config::Note { title: title.clone(), body: view.result });
        self.save_config();
        self.refresh_tools_view();
        self.toast(format!("Saved as “{title}” under Search strings. Rename it in Settings → Widgets."), Tone::Good, 4);
    }
}

/// A search string's name that says what it asks: `Maps: avoid 5, want 1, Quantity 80+`.
fn regex_title(game: Game, view: &RegexView) -> String {
    let (avoid, want) = (view.mods.iter().filter(|m| m.state == 1).count(), view.mods.iter().filter(|m| m.state == 2).count());
    let mut parts = Vec::new();
    if avoid > 0 {
        parts.push(format!("avoid {avoid}"));
    }
    if want > 0 {
        parts.push(format!("want {want}"));
    }
    parts.extend(view.numbers.iter().filter(|n| n.min > 0).map(|n| format!("{} {}+", n.label, n.min)));
    let kind = if game == Game::Poe2 { "Waystones" } else { "Maps" };
    if parts.is_empty() { kind.to_owned() } else { format!("{kind}: {}", parts.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_core::mapregex::build_regex_with;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/reference").join(name)).unwrap()
    }

    fn table() -> ModTable {
        ModTable::from_repoe(Game::Poe1, &fixture("poe1_base_items.json"), &fixture("poe1_mods.json"), &[&fixture("poe1_stat_translations.json")]).unwrap()
    }

    fn items() -> Vec<ParsedItem> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let api = |what: &str| std::fs::read_to_string(root.join(format!("api/trade_data_{what}.json"))).unwrap();
        let data = sextant_core::GameData::from_json(Game::Poe1, &api("stats"), &api("items"), &api("static")).unwrap();
        std::fs::read_dir(root.join("items/poe1"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .filter_map(|text| sextant_core::parse_item(&text, Game::Poe1, &data).ok())
            .collect()
    }

    #[test]
    fn real_items_show_what_they_have_and_what_they_could_have() {
        let table = table();
        let views: Vec<ModRefView> = items().iter().filter(|i| has_affixes(i)).filter_map(|i| modref_view(&table, i)).collect();
        assert!(!views.is_empty(), "some real rare item is covered by the fixture table");
        let v = views.iter().find(|v| v.prefixes.iter().chain(&v.suffixes).any(|f| f.have_tiers.is_some())).expect("an item whose own modifiers are recognised");
        // What the item has leads each list.
        assert!(v.prefixes.windows(2).all(|w| w[0].have || !w[1].have));
        assert!(v.prefixes.iter().chain(&v.suffixes).any(|f| !f.chance.is_empty()));
    }

    #[test]
    fn an_influenced_item_can_roll_its_influence_modifiers() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let api = |what: &str| std::fs::read_to_string(root.join(format!("api/trade_data_{what}.json"))).unwrap();
        let data = sextant_core::GameData::from_json(Game::Poe1, &api("stats"), &api("items"), &api("static")).unwrap();
        let ring = |influence: &str| {
            let text = format!("Item Class: Rings\nRarity: Rare\nDoom Loop\nPaua Ring\n--------\nItem Level: 84\n--------\n+25 to maximum Mana (implicit)\n--------\n+40 to maximum Life\n{influence}");
            let item = sextant_core::parse_item(&text, Game::Poe1, &data).unwrap();
            let v = modref_view(&table(), &item).unwrap();
            v.suffixes.iter().any(|f| f.text.contains("Global Critical Strike Chance") && f.tiers.iter().any(|t| t.0 == "T1" || t.2.contains("16")))
        };
        assert!(ring("--------\nShaper Item\n"), "the shaper's critical strike suffix is in the pool");
        assert!(!ring(""), "and not without the influence");
    }

    fn poe2_item(text: &str) -> ParsedItem {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let api = |what: &str| std::fs::read_to_string(root.join(format!("api/trade2_data_{what}.json"))).unwrap();
        let data = sextant_core::GameData::from_json(Game::Poe2, &api("stats"), &api("items"), &api("static")).unwrap();
        sextant_core::parse_item(text, Game::Poe2, &data).unwrap()
    }

    /// A belt with three prefixes must not read as if two were free.
    #[test]
    fn what_the_base_does_not_roll_is_counted_and_named() {
        let table = ModTable::from_repoe(Game::Poe2, &fixture("poe2_base_items.json"), &fixture("poe2_mods.json"), &[]).unwrap();
        let belt = poe2_item(&fixture("../items/poe2/accessory_gloom_lash.txt"));
        let v = modref_view(&table, &belt).unwrap();
        assert_eq!(v.have, (3, 3));
        assert_eq!(v.prefixes.iter().filter(|f| f.have).count(), 1);
        assert_eq!(
            v.others,
            [("Gain 9% of Maximum Mana as Armour", "prefix · desecrated"), ("22% increased Explicit Resistance Modifier magnitudes", "prefix · crafted")].map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }

    #[test]
    fn a_rune_opens_its_modifiers_and_an_unknown_base_is_said() {
        let bases = r#"{"G":{"name":"Stitched Gloves","domain":"item","item_class":"Gloves","tags":["gloves","armour","default"],"drop_level":16,"release_state":"released"}}"#;
        let mods = r#"{
            "L":{"domain":"item","generation_type":"prefix","groups":["IncreasedLife"],"name":"Hale","required_level":1,"type":"IncreasedLife","text":"+(10-19) to maximum Life","spawn_weights":[{"tag":"gloves","weight":1}],"stats":[]},
            "M":{"domain":"item","generation_type":"prefix","groups":["ProjectileDamage"],"name":"Kolr's","required_level":65,"type":"ProjectileDamage","text":"(21-30)% increased Projectile Damage","spawn_weights":[{"tag":"marksman","weight":1}],"stats":[]}
        }"#;
        let table = ModTable::from_repoe(Game::Poe2, bases, mods, &[]).unwrap().of_version(Some("1.0.0.4.3".into()));
        let gloves = |base: &str, rune: &str| poe2_item(&format!("Item Class: Gloves\nRarity: Rare\nDoom Grip\n{base}\n--------\nItem Level: 80\n--------\n{rune}25% increased Projectile Damage"));
        let opened = modref_view(&table, &gloves("Stitched Gloves", "Can roll Marksman modifiers (rune)\n--------\n")).unwrap();
        assert_eq!((opened.prefixes.len(), opened.have), (2, (1, 0)));
        assert!(opened.note.starts_with("Game data of version 1.0.0.4.3 from RePoE.") && opened.note.contains("marksman modifiers a rune"), "{}", opened.note);
        assert_eq!(modref_view(&table, &gloves("Stitched Gloves", "")).unwrap().prefixes.len(), 1);
        let unknown = modref_view(&table, &gloves("Vaal Gloves", "")).unwrap();
        assert!(unknown.prefixes.is_empty() && unknown.note.contains("does not know the base “Vaal Gloves”"), "{}", unknown.note);
        let beast = ParsedItem { category: Some("monster.beast".into()), ..gloves("Vivid Vulture", "") };
        assert!(modref_view(&table, &beast).is_none());
    }

    /// Today's PoE1 maps are bases of their own per tier; named maps carry the tier as a tag.
    #[test]
    fn a_map_rolls_the_modifiers_of_its_tier() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let api = |what: &str| std::fs::read_to_string(root.join(format!("api/trade_data_{what}.json"))).unwrap();
        let data = sextant_core::GameData::from_json(Game::Poe1, &api("stats"), &api("items"), &api("static")).unwrap();
        let mut bases: serde_json::Value = serde_json::from_str(&fixture("poe1_base_items.json")).unwrap();
        let mut tiered = bases["Metadata/Items/Maps/MapAtlasStrand"].clone();
        tiered["name"] = "Map (Tier 16)".into();
        tiered["tags"] = serde_json::json!(["high_level_map", "not_for_sale", "top_tier_map", "map", "default"]);
        bases["Metadata/Items/Maps/MapKeyTier16"] = tiered;
        let table = ModTable::from_repoe(Game::Poe1, &bases.to_string(), &fixture("poe1_mods.json"), &[&fixture("poe1_stat_translations.json")]).unwrap();
        let map = sextant_core::parse_item(&std::fs::read_to_string(root.join("items/poe1/map_pernicious_solitude.txt")).unwrap(), Game::Poe1, &data).unwrap();
        assert_eq!((map.base_type.as_str(), map.map.as_ref().and_then(|m| m.tier)), ("Map", Some(16)));
        let v = modref_view(&table, &map).expect("the tier's own base");
        assert!(v.prefixes.iter().chain(&v.suffixes).any(|f| f.have), "the map's own modifiers are found");
        assert_eq!(map_tier_tag(16), "top_tier_map");
        assert_eq!(map_tier_tag(3), "low_tier_map");
    }

    /// A cluster jewel rolls the notables of the kind its enchantment adds.
    #[test]
    fn a_cluster_jewel_lists_the_notables_of_its_kind() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata");
        let api = |what: &str| std::fs::read_to_string(root.join(format!("api/trade_data_{what}.json"))).unwrap();
        let data = sextant_core::GameData::from_json(Game::Poe1, &api("stats"), &api("items"), &api("static")).unwrap();
        let mut bases: serde_json::Value = serde_json::from_str(&fixture("poe1_base_items.json")).unwrap();
        bases["Metadata/Items/Jewels/JewelPassiveTreeExpansionSmall"] = serde_json::json!({
            "domain": "affliction_jewel", "item_class": "Jewel", "name": "Small Cluster Jewel", "release_state": "released",
            "tags": ["jewel", "expansion_jewel_small", "default"], "implicits": [], "properties": {}
        });
        let mut mods: serde_json::Value = serde_json::from_str(&fixture("poe1_mods.json")).unwrap();
        let notable = |id: &str, name: &str, tag: &str| serde_json::json!({
            "domain": "affliction_jewel", "generation_type": "prefix", "generation_weights": [], "groups": [id], "is_essence_only": false,
            "name": "Notable", "required_level": 1, "spawn_weights": [{"tag": tag, "weight": 1000}, {"tag": "default", "weight": 0}],
            "stats": [{"id": format!("local_affliction_notable_{}", name.to_lowercase().replace(' ', "_")), "max": 1, "min": 1}],
            "text": format!("1 Added Passive Skill is {name}"), "type": id
        });
        mods["AfflictionNotableReadiness"] = notable("AfflictionNotableReadiness", "Readiness", "affliction_evasion");
        mods["AfflictionNotableFeedTheFury"] = notable("AfflictionNotableFeedTheFury", "Feed the Fury", "affliction_maximum_life");
        mods["AfflictionStrength"] = serde_json::json!({
            "domain": "affliction_jewel", "generation_type": "suffix", "generation_weights": [], "groups": ["AfflictionStrength"], "is_essence_only": false,
            "name": "of the Brute", "required_level": 1, "spawn_weights": [{"tag": "expansion_jewel_small", "weight": 100}, {"tag": "default", "weight": 0}],
            "stats": [{"id": "local_affliction_jewel_small_nodes_grant_strength", "max": 14, "min": 12}],
            "text": "Added Small Passive Skills also grant: +(12-14) to Strength", "type": "AfflictionStrength"
        });
        let table = ModTable::from_repoe(Game::Poe1, &bases.to_string(), &mods.to_string(), &[&fixture("poe1_stat_translations.json")]).unwrap();
        let jewel = sextant_core::parse_item(&std::fs::read_to_string(root.join("items/poe1/jewel_oblivion_ruin.txt")).unwrap(), Game::Poe1, &data).unwrap();
        let v = modref_view(&table, &jewel).expect("a pool for the jewel");
        let readiness = v.prefixes.iter().find(|f| f.text.contains("Readiness")).expect("the evasion notable is listed");
        assert!(readiness.have, "the jewel's own notable is marked");
        assert!(!v.prefixes.iter().chain(&v.suffixes).any(|f| f.text.contains("Feed the Fury")), "a life notable is not");
        assert!(v.note.contains("grant Evasion can roll"), "{}", v.note);
        // An enchantment that is not known says so.
        let mut odd = jewel.clone();
        odd.raw = odd.raw.replace("15% increased Evasion Rating", "a blessing nobody knows");
        let v = modref_view(&table, &odd).expect("a pool for the jewel");
        assert!(!v.prefixes.iter().any(|f| f.text.contains("Readiness")));
        assert!(v.note.contains("was not recognised"), "{}", v.note);
    }

    #[test]
    fn uniques_currency_and_gems_have_no_affix_pool() {
        let all = items();
        assert!(all.iter().any(|i| i.rarity == Rarity::Unique || i.gem.is_some() || i.stack_size.is_some()));
        for i in all.iter().filter(|i| i.rarity == Rarity::Unique || i.gem.is_some() || i.stack_size.is_some()) {
            assert!(!has_affixes(i), "{}", i.base_type);
        }
    }

    #[test]
    fn a_saved_regex_is_named_after_what_it_asks() {
        let m = |state: u8| RegexMod { state, ..RegexMod::default() };
        let n = |label: &str, min: u32| RegexNumber { label: label.into(), min, ..RegexNumber::default() };
        let view = RegexView { mods: vec![m(1), m(1), m(0), m(2)], numbers: vec![n("Quantity", 80), n("Rarity", 0), n("Pack size", 20)], ..RegexView::default() };
        assert_eq!(regex_title(Game::Poe1, &view), "Maps: avoid 2, want 1, Quantity 80+, Pack size 20+");
        assert_eq!(regex_title(Game::Poe2, &RegexView { mods: vec![m(1)], ..RegexView::default() }), "Waystones: avoid 1");
        assert_eq!(regex_title(Game::Poe1, &RegexView::default()), "Maps");
    }

    #[test]
    fn regex_builder_avoids_what_is_marked() {
        let table = table();
        let maps: Vec<MapMod> = map_mods(&table).into_iter().filter(|m| m.rollable).collect();
        assert!(maps.len() > 20);
        let background = map_background(&table);
        let reflect: Vec<usize> = maps.iter().enumerate().filter(|(_, m)| m.text.to_lowercase().contains("reflect")).map(|(i, _)| i).collect();
        assert!(!reflect.is_empty());
        let built = build_regex_with(&maps, &reflect, &[], search_limit(Game::Poe1), &background);
        assert!(built.fits && built.text.trim_start_matches('"').starts_with('!'), "{}", built.text);
        for i in &reflect {
            assert!(!sextant_core::mapregex::search_matches(&built.text, &maps[*i].sample_full_text()), "{} should be filtered out", maps[*i].text);
        }
    }

    #[test]
    fn terms_leave_modifiers_that_no_longer_roll_alone() {
        let table = table();
        let (maps, background) = maps_and_background(&table);
        let retired: Vec<MapMod> = map_mods(&table).into_iter().filter(|m| !m.rollable).collect();
        assert!(!retired.is_empty() && background.iter().any(|b| b == "Players have Blood Magic"));
        // Wanting each current modifier in turn never marks a map for a retired one.
        let mut covered = [0, 0];
        for i in 0..maps.len() {
            let before = build_regex_with(&maps, &[], &[i], search_limit(Game::Poe1), &map_background(&table));
            covered[0] += usize::from(!before.text.is_empty());
            let built = build_regex_with(&maps, &[], &[i], search_limit(Game::Poe1), &background);
            if built.text.is_empty() {
                continue;
            }
            covered[1] += 1;
            for r in retired.iter().filter(|r| r.text.lines().all(|l| background.iter().any(|b| b == l))) {
                assert!(!sextant_core::mapregex::search_matches(&built.text, &r.sample_full_text()), "{:?} hits retired {:?}", built.text, r.text);
            }
        }
        // And no modifier that could be searched for before is lost to them.
        assert_eq!(covered[0], covered[1]);
    }

    /// RePoE's site, or none at all; counts what it is asked.
    struct Site(bool, std::sync::atomic::AtomicUsize);

    impl sextant_net::Transport for Site {
        fn execute(&self, req: &sextant_net::HttpRequest) -> Result<sextant_net::HttpResponse, sextant_net::NetError> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !self.0 {
                return Err(sextant_net::NetError::Offline("no route".into()));
            }
            let name = req.url.rsplit('/').next().unwrap();
            let body = if name == "version.txt" { "3.30.0.6".to_owned() } else { fixture(&format!("poe1_{}.json", name.trim_end_matches(".min.json"))) };
            Ok(sextant_net::HttpResponse { status: 200, headers: Vec::new(), body })
        }
    }

    /// The table on disk is shown before anything is asked of the site, however old it is; a newer
    /// one follows, or word that there is none.
    #[test]
    fn a_table_on_disk_is_shown_before_the_network_answers() {
        let dir = std::env::temp_dir().join(format!("sextant-kept-modref-{}", std::process::id()));
        let cache = DataCache::new(&dir);
        // What a load posts: (requests made by then, whether the table is called old).
        let load = |up: bool, max_age: Duration, none_yet: bool| {
            let site = Arc::new(Site(up, Default::default()));
            let client = RepoeClient::with_transport(Game::Poe1, site.clone(), "").with_max_age(max_age);
            let posted = std::cell::RefCell::new(Vec::new());
            find_table(&client, &cache, none_yet, |r| posted.borrow_mut().push((site.1.load(std::sync::atomic::Ordering::SeqCst), r.map(|r| r.stale_days.is_some()).map_err(|_| ()))));
            posted.into_inner()
        };
        let week = Duration::from_secs(7 * 86_400);
        assert_eq!(load(false, week, true), [(2, Err(()))], "nothing on disk and no network");
        assert_eq!(load(true, week, true), [(6, Ok(false))]);
        assert_eq!(load(true, week, true)[0], (0, Ok(false)));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(load(true, Duration::ZERO, true), [(0, Ok(false)), (6, Ok(false))]);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(load(false, Duration::ZERO, true), [(0, Ok(false)), (2, Ok(true))]);
        assert_eq!(load(false, Duration::ZERO, false), [(2, Ok(true))], "a table in use is not replaced by the same one");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
