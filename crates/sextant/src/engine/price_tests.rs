//! Tests of the price check, trade search and market code on recorded trade site, poe.ninja and
//! poeprices.info answers and on item texts copied from the game.

use std::path::Path;

use serde_json::Value;
use sextant_core::query::ListingStatus;
use sextant_core::{FilterSchema, Game, GameData, ParsedItem, PriceQuery, Profile, QueryDefaults, StatGroupKind, parse_item};
use sextant_net::{ExchangeListing, Listing, NetError, PriceIndex, SearchResult};

use super::*;
use crate::engine::listing::{RowOpts, exchange_rows, listing_rows, offer_row, row_action};
use crate::engine::translate::{self, ViewCtx};

fn root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn data(game: Game) -> GameData {
    let p = if game == Game::Poe1 { "trade" } else { "trade2" };
    GameData::from_json(game, &read(&format!("testdata/api/{p}_data_stats.json")), &read(&format!("testdata/api/{p}_data_items.json")), &read(&format!("testdata/api/{p}_data_static.json"))).unwrap()
}

fn schema(game: Game) -> FilterSchema {
    let p = if game == Game::Poe1 { "trade" } else { "trade2" };
    FilterSchema::from_json(game, &read(&format!("crates/sextant-core/testdata/{p}_data_filters.json"))).unwrap()
}

fn item(data: &GameData, name: &str) -> ParsedItem {
    parse_item(&read(&format!("testdata/items/poe1/{name}")), Game::Poe1, data).unwrap()
}

fn fetched(name: &str) -> Vec<Listing> {
    sextant_net::trade::parse_fetch(&read(&format!("testdata/net/{name}"))).unwrap()
}

fn exchange(name: &str) -> Vec<ExchangeListing> {
    sextant_net::trade::parse_exchange(&read(&format!("testdata/net/{name}"))).unwrap().listings
}

/// The recorded search answer: 20 ids of 83 matches.
fn search() -> SearchResult {
    let v: Value = serde_json::from_str(&read("testdata/net/poe1_search.json")).unwrap();
    SearchResult {
        id: v["id"].as_str().unwrap().to_owned(),
        total: v["total"].as_u64().unwrap(),
        result: v["result"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()).collect(),
        ..SearchResult::default()
    }
}

fn results(listings: Vec<Listing>, search: SearchResult, fetched: usize) -> Results {
    Results {
        game: Game::Poe1,
        league: "Standard".into(),
        id: search.id.clone(),
        total: search.total,
        search,
        fetched,
        listings,
        row_index: Vec::new(),
        exchange: Vec::new(),
        bulk: false,
        wanted: None,
        confirm: None,
        fetch_note: None,
    }
}

// ---- the query the trade site is sent after the user edits it -------------------------------------

