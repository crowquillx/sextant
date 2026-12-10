mod common;
use common::*;
use serde_json::{Value, json};
use sextant_core::*;

fn suggest(game: Game, name: &str, profile: Profile) -> PriceQuery {
    PriceQuery::suggest(&item(game, name), profile, &QueryDefaults::default())
}

fn enabled(q: &PriceQuery) -> Vec<&StatFilter> {
    q.stats.iter().filter(|s| s.enabled).collect()
}

fn and_filters(body: &Value) -> &Vec<Value> {
    body["query"]["stats"][0]["filters"].as_array().unwrap()
}

/// Every filter group / key we emit must exist in the filter definitions of the live API.
fn assert_known_filters(game: Game, body: &Value) {
    let prefix = if game == Game::Poe1 { "trade" } else { "trade2" };
    let doc = std::fs::read_to_string(format!("{}/testdata/{prefix}_data_filters.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let defs: Value = serde_json::from_str(&doc).unwrap();
    let Some(filters) = body["query"]["filters"].as_object() else { return };
    for (group, content) in filters {
        let def = defs["result"].as_array().unwrap().iter().find(|g| g["id"] == group.as_str()).unwrap_or_else(|| panic!("unknown filter group {group}"));
        for (key, value) in content["filters"].as_object().unwrap() {
            let fdef = def["filters"].as_array().unwrap().iter().find(|f| f["id"] == key.as_str()).unwrap_or_else(|| panic!("unknown filter {group}.{key}"));
            if let Some(opt) = value.get("option")
                && let Some(options) = fdef["option"]["options"].as_array()
            {
                assert!(options.iter().any(|o| o["id"] == *opt), "{group}.{key}: option {opt} not offered by the API");
            }
        }
    }
    let stats = data(game);
    for group in body["query"]["stats"].as_array().unwrap() {
        for f in group["filters"].as_array().unwrap() {
            assert!(stats.has_stat(f["id"].as_str().unwrap()), "unknown stat id {}", f["id"]);
        }
    }
}

#[test]
fn quick_price_rare_armour_uses_pseudos_and_category() {
    let q = suggest(Game::Poe1, "accessory_honour_leash", Profile::QuickPrice);
    assert!(!q.use_base_type && q.filters.use_category);
    assert_eq!(q.filters.category.as_deref(), Some("accessory.belt"));
    assert_eq!(q.filters.rarity.as_deref(), Some("nonunique"));
    let on: Vec<&str> = enabled(&q).iter().map(|s| s.id.as_str()).collect();
    assert!(on.contains(&"pseudo.pseudo_total_elemental_resistance"));
    assert!(on.contains(&"pseudo.pseudo_total_chaos_resistance"));
    assert!(on.contains(&"pseudo.pseudo_total_life"));
    assert!(!on.contains(&"explicit.stat_3299347043"), "life is absorbed by the pseudo");
    assert!(on.contains(&"fractured.stat_2923486259"), "a fractured modifier stays searched as fractured even when a pseudo total counts it");
    assert!(!on.contains(&"explicit.stat_1050105434"), "untiered explicits on equipment are offered but off");
    assert!(q.stats.iter().any(|s| s.id == "explicit.stat_1050105434" && !s.enabled && s.min == Some(66.0)));
    let jewel = suggest(Game::Poe1, "jewel_blight_cut", Profile::QuickPrice);
    assert!(enabled(&jewel).len() >= 3, "jewels keep their explicit modifiers");
    assert!(!on.iter().any(|i| i.starts_with("crafted.") || i.starts_with("implicit.") || i.starts_with("enchant.")));
    assert_eq!(q.filters.fractured, Some(true));
    assert_eq!(q.filters.corrupted, None);

    let body = q.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["status"], json!({ "option": "online" }));
    assert_eq!(body["sort"], json!({ "price": "asc" }));
    assert!(body["query"].get("type").is_none() && body["query"].get("name").is_none());
    assert_eq!(body["query"]["filters"]["type_filters"]["filters"], json!({ "category": { "option": "accessory.belt" }, "rarity": { "option": "nonunique" } }));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["fractured_item"], json!({ "option": "true" }));
    assert_eq!(body["query"]["stats"][0]["type"], "and");
    let life = and_filters(&body).iter().find(|f| f["id"] == "pseudo.pseudo_total_life").unwrap();
    assert_eq!(*life, json!({ "id": "pseudo.pseudo_total_life", "value": { "min": 148 }, "disabled": false }));
    assert_eq!(and_filters(&body).len(), enabled(&q).len());
}

