//! Tests of the price check, trade search and market code on recorded trade site, poe.ninja and
//! poeprices.info answers and on item texts copied from the game.

use std::path::Path;

use serde_json::Value;
use sextant_core::query::ListingStatus;
use sextant_core::{FilterSchema, Game, GameData, ParsedItem, PriceQuery, Profile, QueryDefaults, StatGroupKind, parse_item};
use sextant_net::{ExchangeListing, Listing, NetError, NinjaClient, PriceIndex, SearchResult};

use super::*;
use crate::engine::listing::{RowOpts, exchange_rows, listing_rows, offer_row, row_action};
use crate::engine::translate::{self, ViewCtx};

/// What the engine does after a failed load of poe.ninja's prices: a view that finds none asks
/// for them again, which without a hold went round without end.
#[test]
fn a_failed_price_load_is_not_repeated_at_once() {
    let at = Instant::now();
    let limited = NetError::RateLimited { retry_after: Duration::from_secs(3600), policy: None, local: false };
    let unknown = NetError::InvalidInput("poe.ninja has no price data for league \"Covenz\"".into());
    let offline = NetError::Offline("no route".into());
    let turn = crate::engine::PRICE_REFRESH;
    assert_eq!((price_wait(&limited), price_wait(&unknown), price_wait(&offline)), (Duration::from_secs(3600), turn, Duration::from_secs(120)));
    let short = NetError::RateLimited { retry_after: Duration::from_secs(5), policy: None, local: false };
    assert_eq!(price_wait(&short), turn, "never sooner than an ordinary refresh");

    let mut hold = PriceHold::default();
    assert!(hold.allows("Covens", at) && !hold.take_due(at));
    hold.note("Covenz", Some(price_wait(&unknown)), at);
    let second = at + Duration::from_secs(1);
    assert!(!hold.allows("Covenz", second) && !hold.take_due(second));
    // Another league is another question.
    assert!(hold.allows("Covens", second));
    assert_eq!(hold.note_text(), "Sextant tries again in 15 minutes.");
    // When the time is up it is tried once more, by the clock or by whoever asks first.
    let later = at + turn;
    assert!(hold.allows("Covenz", later) && hold.take_due(later) && !hold.take_due(later));
    hold.note("Covenz", Some(price_wait(&offline)), later);
    assert_eq!(hold.note_text(), "Sextant tries again in 2 minutes.");
    hold.note("Covenz", None, later);
    assert!(hold.allows("Covenz", later), "after a success nothing is held back");
}

/// A price service that has one answer for everything.
struct Service(Result<(u16, Vec<u8>), ()>, std::sync::atomic::AtomicUsize);

impl sextant_net::Transport for Service {
    fn execute(&self, _: &sextant_net::HttpRequest) -> Result<sextant_net::HttpResponse, NetError> {
        unreachable!("prices are asked for as bytes")
    }

    fn execute_bytes(&self, _: &sextant_net::HttpRequest, _: u64) -> Result<sextant_net::HttpBytes, NetError> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (status, body) = self.0.clone().map_err(|()| NetError::Offline("no route".into()))?;
        Ok(sextant_net::HttpBytes { status, headers: vec![("etag".into(), "\"a\"".into())], body })
    }
}

/// On most starts the prices on disk are old. They come first, and the load goes on: only its
/// end, always the one `Done::Prices`, says how it went and when the next one is due.
#[test]
fn old_prices_come_before_the_network_answers() {
    let dir = std::env::temp_dir().join(format!("sextant-kept-prices-{}", std::process::id()));
    let cache = DataCache::for_prices(&dir);
    let mut old = ninja_index();
    old.tag = "\"a\"".into();
    old.fetched_at -= 7200;
    let old = old.to_json().unwrap();
    // What a load posts: (whether old prices still being renewed, whether it failed).
    let load = |saved: &str, none_yet: bool, answer: Result<(u16, Vec<u8>), ()>| {
        cache.write("ninja_poe1_Standard", saved).unwrap();
        let service = Arc::new(Service(answer, Default::default()));
        let posted = std::cell::RefCell::new(Vec::new());
        load_prices(&NinjaClient::with_transport(service.clone(), ""), &cache, Game::Poe1, "Standard".into(), none_yet, |done| {
            let asked = service.1.load(std::sync::atomic::Ordering::SeqCst);
            posted.borrow_mut().push(match done {
                Done::KeptPrices { game, index } => {
                    assert!(asked == 0 && game == Game::Poe1 && index.league == "Standard" && index.is_refreshing());
                    ("kept", false)
                }
                Done::Prices { league, result, wait, .. } => {
                    assert!(asked == 1 && league == "Standard" && result.is_ok_and(|i| !i.is_refreshing() && i.stale == wait.is_some()));
                    ("loaded", wait.is_some())
                }
                _ => unreachable!(),
            });
        });
        posted.into_inner()
    };
    let pack = include_bytes!("../../../../testdata/net/price_service_poe2.bin").to_vec();
    assert_eq!(load(&old, true, Ok((304, Vec::new()))), [("kept", false), ("loaded", false)]);
    assert_eq!(load(&old, true, Ok((200, pack.clone()))), [("kept", false), ("loaded", false)]);
    assert_eq!(load(&old, true, Err(())), [("kept", false), ("loaded", true)]);
    // Prices already in use are not replaced by older ones, and a damaged file is no price list.
    assert_eq!(load(&old, false, Ok((304, Vec::new()))), [("loaded", false)]);
    assert_eq!(load("{\"game\":\"poe1\"", true, Ok((200, pack))), [("loaded", false)]);
    let _ = std::fs::remove_dir_all(&dir);

    let index = ninja_index();
    assert!(none_loaded(None, "Standard") && none_loaded(Some(&index), "Covens") && !none_loaded(Some(&index), "Standard"));
}