#[test]
fn ui_edits_end_up_in_the_trade_query() {
    let (data, schema) = (data(Game::Poe1), schema(Game::Poe1));
    let item = item(&data, "helmet_havoc_ward.txt");
    let mut q = PriceQuery::suggest(&item, Profile::ExactMatch, &QueryDefaults::default());
    let mut pinned = Vec::new();
    let ctx = ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &[] };

    // Add a stat by search, a count group, and move the new stat into it.
    let hit = data.search_stats("increased movement speed", 10).into_iter().next().expect("the stat list knows movement speed").id.clone();
    translate::apply_op(&mut q, &QueryOp::AddStat(hit.clone()), &ctx, &mut pinned).unwrap();
    let count = StatGroupKind::ALL.iter().position(|k| *k == StatGroupKind::Count).unwrap();
    translate::apply_op(&mut q, &QueryOp::AddGroup(count), &ctx, &mut pinned).unwrap();
    let added = q.stats.len() - 1;
    translate::apply_op(&mut q, &QueryOp::StatGroup { stat: added, group: 1 }, &ctx, &mut pinned).unwrap();
    assert!(translate::apply_op(&mut q, &QueryOp::AddStat(hit.clone()), &ctx, &mut pinned).is_err(), "the same stat is not added twice");

    // Add a filter the typed query has no field for, from the site's own list.
    let extra = schema.filters().find(|f| translate::typed_filter(Game::Poe1, &f.group, &f.id).is_none() && f.kind == sextant_core::FilterKind::Range).expect("the site lists range filters the app has no field for");
    let (group, id) = (extra.group.clone(), extra.id.clone());
    translate::apply_op(&mut q, &QueryOp::AddFilter { group: group.clone(), id: id.clone() }, &ctx, &mut pinned).unwrap();

    // Now what the panel sends with Search: values typed into the fields.
    let view = translate::query_view(Some(&item), &q, &ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &pinned });
    assert_eq!(view.groups.len(), 2);
    assert!(view.stats[added].custom && view.stats[added].group == 1);
    let row = view.filters.iter().position(|f| f.group == group && f.id == id).expect("the added filter has a row");
    assert_eq!(view.filters[row].editor, FilterEditor::Range);
    let mut edits = QueryEdits {
        stats: view.stats.iter().map(|s| (s.enabled, s.min, s.max)).collect(),
        toggles: view.toggles.iter().map(|t| t.state).collect(),
        ranges: view.ranges.iter().map(|r| (r.enabled, r.min, r.max)).collect(),
        choices: view.choices.iter().map(|c| c.selected).collect(),
        weights: view.stats.iter().map(|s| s.weight).collect(),
        groups: view.groups.iter().map(|g| (g.enabled, g.min, g.max)).collect(),
        filters: view.filters.iter().map(|f| FilterEdit { enabled: f.enabled, min: f.min, max: f.max, option: f.option.clone(), text: f.text.clone(), sockets: f.sockets }).collect(),
        price_min: None,
        price_max: Some(80.0),
        account: " SomeSeller#1234 ".into(),
        exchange: None,
    };
    edits.stats[added] = (true, Some(25.0), None);
    edits.groups[1] = (true, Some(1.0), None);
    edits.filters[row] = FilterEdit { enabled: true, min: Some(3.0), max: Some(9.0), ..Default::default() };
    let currency = view.choices.iter().position(|c| c.id == "currency").unwrap();
    let chaos = translate::currency_choices(Game::Poe1, &ctx).iter().position(|(id, _)| id == "chaos").expect("the site offers chaos");
    edits.choices[currency] = chaos;
    let status = view.choices.iter().position(|c| c.id == "status").unwrap();
    edits.choices[status] = ListingStatus::ALL.iter().position(|s| *s == ListingStatus::Securable).unwrap();
    translate::apply_edits(&mut q, &view, &edits, &ctx).unwrap();

    let body = q.to_trade_json();
    assert_eq!(body["query"]["status"]["option"], "securable");
    let stats = body["query"]["stats"].as_array().unwrap();
    assert_eq!(stats.len(), 2, "the default group and the count group: {stats:?}");
    let count_group = stats.iter().find(|g| g["type"] == "count").expect("a count group");
    assert_eq!(count_group["value"]["min"], 1.0);
    let member = &count_group["filters"][0];
    assert_eq!(member["id"], hit.as_str());
    assert_eq!(member["value"]["min"], 25.0);
    let filters = &body["query"]["filters"];
    assert_eq!(filters[&group]["filters"][&id]["min"], 3.0);
    assert_eq!(filters[&group]["filters"][&id]["max"], 9.0);
    let trade = &filters["trade_filters"]["filters"];
    assert_eq!(trade["price"]["max"], 80.0);
    assert_eq!(trade["price"]["option"], "chaos");
    assert_eq!(trade["account"]["input"], "SomeSeller#1234");

    // Removing the group puts its stat back; removing the filter takes it out of the query.
    translate::apply_op(&mut q, &QueryOp::RemoveGroup(1), &ctx, &mut pinned).unwrap();
    translate::apply_op(&mut q, &QueryOp::RemoveFilter(row), &ctx, &mut pinned).unwrap();
    let body = q.to_trade_json();
    assert_eq!(body["query"]["stats"].as_array().unwrap().len(), 1);
    assert!(body["query"]["filters"][&group]["filters"].get(&id).is_none());
    // A stat read from the item cannot be removed, only switched off.
    let before = q.stats.len();
    translate::apply_op(&mut q, &QueryOp::RemoveStat(0), &ctx, &mut pinned).unwrap();
    assert_eq!(q.stats.len(), before);
    translate::apply_op(&mut q, &QueryOp::RemoveStat(added), &ctx, &mut pinned).unwrap();
    assert_eq!(q.stats.len(), before - 1);
}

