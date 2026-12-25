mod common;
use common::*;
use serde_json::{Value, json};
use sextant_core::*;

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

/// A top roll of a weapon's critical chance is searched; its minor local stats are not.
#[test]
fn quick_price_weapon_searches_crit_but_not_leech() {
    let text = std::fs::read_to_string(format!("{}/../../testdata/items/poe1/weapon_frosted_vaal_axeof_recuperation.txt", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let text = text.replace("Rarity: Magic\nFrosted Vaal Axe of Recuperation", "Rarity: Rare\nDoom Edge\nVaal Axe") + "{ Suffix Modifier \"of Incision\" (Tier: 1) — Attack, Critical }\n37(35-38)% increased Critical Strike Chance\n{ Prefix Modifier \"Remora's\" (Tier: 1) — Physical, Life, Attack }\n0.4(0.3-0.5)% of Physical Attack Damage Leeched as Life\n";
    let item = parse_item(&text, Game::Poe1, data(Game::Poe1)).unwrap();
    let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
    let on: Vec<&str> = enabled(&q).iter().map(|s| s.text.as_str()).collect();
    assert!(on.iter().any(|t| t.contains("Critical Strike Chance")), "{on:?}");
    assert!(!on.iter().any(|t| t.contains("Leeched")), "{on:?}");
    assert!(q.stats.iter().any(|t| t.text.contains("Leeched")), "the leech row is there to tick");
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
fn an_advanced_copy_adds_up_modifiers_of_one_stat_like_the_site() {
    // Two prefixes give increased Energy Shield, a prefix and a suffix Stun and Block Recovery.
    let q = suggest(Game::Poe1, "offhand_gloom_spell", Profile::ExactMatch);
    let rows = |text: &str| q.stats.iter().filter(|s| s.text == text && s.id.starts_with("explicit.")).collect::<Vec<_>>();
    let [es] = rows("#% increased Energy Shield")[..] else { panic!("one Energy Shield row: {:?}", rows("#% increased Energy Shield")) };
    assert_eq!((es.value, es.values.clone(), es.tier), (Some(151.0), vec![151.0], Some(1)));
    assert_eq!(es.roll.map(|r| (r.min, r.max)), Some((140.0, 152.0)));
    let [recovery] = rows("#% increased Stun and Block Recovery")[..] else { panic!("one recovery row") };
    assert_eq!((recovery.value, recovery.min, recovery.tier), (Some(39.0), Some(39.0), Some(1)));
    let body = q.to_trade_json();
    let sent: Vec<&Value> = and_filters(&body).iter().filter(|f| f["id"] == recovery.id.as_str()).collect();
    assert_eq!(sent.len(), 1, "one filter, at the total the site compares");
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
    assert_eq!(body["query"]["filters"]["misc_filters"]["filters"], json!({ "corrupted": { "option": "true" }, "mutated": { "option": "false" } }));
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
    assert_eq!(enlighten.to_trade_json()["query"]["filters"]["misc_filters"]["filters"], json!({ "quality": { "min": 20 }, "gem_level": { "min": 4 }, "corrupted": { "option": "true" }, "gem_imbued": { "option": "false" } }));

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
    assert_eq!(body["query"]["type"], json!({ "option": "Map", "discriminator": "map" }));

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

    // In an "if" group every id goes into that group: an item carries one of them, and "if"
    // asks nothing of the others. No count group makes the stat required after all.
    let spirit_row = q.stats.iter().position(|s| s.alt_ids.len() + 1 == spirit.ids.len()).unwrap();
    let mut maybe = q.clone();
    let g = maybe.add_stat_group(StatGroupKind::If);
    maybe.set_stat_group(spirit_row, g);
    let groups = maybe.to_trade_json()["query"]["stats"].as_array().unwrap().clone();
    assert!(groups.iter().all(|g| g["type"] != "count"), "{groups:#?}");
    let iff = groups.iter().find(|g| g["type"] == "if").unwrap();
    assert_eq!(iff["filters"].as_array().unwrap().len(), spirit.ids.len());

    // A switched-off "and" group switches off the count group standing for the stat.
    let mut off = q.clone();
    let g = off.add_stat_group(StatGroupKind::And);
    off.set_stat_group(spirit_row, g);
    off.stat_groups[g].enabled = false;
    let groups = off.to_trade_json()["query"]["stats"].as_array().unwrap().clone();
    let count = groups.iter().find(|g| g["type"] == "count").unwrap();
    assert_eq!(count["disabled"], json!(true), "{groups:#?}");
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

// ---- broadening a search the user has already shaped -------------------------------------------

fn hoof(change: impl Fn(String) -> String) -> ParsedItem {
    let text = change(fixture(Game::Poe2, "boot_victory_hoof"));
    parse_item(&text, Game::Poe2, data(Game::Poe2)).unwrap()
}

fn row<'a>(q: &'a PriceQuery, text: &str, id_prefix: &str) -> &'a StatFilter {
    q.stats.iter().find(|s| s.text == text && s.id.starts_with(id_prefix)).unwrap_or_else(|| panic!("{id_prefix} {text}"))
}

fn row_mut<'a>(q: &'a mut PriceQuery, text: &str, id_prefix: &str) -> &'a mut StatFilter {
    q.stats.iter_mut().find(|s| s.text == text && s.id.starts_with(id_prefix)).unwrap_or_else(|| panic!("{id_prefix} {text}"))
}