/// The league was changed while old prices of the one before were shown during a load.
#[test]
fn old_prices_do_not_outlive_a_change_of_league() {
    let after = |old: bool, failed: bool, league: &str| {
        let mut index = ninja_index();
        index.stale = old;
        index.refresh_error = failed.then(|| "no route".into());
        let mut loaded = Some(Arc::new(index));
        drop_other_league(&mut loaded, league);
        loaded.is_some()
    };
    assert!(!after(true, false, "Covens"));
    assert!(after(true, false, "Standard"), "still to go by until newer ones are there");
    // Prices whose load has ended stay until the new league's replace them, as they always did.
    assert!(after(false, false, "Covens") && after(true, true, "Covens"));
    drop_other_league(&mut None, "Covens");
}

/// Opening a tab or searching the sales asks for prices each time: those held are kept unless a
/// load could bring others.
#[test]
fn fresh_prices_are_not_loaded_again() {
    let aged = |secs: u64| {
        let mut index = ninja_index();
        index.fetched_at -= secs;
        index
    };
    let refresh = crate::engine::PRICE_REFRESH.as_secs();
    assert!(still_fresh(&aged(0), "Standard") && still_fresh(&aged(refresh - 60), "Standard"));
    assert!(!still_fresh(&aged(refresh), "Standard"), "due");
    assert!(!still_fresh(&aged(0), "Covens"), "another league's");
    // Old ones, whether newer ones are on their way or could not be loaded.
    let mut old = aged(0);
    old.stale = true;
    assert!(!still_fresh(&old, "Standard"));
    old.refresh_error = Some("no route".into());
    assert!(!still_fresh(&old, "Standard"));
    // Dated by a clock that was ahead.
    let mut ahead = aged(0);
    ahead.fetched_at += 86_400;
    assert!(!still_fresh(&ahead, "Standard"));
}

/// Old prices say how old they are and that newer ones are coming, not that something failed;
/// the newer ones then take their place on the open check, whatever either has to say.
#[test]
fn prices_being_renewed_are_marked_old_and_then_replaced() {
    let data = data(Game::Poe1);
    let mut index = ninja_index();
    index.fetched_at -= 7500;
    index.stale = true;
    let (text, tone) = price_footer(&index);
    assert!(text.contains("2h 5m old") && text.contains("loading newer ones") && !text.contains("fail"), "{text}");
    assert_eq!(tone, Tone::Neutral, "nothing to warn of in the status list");
    let orb = item(&data, "currency_exalted_orb.txt");
    let old = ninja_estimate(&orb, &index).unwrap();
    assert_eq!(old.tone, Tone::Warn);
    assert!(old.notes.iter().any(|n| n.contains("2h 5m old") && !n.contains("fail")), "{:?}", old.notes);

    let new = ninja_estimate(&orb, &ninja_index()).unwrap();
    let mut s = PanelState::new(crate::bus::Bus::dead());
    let sources = |s: &PanelState| s.estimates.iter().map(|e| e.source.clone()).collect::<Vec<_>>();
    s.estimates = vec![Estimate { source: "Trade".into(), ..new.clone() }];
    show_ninja(&mut s, Ok(old), Vec::new());
    show_ninja(&mut s, Ok(new.clone()), Vec::new());
    assert_eq!((sources(&s), s.estimates[0].tone), (vec!["poe.ninja".to_owned(), "Trade".to_owned()], new.tone));
    show_ninja(&mut s, Err("not listed".into()), Vec::new());
    assert_eq!((sources(&s), s.est_notes.len()), (vec!["Trade".to_owned()], 1), "an old price does not outlive its listing");
    show_ninja(&mut s, Ok(new), Vec::new());
    assert_eq!((sources(&s).len(), s.est_notes.len()), (2, 0));
}

