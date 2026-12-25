//! Live smoke tests against the real services. Ignored by default; run once with
//! `cargo test -p sextant-net -- --ignored --test-threads=1`. They make a handful of
//! requests in total and stop at the first rate-limit error.

use sextant_net::{
    ClientConfig, Game, LookupHints, NetError, NinjaClient, PoePricesClient, TradeClient, simple_search_body,
};

fn stop_on_429<T>(r: Result<T, NetError>) -> T {
    match r {
        Ok(v) => v,
        Err(e @ NetError::RateLimited { .. }) => panic!("rate limited, stop testing: {e}"),
        Err(e) => panic!("request failed: {e}"),
    }
}

#[test]
#[ignore = "live network"]
fn live_poe1_search_fetch_exchange() {
    let c = TradeClient::new(Game::Poe1, ClientConfig::default()).unwrap();
    let found = stop_on_429(c.search("Standard", &simple_search_body(Some("Tabula Rasa"), Some("Simple Robe"), true)));
    assert!(found.total > 0 && !found.id.is_empty());
    let listings = stop_on_429(c.fetch(&found.result[..found.result.len().min(3)], &found.id));
    assert!(!listings.is_empty());
    assert_eq!(listings[0].item.name, "Tabula Rasa");
    assert!(listings[0].price.is_some());
    let body = serde_json::json!({
        "query": { "status": { "option": "online" }, "have": ["chaos"], "want": ["divine"] },
        "sort": { "have": "asc" },
        "engine": "new",
    });
    let ex = stop_on_429(c.exchange("Standard", &body));
    assert!(!ex.listings.is_empty());
    assert!(ex.listings[0].offers[0].unit_price() > 1.0);
    for p in c.limiter().snapshot() {
        println!("{p:?}");
    }
}

#[test]
#[ignore = "live network"]
fn live_poe2_leagues_search_fetch() {
    let c = TradeClient::new(Game::Poe2, ClientConfig::default()).unwrap();
    let leagues = stop_on_429(c.leagues());
    assert!(leagues.iter().any(|l| l.id == "Standard"));
    let found = stop_on_429(c.search("Standard", &simple_search_body(None, Some("Sapphire Ring"), false)));
    assert!(found.total > 0);
    let listings = stop_on_429(c.fetch(&found.result[..found.result.len().min(3)], &found.id));
    assert!(!listings.is_empty());
    assert_eq!(listings[0].item.base_type, "Sapphire Ring");
    for p in c.limiter().snapshot() {
        println!("{p:?}");
    }
}

/// Prices as the app gets them, from the price service (`SEXTANT_PRICE_SERVICE` names another).
#[test]
#[ignore = "live network"]
fn live_prices_of_both_games() {
    let c = NinjaClient::new(&ClientConfig::default()).unwrap();
    let (poe1, trouble) = stop_on_429(c.price_index(Game::Poe1, "Standard", None));
    assert!(trouble.is_none(), "{trouble:?}");
    let cpd = poe1.rates.chaos_per_divine().expect("chaos per divine");
    println!("PoE1 Standard: 1 divine = {cpd:.1} chaos, {} entries", poe1.len());
    assert!(cpd > 1.0);
    assert!(poe1.lookup("Divine Orb", None, &LookupHints::default()).is_some());
    let tabula = poe1.lookup("Tabula Rasa", Some("Simple Robe"), &LookupHints { links: Some(6), ..Default::default() }).unwrap();
    assert!(tabula.value.chaos.unwrap() > 0.0);
    // Asked again with what is held: only a confirmation comes back.
    let (same, _) = stop_on_429(c.price_index(Game::Poe1, "Standard", Some(&poe1)));
    assert_eq!((same.len(), &same.tag), (poe1.len(), &poe1.tag));
    // poe.ninja keeps no Path of Exile 2 Standard prices (December 2026): the current league.
    let league = stop_on_429(c.default_league(Game::Poe2)).expect("a current PoE2 league").name;
    let (poe2, _) = stop_on_429(c.price_index(Game::Poe2, &league, None));
    let epd = poe2.rates.exalted_per_divine().expect("exalted per divine");
    println!("PoE2 {league}: 1 divine = {epd:.1} exalted, {} entries", poe2.len());
    assert!(epd > 1.0);
    assert!(matches!(c.price_index(Game::Poe1, "No Such League", None), Err(NetError::InvalidInput(_))));
}

#[test]
#[ignore = "live network"]
fn live_poeprices_estimate() {
    let item = "Item Class: Rings\r\nRarity: Rare\r\nDread Loop\r\nTwo-Stone Ring\r\n--------\r\nRequirements:\r\nLevel: 49\r\n--------\r\nItem Level: 84\r\n--------\r\n+14% to Fire and Lightning Resistances (implicit)\r\n--------\r\n+62 to maximum Life\r\n+38% to Cold Resistance\r\n+29% to Chaos Resistance\r\n+44 to Dexterity\r\n";
    let c = PoePricesClient::new(&ClientConfig::default()).unwrap();
    // In December 2026 the address showed a domain parking page; that must be recognised.
    match c.estimate("Standard", item) {
        Err(NetError::Decode(m)) if m.starts_with(sextant_net::SERVICE_GONE) => println!("{m}"),
        other => {
            let e = stop_on_429(other);
            println!("{e:?}");
            assert!(e.max >= e.min);
        }
    }
}