#[test]
fn broad_keeps_what_the_user_chose_and_widens_from_the_roll() {
    let item = hoof(|t| t.replace("+83 to maximum Life", "+80 to maximum Life"));
    let defaults = QueryDefaults::default();
    let mut mine = PriceQuery::suggest(&item, Profile::QuickPrice, &defaults);
    // The user searches the life modifier itself at its roll, and not the life total.
    let life = row_mut(&mut mine, "# to maximum Life", "explicit.");
    (life.enabled, life.min, life.max) = (true, Some(80.0), Some(80.0));
    let total = mine.stats.iter_mut().find(|s| s.id == "pseudo.pseudo_total_life").unwrap();
    assert!(total.enabled, "Quick searches the life total");
    total.enabled = false;
    // Rows only the user added, a group, and who and what to buy from.
    let custom = data(Game::Poe2).search_stats("increased Rarity of Items found", 1)[0].clone();
    let added = mine.add_stat(&custom);
    mine.stats[added].min = Some(12.0);
    let group = mine.add_stat_group(StatGroupKind::Count);
    mine.stat_groups[group].min = Some(1.0);
    mine.set_stat_group(added, group);
    mine.status = ListingStatus::Securable;
    mine.filters.price = PriceFilter { currency: Some("divine".into()), min: None, max: Some(3.0) };
    mine.filters.account = Some("SomeSeller".into());
    mine.filters.armour.enabled = false;
    mine.filters.quality.enabled = true;

    let fresh = PriceQuery::suggest(&item, Profile::Broad, &defaults);
    let broad = PriceQuery::broaden(&mine, fresh.clone());
    assert_eq!(broad.profile, Profile::Broad);
    let life = row(&broad, "# to maximum Life", "explicit.");
    assert!(life.enabled);
    assert_eq!((life.min, life.max), (Some(72.0), None), "80 less 10% of 80, and no upper bound");
    assert!(!broad.stats.iter().find(|s| s.id == "pseudo.pseudo_total_life").unwrap().enabled, "a row switched off stays off");
    assert!(!row(&broad, "#% to Fire Resistance", "explicit.").enabled, "and so does one never switched on");
    assert_eq!(broad.stats[added].min, Some(12.0), "a stat the user added keeps the user's number");
    assert_eq!((broad.stats[added].group, broad.stat_groups.len(), broad.stat_groups[group].min), (group, 2, Some(1.0)));
    assert_eq!((broad.status, broad.filters.price.max, broad.filters.account.as_deref()), (ListingStatus::Securable, Some(3.0), Some("SomeSeller")));
    assert!(!broad.filters.armour.enabled && broad.filters.quality.enabled);
    assert_eq!(broad.filters.armour.min, fresh.filters.armour.min, "the property is worked out again from the item");
    assert_eq!((broad.use_base_type, broad.filters.use_category), (mine.use_base_type, mine.filters.use_category));

    // However often Broad is picked, the numbers come from the item, never from the last search.
    let again = PriceQuery::broaden(&broad, fresh.clone());
    assert_eq!(again, broad);
    let exact = PriceQuery::suggest(&item, Profile::ExactMatch, &defaults);
    let from_exact = PriceQuery::broaden(&exact, fresh.clone());
    assert_eq!(row(&from_exact, "# to maximum Life", "explicit.").min, Some(72.0));
    assert!(from_exact.stats.iter().filter(|s| matches!(s.source, StatSource::Modifier(_))).all(|s| s.enabled && s.max.is_none_or(|m| m < 0.0)), "Exact's caps are gone");
    assert_known_filters(Game::Poe2, &broad.to_trade_json());
}