#[test]
fn every_filter_of_the_site_can_be_added_and_gets_an_editor() {
    for game in Game::ALL {
        let (data, schema) = (data(game), schema(game));
        let ctx = ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &[] };
        let catalog = translate::filter_catalog(&schema);
        assert!(catalog.len() > 30, "{game:?}: {} filters", catalog.len());
        for choice in &catalog {
            let mut q = PriceQuery::empty(game, &QueryDefaults::default());
            let mut pinned = Vec::new();
            translate::apply_op(&mut q, &QueryOp::AddFilter { group: choice.group.clone(), id: choice.id.clone() }, &ctx, &mut pinned).unwrap_or_else(|e| panic!("{game:?} {}.{}: {e}", choice.group, choice.id));
            let view = translate::query_view(None, &q, &ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &pinned });
            // Either the filter is one of the app's own fields (a range, a chip, a choice), or it has a row.
            let own = translate::typed_filter(game, &choice.group, &choice.id).is_some();
            let row = view.filters.iter().find(|f| f.group == choice.group && f.id == choice.id);
            assert!(own || row.is_some(), "{game:?} {}.{} ({}) is nowhere in the editor", choice.group, choice.id, choice.label);
            if let Some(row) = row {
                let def = schema.find(&choice.group, &choice.id).unwrap();
                if matches!(row.editor, FilterEditor::Option | FilterEditor::OptionRange) {
                    assert_eq!(row.options.len(), def.options.len(), "{}.{} keeps every option", choice.group, choice.id);
                }
            }
        }
    }
}

#[test]
fn items_with_league_content_search_by_it() {
    let (data, schema) = (data(Game::Poe1), schema(Game::Poe1));
    let ctx = ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &[] };
    for (file, group) in [("synthetic_inscribed_ultimatum_unique.txt", "ultimatum_filters"), ("synthetic_sanctum_forbidden_tome_in_progress.txt", "sanctum_filters"), ("heist_contract_records_office.txt", "heist_filters")] {
        let item = item(&data, file);
        let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
        let view = translate::query_view(Some(&item), &q, &ctx);
        let rows: Vec<&FilterRow> = view.filters.iter().filter(|f| f.group == group).collect();
        assert!(!rows.is_empty(), "{file}: the editor shows the {group} the item was read with; extra: {:?}", q.filters.extra);
        assert!(rows.iter().all(|r| !r.label.is_empty()), "{file}: rows are named from the site's list");
        let body = q.to_trade_json();
        let sent = rows.iter().filter(|r| r.enabled).count();
        assert_eq!(body["query"]["filters"][group]["filters"].as_object().map(|o| o.len()).unwrap_or(0) > 0, sent > 0, "{file}: enabled rows are what is sent");
    }
}

// ---- paging ---------------------------------------------------------------------------------------

#[test]
fn paging_follows_the_search_result() {
    let s = search();
    assert_eq!((s.result.len(), s.total), (20, 83));
    let first = s.page(0, 10).to_vec();
    assert_eq!(first, s.result[..10]);
    assert_eq!(s.remaining_after(10), 10);
    assert_eq!(s.page(10, 100), &s.result[10..]);
    assert!(s.page(20, 10).is_empty());
    assert_eq!(s.not_returned(), 63);

    // Five listings loaded of the first ten asked for.
    let mut r = results(fetched("poe1_fetch.json"), s.clone(), 10);
    let (view, summary) = results_view(&mut r, None, true);
    assert!(view.can_load_more);
    assert_eq!((view.remaining, view.not_returned, view.total), (10, 63, 83));
    assert_eq!(r.row_index.len(), view.listings.len());
    assert!(summary.is_some());

    // Everything asked for: nothing more to load, but the site still holds back 63.
    r.fetched = 20;
    let (view, _) = results_view(&mut r, None, true);
    assert!(!view.can_load_more);
    assert_eq!((view.remaining, view.not_returned), (0, 63));
}