#[test]
fn filters_are_editable_plain_data() {
    let mut q = suggest(Game::Poe1, "accessory_honour_leash", Profile::QuickPrice);
    for s in &mut q.stats {
        s.enabled = s.id == "pseudo.pseudo_total_life";
        if s.enabled {
            s.min = Some(100.0);
            s.max = Some(150.5);
        }
    }
    q.status = ListingStatus::Securable;
    q.filters.item_level = RangeFilter { enabled: true, min: Some(80.0), max: None };
    q.filters.corrupted = Some(false);
    q.filters.listed_within = Some(ListedWithin::Days3);
    q.filters.price = PriceFilter { currency: Some("chaos_divine".into()), min: None, max: Some(50.0) };
    q.filters.collapse_by_account = true;
    q.use_base_type = true;
    let body = q.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["status"]["option"], "securable");
    assert_eq!(body["query"]["type"], "Cord Belt");
    assert_eq!(*and_filters(&body), vec![json!({ "id": "pseudo.pseudo_total_life", "value": { "min": 100, "max": 150.5 }, "disabled": false })]);
    let f = &body["query"]["filters"];
    assert_eq!(f["misc_filters"]["filters"]["ilvl"], json!({ "min": 80 }));
    assert_eq!(f["misc_filters"]["filters"]["corrupted"], json!({ "option": "false" }));
    assert_eq!(f["trade_filters"]["filters"], json!({ "indexed": { "option": "3days" }, "price": { "option": "chaos_divine", "max": 50 }, "collapse": { "option": "true" } }));
    // The model round-trips through serde for persistence.
    let back: PriceQuery = serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
    assert_eq!(back, q);
}

#[test]
fn quick_price_weapon_uses_dps_instead_of_damage_mods() {
    let q = suggest(Game::Poe1, "weapon_phoenix_bane", Profile::QuickPrice);
    assert!(q.filters.edps.enabled && !q.filters.pdps.enabled, "elemental weapon");
    assert_eq!(q.filters.edps.min, Some(281.0));
    let on: Vec<&str> = enabled(&q).iter().map(|s| s.text.as_str()).collect();
    assert!(on.is_empty(), "local damage / speed / crit are covered by DPS: {on:?}");
    let body = q.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["filters"]["weapon_filters"]["filters"], json!({ "edps": { "min": 281 } }));
    assert_eq!(body["query"]["filters"]["type_filters"]["filters"]["category"]["option"], "weapon.rapier");

    let q2 = suggest(Game::Poe2, "weapon_dragon_core", Profile::QuickPrice);
    assert!(q2.filters.pdps.enabled);
    let body = q2.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!(body["query"]["filters"]["equipment_filters"]["filters"]["pdps"], json!({ "min": 1432 }));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["fractured_item"]["option"], "true");
    let fractured = and_filters(&body).iter().find(|f| f["id"].as_str().unwrap().starts_with("fractured.")).unwrap();
    assert_eq!(fractured["value"], json!({ "min": 25 }));
}

#[test]
fn bounds_are_at_the_quality_the_site_compares_at() {
    // The site values items as they would be at 20% quality; at 14% this bow is sold as one
    // with 1.2 / 1.14 times the physical damage it shows.
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/items/poe2/weapon_brood_fletch.txt")).unwrap();
    let exact = |game, text: &str| PriceQuery::suggest(&parse_item(text, game, data(game)).unwrap(), Profile::ExactMatch, &QueryDefaults::default()).filters;
    let shown = 279.6;
    assert_eq!(exact(Game::Poe2, &text).pdps.min, Some((shown * 1.2 / 1.14_f64 - 1.0).floor()));
    // At 20% and above, the numbers are what the item says.
    for q in ["20", "28"] {
        assert_eq!(exact(Game::Poe2, &text.replace("+14%", &format!("+{q}%"))).pdps.min, Some(279.0));
    }
    // Path of Exile 2 leaves corrupted items as they are, the first game does not.
    assert_eq!(exact(Game::Poe2, &format!("{text}\n--------\nCorrupted")).pdps.min, Some(279.0));
    let boots = "Item Class: Boots\nRarity: Rare\nInvasion Track\nIron Greaves\n--------\nArmour: 100\n--------\nItem Level: 2\n--------\n+5 to maximum Life\n--------\nCorrupted";
    assert_eq!(exact(Game::Poe1, boots).armour.min, Some(119.0));
    // Only what quality raises: elemental damage stays.
    let f = exact(Game::Poe2, &text);
    assert_eq!(f.edps.min, Some(68.0));
}