#[test]
fn broad_handles_penalties_duplicate_ids_and_fixed_rolls() {
    // Two modifiers with the same trade id: one a bonus, one a penalty.
    let item = hoof(|t| t.replace("25% increased Movement Speed", "25% increased Movement Speed\n10% reduced Movement Speed"));
    let defaults = QueryDefaults::default();
    let mut mine = PriceQuery::suggest(&item, Profile::ExactMatch, &defaults);
    let speeds: Vec<usize> = mine.stats.iter().enumerate().filter(|(_, s)| s.text == "#% increased Movement Speed" && s.id.starts_with("explicit.")).map(|(i, _)| i).collect();
    assert_eq!(speeds.len(), 2, "{:?}", mine.stats.iter().map(|s| (&s.id, &s.text, s.value)).collect::<Vec<_>>());
    let (bonus, penalty) = if mine.stats[speeds[0]].value > Some(0.0) { (speeds[0], speeds[1]) } else { (speeds[1], speeds[0]) };
    assert_eq!(mine.stats[bonus].id, mine.stats[penalty].id);
    assert_eq!(mine.stats[penalty].value, Some(-10.0));
    mine.stats[bonus].enabled = false;
    let broad = PriceQuery::broaden(&mine, PriceQuery::suggest(&item, Profile::Broad, &defaults));
    assert!(!broad.stats[bonus].enabled && broad.stats[penalty].enabled, "each keeps its own state");
    assert_eq!((broad.stats[penalty].min, broad.stats[penalty].max), (Some(-10.0), None), "a penalty may be milder, not worse");
    assert_eq!((broad.stats[bonus].min, broad.stats[bonus].max), (Some(22.0), None));

    // A modifier that can only roll one value is searched at that value.
    let fixed = hoof(|t| t.replace("+83 to maximum Life", "{ Suffix Modifier \"of the Test\" (Tier: 1) }\n+80(80-80) to maximum Life"));
    let q = PriceQuery::suggest(&fixed, Profile::Broad, &defaults);
    assert_eq!(row(&q, "# to maximum Life", "explicit.").min, Some(80.0));
    let ranged = hoof(|t| t.replace("+83 to maximum Life", "{ Suffix Modifier \"of the Test\" (Tier: 1) }\n+80(70-89) to maximum Life"));
    assert_eq!(row(&PriceQuery::suggest(&ranged, Profile::Broad, &defaults), "# to maximum Life", "explicit.").min, Some(72.0));

    // A negative total is searched at the item's own value, not loosened toward zero.
    let cursed = hoof(|t| t.replace("+83 to maximum Life", "-17% to Chaos Resistance"));
    let q = PriceQuery::suggest(&cursed, Profile::Broad, &defaults);
    let chaos = q.stats.iter().find(|s| s.id == "pseudo.pseudo_total_chaos_resistance").expect("chaos total");
    assert_eq!((chaos.value, chaos.min, chaos.max), (Some(-17.0), Some(-17.0), None));
}

/// The site knows this line as an explicit modifier only. Asking for that would leave out every item
/// with the rune, so the line is shown and not searched.
#[test]
fn a_line_of_another_kind_is_listed_but_not_searched() {
    let item = hoof(|t| t.replace("+83 to maximum Life", "+83 to maximum Life\nCurse Enemies with Enfeeble on Block (rune)"));
    let m = item.modifiers.iter().find(|m| m.text.contains("Enfeeble")).unwrap();
    assert!(m.matched() && m.searched().is_none());
    for profile in [Profile::QuickPrice, Profile::ExactMatch, Profile::Broad] {
        let q = PriceQuery::suggest(&item, profile, &QueryDefaults::default());
        let line = q.stats.iter().find(|s| s.text.contains("Enfeeble")).expect("the line is listed");
        assert!(!line.searchable && !line.enabled && line.id.is_empty(), "{line:?}");
        assert!(!q.to_trade_json().to_string().contains("stat_3830953767"));
    }
}