/// A search the trade site's limits refuse is sent when the wait is over, not forgotten, and
/// never a moment too early.
#[test]
fn a_refused_search_is_sent_when_the_wait_is_over() {
    let now = Instant::now();
    let after = |ms: u64| Some(now + Duration::from_millis(ms));
    assert_eq!((secs_left(now + Duration::from_millis(1), now), secs_left(now + Duration::from_secs(3), now), secs_left(now, now)), (1, 3, 0));
    assert_eq!(hold_step(after(900), true, true, now), HoldStep::Left(1), "under a second is still too early");
    assert_eq!(hold_step(after(0), true, true, now), HoldStep::Send);
    // With the panel hidden it waits, and goes out once somebody looks again.
    assert_eq!(hold_step(after(0), true, false, now), HoldStep::Wait);
    assert_eq!(hold_step(None, true, false, now), HoldStep::Wait);
    assert_eq!(hold_step(None, true, true, now), HoldStep::Send);
    // A list cut short by the limits: nothing is sent, the rest comes with "Load more".
    assert_eq!(hold_step(after(0), false, true, now), HoldStep::Over);
    assert_eq!(hold_step(None, false, true, now), HoldStep::Free);
}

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
        body: None,
        summary: None,
        more_pending: false,
        origin: None,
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
    translate::apply_op(&mut q, &QueryOp::AddStat(hit.clone(), None), &ctx, &mut pinned).unwrap();
    let count = StatGroupKind::ALL.iter().position(|k| *k == StatGroupKind::Count).unwrap();
    translate::apply_op(&mut q, &QueryOp::AddGroup(count), &ctx, &mut pinned).unwrap();
    let added = q.stats.len() - 1;
    translate::apply_op(&mut q, &QueryOp::StatGroup { stat: added, group: 1 }, &ctx, &mut pinned).unwrap();
    assert!(translate::apply_op(&mut q, &QueryOp::AddStat(hit.clone(), None), &ctx, &mut pinned).is_err(), "the same stat is not added twice");
    // A stat with options adds the option picked, not the stat's first one; another option of
    // the same stat is another row.
    let options: Vec<_> = data.search_stats("searing exarch implicit modifier", 40).into_iter().filter(|e| e.option.is_some()).take(2).map(|e| (e.id.clone(), e.option, e.text.clone())).collect();
    assert_eq!(options.len(), 2, "the stat list has option stats");
    for (id, option, text) in &options {
        translate::apply_op(&mut q, &QueryOp::AddStat(id.clone(), *option), &ctx, &mut pinned).unwrap();
        let added = q.stats.last().unwrap();
        assert_eq!((&added.text, added.option), (text, *option));
    }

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
        quantity_typed: false,
    };
    edits.stats[added] = (true, Some(25.0), None);
    edits.groups[1] = (true, Some(1.0), None);
    edits.filters[row] = FilterEdit { enabled: true, min: Some(3.0), max: Some(9.0), ..Default::default() };
    let currency = view.choices.iter().position(|c| c.id == "currency").unwrap();
    let chaos = translate::currency_choices(Game::Poe1, &ctx).iter().position(|(id, _)| id == "chaos").expect("the site offers chaos");
    edits.choices[currency] = chaos;
    let status = view.choices.iter().position(|c| c.id == "status").unwrap();
    edits.choices[status] = ListingStatus::ALL.iter().position(|s| *s == ListingStatus::Securable).unwrap();
    translate::apply_edits(&mut q, &view, &edits, &ctx, &[]).unwrap();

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
fn sellers_without_a_whole_lot_do_not_set_the_bulk_price() {
    let listings = exchange("poe1_exchange.json");
    let mut short = listings[0].clone();
    let o = &mut short.offers[0];
    // 100 divines at a third of the price, but only for all 100 at once, and 5 are left.
    (o.pay_amount, o.get_amount, o.stock) = (30_000.0, 100.0, Some(5));
    short.offers.truncate(1);
    let all: Vec<_> = std::iter::once(short.clone()).chain(listings.iter().take(4).cloned()).collect();
    let rows = exchange_rows(&all, 1_800_000_000, None, RowOpts::default());
    assert_eq!((rows[0].price.as_ref().unwrap().amount, rows[0].offers[0].lots), (300.0, 0));
    let asked = bulk_prices(&rows);
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert!(asked.iter().all(|m| m.amount > 300.0), "{asked:?}");
    // With nobody else on sale the offer is still better than no figure.
    let rows = exchange_rows(&[short], 1_800_000_000, None, RowOpts::default());
    assert_eq!(bulk_prices(&rows).len(), 1);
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

#[test]
fn searching_a_stack_again_asks_no_minimum_until_a_quantity_is_typed() {
    let (data, schema) = (data(Game::Poe1), schema(Game::Poe1));
    let item = item(&data, "currency_clear_oil.txt");
    let mut q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
    let ctx = ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &[] };
    let view = translate::query_view(Some(&item), &q, &ctx);
    let options = view.exchange.clone().expect("a stack of oils is priced on the exchange");
    assert_eq!(options.quantity, Some(5), "the stack held scales the offers");
    let edits = |options: ExchangeOptions| QueryEdits { exchange: Some(options), ..QueryEdits::default() };
    // Search again without touching anything: sellers with fewer than five still count.
    translate::apply_edits(&mut q, &view, &edits(options.clone()), &ctx, &[]).unwrap();
    let ex = q.exchange.as_ref().unwrap();
    assert_eq!((ex.quantity, ex.minimum), (Some(5), None));
    // A typed quantity asks for that much stock.
    translate::apply_edits(&mut q, &view, &edits(ExchangeOptions { quantity: Some(30), ..options.clone() }), &ctx, &[]).unwrap();
    let ex = q.exchange.as_ref().unwrap();
    assert_eq!((ex.quantity, ex.minimum), (Some(30), Some(30)));
    // So does the stack's own number, typed.
    let mut q5 = q.clone();
    q5.exchange.as_mut().unwrap().want_quantity(None);
    q5.exchange.as_mut().unwrap().quantity = Some(5);
    translate::apply_edits(&mut q5, &view, &QueryEdits { quantity_typed: true, ..edits(options.clone()) }, &ctx, &[]).unwrap();
    let ex = q5.exchange.as_ref().unwrap();
    assert_eq!((ex.quantity, ex.minimum), (Some(5), Some(5)));
    // Clearing "pay with" goes back to the currencies the user set as usual.
    let cleared = ExchangeOptions { have: String::new(), ..view.exchange.clone().unwrap() };
    translate::apply_edits(&mut q, &view, &edits(cleared), &ctx, &["divine".to_owned()]).unwrap();
    assert_eq!(q.exchange.as_ref().unwrap().have, vec!["divine"]);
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
    assert!(why.starts_with("poe.ninja does not price rare"), "{why}");

    // Every unique of the fixtures either gets a price or a stated reason; an ambiguous match is flagged.
    for file in ["bodyarmour_carcass_jack.txt", "helmet_starkonjas_head.txt", "accessory_ventor_gamble.txt", "accessory_atziris_foible.txt"] {
        match ninja_estimate(&item(&data, file), &index) {
            Ok(e) => assert!(e.notes.is_empty() || e.tone == Tone::Warn, "{file}: a note about the price comes with a warning tone"),
            Err(why) => assert!(why.contains("poe.ninja"), "{file}: {why}"),
        }
    }

}