#[test]
fn quick_price_advanced_format_uses_tiers() {
    let q = suggest(Game::Poe1, "glove_dragon_talons", Profile::QuickPrice);
    let on: Vec<&str> = enabled(&q).iter().map(|s| s.text.as_str()).collect();
    assert!(on.contains(&"Has Elder Influence"));
    assert!(on.contains(&"Adds # to # Lightning Damage to Attacks"), "tier 1");
    assert!(on.contains(&"#% increased Attack and Cast Speed"), "tier 1");
    assert!(on.contains(&"+#% total Elemental Resistance"));
    assert!(!on.contains(&"+#% to Lightning Resistance"), "tier 3 and absorbed");
    assert!(q.filters.armour.enabled);
    let body = q.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert!(and_filters(&body).iter().any(|f| f["id"] == "pseudo.pseudo_has_elder_influence" && f.get("value").is_none()));
    // 95% of the 234 armour at the 20% quality the site compares at.
    assert_eq!(body["query"]["filters"]["armour_filters"]["filters"], json!({ "ar": { "min": 265 } }));
}

#[test]
fn unique_searches_by_name_and_type_with_optional_rolls() {
    let q = suggest(Game::Poe1, "accessory_ventor_gamble", Profile::QuickPrice);
    assert_eq!((q.name.as_deref(), q.base_type.as_deref()), (Some("Ventor's Gamble"), Some("Gold Ring")));
    assert!(q.use_name && q.use_base_type);
    assert!(q.stats.len() >= 7, "variable rolls are offered");
    assert!(enabled(&q).is_empty(), "but off by default");
    assert_eq!(q.filters.foulborn, Some(false));
    let body = q.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["name"], "Ventor's Gamble");
    assert_eq!(body["query"]["type"], "Gold Ring");
    assert_eq!(body["query"]["stats"], json!([{ "type": "and", "filters": [] }]));
    assert!(body["query"]["filters"]["type_filters"].is_null(), "no category / rarity for a named unique");

    let exact = suggest(Game::Poe1, "accessory_ventor_gamble", Profile::ExactMatch);
    let fire = exact.stats.iter().find(|s| s.text == "+#% to Fire Resistance").unwrap();
    assert_eq!((fire.enabled, fire.min, fire.max, fire.value), (true, Some(14.0), Some(14.0), Some(14.0)));
    let reservation = exact.stats.iter().find(|s| s.text.contains("Mana Reservation Efficiency")).unwrap();
    assert_eq!((reservation.min, reservation.max), (Some(-7.0), Some(-7.0)), "inverted stat keeps its negated value");
    assert_eq!(exact.filters.corrupted, Some(false));

    let foul = suggest(Game::Poe1, "bodyarmour_ghostwrithe", Profile::QuickPrice);
    assert_eq!(foul.name.as_deref(), Some("Ghostwrithe"));
    let body = foul.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["mutated"]["option"], "true");
    assert_eq!(body["query"]["filters"]["socket_filters"]["filters"]["links"], json!({ "min": 6 }));

    let unid = suggest(Game::Poe1, "weapon_jade_hatchet", Profile::QuickPrice);
    let body = unid.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["type"], "Jade Hatchet");
    assert_eq!(body["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"], "unique");
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["identified"]["option"], "false");

    let poe2 = suggest(Game::Poe2, "helmet_ironride", Profile::QuickPrice);
    let body = poe2.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!((body["query"]["name"].as_str(), body["query"]["type"].as_str()), (Some("Ironride"), Some("Visored Helm")));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"], json!({ "corrupted": { "option": "true" } }));
}