#[test]
#[ignore = "live network"]
fn live_icon_download_from_the_cdn() {
    let dir = std::env::temp_dir().join(format!("sextant-live-icons-{}", std::process::id()));
    let cache = sextant_net::IconCache::new(&dir, &ClientConfig::default()).unwrap();
    let path = "/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMvQ3VycmVuY3kvQ3VycmVuY3lSZXJvbGxSYXJlIiwic2NhbGUiOjF9XQ/46a2347805/CurrencyRerollRare.png";
    let bytes = stop_on_429(cache.get(path));
    assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    assert_eq!(cache.cached(path).unwrap(), bytes);
    let _ = std::fs::remove_dir_all(dir);
}

/// A made-up session id must be refused as "session expired", for the stash and the account page.
#[test]
#[ignore = "live network"]
fn live_stash_refuses_a_bogus_session() {
    let c = sextant_net::StashClient::new(&ClientConfig::default(), sextant_net::Secret::new("0".repeat(32))).unwrap();
    assert!(matches!(c.tab_page("nobody#0000", "Standard", 0, true), Err(NetError::SessionExpired)));
    assert!(matches!(c.validate_session(), Err(NetError::SessionExpired)));
    for p in c.limiter().snapshot() {
        println!("{p:?}");
    }
}

/// Every type the price service sends, in each game's current league: all of them parse,
/// and the icons poe.ninja names can be downloaded and shown (PNG, or WebP made into PNG).
#[test]
#[ignore = "live network"]
fn live_ninja_every_type_and_its_icons() {
    let c = NinjaClient::new(&ClientConfig::default()).unwrap();
    for game in [Game::Poe1, Game::Poe2] {
        let league = stop_on_429(c.default_league(game)).map(|l| l.name).unwrap_or_else(|| "Standard".into());
        let (idx, _) = stop_on_429(c.price_index(game, &league, None));
        println!("{game:?} {league}: {} entries, missing {:?}, errors {:?}", idx.len(), idx.missing_types, idx.type_errors);
        assert!(idx.type_errors.is_empty(), "{:?}", idx.type_errors);
        assert!(idx.len() > 100);
        // One icon of each host poe.ninja uses.
        let dir = std::env::temp_dir().join(format!("sextant-live-ninja-icons-{}", std::process::id()));
        let cache = sextant_net::IconCache::new(&dir, &ClientConfig::default()).unwrap();
        let mut hosts: Vec<String> = Vec::new();
        for e in idx.entries.iter() {
            let Some(icon) = e.icon.as_deref() else { continue };
            let url = sextant_net::icons::static_icon_url(icon);
            let host = url.trim_start_matches("https://").split('/').next().unwrap_or_default().to_owned();
            if hosts.contains(&host) {
                continue;
            }
            let bytes = stop_on_429(cache.get(icon));
            assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']), "{url}");
            println!("  icon from {host}: {} bytes", bytes.len());
            hosts.push(host);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The searches Sextant builds for real items, as the trade site sees them today: every stat
/// id, filter and exchange id they carry is one the site still accepts. A few items of each
/// kind per game, paced well inside the search limits.
#[test]
#[ignore = "live network"]
fn live_searches_built_for_items_are_accepted() {
    use sextant_core::{GameData, PriceQuery, Profile, QueryDefaults, parse_item};
    let picks: [(Game, &[&str]); 2] = [
        (Game::Poe1, &["glove_dragon_talons", "helmet_starkonjas_head", "jewel_watchers_eye", "gem_vaal_double_strike", "map_poorjoy_asylum", "weapon_carrion_stinger", "currency_weeping_essenceof_anger"]),
        (Game::Poe2, &["weapon_brood_fletch", "boot_atziris_step", "gem_uncut_skill_gem_level9", "waystone_putrid_navigation", "jewel_megalomaniac", "currency_essenceof_enhancement"]),
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/items");
    for (game, names) in picks {
        let c = TradeClient::new(game, ClientConfig::default()).unwrap();
        // The current challenge league: Standard is quiet, and in Path of Exile 2 often empty.
        let leagues = stop_on_429(c.leagues());
        let league = leagues.iter().map(|l| l.id.as_str()).find(|id| !id.contains("Standard") && !id.contains("Hardcore") && !id.contains("SSF") && !id.contains("Ruthless")).unwrap_or("Standard").to_owned();
        let data = |kind| stop_on_429(c.data_raw(kind));
        let gd = GameData::from_json(game, &data(sextant_net::DataKind::Stats), &data(sextant_net::DataKind::Items), &data(sextant_net::DataKind::Static)).unwrap();
        for name in names {
            let text = std::fs::read_to_string(root.join(game.short()).join(format!("{name}.txt"))).unwrap();
            let item = parse_item(&text, game, &gd).unwrap_or_else(|e| panic!("{name}: {e}"));
            let query = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
            // Well inside the site's search limits, whatever this IP did a moment ago.
            std::thread::sleep(std::time::Duration::from_secs(7));
            let total = match query.to_exchange_json() {
                Some(body) => stop_on_429(c.exchange(&league, &body)).total,
                None => stop_on_429(c.search(&league, &query.to_trade_json())).total,
            };
            println!("{game:?} {league} {name}: {total} found");
        }
    }
}