#[test]
fn a_fetch_that_stopped_early_keeps_its_listings_and_says_why() {
    let mut r = results(fetched("poe1_fetch.json"), search(), 10);
    r.fetch_note = Some("Loading the listings stopped early: Rate limited by the trade site: wait 8s. Use “Load more” for the rest.".into());
    r.search.inexact = true;
    r.listings[1].gone = true;
    let (view, _) = results_view(&mut r, None, true);
    assert!(!view.listings.is_empty());
    assert!(view.notes.iter().any(|(n, t)| n.contains("stopped early") && *t == Tone::Warn));
    assert!(view.notes.iter().any(|(n, _)| n.contains("relaxed")));
    assert!(view.notes.iter().any(|(n, _)| n.starts_with("1 listing was sold or removed")));
    assert!(view.listings.iter().any(|l| l.gone));
}

// ---- what a listing's button does -------------------------------------------------------------------

/// A token shaped like the site's: a JWT whose payload carries `exp`.
fn token(exp: u64) -> String {
    // Unpadded URL-safe base64, as in a JWT.
    let b64 = |s: &str| {
        const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in s.as_bytes().chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
            for i in 0..=chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
        }
        out
    };
    format!("{}.{}.sig", b64("{\"alg\":\"HS256\"}"), b64(&format!("{{\"exp\":{exp}}}")))
}

#[test]
fn the_row_button_follows_what_the_listing_allows() {
    let listings = fetched("poe1_fetch.json");
    let plain = listings.iter().find(|l| l.whisper.is_some()).expect("recorded listings carry whispers").clone();
    assert_eq!(row_action(&plain, true), RowAction::Whisper, "signed out: paste the whisper");

    let mut direct = plain.clone();
    direct.whisper_token = Some(token(4_000_000_000));
    assert_eq!(row_action(&direct, true), RowAction::DirectWhisper);
    assert_eq!(row_action(&direct, false), RowAction::Whisper, "the setting keeps whispers in game chat");
    assert_eq!(direct.token_expires_at(), Some(4_000_000_000));

    let mut buyout = direct.clone();
    buyout.hideout_token = Some(token(1_700_000_000));
    assert_eq!(row_action(&buyout, false), RowAction::Travel, "an instant buyout is bought in the hideout");
    assert_eq!(buyout.token_expires_at(), Some(1_700_000_000), "the travel token's expiry is the one that counts");

    let mut bare = plain.clone();
    bare.id = "another-listing".into();
    bare.whisper = None;
    assert_eq!(row_action(&bare, true), RowAction::Site);
    bare.whisper_token = Some(token(4_000_000_000));
    assert_eq!(row_action(&bare, false), RowAction::DirectWhisper, "with nothing to paste the token is the only whisper");

    // The rows carry the same decision, and the listing awaiting confirmation is marked.
    let id = buyout.id.clone();
    let (rows, index) = listing_rows(&[buyout, bare], 1_800_000_000, RowOpts { direct_whisper: false, confirm: Some(&id), league: "Standard" });
    assert_eq!(rows.len(), index.len());
    assert_eq!(rows[0].action, RowAction::Travel);
    assert!(rows[0].confirm && !rows[1].confirm);
}

#[test]
fn listing_rows_say_what_a_buyer_needs() {
    for file in ["poe1_fetch.json", "poe1_fetch_crafted.json", "poe1_fetch_cluster.json", "poe2_fetch.json", "poe2_fetch_runes.json"] {
        let listings = fetched(file);
        let (rows, index) = listing_rows(&listings, 1_800_000_000, RowOpts { direct_whisper: true, confirm: None, league: "Standard" });
        assert!(!rows.is_empty(), "{file}");
        for (row, i) in rows.iter().zip(&index) {
            let l = &listings[*i];
            let all: String = row.lines.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n");
            assert!(all.contains(&l.account), "{file}: the seller's account is named");
            // Every modifier line of the item is in the detail, under its kind.
            for m in &l.item.mods {
                let first = m.text.lines().next().unwrap_or("");
                assert!(row.lines.iter().any(|(k, t)| k != "info" && k != "prop" && t.contains(first)), "{file}: “{first}” is missing from the row");
            }
            assert_eq!(row.price.as_ref().map(|p| p.amount), l.price.as_ref().map(|p| p.amount));
        }
    }
    // Different items in one result are told apart by name.
    let crafted = fetched("poe1_fetch_crafted.json");
    let (rows, index) = listing_rows(&crafted, 1_800_000_000, RowOpts::default());
    for (row, i) in rows.iter().zip(&index) {
        assert_eq!(row.name, crafted[*i].item.full_name(), "mixed results name each item");
    }
}