#[test]
fn exact_and_broad_profiles() {
    let exact = suggest(Game::Poe2, "boot_victory_hoof", Profile::ExactMatch);
    assert!(exact.use_base_type);
    let mods: Vec<&StatFilter> = exact.stats.iter().filter(|s| matches!(s.source, StatSource::Modifier(_))).collect();
    assert_eq!(mods.len(), 8);
    assert!(mods.iter().all(|s| s.enabled && s.min == s.value && s.max == s.value));
    assert!(exact.stats.iter().filter(|s| matches!(s.source, StatSource::Pseudo(_))).all(|s| !s.enabled));
    let body = exact.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!(body["query"]["type"], "Bastion Sabatons");
    assert_eq!(body["query"]["filters"]["type_filters"]["filters"]["quality"], json!({ "min": 20 }));
    assert_eq!(body["query"]["filters"]["equipment_filters"]["filters"]["rune_sockets"], json!({ "min": 1 }));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"], "false");
    assert!(and_filters(&body).iter().any(|f| *f == json!({ "id": "rune.stat_3372524247", "value": { "min": 14, "max": 14 }, "disabled": false })));

    let broad = suggest(Game::Poe2, "boot_victory_hoof", Profile::Broad);
    let on = enabled(&broad);
    assert_eq!(on.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["pseudo.pseudo_total_resistance", "pseudo.pseudo_total_life"]);
    assert_eq!(on[0].min, Some(81.0), "90% of 90");
    assert_eq!(on[1].min, Some(74.0), "90% of 83, rounded down");
    assert!(broad.filters.armour.enabled && broad.filters.evasion.enabled);
    assert_eq!(broad.filters.armour.min, Some(134.0));
    let quick = suggest(Game::Poe2, "boot_victory_hoof", Profile::QuickPrice);
    assert!(enabled(&quick).len() >= on.len());
    assert_known_filters(Game::Poe2, &broad.to_trade_json());
    assert_known_filters(Game::Poe2, &quick.to_trade_json());
}

#[test]
fn crafting_base_profile_differs_between_games() {
    let p1 = suggest(Game::Poe1, "glove_dragon_talons", Profile::CraftingBase);
    assert!(p1.use_base_type && !p1.use_name);
    assert_eq!(p1.filters.rarity.as_deref(), Some("nonunique"));
    assert!(p1.filters.item_level.enabled);
    let on: Vec<&str> = enabled(&p1).iter().map(|s| s.text.as_str()).collect();
    assert_eq!(on, vec!["Has Elder Influence"], "no explicit modifiers, influence kept");
    let body = p1.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["type"], "Vaal Gauntlets");
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"], json!({ "ilvl": { "min": 85 }, "fractured_item": { "option": "false" }, "corrupted": { "option": "false" }, "mirrored": { "option": "false" } }));
    assert!(body["query"]["filters"]["type_filters"]["filters"].get("category").is_none());

    let p2 = suggest(Game::Poe2, "armour_pain_guardian", Profile::CraftingBase);
    assert_eq!(p2.filters.rarity.as_deref(), Some("rare"), "PoE2 keeps the current rarity");
    assert!(enabled(&p2).is_empty());
    let body = p2.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!(body["query"]["type"], "Sacramental Robe");
    assert_eq!(body["query"]["filters"]["type_filters"]["filters"], json!({ "rarity": { "option": "rare" }, "ilvl": { "min": 79 } }));
    assert_eq!(body["query"]["filters"]["equipment_filters"]["filters"], json!({ "rune_sockets": { "min": 2 } }));

    // A unique is still searched as a base, and fractured modifiers stay.
    let unique = suggest(Game::Poe1, "accessory_ventor_gamble", Profile::CraftingBase);
    assert!(!unique.use_name);
    let fractured = suggest(Game::Poe1, "weapon_brood_butcher", Profile::CraftingBase);
    assert_eq!(enabled(&fractured).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["fractured.stat_3988349707"]);
    assert_eq!(fractured.filters.fractured, Some(true));
}