/// `for 9 seconds` is part of what the modifier says. It was averaged with the roll (12 instead of
/// 15), and the roll's range was lost.
#[test]
fn a_number_after_the_roll_does_not_change_it() {
    let text = "Item Class: Belts\nRarity: Unique\nThe Test\nStudded Belt\n--------\nItem Level: 80\n--------\n{ Unique Modifier — Speed }\n15(10-15)% increased Movement Speed for 9 seconds on Throwing a Trap\n";
    let item = parse_item(text, Game::Poe1, data(Game::Poe1)).unwrap();
    let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
    let speed = q.stats.iter().find(|s| s.id == "explicit.stat_3102860761").unwrap();
    assert_eq!((speed.value, speed.roll), (Some(15.0), Some(RollRange { min: 10.0, max: 15.0 })));
    assert_eq!(speed.ranges, vec![Some(RollRange { min: 10.0, max: 15.0 }), None]);
}

#[test]
fn broad_after_a_base_search_only_keeps_the_market_settings() {
    let item = hoof(|t| t);
    let defaults = QueryDefaults::default();
    let mut base = PriceQuery::suggest(&item, Profile::CraftingBase, &defaults);
    base.status = ListingStatus::Any;
    base.filters.account = Some("Me".into());
    let fresh = PriceQuery::suggest(&item, Profile::Broad, &defaults);
    let broad = PriceQuery::broaden(&base, fresh.clone());
    assert_eq!((broad.status, broad.filters.account.as_deref()), (ListingStatus::Any, Some("Me")));
    assert_eq!(broad.stats, fresh.stats, "the selection is Broad's own");
}

#[test]
fn items_are_sorted_into_kinds_for_their_starting_profile() {
    let kinds = |game: Game, name: &str| CheckKind::of(&item(game, name));
    assert_eq!(kinds(Game::Poe2, "boot_victory_hoof"), vec![CheckKind::Rare], "a rare is never a base");
    assert_eq!(kinds(Game::Poe2, "helmet_ironride"), vec![CheckKind::Unique]);
    assert_eq!(kinds(Game::Poe2, "ee2_weapon_storm_core_all_modifier_types"), vec![CheckKind::Unmodifiable, CheckKind::Rare], "corrupted");
    assert_eq!(kinds(Game::Poe2, "waystone_barren_frontier"), vec![CheckKind::Map]);
    assert!(kinds(Game::Poe2, "gem_heraldo_ice").contains(&CheckKind::Gem));
    let white = hoof(|t| t.replace("Rarity: Rare\nVictory Hoof\n", "Rarity: Normal\n").split("--------\n25% increased").next().unwrap().to_owned());
    assert_eq!(CheckKind::of(&white), vec![CheckKind::Base]);
    assert!(kinds(Game::Poe2, "currency_swift_alloy").is_empty());
    let ids: Vec<&str> = CheckKind::ALL.iter().map(|k| k.id()).collect();
    assert_eq!(ids.len(), ids.iter().collect::<std::collections::HashSet<_>>().len());
}

// ---- what a search asks for by itself -------------------------------------------------------------

fn quick(game: Game, text: &str) -> PriceQuery {
    PriceQuery::suggest(&parse_item(text, game, data(game)).unwrap(), Profile::QuickPrice, &QueryDefaults::default())
}

/// The options and limits of one group of filters that go out.
fn filters(q: &PriceQuery, group: &str) -> Value {
    let body = q.to_trade_json();
    assert_known_filters(q.game, &body);
    body["query"]["filters"][group]["filters"].clone()
}