// ---- bulk exchange ----------------------------------------------------------------------------------

#[test]
fn exchange_lots_are_whole_and_within_stock() {
    let listings = exchange("poe1_exchange.json");
    assert!(!listings.is_empty());
    // The first recorded offer: 899 chaos for 1 divine, 216 in stock.
    let o = &listings[0].offers[0];
    assert_eq!((o.pay_amount, o.get_amount, o.stock), (899.0, 1.0, Some(216)));
    let one = offer_row(0, o, None);
    assert_eq!((one.lots, one.receive, one.pay, one.covers), (1, 1.0, 899.0, true));
    assert_eq!(one.unit, Money { amount: 899.0, currency: "chaos".into() });
    let forty = offer_row(0, o, Some(40));
    assert_eq!((forty.lots, forty.receive, forty.pay, forty.covers), (40, 40.0, 35_960.0, true));
    let too_many = offer_row(0, o, Some(500));
    assert_eq!((too_many.lots, too_many.receive, too_many.covers), (216, 216.0, false), "stock caps the lots, and the row says it falls short");

    let rows = exchange_rows(&listings, 1_800_000_000, Some(40), RowOpts { league: "Standard", ..RowOpts::default() });
    assert_eq!(rows.len(), listings.len(), "one row per seller, in the site's order");
    for (row, l) in rows.iter().zip(&listings) {
        assert_eq!(row.offers.len(), l.offers.len(), "every offer of the seller is listed");
        let best = &row.offers[0];
        assert_eq!(row.price.as_ref().unwrap().amount, best.unit.amount);
        assert!(row.offers.iter().all(|o| best.unit.amount <= o.unit.amount + 1e-9), "best offer first");
        // The whisper for that quantity names the same amounts the row shows.
        if let Some((text, lots)) = l.whisper_for_quantity(best.index, 40.0) {
            assert_eq!(lots, u64::from(best.lots));
            assert!(text.contains(&fmt_amount(best.receive)) && text.contains(&fmt_amount(best.pay)), "{text} vs {best:?}");
        }
    }
}

#[test]
fn market_requests_come_from_what_was_typed() {
    let data = data(Game::Poe1);
    let defaults = QueryDefaults::default();

    // Something the bulk exchange lists goes there.
    let (title, body) = market_body(&data, "Divine Orb", &defaults);
    let Body::Exchange(b) = body else { panic!("currency is a bulk exchange search") };
    assert_eq!(title, "Divine Orb");
    assert_eq!(b["query"]["want"][0], "divine");

    // A unique is searched by its name and base, not as a loose term.
    let (_, body) = market_body(&data, "Headhunter", &defaults);
    let Body::Search(b) = body else { panic!("a unique is an item search") };
    assert_eq!(b["query"]["name"], "Headhunter");
    assert_eq!(b["query"]["type"], "Leather Belt");
    assert!(b["query"].get("term").is_none());

    // Anything else is left to the trade site's own matching.
    let (title, body) = market_body(&data, "zzz not an item", &defaults);
    let Body::Search(b) = body else { panic!() };
    assert_eq!((title.as_str(), b["query"]["term"].as_str()), ("zzz not an item", Some("zzz not an item")));
}