#[test]
fn gems_maps_and_other_classes() {
    let gem = suggest(Game::Poe1, "gem_kinetic_blastof_clustering", Profile::QuickPrice);
    let body = gem.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["type"], json!({ "option": "Kinetic Blast", "discriminator": "alt_x" }));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"], json!({ "gem_level": { "min": 4 } }));

    let vaal = suggest(Game::Poe1, "gem_vaal_double_strike", Profile::QuickPrice);
    let body = vaal.to_trade_json();
    assert_eq!(body["query"]["type"], "Vaal Double Strike");
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"], "true");

    let enlighten = suggest(Game::Poe1, "gem_enlighten_support", Profile::QuickPrice);
    assert_eq!(enlighten.to_trade_json()["query"]["filters"]["misc_filters"]["filters"], json!({ "quality": { "min": 20 }, "gem_level": { "min": 4 }, "corrupted": { "option": "true" } }));

    let gem2 = suggest(Game::Poe2, "gem_heraldo_ice", Profile::QuickPrice);
    let body = gem2.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!(body["query"]["type"], "Herald of Ice");
    assert_eq!(body["query"]["filters"]["type_filters"]["filters"], json!({ "quality": { "min": 20 } }));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"], json!({ "gem_level": { "min": 18 } }));

    let map = suggest(Game::Poe1, "map_malevolent_secrets", Profile::QuickPrice);
    assert!(enabled(&map).is_empty());
    let body = map.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["type"], json!({ "option": "Map", "discriminator": "map" }));
    assert_eq!(body["query"]["filters"]["map_filters"]["filters"], json!({ "map_tier": { "min": 16, "max": 16 } }));
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"], "true");

    let blighted = suggest(Game::Poe1, "map_blighted_map_tier13", Profile::QuickPrice);
    assert!(!blighted.is_exchange());
    let body = blighted.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["filters"]["map_filters"]["filters"], json!({ "map_tier": { "min": 13, "max": 13 }, "map_blighted": { "option": "true" } }));

    let unique_map = suggest(Game::Poe1, "map_olmec_sanctum", Profile::QuickPrice);
    let body = unique_map.to_trade_json();
    assert_eq!(body["query"]["name"], json!({ "option": "Olmec's Sanctum", "discriminator": "map" }));
    assert_eq!(body["query"]["type"], "Map");

    let way = suggest(Game::Poe2, "waystone_barren_resolve", Profile::QuickPrice);
    let body = way.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!(body["query"]["type"], "Waystone (Tier 15)");
    assert_eq!(body["query"]["filters"]["map_filters"]["filters"], json!({ "map_tier": { "min": 15, "max": 15 } }));

    let logbook = suggest(Game::Poe1, "expedition_bleak_myth", Profile::QuickPrice);
    let body = logbook.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["type"], "Expedition Logbook");
    assert_eq!(body["query"]["filters"]["map_filters"]["filters"]["area_level"], json!({ "min": 83 }));

    let cluster = suggest(Game::Poe1, "jewel_foe_eye", Profile::QuickPrice);
    let body = cluster.to_trade_json();
    assert_known_filters(Game::Poe1, &body);
    assert_eq!(body["query"]["type"], "Large Cluster Jewel");
    let filters = and_filters(&body);
    assert!(filters.contains(&json!({ "id": "enchant.stat_3086156145", "value": { "max": 8 }, "disabled": false })), "fewer passives is better");
    assert!(filters.contains(&json!({ "id": "enchant.stat_3948993189|12", "disabled": false })));

    // Everything else at least produces a body made of known filters.
    for game in Game::ALL {
        for (name, text) in all_fixtures(game) {
            let item = parse_item(&text, game, data(game)).unwrap();
            for profile in Profile::ALL {
                let q = PriceQuery::suggest(&item, profile, &QueryDefaults::default());
                let body = q.to_trade_json();
                assert_known_filters(game, &body);
                assert!(body["query"].get("type").is_some() || body["query"].get("name").is_some() || q.filters.use_category, "{name}: nothing to search by");
            }
        }
    }
}

#[test]
fn same_text_under_several_ids_becomes_a_count_group() {
    let d = data(Game::Poe2);
    let text = "Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n+12 to Spirit\n+55 to maximum Life\n";
    let item = parse_item(text, Game::Poe2, d).unwrap();
    let spirit = item.modifiers[0].stat.as_ref().unwrap();
    assert!(spirit.ids.len() > 1, "fixture stats list `# to Spirit` twice: {:?}", spirit.ids);
    let mut q = PriceQuery::suggest(&item, Profile::ExactMatch, &QueryDefaults::default());
    q.stats.retain(|s| matches!(s.source, StatSource::Modifier(_)));
    let body = q.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    let groups = body["query"]["stats"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0]["filters"].as_array().unwrap().len(), 1);
    assert_eq!(groups[1]["type"], "count");
    assert_eq!(groups[1]["value"], json!({ "min": 1 }));
    assert_eq!(groups[1]["filters"].as_array().unwrap().len(), spirit.ids.len());
}

