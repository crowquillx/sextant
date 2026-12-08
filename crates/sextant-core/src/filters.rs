//! The trade API's filter schema (`/api/trade{,2}/data/filters`) and generic filter values.
//!
//! [`FilterSchema`] is parsed from the live document, so every filter the site offers can be listed
//! in the UI and sent by [`crate::PriceQuery`] without this crate having to know its id in advance.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Game;
use crate::data::DataError;

/// Shape of a filter's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FilterKind {
    /// `{"min": 1, "max": 2}`.
    Range,
    /// `{"option": "id"}` chosen from [`FilterDef::options`].
    Option,
    /// `{"option": "id", "min": 1, "max": 2}` (buyout price: currency plus amount).
    OptionRange,
    /// `{"r": 1, "g": 1, "b": 1, "w": 0, "min": 4, "max": 6}` (PoE1 sockets and links).
    Sockets,
    /// `{"input": "text"}` (seller account).
    Input,
    /// `{"option": "Item Name"}` where the option is the name of a known item (unique, card, currency).
    KnownItem,
}

/// One choice of an option filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterOption {
    /// Option id; `None` is the document's "any / default" entry, which is expressed by not sending the filter.
    pub id: Option<String>,
    pub text: String,
}

/// One filter of the schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterDef {
    /// Group id, e.g. `misc_filters`.
    pub group: String,
    /// Filter id, e.g. `ilvl`.
    pub id: String,
    /// Display text, e.g. `Item Level`.
    pub text: String,
    pub kind: FilterKind,
    /// Choices of an option filter (empty otherwise).
    pub options: Vec<FilterOption>,
    /// Tooltip text of the site, when present.
    pub tip: Option<String>,
    /// For [`FilterKind::KnownItem`]: which item kinds the site accepts (`uniques`, `cards`, `currency`).
    pub known_items: Vec<String>,
}

/// One group of the schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterGroupDef {
    pub id: String,
    /// Group title; `None` for the status group.
    pub title: Option<String>,
    /// The site collapses this group by default.
    pub hidden: bool,
    pub filters: Vec<FilterDef>,
}

/// Every filter group the trade site offers for one game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterSchema {
    pub game: Game,
    pub groups: Vec<FilterGroupDef>,
}

impl FilterSchema {
    /// Parses the raw JSON body of the `filters` data endpoint.
    pub fn from_json(game: Game, filters_json: &str) -> Result<Self, DataError> {
        let v: Value = serde_json::from_str(filters_json).map_err(|e| DataError(format!("filters: {e}")))?;
        let Some(result) = v.get("result").and_then(Value::as_array) else {
            return Err(DataError("filters: missing `result` array".into()));
        };
        let mut groups = Vec::new();
        for g in result {
            let Some(group_id) = g.get("id").and_then(Value::as_str) else { continue };
            let mut filters = Vec::new();
            for f in g.get("filters").and_then(Value::as_array).into_iter().flatten() {
                let Some(id) = f.get("id").and_then(Value::as_str) else { continue };
                let min_max = f.get("minMax").and_then(Value::as_bool).unwrap_or(false);
                let sockets = f.get("sockets").and_then(Value::as_bool).unwrap_or(false);
                let options: Vec<FilterOption> = f
                    .pointer("/option/options")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|o| FilterOption {
                        id: match o.get("id") {
                            Some(Value::String(s)) => Some(s.clone()),
                            Some(Value::Number(n)) => Some(n.to_string()),
                            Some(Value::Bool(b)) => Some(b.to_string()),
                            _ => None,
                        },
                        text: o.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
                    })
                    .collect();
                let known_items: Vec<String> = f
                    .pointer("/option/knownItem")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k.clone()).collect())
                    .unwrap_or_default();
                let kind = if sockets {
                    FilterKind::Sockets
                } else if f.pointer("/option/knownItem").is_some() {
                    FilterKind::KnownItem
                } else if !options.is_empty() && min_max {
                    FilterKind::OptionRange
                } else if !options.is_empty() {
                    FilterKind::Option
                } else if min_max {
                    FilterKind::Range
                } else if f.get("input").is_some() {
                    FilterKind::Input
                } else {
                    return Err(DataError(format!("filters: `{group_id}.{id}` has a shape this version does not know")));
                };
                filters.push(FilterDef {
                    group: group_id.to_string(),
                    id: id.to_string(),
                    text: f.get("text").and_then(Value::as_str).unwrap_or(id).to_string(),
                    kind,
                    options,
                    tip: f.get("tip").and_then(Value::as_str).map(str::to_string),
                    known_items,
                });
            }
            groups.push(FilterGroupDef {
                id: group_id.to_string(),
                title: g.get("title").and_then(Value::as_str).map(str::to_string),
                hidden: g.get("hidden").and_then(Value::as_bool).unwrap_or(false),
                filters,
            });
        }
        Ok(FilterSchema { game, groups })
    }

    /// Every filter, in document order.
    pub fn filters(&self) -> impl Iterator<Item = &FilterDef> {
        self.groups.iter().flat_map(|g| g.filters.iter())
    }

    /// Finds a filter by group and id.
    pub fn find(&self, group: &str, id: &str) -> Option<&FilterDef> {
        self.groups.iter().find(|g| g.id == group)?.filters.iter().find(|f| f.id == id)
    }

    /// Finds a filter by id alone (ids are unique within one game's document today).
    pub fn find_id(&self, id: &str) -> Option<&FilterDef> {
        self.filters().find(|f| f.id == id)
    }

    /// Buyout currency choices of the `price` filter (`None` id = the game's "equivalent" default).
    pub fn price_options(&self) -> &[FilterOption] {
        self.find("trade_filters", "price").map(|f| f.options.as_slice()).unwrap_or(&[])
    }
}