#[test]
fn exchange_requests_carry_quantity_and_options() {
    let data = data(Game::Poe1);
    let defaults = QueryDefaults::default();
    let options = ExchangeOptions { have: "chaos".into(), quantity: Some(40), include_unfulfillable: true, collapse: true };
    let (title, body) = exchange_body(&data, "divine", &options, &defaults).unwrap();
    assert_eq!(title, "40 × Divine Orb for Chaos Orb");
    assert_eq!(body.wanted(), Some(40));
    let Body::Exchange(b) = body else { panic!() };
    assert_eq!(b["query"]["have"][0], "chaos");
    assert_eq!(b["query"]["want"][0], "divine");
    assert_eq!(b["query"]["minimum"], 40);
    assert_eq!(b["query"]["collapse"], true);
    assert_eq!(b["query"]["fulfillable"], Value::Null, "sellers short of stock are included by sending null");

    // Names work as well as ids; an empty "have" takes the user's usual currencies.
    let mine = QueryDefaults { exchange_have: vec!["divine".into(), "exalted".into()], ..QueryDefaults::default() };
    let (_, body) = exchange_body(&data, "Chaos Orb", &ExchangeOptions::default(), &mine).unwrap();
    let Body::Exchange(b) = body else { panic!() };
    assert_eq!(b["query"]["have"], serde_json::json!(["divine", "exalted"]));
    assert!(b["query"].get("minimum").is_none(), "no quantity asked: one lot");

    // What is being bought is never offered as payment, and nonsense is refused in words.
    let (_, body) = exchange_body(&data, "divine", &ExchangeOptions::default(), &mine).unwrap();
    let Body::Exchange(b) = body else { panic!() };
    assert_eq!(b["query"]["have"], serde_json::json!(["exalted"]));
    let e = exchange_body(&data, "", &ExchangeOptions::default(), &defaults).err().expect("nothing wanted is an error");
    assert!(!e.is_empty() && !e.contains("“”"), "{e}");
    assert!(exchange_body(&data, "no such currency", &options, &defaults).is_err());
}

// ---- the session never shows -------------------------------------------------------------------------

#[test]
fn the_session_is_scrubbed_from_everything_shown() {
    const SESSION: &str = "0123456789abcdef0123456789abcdef";
    let errors = [
        NetError::Http { status: 400, message: format!("bad cookie POESESSID={SESSION}") },
        NetError::Api { code: 2, message: format!("Invalid query for session {SESSION}") },
        NetError::Offline(format!("https://www.pathofexile.com/api/trade/search?POESESSID={SESSION}")),
        NetError::SessionRequired,
        NetError::SessionExpired,
    ];
    for e in &errors {
        let shown = scrub_secret(error_text(e), Some(SESSION));
        assert!(!shown.contains(SESSION), "{shown}");
        assert!(!shown.is_empty());
    }
    assert_eq!(scrub_secret(format!("x {SESSION} y"), Some(SESSION)), "x <redacted> y");
    assert_eq!(scrub_secret("nothing here".into(), Some(SESSION)), "nothing here");
    assert_eq!(scrub_secret("no session stored".into(), None), "no session stored");
    assert_eq!(scrub_secret("empty secret".into(), Some("")), "empty secret");
    // The two session errors point at where to fix it, and name no value.
    assert!(error_text(&NetError::SessionRequired).contains("Settings"));
    assert!(error_text(&NetError::SessionExpired).contains("Settings"));
    // The links opened in the browser are built from the search id alone.
    let r = results(Vec::new(), search(), 0);
    let url = site_url(&r);
    assert!(url.starts_with("https://www.pathofexile.com/trade/search/Standard/") && !url.contains("POESESSID") && !url.contains('?'), "{url}");
}

// ---- price data ---------------------------------------------------------------------------------------

fn ninja_index() -> PriceIndex {
    let mut index = PriceIndex::new(Game::Poe1, "Standard");
    index.add_exchange_overview("Currency", &read("testdata/net/ninja_poe1_exchange_currency.json")).unwrap();
    for (category, file) in [("UniqueArmour", "ninja_poe1_item_uniquearmour.json"), ("UniqueAccessory", "ninja_poe1_item_uniqueaccessory.json"), ("SkillGem", "ninja_poe1_item_skillgem.json")] {
        index.add_item_overview(category, &read(&format!("testdata/net/{file}"))).unwrap();
    }
    index
}