#[test]
fn bulk_exchange_items() {
    let chaos = suggest(Game::Poe1, "currency_chaos_orb", Profile::QuickPrice);
    assert!(chaos.is_exchange());
    assert_eq!(chaos.exchange_id.as_deref(), Some("chaos"));
    assert_eq!(
        chaos.to_exchange_json().unwrap(),
        json!({ "query": { "status": { "option": "online" }, "have": ["divine"], "want": ["chaos"] }, "sort": { "have": "asc" }, "engine": "new" }),
        "an item is never paid for with itself"
    );

    let card = suggest(Game::Poe1, "divinationcard_the_void", Profile::QuickPrice);
    assert_eq!(card.to_exchange_json().unwrap()["query"], json!({ "status": { "option": "online" }, "have": ["chaos", "divine"], "want": ["the-void"] }));
    // The regular search still works for bulk items.
    assert_eq!(card.to_trade_json()["query"]["type"], "The Void");

    let defaults = QueryDefaults { status: ListingStatus::Any, exchange_have: vec!["exalted".into()], ..QueryDefaults::default() };
    let mut alloy = PriceQuery::suggest(&item(Game::Poe2, "currency_swift_alloy"), Profile::QuickPrice, &defaults);
    alloy.exchange.as_mut().unwrap().minimum = Some(10);
    assert_eq!(
        alloy.to_exchange_json().unwrap(),
        json!({ "query": { "status": { "option": "any" }, "have": ["exalted"], "want": ["swift-alloy"], "minimum": 10 }, "sort": { "have": "asc" }, "engine": "new" })
    );
    let exalt = suggest(Game::Poe2, "gem_uncut_spirit_gem_level16", Profile::QuickPrice);
    assert_eq!(exalt.exchange.as_ref().unwrap().want, vec!["uncut-spirit-gem-16"]);
    assert_eq!(exalt.exchange.as_ref().unwrap().have, vec!["exalted", "divine", "chaos"]);

    let rare = suggest(Game::Poe1, "glove_death_nails", Profile::QuickPrice);
    assert!(!rare.is_exchange());
    assert_eq!(rare.to_exchange_json(), None);
    // Every exchange id we resolve exists in the static document.
    for game in Game::ALL {
        for (name, text) in all_fixtures(game) {
            let item = parse_item(&text, game, data(game)).unwrap();
            if let Some(id) = &item.exchange_id {
                assert!(data(game).static_by_id(id).is_some(), "{name}: {id}");
            }
        }
    }
}

#[test]
fn defaults_are_applied() {
    let defaults = QueryDefaults {
        status: ListingStatus::Securable,
        listed_within: Some(ListedWithin::Week1),
        price_currency: Some("exalted".into()),
        collapse_by_account: true,
        ..QueryDefaults::default()
    };
    let q = PriceQuery::suggest(&item(Game::Poe2, "armour_pain_guardian"), Profile::QuickPrice, &defaults);
    let body = q.to_trade_json();
    assert_known_filters(Game::Poe2, &body);
    assert_eq!(body["query"]["status"]["option"], "securable");
    assert_eq!(body["query"]["filters"]["trade_filters"]["filters"], json!({ "indexed": { "option": "1week" }, "price": { "option": "exalted" }, "collapse": { "option": "true" } }));
    assert_eq!(body["query"]["filters"]["equipment_filters"]["filters"], json!({ "es": { "min": 570 }, "ward": { "min": 28 } }));
    let on: Vec<&str> = enabled(&q).iter().map(|s| s.text.as_str()).collect();
    assert!(on.contains(&"+# total maximum Life"));
    assert!(!on.iter().any(|t| t.contains("Energy Shield") && !t.contains("Recharge")), "local ES modifiers are covered by the ES filter: {on:?}");
}
