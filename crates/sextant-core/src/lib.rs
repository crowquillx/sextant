//! Pure game logic of Sextant: clipboard item parsing, trade stat matching and trade query building
//! for Path of Exile 1 and 2.
//!
//! ```no_run
//! use sextant_core::{Game, GameData, PriceQuery, Profile, QueryDefaults, parse_item};
//!
//! # fn demo(stats: &str, items: &str, statics: &str, clipboard: &str) -> Result<(), Box<dyn std::error::Error>> {
//! let data = GameData::from_json(Game::Poe2, stats, items, statics)?;
//! let item = parse_item(clipboard, Game::Poe2, &data)?;
//! let query = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
//! let body = match query.to_exchange_json() {
//!     Some(exchange) => exchange, // POST /api/trade2/exchange/poe2/{league}
//!     None => query.to_trade_json(), // POST /api/trade2/search/poe2/{league}
//! };
//! # let _ = body;
//! # Ok(())
//! # }
//! ```

pub mod build;
pub mod category;
pub mod compare;
pub mod craft;
pub mod data;
pub mod dust;
pub mod filters;
pub mod game;
pub mod importance;
pub mod item;
pub mod links;
pub mod locale;
pub mod map_danger;
pub mod mapregex;
pub mod modref;
pub mod pseudo;
pub mod query;
pub mod sheets;
pub mod stats;
pub mod tree;
mod versions;

pub use build::{
    Build, BuildError, BuildFileExport, BuildInput, BuildItem, BuildSource, Gem, ItemSet, RemoteBuild, RemoteFormat, SkillGroup, TreeSpec, classify,
    decode_pob_code, parse_build, parse_build_file, parse_pob_code, parse_pob_xml, parse_remote, parse_solved_exile_page, to_build_file,
};
pub use build::{
    BuildExtras, BuildOrigin, CharacterEntry, ConfigSet, SkillSet, TimelessEdit, encode_pob_code, parse_character,
    parse_character_list, parse_mobalytics_stages, title_level_range, title_level_ranges, to_build_file_with,
};
pub use category::{category_table, trade_category};
pub use compare::{CompareStat, ItemNumbers, SlotComparison, StatDiff, compare_with_set};
pub use data::{DataError, GameData, ItemEntry, StatEntry, StaticEntry};
pub use filters::{FilterDef, FilterGroupDef, FilterKind, FilterOption, FilterSchema, FilterValue, SocketFilter, TradeFilter};
pub use game::Game;
pub use importance::{Importance, range_importance, stat_importance};
pub use item::{
    Affix, ClusterJewelInfo, DamageRange, Defences, DpsSummary, FlaskInfo, FlaskKind, GemInfo, HeistInfo, Influence, ItemFlags, LogbookArea, MapInfo,
    ModInfo, ModKind, Modifier, ParseError, ParsedItem, PriceNote, Property, Rarity, Requirements, RollRange, Sockets, StackSize, WeaponStats,
    parse_item,
};
pub use dust::{Dust, dust_value};
pub use links::{TradeLink, TradeLinkError, craft_of_exile_url, parse_trade_link, poedb_url, trade_exchange_path, trade_exchange_url, trade_search_path, trade_site_url, wiki_url};
pub use map_danger::{
    DangerRule, MapCheck, MapModRule, MapModWarning, MapProfile, ModGroup, ProfileReason, ProfileSuggestion, RuleError, RuleSet, Severity, analyze_map_mods, check_map,
    classify_map_line, default_danger_rules, map_mod_rule, map_mod_rules, suggest_profile, validate_rules,
};
pub use mapregex::{
    CONSERVATIVE_SEARCH_LIMIT, EXTENDED_SEARCH_LIMIT, MapDanger, MapMod, MapNumber, RegexResult, SearchExpr, at_least_term, build_regex, build_regex_full, build_regex_with,
    dangerous_mods, dangerous_mods_at_least, map_background, map_mods, map_numbers, mod_ratings,
    search_limit, search_matches, wanted_mods,
};
pub use modref::{
    BaseEntry, BaseMods, BaseProps, Coverage, ExistingMod, ItemMarks, ItemModLine, ModEntry, ModFamily, ModRefError, ModStat, ModTable, ModTableBuilder, ModTier, OtherMod,
    StatTranslations, TextSource, Translation, influence_tags, item_mod_lines, rune_tags, strip_markup, text_template,
};
pub use item::{SanctumInfo, SocketColours, TempleRoom, UltimatumInfo, parse_fraction};
pub use pseudo::{PseudoKind, PseudoStat, compute_item_pseudos, compute_pseudos, is_supported_pseudo, supported_pseudo_ids};
pub use query::{ExchangeError, ExchangeLots, MarketTarget, StatGroup, StatGroupKind, default_exchange_have, exchange_lots, price_currency_options, resolve_exchange, resolve_exchange_paying};
pub use query::{
    CheckKind, ExchangeQuery, ListedWithin, ListingStatus, MiscFilters, PriceFilter, PriceQuery, Profile, QueryDefaults, RangeFilter, StatFilter, StatSource,
};
pub use sheets::{LAB_HOME_URL, LabDifficulty, Sheet, SheetHit, SheetRow, SheetTone, lab_url, search_all_sheets, search_sheets, sheet, sheets};
pub use stats::{MatchContext, StatMatch, match_stat};
pub use tree::{
    Allocation, ArcSpec, Bounds, DrawEdge, DrawNode, MasteryEffect, NodeKind, NodeOption, PassiveTree, RadiusClass, TreeAscendancy, TreeClass, TreeError,
    TreeGroup, TreeLayout, TreeLink, TreeNode, orbit_angles_degrees, parse_mastery_effects,
};
pub use tree::{
    ClusterGraph, ExpansionJewel, Granted, ImportedClusterNode, LevellingStep, LooseNode, NodeOverlay, NodeOverride, SocketedJewel, SpriteRef, SpriteSheet, SummaryEntry,
    TextureArray, TreeDiff, TreeImage, TreePoints, TreeSummary,
};
