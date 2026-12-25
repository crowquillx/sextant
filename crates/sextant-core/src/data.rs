//! Lookup tables built from the official trade API "data" documents
//! (`/api/trade{,2}/data/{stats,items,static}`).

use std::collections::HashMap;

use serde_json::Value;

use crate::Game;

/// Error raised when one of the trade data documents cannot be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataError(pub String);

impl std::fmt::Display for DataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "trade data error: {}", self.0)
    }
}

impl std::error::Error for DataError {}

/// One searchable stat from the stats document (option stats are expanded to one entry per option).
#[derive(Debug, Clone, PartialEq)]
pub struct StatEntry {
    /// Full trade id, e.g. `explicit.stat_3299347043`.
    pub id: String,
    /// Display text with `#` placeholders, e.g. `+# to maximum Life`.
    pub text: String,
    /// Stat group taken from the id prefix: `explicit`, `implicit`, `pseudo`, `rune`...
    pub group: String,
    /// True when the API text carries a `(Local)` marker.
    pub local: bool,
    /// Option id when this entry is one choice of an option-type stat.
    pub option: Option<i64>,
    /// Trailing disambiguator of the API text other than `Local`, e.g. `Charm`, `Shields`, `Legacy`.
    pub scope: Option<String>,
}

/// One entry of the items document: a base type, a unique, or a gem variant.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemEntry {
    /// Base type (the trade `type` value).
    pub base_type: String,
    /// Unique name, when the entry is a unique item.
    pub name: Option<String>,
    /// Full display text when the API provides one (e.g. transfigured gem names).
    pub text: Option<String>,
    /// Discriminator needed to tell variants apart (`alt_x`, `legacy`, `map`...).
    pub disc: Option<String>,
    /// Items group id: `weapon`, `armour`, `gem`, `currency`...
    pub category: String,
    /// True for unique items.
    pub unique: bool,
}

/// One entry of the static document: something tradable on the bulk exchange.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticEntry {
    /// Exchange id, e.g. `chaos`.
    pub id: String,
    /// Item name, e.g. `Chaos Orb`.
    pub text: String,
    /// Static group id, e.g. `Currency`.
    pub group: String,
    /// Icon path relative to the CDN root, when present.
    pub image: Option<String>,
}

/// All lookup tables for one game.
#[derive(Debug, Clone)]
pub struct GameData {
    /// Game these tables belong to.
    pub game: Game,
    /// Every stat entry, in document order.
    pub stats: Vec<StatEntry>,
    /// Every item entry, in document order.
    pub items: Vec<ItemEntry>,
    /// Every bulk-exchange entry, in document order.
    pub statics: Vec<StaticEntry>,
    by_template: HashMap<String, Vec<u32>>,
    by_fuzzy: HashMap<String, Vec<u32>>,
    by_id: HashMap<String, u32>,
    /// PROTOTYPE: letters of every text a line could match, see `coarse_key`.
    coarse: std::collections::HashSet<String>,
    base_types: HashMap<String, u32>,
    item_texts: HashMap<String, u32>,
    uniques: HashMap<String, Vec<u32>>,
    static_by_text: HashMap<String, u32>,
    /// Lower-cased base type words, used to find a base type inside a magic item name.
    max_base_words: usize,
}

fn parse_doc(doc: &str, what: &str) -> Result<Vec<Value>, DataError> {
    let v: Value = serde_json::from_str(doc).map_err(|e| DataError(format!("{what}: {e}")))?;
    match v.get("result").and_then(Value::as_array) {
        Some(a) => Ok(a.clone()),
        None => Err(DataError(format!("{what}: missing `result` array"))),
    }
}

/// Normalises a stat text (API template or item line with numbers already replaced by `#`)
/// into the key used for exact matching.
pub(crate) fn template_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').map(str::trim).filter(|l| !l.is_empty()).enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut prev_space = false;
        for c in line.chars() {
            if c.is_whitespace() {
                if !prev_space {
                    out.push(' ');
                }
                prev_space = true;
            } else {
                prev_space = false;
                out.extend(c.to_lowercase());
            }
        }
    }
    out.replace("+#", "#")
}