/// The item classes of Path of Exile 2's 1.0 were searched as "any armour" and "any weapon".
#[test]
fn new_item_classes_are_searched_as_what_they_are() {
    let rare = |class: &str, base: &str| format!("Item Class: {class}\nRarity: Rare\nDread Bastion\n{base}\n--------\nItem Level: 80\n--------\n+60 to maximum Life\n");
    for (class, category) in [("Tower Shields", "armour.shield"), ("Targes", "armour.shield"), ("Crest Shields", "armour.shield"), ("Traps", "weapon.trap")] {
        let q = quick(Game::Poe2, &rare(class, "Unknown Base"));
        assert_eq!(filters(&q, "type_filters")["category"], json!({ "option": category }), "{class}");
    }
    // A class without a category of its own keeps its base, which "any accessory" would lose.
    let ring = quick(Game::Poe2, &rare("Some New Class", "Sapphire Ring"));
    assert_eq!(ring.to_trade_json()["query"]["type"], "Sapphire Ring");
    assert_eq!(filters(&ring, "type_filters"), json!({ "rarity": { "option": "nonunique" } }));
}

#[test]
fn a_valdo_map_is_searched_by_its_reward() {
    for profile in Profile::ALL {
        let q = suggest(Game::Poe1, "map_filthy_abode", profile);
        assert_eq!(filters(&q, "map_filters")["map_completion_reward"], json!({ "option": "The Dancing Dervish" }), "{profile:?}");
    }
}

#[test]
fn a_weapon_of_mixed_damage_is_searched_by_all_of_it() {
    // 115 physical and 101 elemental damage per second.
    let q = suggest(Game::Poe2, "weapon_kraken_pillar", Profile::QuickPrice);
    let sent = filters(&q, "equipment_filters");
    assert!(sent["dps"]["min"].as_f64().is_some_and(|v| (200.0..=216.0).contains(&v)), "{sent}");
    assert!(sent["pdps"].is_null() && sent["edps"].is_null(), "{sent}");
    // Four fifths physical: its physical damage says what it is.
    let axe = |fire: &str| format!("Item Class: Two Hand Axes\nRarity: Rare\nDoom Edge\nVaal Axe\n--------\nTwo Handed Axe\nPhysical Damage: 200-300\nElemental Damage: {fire} (augmented)\nAttacks per Second: 1.00\n--------\nItem Level: 80\n--------\n+60 to maximum Life\n");
    let sent = filters(&quick(Game::Poe1, &axe("50-70")), "weapon_filters");
    assert!(!sent["pdps"].is_null() && sent["dps"].is_null(), "{sent}");
    let sent = filters(&quick(Game::Poe1, &axe("150-250")), "weapon_filters");
    assert!(sent["pdps"].is_null() && !sent["dps"].is_null(), "{sent}");
}

#[test]
fn vestigial_items_are_told_apart() {
    let ward = item(Game::Poe1, "helmet_havoc_ward");
    assert!(ward.flags.vestigial && ward.known);
    assert_eq!(ward.base_type, "Secutor Helm");
    let helmet = |base: &str, implicit: &str| format!("Item Class: Helmets\nRarity: Unique\nKitava's Thirst\n{base}\n--------\nItem Level: 85\n--------\n{implicit}80% increased Armour and Energy Shield\n");
    let vestigial = quick(Game::Poe1, &helmet("Vestigial Zealot Helmet", "+13 to Dexterity (implicit)\n--------\n"));
    assert_eq!(vestigial.base_type.as_deref(), Some("Zealot Helmet"));
    assert_eq!(filters(&vestigial, "misc_filters")["vestigial"], json!({ "option": "true" }));
    assert_eq!(enabled(&vestigial).iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["+# to Dexterity"]);
    assert_eq!(filters(&quick(Game::Poe1, &helmet("Zealot Helmet", "")), "misc_filters")["vestigial"], json!({ "option": "false" }));
}

#[test]
fn an_imbued_gem_is_searched_with_its_support() {
    // The name of the second hides a zero-width space in the copied text.
    for (name, id) in [("gem_earthshatter", "imbued.pseudo_built_in_support|2003102433"), ("gem_static_strike", "imbued.pseudo_built_in_support|2069099215")] {
        let q = suggest(Game::Poe1, name, Profile::QuickPrice);
        assert_eq!(enabled(&q).iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [id]);
        assert_eq!(filters(&q, "misc_filters")["gem_imbued"], json!({ "option": "true" }));
    }
    let plain = suggest(Game::Poe1, "gem_enlighten_support", Profile::QuickPrice);
    assert_eq!(filters(&plain, "misc_filters")["gem_imbued"], json!({ "option": "false" }));
}