#[test]
fn ninja_prices_or_the_reason_there_is_none() {
    let data = data(Game::Poe1);
    let index = ninja_index();

    let chaos = item(&data, "currency_exalted_orb.txt");
    let e = ninja_estimate(&chaos, &index).expect("poe.ninja prices Exalted Orbs");
    assert_eq!(e.source, "poe.ninja");
    assert!(e.value.starts_with("≈ "), "{}", e.value);

    // A rare has no poe.ninja price, and the panel says so instead of showing nothing.
    let rare = item(&data, "helmet_havoc_ward.txt");
    let why = ninja_estimate(&rare, &index).expect_err("rares are not on poe.ninja");
    assert!(why.starts_with("poe.ninja does not price this"), "{why}");

    // Every unique of the fixtures either gets a price or a stated reason; an ambiguous match is flagged.
    for file in ["bodyarmour_carcass_jack.txt", "helmet_starkonjas_head.txt", "accessory_ventor_gamble.txt", "accessory_atziris_foible.txt"] {
        match ninja_estimate(&item(&data, file), &index) {
            Ok(e) => assert!(e.notes.is_empty() || e.tone == Tone::Warn, "{file}: a note about the price comes with a warning tone"),
            Err(why) => assert!(why.contains("poe.ninja"), "{file}: {why}"),
        }
    }

    // Path of Exile 2: poe.ninja has no unique or gem prices at all.
    let mut unique = item(&data, "bodyarmour_carcass_jack.txt");
    unique.game = Game::Poe2;
    let why = ninja_estimate(&unique, &PriceIndex::new(Game::Poe2, "Standard")).err().unwrap();
    assert!(why.contains("Path of Exile 2") && why.contains("uniques"), "{why}");
}

#[test]
fn the_footer_tells_how_old_and_how_complete_the_prices_are() {
    let mut index = ninja_index();
    let (fresh, tone) = price_footer(&index);
    assert!(fresh.contains("Standard") && fresh.contains("just updated") && tone == Tone::Neutral, "{fresh}");

    index.fetched_at = index.fetched_at.saturating_sub(5 * 3600 + 600);
    index.stale = true;
    index.refresh_error = Some("poe.ninja is unreachable".into());
    index.type_errors = vec![("SkillGem".into(), "HTTP 500".into())];
    index.missing_types = vec!["SkillGem".into(), "Memory".into()];
    let (old, tone) = price_footer(&index);
    assert_eq!(tone, Tone::Warn);
    assert!(old.contains("5h 10m old"), "{old}");
    assert!(old.contains("out of date: refreshing failed (poe.ninja is unreachable)"), "{old}");
    assert!(old.contains("failed to download: SkillGem (HTTP 500)"), "{old}");
    assert!(old.contains("no data for: Memory") && !old.contains("no data for: SkillGem"), "a failed type is not also reported as empty: {old}");

    // An estimate from stale prices says so on the card.
    let data = data(Game::Poe1);
    let e = ninja_estimate(&item(&data, "currency_exalted_orb.txt"), &index).unwrap();
    assert_eq!(e.tone, Tone::Warn);
    assert!(e.notes.iter().any(|n| n.contains("old")), "{:?}", e.notes);
}

#[test]
fn poeprices_answers_keep_their_caveats() {
    let sure = sextant_net::poeprices::parse_estimate(&read("testdata/net/poeprices_sample.json")).unwrap();
    let card = poeprices_estimate(&sure).expect("a prediction");
    assert!(card.detail.starts_with("confidence "));
    assert!(card.notes.iter().any(|n| n.starts_with("Driven by: ")), "the explanation is shown: {:?}", card.notes);

    let unsure = sextant_net::poeprices::parse_estimate(&read("testdata/net/poeprices_warning_exalt.json")).unwrap();
    let card = poeprices_estimate(&unsure).unwrap();
    assert_eq!(card.tone, Tone::Warn);
    assert!(card.detail.contains("unreliable"), "{}", card.detail);
    assert!(card.notes.iter().any(|n| n.contains("Low confidence: few similar items")), "{:?}", card.notes);
    assert!(card.notes.iter().any(|n| n.contains("41%") && n.contains("Lightning Resistance")), "{:?}", card.notes);
}

#[test]
fn a_stack_is_valued_as_a_stack() {
    let s = Summary { median: Money { amount: 150.0, currency: "chaos".into() }, low: 148.0, high: 155.0, sample: 8, histogram: Vec::new(), note: None };
    let e = trade_estimate(&s, 8, Some(12));
    assert!(e.detail.starts_with("stack of 12 ≈ 1800"), "{}", e.detail);
    assert!(!trade_estimate(&s, 8, None).detail.contains("stack"));
}