/// Looser key that ignores plural forms and articles, used as a fallback.
pub(crate) fn fuzzy_key(key: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for w in key.split(|c: char| c.is_whitespace()) {
        let w = w.trim_matches(|c: char| matches!(c, ',' | '.' | ':' | ';'));
        let w = match w {
            "" | "a" | "an" | "the" => continue,
            // `2 additional bolts` on the item, `an additional bolt` in the stats document.
            "additional" => {
                if words.last().is_some_and(|l| l == "#") {
                    words.pop();
                }
                "additional"
            }
            "is" | "are" => "be",
            "has" | "have" => "have",
            "was" | "were" => "was",
            _ => w,
        };
        let stem = if let Some(s) = w.strip_suffix("ies").filter(|s| s.len() > 2) {
            format!("{s}y")
        } else if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
            w[..w.len() - 1].to_string()
        } else {
            w.to_string()
        };
        words.push(stem);
    }
    words.join(" ")
}

/// PROTOTYPE. What is left of a fuzzy key without its numbers: the same for every reading of a line.
pub(crate) fn coarse_key(fuzzy: &str) -> String {
    let mut out = String::with_capacity(fuzzy.len());
    for w in fuzzy.split(' ') {
        let from = out.len();
        out.extend(w.chars().filter(|c| c.is_alphabetic()));
        if out.ends_with('s') && out.len() > from {
            out.pop();
        }
    }
    out
}

/// Splits the `(Local)` marker and any other trailing `(Scope)` disambiguator off an API stat text.
fn strip_scope(text: &str) -> (String, bool, Option<String>) {
    let mut local = false;
    let mut scope = None;
    let lines: Vec<String> = text
        .split('\n')
        .map(|l| {
            let l = l.trim();
            if let Some(open) = l.rfind(" (")
                && let Some(inner) = l[open + 2..].strip_suffix(')')
                && !inner.is_empty()
                && inner.chars().all(|c| c.is_ascii_alphabetic() || c == ' ')
            {
                if inner == "Local" {
                    local = true;
                } else {
                    scope = Some(inner.to_string());
                }
                return l[..open].trim_end().to_string();
            }
            l.to_string()
        })
        .collect();
    (lines.join("\n"), local, scope)
}