/// What a card says about corruption and influence is about the item it is traded for.
#[test]
fn a_card_is_not_what_it_pays_out() {
    let card = item(Game::Poe1, "divinationcard_the_lordof_celebration");
    assert!(card.influences.is_empty() && card.flags == ItemFlags::default(), "{:?} {:?}", card.influences, card.flags);
    let q = PriceQuery::suggest(&card, Profile::QuickPrice, &QueryDefaults::default());
    assert!(enabled(&q).is_empty());
}

/// Cultivated uniques of Path of Exile 2: some modifiers were replaced by others.
#[test]
fn cultivated_uniques_are_told_apart() {
    let belt = |header: &str| format!("Item Class: Belts\nRarity: Unique\nHeadhunter\nHeavy Belt\n--------\nItem Level: 80\n--------\n{{ Unique Modifier }}\n+60(40-60) to maximum Life\n{{ {header} }}\n+40(20-40) to Strength\n--------\nCorrupted\n");
    let q = quick(Game::Poe2, &belt("Vaal Unique Modifier"));
    assert_eq!(filters(&q, "misc_filters")["mutated"], json!({ "option": "true" }));
    assert_eq!(enabled(&q).iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["# to Strength"], "the new modifier tells this copy from others");
    let q = quick(Game::Poe2, &belt("Unique Modifier"));
    assert_eq!(filters(&q, "misc_filters")["mutated"], json!({ "option": "false" }));
    assert!(enabled(&q).is_empty());
}

#[test]
fn a_white_item_is_searched_as_a_base() {
    let robe = "Item Class: Body Armours\nRarity: Normal\nSuperior Sacramental Robe\n--------\nQuality: +25% (augmented)\nEnergy Shield: 264 (augmented)\n--------\nSockets: S S S \n--------\nItem Level: 84\n";
    for profile in [Profile::QuickPrice, Profile::Broad] {
        let q = PriceQuery::suggest(&parse_item(robe, Game::Poe2, data(Game::Poe2)).unwrap(), profile, &QueryDefaults::default());
        assert_eq!(q.to_trade_json()["query"]["type"], "Sacramental Robe");
        // No modifier needs more than item level 82.
        assert_eq!(filters(&q, "type_filters"), json!({ "rarity": { "option": "normal" }, "ilvl": { "min": 82 }, "quality": { "min": 25 } }));
        assert_eq!(filters(&q, "equipment_filters"), json!({ "rune_sockets": { "min": 3 } }), "its energy shield is the base's");
    }
}

#[test]
fn an_unidentified_item_is_searched_by_its_base() {
    let ring = "Item Class: Rings\nRarity: Rare\nSapphire Ring\n--------\nItem Level: 81\n--------\nUnidentified (Tier 4)\n";
    let q = quick(Game::Poe2, ring);
    assert_eq!(q.to_trade_json()["query"]["type"], "Sapphire Ring");
    assert_eq!(filters(&q, "type_filters")["ilvl"], json!({ "min": 81 }));
    assert_eq!(filters(&q, "misc_filters")["identified"], json!({ "option": "false" }));
}

/// Less of a burden is better, less of anything else is worse.
#[test]
fn negative_rolls_are_bounded_on_the_side_a_buyer_wants() {
    let ring = |line: &str| format!("Item Class: Rings\nRarity: Unique\nThe Test\nGold Ring\n--------\nItem Level: 80\n--------\n+1% to Critical Strike Multiplier (implicit)\n--------\n{line}\n");
    for (line, min, max) in [
        ("-16% to Fire Resistance", Some(-16.0), None),
        ("15% reduced Cast Speed", Some(-15.0), None),
        ("-8 to Total Mana Cost of Skills", None, Some(-8.0)),
        ("-40 Physical Damage taken from Attack Hits", None, Some(-40.0)),
        ("30% reduced Attribute Requirements", None, Some(-30.0)),
        ("Enemies within 6 metres have -9% to Lightning Resistance", None, Some(-9.0)),
        ("40% reduced Effect of Curses on you", Some(40.0), None),
        ("40% increased Effect of Curses on you", Some(-40.0), None),
    ] {
        let q = quick(Game::Poe1, &ring(line));
        let row = q.stats.iter().rfind(|s| matches!(s.source, StatSource::Modifier(_))).unwrap();
        assert_eq!((row.min, row.max), (min, max), "{line}: {row:?}");
    }
}