/// Which items a check leaves the trade site alone for.
#[test]
fn a_reliable_ninja_price_needs_no_search() {
    let data = data(Game::Poe1);
    let mut index = ninja_index();
    let settled = |i: &ParsedItem, index: &PriceIndex| ninja_settles(i, index, "Standard");
    let orb = item(&data, "currency_exalted_orb.txt");
    assert!(settled(&orb, &index));
    assert!(!ninja_settles(&orb, &index, "Covens"), "prices of another league");
    // Rares have no price, and what a rolled unique is worth is in its rolls.
    for file in ["helmet_havoc_ward.txt", "bodyarmour_carcass_jack.txt", "helmet_starkonjas_head.txt", "accessory_ventor_gamble.txt", "accessory_atziris_foible.txt"] {
        assert!(!settled(&item(&data, file), &index), "{file}");
    }
    index.stale = true;
    assert!(!settled(&orb, &index), "old prices");

    // A gem counts at the level, quality and corruption poe.ninja lists, not near them.
    let mut gems = PriceIndex::new(Game::Poe1, "Standard");
    gems.add_item_overview("SkillGem", &read("testdata/net/ninja_poe1_item_skillgem_transfigured.json")).unwrap();
    let support = |level: u32, quality: u32| parse_item(&format!("Item Class: Support Gems\nRarity: Gem\nMelee Physical Damage Support\n--------\nPhysical, Attack, Melee, Support\nLevel: {level}\nCost & Reservation Multiplier: 140%\nQuality: +{quality}% (augmented)\n--------\nCorrupted"), Game::Poe1, &data).unwrap();
    let exact = support(20, 20);
    let sure = gems.price_item(&priced_item(&exact)).unwrap().entry.confidence != Confidence::Low;
    assert_eq!(settled(&exact, &gems), sure);
    assert!(!settled(&support(17, 20), &gems) && !settled(&support(20, 13), &gems));
}

#[test]
fn an_identical_search_is_answered_with_what_was_found() {
    let at = Instant::now();
    let later = |secs: u64| at + Duration::from_secs(secs);
    let body = serde_json::json!({"query": "a"});
    let found = |secs: u64, fetched: usize| {
        let mut r = results(Vec::new(), search(), fetched);
        r.origin = Some(Origin { body: body.clone(), at: later(secs), similar: None });
        r.more_pending = true;
        r
    };
    let shelf = |r: Results| {
        let mut s = Shelf::default();
        s.keep(Some(r), at);
        s
    };
    let take = |s: &mut Shelf, count: usize, secs: u64| s.take(Game::Poe1, "Standard", &body, count, later(secs));
    assert!(take(&mut shelf(found(0, 10)), 10, 119).is_some_and(|r| !r.more_pending));
    assert!(take(&mut shelf(found(0, 10)), 10, 120).is_none(), "too old");
    assert!(take(&mut shelf(found(0, 10)), 20, 1).is_none(), "the player wants more listings now");
    let mut s = shelf(found(0, 10));
    assert!(s.take(Game::Poe2, "Standard", &body, 10, at).is_none() && s.take(Game::Poe1, "Covens", &body, 10, at).is_none());
    assert!(s.take(Game::Poe1, "Standard", &serde_json::json!({"query": "b"}), 10, at).is_none());
    // The later of two answers counts, whichever is put away last.
    s.keep(Some(found(5, 20)), later(6));
    s.keep(Some(found(0, 10)), later(6));
    assert_eq!(take(&mut s, 10, 7).map(|r| r.fetched), Some(20));
    assert!(take(&mut s, 10, 7).is_none());
    // One without an origin (the Market tab's, another session's) is not kept.
    s.keep(Some(results(Vec::new(), search(), 10)), at);
    assert!(s.0.is_empty());
}

/// The same name is several things to poe.ninja: the gem it is made from, its Foulborn version,
/// a quality the item text does not mention.
#[test]
fn ninja_prices_are_for_exactly_this_item() {
    let data = data(Game::Poe1);
    let mut index = PriceIndex::new(Game::Poe1, "Covens");
    index.add_exchange_overview("Currency", &read("testdata/net/ninja_poe1_exchange_currency_covens.json")).unwrap();
    for (category, file) in [("SkillGem", "ninja_poe1_item_skillgem_transfigured.json"), ("UniqueArmour", "ninja_poe1_item_uniquearmour_foulborn.json"), ("Map", "ninja_poe1_item_map.json")] {
        index.add_item_overview(category, &read(&format!("testdata/net/{file}"))).unwrap();
    }
    let priced = |i: &ParsedItem| index.price_item(&priced_item(i)).map(|m| (m.entry.name.clone(), m.entry.variant.clone().unwrap_or_default()));
    // A real copy of a level 4 gem, whose base type is the ordinary Kinetic Blast.
    assert_eq!(priced(&item(&data, "gem_kinetic_blastof_clustering.txt")).unwrap(), ("Kinetic Blast of Clustering".into(), "1".into()));
    // The game leaves out the quality line at 0%.
    let support = |quality: &str| parse_item(&format!("Item Class: Support Gems\nRarity: Gem\nMelee Physical Damage Support\n--------\nPhysical, Attack, Melee, Support\nLevel: 20\nCost & Reservation Multiplier: 140%\n{quality}--------\nCorrupted"), Game::Poe1, &data).unwrap();
    assert_eq!(priced(&support("")).unwrap().1, "20c");
    assert_eq!(priced(&support("Quality: +20% (augmented)\n")).unwrap().1, "20/20c");
    assert_eq!(priced(&item(&data, "offhand_foulborn_squire.txt")).unwrap(), ("Foulborn The Squire".into(), "Gem Level, No Requirements".into()));
    // Both copy formats of a map that holds a conqueror.
    for file in ["map_blood_bearings.txt", "map_pernicious_solitude.txt"] {
        assert_eq!(priced(&item(&data, file)).unwrap().0, "Drox Map (Tier 16)", "{file}");
    }
    // One price for every mix of modifiers is no price for this one, and says so.
    let e = ninja_estimate(&item(&data, "helmet_the_dark_monarch.txt"), &index).unwrap();
    assert!(e.tone == Tone::Warn && e.notes.iter().any(|n| n.contains("differ from one to the next")), "{e:?}");
}