impl GameData {
    /// Builds the tables from the raw JSON bodies of the `stats`, `items` and `static` data endpoints.
    pub fn from_json(game: Game, stats_json: &str, items_json: &str, static_json: &str) -> Result<Self, DataError> {
        let mut data = GameData {
            game,
            stats: Vec::new(),
            items: Vec::new(),
            statics: Vec::new(),
            by_template: HashMap::new(),
            by_fuzzy: HashMap::new(),
            by_id: HashMap::new(),
            coarse: crate::stats::wording_coarse_keys(game),
            base_types: HashMap::new(),
            item_texts: HashMap::new(),
            uniques: HashMap::new(),
            static_by_text: HashMap::new(),
            max_base_words: 1,
        };

        for group in parse_doc(stats_json, "stats")? {
            let entries = group.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
            for e in entries {
                let (Some(id), Some(text)) = (e.get("id").and_then(Value::as_str), e.get("text").and_then(Value::as_str)) else {
                    continue;
                };
                let group_id = id.split('.').next().unwrap_or("").to_string();
                let (clean, local, scope) = strip_scope(text);
                let options = e.pointer("/option/options").and_then(Value::as_array);
                match options {
                    Some(opts) if !opts.is_empty() => {
                        for o in opts {
                            let (Some(oid), Some(otext)) = (o.get("id").and_then(Value::as_i64), o.get("text").and_then(Value::as_str)) else {
                                continue;
                            };
                            let expanded = if clean.contains('#') { clean.replacen('#', otext, 1) } else { format!("{clean}: {otext}") };
                            data.push_stat(StatEntry { id: id.to_string(), text: expanded, group: group_id.clone(), local, option: Some(oid), scope: scope.clone() });
                        }
                    }
                    _ => data.push_stat(StatEntry { id: id.to_string(), text: clean, group: group_id, local, option: None, scope }),
                }
            }
        }

        for group in parse_doc(items_json, "items")? {
            let category = group.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let entries = group.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
            for e in entries {
                let Some(base) = e.get("type").and_then(Value::as_str) else { continue };
                let entry = ItemEntry {
                    base_type: base.to_string(),
                    name: e.get("name").and_then(Value::as_str).map(str::to_string),
                    text: e.get("text").and_then(Value::as_str).map(str::to_string),
                    disc: e.get("disc").and_then(Value::as_str).map(str::to_string),
                    category: category.clone(),
                    unique: e.pointer("/flags/unique").and_then(Value::as_bool).unwrap_or(false),
                };
                let idx = data.items.len() as u32;
                if let Some(name) = &entry.name {
                    data.uniques.entry(name.to_lowercase()).or_default().push(idx);
                } else {
                    if let Some(text) = &entry.text {
                        data.item_texts.entry(text.to_lowercase()).or_insert(idx);
                    }
                    if entry.text.is_none() || entry.disc.is_none() {
                        data.max_base_words = data.max_base_words.max(base.split_whitespace().count());
                        data.base_types.entry(base.to_lowercase()).or_insert(idx);
                    }
                }
                data.items.push(entry);
            }
        }
        // Base types that only exist with a discriminator (e.g. PoE1 `Map`).
        for (idx, entry) in data.items.iter().enumerate() {
            if entry.name.is_none() && entry.text.is_none() {
                data.base_types.entry(entry.base_type.to_lowercase()).or_insert(idx as u32);
            }
        }

        for group in parse_doc(static_json, "static")? {
            let group_id = group.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let entries = group.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
            for e in entries {
                let (Some(id), Some(text)) = (e.get("id").and_then(Value::as_str), e.get("text").and_then(Value::as_str)) else {
                    continue;
                };
                if id == "sep" || text.is_empty() {
                    continue;
                }
                let idx = data.statics.len() as u32;
                data.static_by_text.entry(text.to_lowercase()).or_insert(idx);
                data.statics.push(StaticEntry {
                    id: id.to_string(),
                    text: text.to_string(),
                    group: group_id.clone(),
                    image: e.get("image").and_then(Value::as_str).map(str::to_string),
                });
            }
        }
        Ok(data)
    }

    fn push_stat(&mut self, entry: StatEntry) {
        let idx = self.stats.len() as u32;
        let key = template_key(&entry.text);
        let fuzzy = fuzzy_key(&key);
        self.coarse.insert(coarse_key(&fuzzy));
        self.by_fuzzy.entry(fuzzy).or_default().push(idx);
        self.by_template.entry(key).or_default().push(idx);
        self.by_id.entry(entry.id.clone()).or_insert(idx);
        self.stats.push(entry);
    }