/// A drawback asks for this much or less of it; what only sounds like one keeps its minimum.
#[test]
fn positive_drawbacks_are_bounded_from_above() {
    for (line, drawback) in [
        ("20% increased Attribute Requirements", true),
        ("+20 to Total Mana Cost of Skills", true),
        ("20% increased Damage taken", true),
        ("20% increased Bleed Duration on you", true),
        ("20% increased Soul Gain Prevention Duration", true),
        ("Enemies within 6 metres have +20% to Lightning Resistance", true),
        ("20% of Damage taken Recouped as Mana", false),
        ("20% increased Damage per Curse on you", false),
        ("20% increased Duration of Shrine Effects on you", false),
        ("20% increased effect of Non-Curse Auras from your Skills on your Minions", false),
        ("+20% to Fire Resistance", false),
    ] {
        let text = format!("Item Class: Rings\nRarity: Unique\nThe Test\nGold Ring\n--------\nItem Level: 80\n--------\n+1% to Critical Strike Multiplier (implicit)\n--------\n{line}\n");
        let q = quick(Game::Poe1, &text);
        let row = q.stats.iter().rfind(|s| matches!(s.source, StatSource::Modifier(_))).unwrap();
        assert!(row.searchable, "{line}: {row:?}");
        assert_eq!((row.min.is_some(), row.max), (!drawback, drawback.then_some(20.0)), "{line}: {row:?}");
    }
}

/// Bases that hold more or fewer modifiers than others say so.
#[test]
fn open_affixes_follow_the_base() {
    let empty = |game: Game, class: &str, base: &str, implicits: &str, mods: &[&str]| {
        let mods: String = mods.iter().map(|m| format!("{{ {m} Modifier \"Test\" (Tier: 1) }}\n+60(50-60) to maximum Life\n")).collect();
        let text = format!("Item Class: {class}\nRarity: Rare\nDoom Coil\n{base}\n--------\nItem Level: 82\n--------\n{{ Implicit Modifier }}\n{implicits}\n--------\n{mods}");
        let item = parse_item(&text, game, data(game)).unwrap();
        ["prefix", "suffix", "affix"].map(|w| item.pseudos.iter().find(|p| p.id == format!("pseudo.pseudo_number_of_empty_{w}_mods")).unwrap().value)
    };
    let (p, s) = ("Prefix", "Suffix");
    assert_eq!(empty(Game::Poe1, "Amulets", "Simplex Amulet", "-2 Prefix Modifiers allowed\n-1 Suffix Modifier allowed", &[p, s, s]), [0.0, 0.0, 0.0]);
    assert_eq!(empty(Game::Poe1, "Rings", "Composite Ring", "+3 Prefix Modifiers allowed\n-3 Suffix Modifiers allowed", &[p, p, p, p]), [2.0, 0.0, 2.0]);
    assert_eq!(empty(Game::Poe2, "Rings", "Penumbra Ring", "+2 Prefix Modifiers allowed\n-2 Suffix Modifiers allowed", &[p, p]), [3.0, 1.0, 4.0]);
    assert_eq!(empty(Game::Poe2, "Rings", "Sapphire Ring", "+20% to Cold Resistance", &[p, s]), [2.0, 2.0, 4.0]);
}

/// Put together from the texts another price checker looks for: no copied warrant was at hand.
#[test]
fn a_mercenary_warrant_is_searched_by_its_build() {
    let text = "Item Class: Map Fragments\nRarity: Normal\nMercenary Warrant\n--------\nMercenary Level: 83\nBuild: Warpriest\n--------\nSpark\nGilded Inversion (Tier 3)\n--------\nRight click to use.\n";
    let item = parse_item(text, Game::Poe1, data(Game::Poe1)).unwrap();
    assert_eq!(item.display_name(), "Mercenary Warrant (Warpriest)");
    let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
    assert_eq!(q.to_trade_json()["query"]["type"], json!({ "option": "AurasMinionsTemplarSmite", "discriminator": "mercenary_warrant" }));
    let rows: Vec<(&str, bool, bool)> = q.stats.iter().map(|s| (s.id.as_str(), s.searchable, s.enabled)).collect();
    assert_eq!(rows, [("mercenary.skill_5893", true, false), ("mercenary.support_62171", true, false)]);
}