impl FilterDef {
    /// An empty value of this filter's shape, ready for the UI to fill in.
    pub fn empty_value(&self) -> FilterValue {
        match self.kind {
            FilterKind::Range => FilterValue::Range { min: None, max: None },
            FilterKind::Option | FilterKind::KnownItem => FilterValue::Option(String::new()),
            FilterKind::OptionRange => FilterValue::OptionRange { option: None, min: None, max: None },
            FilterKind::Sockets => FilterValue::Sockets(SocketFilter::default()),
            FilterKind::Input => FilterValue::Input(String::new()),
        }
    }

    /// A [`TradeFilter`] row for this definition holding `value`, enabled.
    pub fn filter(&self, value: FilterValue) -> TradeFilter {
        TradeFilter { group: self.group.clone(), id: self.id.clone(), text: self.text.clone(), value, enabled: true, item_value: None }
    }
}

/// PoE1 socket colour / link filter value.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct SocketFilter {
    pub r: Option<u32>,
    pub g: Option<u32>,
    pub b: Option<u32>,
    pub w: Option<u32>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Value of one filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FilterValue {
    Range { min: Option<f64>, max: Option<f64> },
    Option(String),
    OptionRange { option: Option<String>, min: Option<f64>, max: Option<f64> },
    Sockets(SocketFilter),
    Input(String),
}

pub(crate) fn num_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 { json!(v as i64) } else { json!(v) }
}

impl FilterValue {
    /// `true` / `false` option.
    pub fn bool(v: bool) -> Self {
        FilterValue::Option(if v { "true" } else { "false" }.to_string())
    }

    /// Range with only a minimum.
    pub fn at_least(min: f64) -> Self {
        FilterValue::Range { min: Some(min), max: None }
    }

    /// Range with only a maximum.
    pub fn at_most(max: f64) -> Self {
        FilterValue::Range { min: None, max: Some(max) }
    }

    /// Range matching exactly one value.
    pub fn exactly(v: f64) -> Self {
        FilterValue::Range { min: Some(v), max: Some(v) }
    }

    /// JSON sent to the API; `None` when the value is empty and the filter must be left out.
    pub fn json(&self) -> Option<Value> {
        let mut m = Map::new();
        let range = |m: &mut Map<String, Value>, min: &Option<f64>, max: &Option<f64>| {
            if let Some(v) = min {
                m.insert("min".into(), num_json(*v));
            }
            if let Some(v) = max {
                m.insert("max".into(), num_json(*v));
            }
        };
        match self {
            FilterValue::Range { min, max } => range(&mut m, min, max),
            FilterValue::Option(o) => {
                if !o.is_empty() {
                    m.insert("option".into(), json!(o));
                }
            }
            FilterValue::OptionRange { option, min, max } => {
                if let Some(o) = option.as_deref().filter(|o| !o.is_empty()) {
                    m.insert("option".into(), json!(o));
                }
                range(&mut m, min, max);
            }
            FilterValue::Sockets(s) => {
                for (k, v) in [("r", s.r), ("g", s.g), ("b", s.b), ("w", s.w)] {
                    if let Some(v) = v {
                        m.insert(k.into(), json!(v));
                    }
                }
                range(&mut m, &s.min, &s.max);
            }
            FilterValue::Input(text) => {
                if !text.trim().is_empty() {
                    m.insert("input".into(), json!(text.trim()));
                }
            }
        }
        (!m.is_empty()).then_some(Value::Object(m))
    }
}

/// One filter of a query, addressed by the schema's group and filter ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradeFilter {
    /// Group id, e.g. `heist_filters`.
    pub group: String,
    /// Filter id, e.g. `heist_wings`.
    pub id: String,
    /// Display text.
    pub text: String,
    pub value: FilterValue,
    /// Only enabled filters are sent.
    pub enabled: bool,
    /// The item's own number for this filter, so the UI can show it beside the inputs and offer "reset".
    pub item_value: Option<f64>,
}