    /// Stat entries whose normalised text equals `key` (see the `stats` module).
    pub(crate) fn stats_by_template(&self, key: &str) -> &[u32] {
        self.by_template.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// PROTOTYPE: whether any reading of `text` can match a text of the site or a wording.
    pub(crate) fn may_match(&self, text: &str) -> bool {
        self.coarse.contains(&coarse_key(&fuzzy_key(&template_key(text))))
    }

    /// Stat entries whose fuzzy key equals `key`.
    pub(crate) fn stats_by_fuzzy(&self, key: &str) -> &[u32] {
        self.by_fuzzy.get(key).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Looks a stat up by its full trade id.
    pub fn stat(&self, id: &str) -> Option<&StatEntry> {
        self.stat_index(id).map(|i| &self.stats[i as usize])
    }

    /// Place in `stats` of the first entry with this id.
    pub(crate) fn stat_index(&self, id: &str) -> Option<u32> {
        self.by_id.get(id).copied()
    }

    /// The entry of `id` with `option` (a stat such as "Allocates #" has one per notable);
    /// with no option, the stat's first entry like [`GameData::stat`].
    pub fn stat_option(&self, id: &str, option: Option<i64>) -> Option<&StatEntry> {
        match option {
            None => self.stat(id),
            Some(o) => self.stats.iter().find(|s| s.id == id && s.option == Some(o)),
        }
    }

    /// True when the stats document contains this id.
    pub fn has_stat(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    /// Finds a non-unique base type by its exact name (case-insensitive).
    pub fn base_type(&self, name: &str) -> Option<&ItemEntry> {
        self.base_types.get(&name.to_lowercase()).map(|&i| &self.items[i as usize])
    }

    /// Finds a non-unique entry by its display text (e.g. a transfigured gem name).
    pub fn item_by_text(&self, text: &str) -> Option<&ItemEntry> {
        self.item_texts.get(&text.to_lowercase()).map(|&i| &self.items[i as usize])
    }

    /// Finds a unique by name, preferring the entry with the given base type and no discriminator.
    pub fn unique(&self, name: &str, base_type: Option<&str>) -> Option<&ItemEntry> {
        let list = self.uniques.get(&name.to_lowercase())?;
        let entries = || list.iter().map(|&i| &self.items[i as usize]);
        let same_base = |e: &&ItemEntry| base_type.is_none_or(|b| e.base_type.eq_ignore_ascii_case(b));
        entries()
            .find(|e| same_base(e) && e.disc.as_deref() != Some("legacy"))
            .or_else(|| entries().find(same_base))
            .or_else(|| entries().next())
    }

    /// Finds the longest known base type contained in `name` (for magic items such as
    /// `Frosted Vaal Axe of Recuperation`).
    pub fn base_type_in_name(&self, name: &str) -> Option<&ItemEntry> {
        let words: Vec<&str> = name.split_whitespace().collect();
        let max = self.max_base_words.min(words.len());
        for len in (1..=max).rev() {
            for start in 0..=(words.len() - len) {
                let candidate = words[start..start + len].join(" ");
                if let Some(entry) = self.base_type(&candidate) {
                    return Some(entry);
                }
            }
        }
        None
    }

    /// Finds a bulk-exchange entry by item name.
    pub fn static_by_name(&self, name: &str) -> Option<&StaticEntry> {
        self.static_by_text.get(&name.to_lowercase()).map(|&i| &self.statics[i as usize])
    }

    /// Stats whose text contains every word of `query` (case-insensitive), best matches first: exact
    /// text, then texts starting with the query, then the rest in document order. Used to add a stat an
    /// item does not have. Option stats appear once per option.
    pub fn search_stats(&self, query: &str, limit: usize) -> Vec<&StatEntry> {
        let query = query.trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        if words.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u8, usize, &StatEntry)> = self
            .stats
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let text = s.text.to_lowercase();
                if !words.iter().all(|w| text.contains(w) || s.id.to_lowercase().contains(w)) {
                    return None;
                }
                let rank = if text == query {
                    0
                } else if text.starts_with(&query) {
                    1
                } else if text.contains(&query) {
                    2
                } else {
                    3
                };
                Some((rank, i, s))
            })
            .collect();
        hits.sort_by_key(|(rank, i, _)| (*rank, *i));
        hits.into_iter().take(limit).map(|(_, _, s)| s).collect()
    }

    /// Bulk-exchange entries of one static group (`Currency`, `Fragments`...), in document order.
    pub fn statics_in_group<'a>(&'a self, group: &'a str) -> impl Iterator<Item = &'a StaticEntry> + 'a {
        self.statics.iter().filter(move |s| s.group == group)
    }

    /// Ids of the static groups, in document order.
    pub fn static_groups(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for s in &self.statics {
            if !out.contains(&s.group.as_str()) {
                out.push(&s.group);
            }
        }
        out
    }

    /// Finds a bulk-exchange entry by exchange id.
    pub fn static_by_id(&self, id: &str) -> Option<&StaticEntry> {
        self.statics.iter().find(|s| s.id == id)
    }
}