#[test]
fn path_of_exile_2_uniques_have_ninja_prices() {
    let data = data(Game::Poe2);
    let mut index = PriceIndex::new(Game::Poe2, "Standard");
    index.add_item_overview("UniqueWeapons", &read("testdata/net/ninja_poe2_item_uniqueweapons.json")).unwrap();
    let text = "Item Class: Two Hand Maces\nRarity: Unique\nHoghunt\nFelled Greatclub\n--------\nItem Level: 20\n--------\n20% increased Attack Speed";
    let e = ninja_estimate(&parse_item(text, Game::Poe2, &data).unwrap(), &index).expect("Hoghunt has a price");
    // 0.005 divine at 502.8 exalted each.
    assert_eq!(e.value, "≈ 2.51 ex");
    // A league poe.ninja has nothing for yet gives the reason instead.
    let empty = PriceIndex::new(Game::Poe2, "Standard");
    assert!(ninja_estimate(&parse_item(text, Game::Poe2, &data).unwrap(), &empty).unwrap_err().contains("poe.ninja"));
}

#[test]
fn an_unidentified_unique_lists_what_it_can_be() {
    let data = data(Game::Poe1);
    let index = ninja_index();
    let text = "Item Class: Belts\nRarity: Unique\nLeather Belt\n--------\nItem Level: 84\n--------\nUnidentified";
    let found = unique_candidates(&parse_item(text, Game::Poe1, &data).unwrap(), &index);
    assert_eq!(found.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Headhunter"], "no Foulborn, Replica or foil ones");
    assert!(found[0].price.starts_with("≈ "), "{:?}", found[0]);
    // Nothing to guess about an identified one, or a rare.
    assert!(unique_candidates(&item(&data, "bodyarmour_carcass_jack.txt"), &index).is_empty());
    assert!(unique_candidates(&item(&data, "helmet_havoc_ward.txt"), &index).is_empty());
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
    // Many empty kinds are named as people say them, and only the first few.
    index.missing_types = ["Scarab", "DjinnCoin", "KalguuranRune", "Incubator", "Vial", "Memory"].map(String::from).into();
    index.type_errors.clear();
    let (many, _) = price_footer(&index);
    assert!(many.ends_with("no data for: Scarab, Djinn Coin, Kalguuran Rune and 3 more"), "{many}");

    // An estimate from stale prices says so on the card.
    let data = data(Game::Poe1);
    let e = ninja_estimate(&item(&data, "currency_exalted_orb.txt"), &index).unwrap();
    assert_eq!(e.tone, Tone::Warn);
    assert!(e.notes.iter().any(|n| n.contains("old")), "{:?}", e.notes);

    // Prices saved by a clock a day ahead are not "just updated".
    index.fetched_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 24 * 3600;
    let (ahead, _) = price_footer(&index);
    assert!(ahead.contains("prices of unknown age"), "{ahead}");
    let e = ninja_estimate(&item(&data, "currency_exalted_orb.txt"), &index).unwrap();
    assert!(e.notes.iter().any(|n| n.contains("of unknown age")), "{:?}", e.notes);
}

#[test]
fn poeprices_answers_keep_their_caveats() {
    let sure = sextant_net::poeprices::parse_estimate(&read("testdata/net/poeprices_sample.json")).unwrap();
    let card = poeprices_estimate(&sure).expect("a prediction");
    assert!(card.detail.starts_with("confidence "));
    assert!(!card.parts.is_empty(), "the explanation is kept");

    let unsure = sextant_net::poeprices::parse_estimate(&read("testdata/net/poeprices_warning_exalt.json")).unwrap();
    let card = poeprices_estimate(&unsure).unwrap();
    assert_eq!(card.tone, Tone::Warn);
    assert!(card.detail.contains("unreliable"), "{}", card.detail);
    assert!(card.notes.iter().any(|n| n.contains("Low confidence: few similar items")), "{:?}", card.notes);
    assert!(card.parts[0].0.contains("Lightning Resistance") && (card.parts[0].1 - 0.41).abs() < 1e-3, "{:?}", card.parts);
}

#[test]
fn a_stack_is_valued_as_a_stack() {
    let s = Summary { median: Money { amount: 150.0, currency: "chaos".into() }, low: 148.0, high: 155.0, sample: 8, ..Summary::default() };
    let e = trade_estimate(&s, 8, Some(12), true);
    assert!(e.detail.starts_with("stack of 12 ≈ 1800"), "{}", e.detail);
    assert!(e.note.is_empty(), "a stack's note would price the whole stack");
    assert!(!trade_estimate(&s, 8, None, true).detail.contains("stack"));
}

#[test]
fn the_estimate_offers_a_note_to_price_the_item_in_the_stash() {
    let s = Summary { median: Money { amount: 55.0, currency: "chaos".into() }, low: 45.0, high: 80.0, sample: 20, ..Summary::default() };
    assert_eq!(trade_estimate(&s, 83, None, false).note, "~b/o 55 chaos");
    assert_eq!(price_note(&Money { amount: 1.25, currency: "divine".into() }), "~b/o 1.25 divine");
    assert_eq!(price_note(&Money { amount: 12.34, currency: "exalted".into() }), "~b/o 12.3 exalted");
}

// ---- why the price is what it is ----------------------------------------------------------------------

/// A Path of Exile 2 item opened for a price check, as the engine does it.
fn check2(name: &str) -> Check {
    let data = data(Game::Poe2);
    let item = parse_item(&read(&format!("testdata/items/poe2/{name}")), Game::Poe2, &data).unwrap();
    let defaults = QueryDefaults { status: translate::status_from("", true, false), ..QueryDefaults::default() };
    let mut query = PriceQuery::suggest(&item, Profile::QuickPrice, &defaults);
    crate::engine::value::tick_key_rows(&item, &mut query);
    let view = translate::query_view(Some(&item), &query, &ViewCtx { schema: None, data: Some(&data), pinned: &[] });
    Check { generation: 1, game: Game::Poe2, league: "Standard".into(), item, query, view, results: None, pinned: Vec::new(), searched: None, test: Default::default(), test_pending: false, similar: None, serial: 0 }
}

#[test]
fn searches_start_with_everything_that_can_be_bought_now() {
    // "online" at the trade site leaves out every instant buyout listing.
    assert_eq!(translate::status_from("", true, false), ListingStatus::Available);
    assert_eq!(translate::status_from("online", true, false), ListingStatus::Online, "unless asked for by name");
    assert_eq!(translate::status_from("", true, true), ListingStatus::Securable);
    assert_eq!(translate::status_from("", false, false), ListingStatus::Any);
}

#[test]
fn quick_search_ticks_what_sets_the_price() {
    let c = check2("boot_victory_hoof.txt");
    let speed = c.query.stats.iter().find(|s| s.text == "#% increased Movement Speed" && s.id.starts_with("explicit")).expect("boots with movement speed");
    assert!(speed.enabled, "a copy without tiers still searches for movement speed");
}

#[test]
fn quick_search_leaves_out_top_rolls_nobody_pays_for() {
    // A best-tier thorns roll, searched for, finds one belt at 160 divines; hundreds go for 30 exalted.
    let c = check2("accessory_gloom_lash.txt");
    assert!(c.query.stats.iter().any(|s| s.text.contains("Thorns")));
    assert!(c.query.stats.iter().all(|s| !s.enabled || !s.text.contains("Thorns")));
}

#[test]
fn a_lone_listing_is_not_a_market() {
    let one = Summary { median: Money { amount: 160.0, currency: "divine".into() }, low: 160.0, high: 160.0, sample: 1, ..Summary::default() };
    let e = trade_estimate(&one, 1, None, false);
    assert_eq!((e.tone, e.detail.as_str()), (Tone::Warn, "only 1 seller asking"));

    let mut c = check2("accessory_gloom_lash.txt");
    let mut r = results(fetched("poe1_fetch.json"), search(), 10);
    results_view(&mut r, None, true);
    c.results = Some(r);
    c.similar = Some((Money { amount: 30.0, currency: "exalted".into() }, 443));
    let v = crate::engine::value::value_view(&c);
    assert_eq!(v.certainty, Some(Certainty::Low));
    assert!(v.reasons[0].starts_with("443 items a little worse than yours go from ≈ 30 ex"), "{:?}", v.reasons);
}

#[test]
fn every_row_of_the_editor_gets_a_mark() {
    let c = check2("boot_victory_hoof.txt");
    let v = crate::engine::value::value_view(&c);
    assert_eq!((v.stats.len(), v.ranges.len()), (c.view.stats.len(), c.view.ranges.len()));
    assert!(v.drivers.iter().any(|d| d.label == "25% increased Movement Speed"), "{:?}", v.drivers);
    assert!(v.test.possible);
    assert_eq!(v.certainty, None, "nothing has been searched yet");
}

#[test]
fn the_explanation_follows_the_listings() {
    let mut c = check2("boot_victory_hoof.txt");
    let mut r = results(fetched("poe1_fetch.json"), search(), 10);
    results_view(&mut r, None, true);
    assert!(r.summary.is_some());
    r.total = 50_000;
    c.results = Some(r);
    let v = crate::engine::value::value_view(&c);
    assert!(v.certainty.is_some_and(|x| x < Certainty::High), "{v:?}");
    assert!(v.reasons.iter().any(|r| r.contains("Over a thousand listings")), "{:?}", v.reasons);
    assert!(v.how.iter().any(|h| h.starts_with("10,000 or more listings match")) && v.how.iter().any(|h| h.starts_with("Prices counted: ")), "{:?}", v.how);

    let r = c.results.as_mut().unwrap();
    (r.total, r.summary, r.listings) = (0, None, Vec::new());
    let v = crate::engine::value::value_view(&c);
    assert_eq!(v.certainty, None);
    assert!(v.reasons[0].starts_with("Nothing like it is listed"));
}

#[test]
fn a_market_test_replaces_the_rule_of_thumb() {
    use crate::engine::value::{Part, Tested};
    let mut c = check2("boot_victory_hoof.txt");
    let i = c.query.stats.iter().position(|s| s.text == "#% increased Movement Speed" && s.enabled).unwrap();
    let ex = |amount: f64| Money { amount, currency: "exalted".into() };
    c.test.parts = vec![(Part::Stat(0), "resistance".into()), (Part::Stat(i), "speed".into())];
    c.test.baseline = Some(ex(50.0));
    c.test.done = vec![
        Tested { part: Part::Stat(0), label: "resistance".into(), price: Some(ex(49.0)), total: 900, drop: Some(0.02) },
        Tested { part: Part::Stat(i), label: "speed".into(), price: Some(ex(10.0)), total: 4000, drop: Some(0.8) },
    ];
    let v = crate::engine::value::value_view(&c);
    assert!(v.test.measured && v.stats[i].measured);
    assert_eq!((v.stats[0].level, v.stats[i].level), (0, 3));
    assert_eq!(v.stats[i].why, "Tested: without it, items like this go for ≈ 10 ex instead of 50 ex");
    assert_eq!(v.drivers.iter().map(|d| (d.label.as_str(), d.note.as_str())).collect::<Vec<_>>(), [("speed", "−80% · ≈ 10 ex without"), ("resistance", "no difference")]);
    // Dearer without it: the modifier adds nothing, and it is not called "about the same".
    let j = (1..c.query.stats.len()).find(|j| *j != i).unwrap();
    c.test.parts.push((Part::Stat(j), "other".into()));
    c.test.done.push(Tested { part: Part::Stat(j), label: "other".into(), price: Some(ex(75.0)), total: 300, drop: Some(-0.5) });
    let v = crate::engine::value::value_view(&c);
    assert_eq!(v.stats[j].level, 0);
    assert!(v.stats[j].why.contains("go for more") && !v.stats[j].why.contains("about the same"), "{}", v.stats[j].why);
    assert!(v.drivers.iter().any(|d| d.label == "other" && d.note == "+50% · ≈ 75 ex without"), "{:?}", v.drivers.iter().map(|d| &d.note).collect::<Vec<_>>());
}

#[test]
fn a_search_that_finds_nothing_gives_way_a_little() {
    let c = check2("boot_victory_hoof.txt");
    let n = c.query.stats.iter().filter(|s| s.enabled).count();
    let wide = crate::engine::value::widen(&c.query).expect("several boxes ticked").to_trade_json();
    let groups = wide["query"]["stats"].as_array().unwrap();
    let count = groups.iter().find(|g| g["type"] == "count").expect("a count group");
    assert_eq!(count["value"]["min"].as_f64(), Some((n - 1) as f64));
    assert_eq!(count["filters"].as_array().unwrap().len(), n);
    let mut one = c.query.clone();
    one.stats.iter_mut().for_each(|s| s.enabled = false);
    assert!(crate::engine::value::widen(&one).is_none());
}

/// Prices the items in `SEXTANT_LIVE` (fixture names, comma separated) on the live market.
#[test]
#[ignore = "uses the network"]
fn live_price_check() {
    let cfg = sextant_net::ClientConfig { user_agent: "Mozilla/5.0 (X11; Linux x86_64) price-overlay".into(), ..Default::default() };
    let client = TradeClient::new(Game::Poe2, cfg).unwrap();
    for name in std::env::var("SEXTANT_LIVE").unwrap_or_else(|_| "boot_victory_hoof.txt".into()).split(',') {
        let mut c = check2(name);
        println!("\n== {} ==", c.item.display_name());
        for s in c.query.stats.iter().filter(|s| s.enabled) {
            println!("  ticked: {} min {:?}", s.text, s.min);
        }
        let body = c.query.to_trade_json();
        let f = run_search(&client, &c.league, &Body::Search(body.clone()), 20).unwrap();
        let (total, search) = (f.search.total, f.search);
        let mut r = results(f.listings, search, f.fetched);
        (r.game, r.body, r.total) = (Game::Poe2, Some(body), total);
        let (_, summary) = results_view(&mut r, None, true);
        c.results = Some(r);
        let v = crate::engine::value::value_view(&c);
        println!("  estimate {:?} of {total}\n  {:?}\n  {:#?}\n  {:#?}", summary.map(|s| s.median), v.certainty, v.reasons, v.how);
        for (s, m) in c.view.stats.iter().zip(&v.stats) {
            println!("  {} {} {} | {}", if s.enabled { "x" } else { " " }, m.level, s.text, m.why);
        }
        let alive = std::sync::Arc::new(());
        for (i, s) in c.query.stats.iter().enumerate().filter(|(_, s)| s.enabled).take(5) {
            use crate::engine::value::{Part, asks, wait_for_room, without};
            let start = Instant::now();
            assert!(wait_for_room(&client, &std::sync::Arc::downgrade(&alive)));
            let f = run_search(&client, &c.league, &Body::Search(without(&c.query, &Part::Stat(i)).to_trade_json()), 10).unwrap();
            println!("  without {}: {} listings, {:?} after {:?}", s.text, f.search.total, summarize_asks(&asks(&f.listings, unix_now()), None).map(|s| s.median), start.elapsed());
        }
        if v.certainty == Some(Certainty::Low) {
            let w = run_search(&client, &c.league, &Body::Search(crate::engine::value::widen(&c.query).unwrap().to_trade_json()), 10).unwrap();
            println!("  similar: {} {:?}", w.search.total, crate::engine::listing::summarize_asks(&crate::engine::value::asks(&w.listings, unix_now()), None).map(|s| s.median));
        }
    }
}

// ---- the profile a check starts with, and switching it ------------------------------------------

#[test]
fn each_kind_of_item_can_start_with_its_own_profile() {
    let rare = check2("boot_victory_hoof.txt").item;
    let unique = check2("helmet_ironride.txt").item;
    let corrupted = check2("ee2_weapon_storm_core_all_modifier_types.txt").item;
    let mut pc = crate::config::PriceCheck::default();
    // A configuration from before kinds existed starts everything as it did.
    for i in [&rare, &unique, &corrupted] {
        assert_eq!(start_profile(&pc, i), Profile::QuickPrice);
    }
    pc.default_profile = "exact".into();
    assert_eq!(start_profile(&pc, &rare), Profile::ExactMatch);
    pc.default_profile = "quick".into();
    pc.kind_profiles.insert("unique".into(), "exact".into());
    pc.kind_profiles.insert("unmodifiable".into(), "exact".into());
    pc.kind_profiles.insert("base".into(), "base".into());
    pc.kind_profiles.insert("rare".into(), "broad".into());
    assert_eq!(start_profile(&pc, &unique), Profile::ExactMatch);
    assert_eq!(start_profile(&pc, &rare), Profile::Broad, "an ordinary rare is not a crafting base");
    assert_eq!(start_profile(&pc, &corrupted), Profile::ExactMatch, "unmodifiable is more specific than rare");
    pc.kind_profiles.insert("unmodifiable".into(), String::new());
    assert_eq!(start_profile(&pc, &corrupted), Profile::Broad, "an empty entry falls through to the next kind");
}

#[test]
fn clean_items_are_not_compared_with_corrupted_ones() {
    let mut pc = crate::config::PriceCheck::default();
    let ask = |pc: &crate::config::PriceCheck, item: &ParsedItem| {
        let mut q = PriceQuery::suggest(item, Profile::QuickPrice, &QueryDefaults::default());
        apply_preferences(pc, item, &mut q);
        (q.filters.corrupted, q.filters.mirrored)
    };
    let data = data(Game::Poe1);
    let clean = check2("boot_victory_hoof.txt").item;
    let corrupted = check2("ee2_weapon_storm_core_all_modifier_types.txt").item;
    let gem = item(&data, "gem_kinetic_blastof_clustering.txt");
    assert_eq!(ask(&pc, &clean), (Some(false), Some(false)));
    assert_eq!(ask(&pc, &corrupted), (Some(true), None));
    assert_eq!(ask(&pc, &gem), (Some(false), None), "gems are never mirrored");
    pc.exclude_corrupted = false;
    assert_eq!(ask(&pc, &clean), (None, None));
}

#[test]
fn only_the_answer_to_the_latest_search_is_shown() {
    let mut c = check2("boot_victory_hoof.txt");
    c.serial = 1;
    assert!(c.wants(1, 1));
    // A second search goes out (another profile, Search pressed again) before the first is back.
    c.serial = 2;
    assert!(!c.wants(1, 1), "the first answer is stale");
    assert!(c.wants(1, 2));
    assert!(!c.wants(2, 2), "another item's answer never is");
}

#[test]
fn recent_checks_keep_each_item_once_newest_first() {
    let data = data(Game::Poe1);
    let jack = item(&data, "bodyarmour_carcass_jack.txt");
    let ward = item(&data, "helmet_havoc_ward.txt");
    let mut list = RecentList::default();
    list.remember(&jack, 1, "≈ 2 div".into());
    list.remember(&ward, 2, String::new());
    let names = |l: &RecentList, current| l.view(Game::Poe1, current).into_iter().map(|r| (r.name, r.current)).collect::<Vec<_>>();
    assert_eq!(names(&list, Some(2)), [(ward.display_name().to_owned(), true), (jack.display_name().to_owned(), false)]);
    // Checking an item again moves it up under the same id, and the other game's list is apart.
    let id = list.view(Game::Poe1, None)[1].id;
    list.remember(&jack, 3, "≈ 2 div".into());
    assert_eq!(list.view(Game::Poe1, Some(3))[0].id, id);
    assert_eq!(list.view(Game::Poe1, None).len(), 2);
    assert!(list.view(Game::Poe2, None).is_empty());
    assert_eq!(list.text(Game::Poe1, id), Some(jack.raw.as_str()));
    assert_eq!(list.text(Game::Poe2, id), None);
    // The trade estimate, once it comes, is what the item was worth.
    assert!(list.note_trade(Game::Poe1, 3, Some("≈ 120 chaos".into())));
    assert!(!list.note_trade(Game::Poe1, 3, Some("≈ 120 chaos".into())));
    assert_eq!(list.view(Game::Poe1, None)[0].worth, "≈ 120 chaos");
    assert!(list.note_trade(Game::Poe1, 3, None));
    assert_eq!(list.view(Game::Poe1, None)[0].worth, "≈ 2 div");
    // Newer poe.ninja prices correct what older ones said about that check only, and do not hide
    // the trade estimate.
    assert!(!list.note_ninja(Game::Poe1, 1, Some("≈ 3 div".into())), "that check was made again since");
    assert!(!list.note_ninja(Game::Poe2, 3, Some("≈ 3 div".into())));
    assert!(list.note_ninja(Game::Poe1, 3, Some("≈ 3 div".into())));
    assert!(!list.note_ninja(Game::Poe1, 3, Some("≈ 3 div".into())));
    assert_eq!(list.view(Game::Poe1, None).into_iter().map(|r| r.worth).collect::<Vec<_>>(), ["≈ 3 div", ""]);
    assert!(list.note_trade(Game::Poe1, 3, Some("≈ 120 chaos".into())) && list.note_ninja(Game::Poe1, 3, None));
    assert_eq!(list.view(Game::Poe1, None)[0].worth, "≈ 120 chaos");
    assert!(list.note_trade(Game::Poe1, 3, None));
    assert_eq!(list.view(Game::Poe1, None)[0].worth, "", "no longer listed anywhere");
    // The list stays short.
    for (i, name) in ["accessory_atziris_foible.txt", "accessory_honour_leash.txt", "accessory_kalandra_touch.txt"].iter().cycle().take(40).enumerate() {
        let mut it = item(&data, name);
        it.raw.push_str(&format!("\n--------\nNote: ~b/o {i} chaos\n"));
        list.remember(&it, 10 + i as u64, String::new());
    }
    assert_eq!(list.view(Game::Poe1, None).len(), RECENT_MAX);
}
