//! Tests for the pricing audit: everything an item's text provides reaches the query, and everything
//! the trade API's filter schema offers can be expressed.
mod common;
use common::*;
use serde_json::{Value, json};
use sextant_core::*;

fn schema(game: Game) -> FilterSchema {
    let prefix = if game == Game::Poe1 { "trade" } else { "trade2" };
    let doc = std::fs::read_to_string(format!("{}/testdata/{prefix}_data_filters.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
    FilterSchema::from_json(game, &doc).unwrap()
}

fn sent(body: &Value, group: &str, id: &str) -> Value {
    body["query"]["filters"][group]["filters"][id].clone()
}

fn stat<'a>(q: &'a PriceQuery, id: &str) -> &'a StatFilter {
    q.stats.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("no stat {id}: {:?}", q.stats.iter().map(|s| &s.id).collect::<Vec<_>>()))
}

/// Every group and filter of both filter documents can be set and is emitted where the API expects it.
#[test]
fn every_filter_of_the_schema_can_be_emitted() {
    for game in Game::ALL {
        let schema = schema(game);
        let mut seen = 0;
        for def in schema.filters() {
            seen += 1;
            // A representative value of the filter's shape.
            let first_option = def.options.iter().find_map(|o| o.id.clone());
            let value = match def.kind {
                FilterKind::Range => FilterValue::Range { min: Some(1.0), max: Some(2.0) },
                FilterKind::Option => FilterValue::Option(first_option.clone().expect("an option filter has a non-default option")),
                FilterKind::OptionRange => FilterValue::OptionRange { option: first_option.clone(), min: Some(1.0), max: Some(2.0) },
                FilterKind::Sockets => FilterValue::Sockets(SocketFilter { r: Some(1), g: Some(2), b: Some(3), w: Some(0), min: Some(4.0), max: Some(6.0) }),
                FilterKind::Input => FilterValue::Input("SomeAccount#1234".into()),
                FilterKind::KnownItem => FilterValue::Option("The Apothecary".into()),
            };
            let mut q = PriceQuery::empty(game, &QueryDefaults::default());
            assert!(q.set_filter(def, value.clone()), "{}.{} rejected a valid value", def.group, def.id);
            let body = q.to_trade_json();
            let got = if def.group == "status_filters" {
                body["query"]["status"].clone()
            } else {
                sent(&body, &def.group, &def.id)
            };
            assert!(got.is_object(), "{:?} {}.{} is not emitted: {body}", game, def.group, def.id);
            match def.kind {
                FilterKind::Range => assert_eq!(got, json!({ "min": 1, "max": 2 })),
                FilterKind::Option => assert_eq!(got, json!({ "option": first_option.unwrap() })),
                FilterKind::OptionRange => assert_eq!(got, json!({ "option": first_option.unwrap(), "min": 1, "max": 2 })),
                FilterKind::Sockets => assert_eq!(got, json!({ "r": 1, "g": 2, "b": 3, "w": 0, "min": 4, "max": 6 })),
                FilterKind::Input => assert_eq!(got, json!({ "input": "SomeAccount#1234" })),
                FilterKind::KnownItem => assert_eq!(got, json!({ "option": "The Apothecary" })),
            }
            // Every listed option is accepted, and an unlisted one is refused.
            if def.kind == FilterKind::Option {
                for o in def.options.iter().filter_map(|o| o.id.as_deref()) {
                    assert!(q.set_filter(def, FilterValue::Option(o.to_string())), "{}.{} option {o}", def.group, def.id);
                }
                assert!(!q.set_filter(def, FilterValue::Option("no-such-option".into())));
            }
        }
        assert!(seen > 50, "{game:?}: the filters document was walked ({seen} filters)");
        // The empty value of each filter is left out rather than sent as `{}`.
        for def in schema.filters().filter(|d| d.group != "status_filters") {
            let mut q = PriceQuery::empty(game, &QueryDefaults::default());
            q.set_filter(def, def.empty_value());
            assert!(sent(&q.to_trade_json(), &def.group, &def.id).is_null(), "{}.{}", def.group, def.id);
        }
    }
}

/// The typed enums cover every status and listed-within option of the documents, and the hard-coded
/// option tables used by `suggest` only name options the documents list.
#[test]
fn typed_options_match_the_schema() {
    for game in Game::ALL {
        let schema = schema(game);
        let ids = |group: &str, id: &str| -> Vec<String> { schema.find(group, id).unwrap().options.iter().filter_map(|o| o.id.clone()).collect() };
        assert_eq!(ids("status_filters", "status"), ListingStatus::ALL.map(|s| s.option().to_string()));
        assert_eq!(ids("trade_filters", "indexed"), ListedWithin::ALL.map(|s| s.option().to_string()));
        for s in ListingStatus::ALL {
            assert_eq!(ListingStatus::from_option(s.option()), Some(s));
        }
        assert!(ids("type_filters", "rarity").contains(&"uniquefoil".to_string()));
        assert_eq!(ids("trade_filters", "sale_type"), vec!["any", "priced_with_info", "unpriced"]);
        assert!(schema.price_options().len() >= 10);
    }
    // Every filter `suggest` produces for any fixture exists in the schema with a listed option.
    for game in Game::ALL {
        let schema = schema(game);
        for (name, text) in all_fixtures(game) {
            let item = parse_item(&text, game, data(game)).unwrap();
            for profile in Profile::ALL {
                let q = PriceQuery::suggest(&item, profile, &QueryDefaults::default());
                for f in &q.filters.extra {
                    let def = schema.find(&f.group, &f.id).unwrap_or_else(|| panic!("{name}: {}.{} is not in the {game:?} schema", f.group, f.id));
                    if let (FilterKind::Option, FilterValue::Option(o)) = (def.kind, &f.value) {
                        assert!(def.options.iter().any(|x| x.id.as_deref() == Some(o.as_str())), "{name}: {}.{} option {o}", f.group, f.id);
                    }
                }
                let body = q.to_trade_json();
                if let Some(filters) = body["query"]["filters"].as_object() {
                    for (group, content) in filters {
                        for key in content["filters"].as_object().unwrap().keys() {
                            assert!(schema.find(group, key).is_some(), "{name}: emitted unknown filter {group}.{key}");
                        }
                    }
                }
                for group in body["query"]["stats"].as_array().unwrap() {
                    for f in group["filters"].as_array().unwrap() {
                        assert!(data(game).has_stat(f["id"].as_str().unwrap()), "{name}: unknown stat id {}", f["id"]);
                    }
                }
            }
        }
    }
}

/// Whether the crate can produce this pseudo stat for some item, by summing modifiers, counting
/// them, or from item properties.
fn is_supported_pseudo(id: &str) -> bool {
    const OTHER: &[&str] = &[
        "pseudo.pseudo_count_resistances",
        "pseudo.pseudo_count_elemental_resistances",
        "pseudo.pseudo_number_of_enchant_mods",
        "pseudo.pseudo_number_of_implicit_mods",
        "pseudo.pseudo_number_of_prefix_mods",
        "pseudo.pseudo_number_of_suffix_mods",
        "pseudo.pseudo_number_of_affix_mods",
        "pseudo.pseudo_number_of_crafted_prefix_mods",
        "pseudo.pseudo_number_of_crafted_suffix_mods",
        "pseudo.pseudo_number_of_crafted_mods",
        "pseudo.pseudo_number_of_desecrated_prefix_mods",
        "pseudo.pseudo_number_of_desecrated_suffix_mods",
        "pseudo.pseudo_number_of_desecrated_mods",
        "pseudo.pseudo_number_of_unrevealed_prefix_mods",
        "pseudo.pseudo_number_of_unrevealed_suffix_mods",
        "pseudo.pseudo_number_of_unrevealed_mods",
        "pseudo.pseudo_number_of_empty_prefix_mods",
        "pseudo.pseudo_number_of_empty_suffix_mods",
        "pseudo.pseudo_number_of_empty_affix_mods",
        "pseudo.pseudo_number_of_fractured_mods",
        "pseudo.pseudo_number_of_notable_passive_skills",
        "pseudo.pseudo_number_of_uses_remaining",
        "pseudo.pseudo_has_influence_count",
        "pseudo.pseudo_searing_implicit_tier",
        "pseudo.pseudo_tangled_implicit_tier",
        // Offered by the query builder straight from `ParsedItem::influences`.
        "pseudo.pseudo_has_shaper_influence",
        "pseudo.pseudo_has_elder_influence",
        "pseudo.pseudo_has_crusader_influence",
        "pseudo.pseudo_has_redeemer_influence",
        "pseudo.pseudo_has_hunter_influence",
        "pseudo.pseudo_has_warlord_influence",
    ];
    // Matched by text from properties, rooms, logbook areas or the item's own lines.
    const PREFIXES: &[&str] = &[
        "pseudo.pseudo_temple_",
        "pseudo.pseudo_logbook_",
        "pseudo.pseudo_jewellery_",
        "pseudo.pseudo_map_",
        "pseudo.pseudo_ritual_",
        "pseudo.lake_",
    ];
    OTHER.contains(&id) || PREFIXES.iter().any(|p| id.starts_with(p)) || supported_pseudo_ids().any(|s| s == id)
}

/// Finding 14: every pseudo stat of both stats documents is accounted for.
#[test]
fn every_pseudo_stat_is_supported_or_listed() {
    // Not derivable from item text: the game does not print the base defence roll.
    const NOT_COMPUTABLE: &[&str] = &["pseudo.pseudo_base_defence_percentile", "pseudo.pseudo_lake_number_of_islands"];
    for game in Game::ALL {
        let mut unsupported = Vec::new();
        for s in data(game).stats.iter().filter(|s| s.group == "pseudo") {
            if !is_supported_pseudo(&s.id) && !NOT_COMPUTABLE.contains(&s.id.as_str()) && !unsupported.contains(&s.id) {
                unsupported.push(s.id.clone());
            }
        }
        assert!(unsupported.is_empty(), "{game:?}: pseudo stats nobody computes: {unsupported:#?}");
        // And each of them can still be searched by hand.
        for id in NOT_COMPUTABLE {
            if let Some(entry) = data(game).stat(id) {
                let mut q = PriceQuery::empty(game, &QueryDefaults::default());
                let idx = q.add_stat(entry);
                q.stats[idx].min = Some(80.0);
                assert_eq!(q.to_trade_json()["query"]["stats"][0]["filters"][0], json!({ "id": id, "value": { "min": 80 }, "disabled": false }));
            }
        }
    }
    // Every summing rule refers to stat ids that exist in at least one game.
    for id in supported_pseudo_ids() {
        assert!(Game::ALL.iter().any(|g| data(*g).has_stat(id)), "rule for unknown pseudo {id}");
    }
}

#[test]
fn pseudo_totals_counts_and_properties() {
    // Counts need the advanced format.
    let gloves = item(Game::Poe1, "synthetic_eldritch_gloves");
    let p = |id: &str| gloves.pseudos.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("{id}")).clone();
    assert_eq!(p("pseudo.pseudo_number_of_prefix_mods").value, 2.0);
    assert_eq!(p("pseudo.pseudo_number_of_suffix_mods").value, 3.0);
    assert_eq!(p("pseudo.pseudo_number_of_affix_mods").value, 5.0);
    assert_eq!(p("pseudo.pseudo_number_of_empty_prefix_mods").value, 1.0);
    assert_eq!(p("pseudo.pseudo_number_of_empty_suffix_mods").value, 0.0);
    assert_eq!(p("pseudo.pseudo_number_of_empty_affix_mods").value, 1.0);
    assert_eq!(p("pseudo.pseudo_number_of_crafted_mods").value, 1.0);
    assert_eq!(p("pseudo.pseudo_number_of_crafted_suffix_mods").value, 1.0);
    assert_eq!(p("pseudo.pseudo_number_of_implicit_mods").value, 2.0);
    assert_eq!(p("pseudo.pseudo_count_elemental_resistances").value, 3.0);
    assert_eq!(p("pseudo.pseudo_increased_fire_damage").value, 19.0);
    // Eldritch implicit tiers are option stats: Greater = 2, Grand = 3.
    let searing = p("pseudo.pseudo_searing_implicit_tier");
    assert_eq!((searing.option, searing.text.as_str(), searing.kind), (Some(2), "Searing Exarch Implicit Modifier (Greater)", PseudoKind::Flag));
    assert_eq!(p("pseudo.pseudo_tangled_implicit_tier").option, Some(3));
    let q = PriceQuery::suggest(&gloves, Profile::ExactMatch, &QueryDefaults::default());
    let body = q.to_trade_json();
    let filters = body["query"]["stats"][0]["filters"].as_array().unwrap();
    assert!(filters.contains(&json!({ "id": "pseudo.pseudo_searing_implicit_tier", "value": { "option": 2 }, "disabled": false })), "{filters:?}");
    // An open prefix can be searched: the row is offered (off by default) with the item's own count.
    let quick = PriceQuery::suggest(&gloves, Profile::QuickPrice, &QueryDefaults::default());
    let open = stat(&quick, "pseudo.pseudo_number_of_empty_prefix_mods");
    assert_eq!((open.enabled, open.min, open.value), (false, Some(1.0), Some(1.0)));

    // The simple format has no prefix / suffix information: no guesses.
    let ring = item(Game::Poe1, "accessory_twice_corrupted_ring");
    assert!(!ring.pseudos.iter().any(|p| p.id.contains("prefix") || p.id.contains("suffix") || p.id.contains("affix")));
    // Added damage: `Adds 8 to 13 Physical Damage to Attacks` is searched by its average.
    let adds = ring.pseudos.iter().find(|p| p.id == "pseudo.pseudo_adds_physical_damage_to_attacks").unwrap();
    assert_eq!(adds.value, 10.5);
    // 31 intelligence + 16 all attributes at 1 mana per 2 intelligence only count once flat mana exists.
    assert!(!ring.pseudos.iter().any(|p| p.id == "pseudo.pseudo_total_mana"));

    // Influence count and notable count.
    let mut influenced = 0;
    for (name, text) in all_fixtures(Game::Poe1) {
        let it = parse_item(&text, Game::Poe1, data(Game::Poe1)).unwrap();
        let conqueror = it.influences.iter().filter(|i| !matches!(i, Influence::SearingExarch | Influence::EaterOfWorlds)).count();
        let counted = it.pseudos.iter().find(|p| p.id == "pseudo.pseudo_has_influence_count").map(|p| p.value);
        assert_eq!(counted, (conqueror > 0).then_some(conqueror as f64), "{name}");
        influenced += conqueror.min(1);
    }
    assert!(influenced > 0, "some fixture has an influence");

    // PoE2: tablets carry their uses, desecrated and fractured modifiers are counted.
    let tablet = item(Game::Poe2, "tablet_voidtouched_invocation");
    let uses = tablet.pseudos.iter().find(|p| p.id == "pseudo.pseudo_number_of_uses_remaining").unwrap();
    assert_eq!(uses.value, 10.0);
    let q = PriceQuery::suggest(&tablet, Profile::QuickPrice, &QueryDefaults::default());
    let uses = stat(&q, "pseudo.pseudo_number_of_uses_remaining");
    assert_eq!((uses.enabled, uses.min), (true, Some(10.0)), "a tablet is priced with its uses");
    let bow = item(Game::Poe2, "ee2_weapon_storm_core_all_modifier_types");
    let count = |id: &str| bow.pseudos.iter().find(|p| p.id == id).map(|p| p.value);
    assert_eq!(count("pseudo.pseudo_number_of_desecrated_mods"), Some(1.0));
    assert_eq!(count("pseudo.pseudo_number_of_desecrated_suffix_mods"), Some(1.0));
    assert_eq!(count("pseudo.pseudo_number_of_fractured_mods"), Some(1.0));
    assert_eq!(count("pseudo.pseudo_number_of_prefix_mods"), Some(3.0));
    assert_eq!(count("pseudo.pseudo_number_of_empty_prefix_mods"), Some(0.0));
    assert!(bow.flags.desecrated && bow.flags.fractured && bow.flags.corrupted);
}

/// Finding 4: uniques whose value is in their rolls get those rolls searched by default.
#[test]
fn roll_defined_uniques_enable_their_modifiers() {
    let eye = suggest(Game::Poe1, "jewel_watchers_eye", Profile::QuickPrice);
    assert!(eye.use_name);
    let on: Vec<&str> = eye.stats.iter().filter(|s| s.enabled).map(|s| s.text.as_str()).collect();
    assert!(on.contains(&"#% increased Cold Damage while affected by Hatred"), "{on:?}");
    assert!(on.contains(&"+#% to all maximum Elemental Resistances while affected by Purity of Elements"));
    let hatred = eye.stats.iter().find(|s| s.text.contains("Hatred")).unwrap();
    assert_eq!((hatred.min, hatred.value, hatred.roll), (Some(55.0), Some(55.0), Some(RollRange { min: 40.0, max: 60.0 })));

    let taken = suggest(Game::Poe1, "jewel_that_which_was_taken", Profile::QuickPrice);
    assert!(taken.stats.iter().filter(|s| s.searchable).all(|s| s.enabled), "every rolled line of That Which Was Taken defines it");

    let megalomaniac = suggest(Game::Poe2, "jewel_megalomaniac", Profile::QuickPrice);
    let on: Vec<&str> = megalomaniac.stats.iter().filter(|s| s.enabled).map(|s| s.text.as_str()).collect();
    assert_eq!(on, vec!["Allocates Incendiary", "Allocates Exposed to the Storm"]);

    // The number of a timeless jewel says what it does. A higher one is another jewel, not a better one.
    let seed = |profile| {
        let q = suggest(Game::Poe1, "jewel_elegant_hubris", profile);
        let seed = q.stats.iter().find(|s| s.id == "explicit.pseudo_timeless_jewel_cadiro").unwrap();
        (seed.enabled, seed.min, seed.max)
    };
    assert_eq!(seed(Profile::QuickPrice), (true, Some(65560.0), Some(65560.0)));
    assert_eq!(seed(Profile::ExactMatch), (true, Some(65560.0), Some(65560.0)));
    assert_eq!(seed(Profile::Broad), (true, None, None), "the conqueror alone");

    // An ordinary unique is still priced by name alone.
    let ventor = suggest(Game::Poe1, "accessory_ventor_gamble", Profile::QuickPrice);
    assert!(ventor.stats.iter().all(|s| !s.enabled));
}

/// Uniques in several versions: the line that tells the version is searched, the lines every copy has
/// are not.
#[test]
fn the_version_of_a_unique_is_searched() {
    let on = |game: Game, text: &str| -> Vec<(String, Option<f64>, Option<f64>)> {
        let item = parse_item(text, game, data(game)).unwrap();
        let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
        q.stats.iter().filter(|s| s.enabled).map(|s| (s.id.clone(), s.min, s.max)).collect()
    };
    let row = |id: &str, min: Option<f64>, max: Option<f64>| (id.to_string(), min, max);
    let recorded = |name: &str| on(Game::Poe1, &fixture(Game::Poe1, name));
    assert_eq!(recorded("accessory_replica_dragonfangs_flight"), [row("explicit.indexable_skill_242", Some(3.0), None)]);
    assert_eq!(recorded("helmet_the_dark_monarch"), [row("explicit.stat_56473917|13", None, None)]);
    assert_eq!(recorded("accessory_atziris_foible"), [], "an anointment is the owner's, and every buyer can replace it");
    let eye: Vec<String> = recorded("jewel_watchers_eye").into_iter().map(|r| r.0).collect();
    assert_eq!(eye, ["explicit.stat_3234824465", "explicit.stat_1413864591"], "life, mana and energy shield are on every Watcher's Eye");

    let unique = |name: &str, base: &str, class: &str, lines: &str| format!("Item Class: {class}\nRarity: Unique\n{name}\n{base}\n--------\nItem Level: 84\n--------\n{lines}\n");
    // Fewer empty passives make Voices dearer, so "3 or more" found the cheap ones with 7.
    let voices = unique("Voices", "Large Cluster Jewel", "Jewels", "Adds 3 Jewel Socket Passive Skills\nAdds 3 Small Passive Skills which grant nothing");
    assert_eq!(on(Game::Poe1, &voices), [row("explicit.stat_1085446536", Some(3.0), Some(3.0))]);
    // The aura tells the version. The attribute that comes with it is a roll.
    let uprising = unique("Aul's Uprising", "Onyx Amulet", "Amulets", "Anger has no Reservation\n+25 to Strength\n+60 to maximum Life");
    assert_eq!(on(Game::Poe1, &uprising).len(), 1);
    // Socketed jewels do different things with one socket and with two.
    let negator = unique("Hale Negator", "Mind Cage", "Helmets", "Has 2 Abyssal Sockets\n7% increased maximum Life");
    let sockets = on(Game::Poe1, &negator);
    assert_eq!((sockets.len(), sockets[0].1, sockets[0].2), (1, Some(2.0), Some(2.0)), "{sockets:?}");
    // Its only modifier takes three lines, none of which says anything without the others.
    let escape = unique("Impossible Escape", "Viridian Jewel", "Jewels", "Passive Skills in Radius of Acrobatics can be Allocated\nwithout being connected to your tree\nPassage");
    assert_eq!(on(Game::Poe1, &escape), [row("explicit.stat_2422708892|54307", None, None)]);

    let cursecarver = unique("Cursecarver", "Acrid Wand", "Wands", "90% increased Spell Damage\n15% increased Cast Speed\n+4 to Level of Despair Skills\nLose 10 Life per enemy killed\n40% increased Mana Regeneration Rate");
    assert!(on(Game::Poe2, &cursecarver).len() <= 1, "{:?}", on(Game::Poe2, &cursecarver));
    let heart = unique("Heart of the Well", "Diamond", "Jewels", "{ Desecrated Prefix Modifier \"Test\" (Tier: 1) }\n7(5-8)% increased Attack Speed\n{ Desecrated Suffix Modifier \"of the Test\" (Tier: 1) }\n10(6-12)% increased Stun Buildup");
    assert_eq!(on(Game::Poe2, &heart).len(), 2, "its modifiers are drawn at random");
}

/// Finding 5: foil uniques are searched as foils.
#[test]
fn foil_uniques_use_the_foil_rarity() {
    let eye = item(Game::Poe1, "jewel_watchers_eye");
    assert!(eye.flags.relic);
    assert_eq!(eye.foil_variation.as_deref(), Some("Celestial Aureate"));
    let q = PriceQuery::suggest(&eye, Profile::QuickPrice, &QueryDefaults::default());
    let body = q.to_trade_json();
    assert_eq!(body["query"]["name"], "Watcher's Eye");
    assert_eq!(sent(&body, "type_filters", "rarity"), json!({ "option": "uniquefoil" }));
    // The colour is offered, and part of an exact search.
    let colour = q.filter("misc_filters", "foil_variation").unwrap();
    assert_eq!((colour.enabled, &colour.value), (false, &FilterValue::Option("10".into())));
    let exact = PriceQuery::suggest(&eye, Profile::ExactMatch, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&exact, "misc_filters", "foil_variation"), json!({ "option": "10" }));
    // A regular unique sends no rarity.
    assert!(suggest(Game::Poe1, "accessory_ventor_gamble", Profile::QuickPrice).filters.rarity.is_none());
}

/// Finding 11: modifiers the stats document does not know are listed, not dropped.
#[test]
fn unmatched_modifiers_become_non_searchable_rows() {
    let hubris = item(Game::Poe1, "jewel_elegant_hubris");
    let unmatched: Vec<usize> = hubris.modifiers.iter().enumerate().filter(|(_, m)| !m.matched()).map(|(i, _)| i).collect();
    assert!(!unmatched.is_empty(), "the fixture has a line the stats document lacks");
    for profile in Profile::ALL {
        let q = PriceQuery::suggest(&hubris, profile, &QueryDefaults::default());
        let rows: Vec<&StatFilter> = q.stats.iter().filter(|s| matches!(s.source, StatSource::Modifier(_))).collect();
        assert_eq!(rows.len(), hubris.modifiers.len(), "one row per modifier");
        for idx in &unmatched {
            let row = q.stats.iter().find(|s| s.source == StatSource::Modifier(*idx)).unwrap();
            assert!(!row.searchable && !row.enabled && row.id.is_empty());
            assert_eq!(row.text, hubris.modifiers[*idx].text);
        }
        // Even if the UI enables such a row, nothing invalid is sent.
        let mut forced = q.clone();
        forced.stats.iter_mut().for_each(|s| s.enabled = true);
        for group in forced.to_trade_json()["query"]["stats"].as_array().unwrap() {
            for f in group["filters"].as_array().unwrap() {
                assert!(!f["id"].as_str().unwrap().is_empty());
            }
        }
    }
}

/// Finding 12: heist contracts and blueprints.
#[test]
fn heist_properties_reach_the_query() {
    let contract = item(Game::Poe1, "heist_contract_records_office");
    let heist = contract.heist.as_ref().unwrap();
    assert_eq!(heist.jobs, vec![("Counter-Thaumaturgy".to_string(), 5)]);
    assert_eq!(heist.target_value.as_deref(), Some("Moderate Value"));
    let q = PriceQuery::suggest(&contract, Profile::QuickPrice, &QueryDefaults::default());
    let body = q.to_trade_json();
    assert_eq!(sent(&body, "heist_filters", "heist_counter_thaumaturgy"), json!({ "min": 1 }));
    assert_eq!(q.filter("heist_filters", "heist_counter_thaumaturgy").unwrap().item_value, Some(5.0));
    assert_eq!(sent(&body, "map_filters", "area_level"), json!({ "min": 83 }));
    let value = q.filter("heist_filters", "heist_objective_value").unwrap();
    assert_eq!((value.enabled, &value.value), (false, &FilterValue::Option("moderate".into())));

    let blueprint = item(Game::Poe1, "heist_blueprint_repository");
    let heist = blueprint.heist.as_ref().unwrap();
    assert_eq!((heist.wings(), heist.escape_routes(), heist.reward_rooms()), (Some((1, 3)), Some((1, 6)), Some((3, 21))));
    assert_eq!(heist.jobs.len(), 3);
    let q = PriceQuery::suggest(&blueprint, Profile::QuickPrice, &QueryDefaults::default());
    let body = q.to_trade_json();
    assert_eq!(sent(&body, "heist_filters", "heist_wings"), json!({ "min": 1 }));
    assert_eq!(sent(&body, "heist_filters", "heist_max_wings"), json!({ "min": 3 }));
    for id in ["heist_lockpicking", "heist_demolition", "heist_agility"] {
        assert_eq!(sent(&body, "heist_filters", id), json!({ "min": 1 }), "{id}");
    }
    assert!(sent(&body, "heist_filters", "heist_reward_rooms").is_null(), "offered, but off by default");
    assert_eq!(q.filter("heist_filters", "heist_reward_rooms").unwrap().item_value, Some(3.0));
    assert_eq!(q.filter("heist_filters", "heist_max_reward_rooms").unwrap().item_value, Some(21.0));
    let exact = PriceQuery::suggest(&blueprint, Profile::ExactMatch, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&exact, "heist_filters", "heist_max_escape_routes"), json!({ "min": 6 }));
}

/// Finding 12: logbooks.
#[test]
fn logbook_factions_and_areas_reach_the_query() {
    let q = suggest(Game::Poe1, "expedition_expedition_logbook_olroth", Profile::QuickPrice);
    let on: Vec<&str> = q.stats.iter().filter(|s| s.enabled).map(|s| s.id.as_str()).collect();
    assert!(on.contains(&"pseudo.pseudo_logbook_faction_druids") && on.contains(&"pseudo.pseudo_logbook_faction_knights"), "{on:?}");
    let area = stat(&q, "pseudo.pseudo_logbook_area_shipwreck_reef");
    assert_eq!((area.enabled, area.text.as_str()), (false, "Has Logbook Area: Shipwreck Reef"));
    let body = q.to_trade_json();
    let filters = body["query"]["stats"][0]["filters"].as_array().unwrap();
    assert!(filters.contains(&json!({ "id": "pseudo.pseudo_logbook_faction_knights", "disabled": false })));
    assert!(!q.stats.iter().any(|s| s.id == "pseudo.pseudo_number_of_implicit_mods"), "area lines are not implicit modifiers");
}

/// Finding 12: maps and waystones.
#[test]
fn map_properties_reach_the_query() {
    let map = suggest(Game::Poe1, "map_armoured_map", Profile::ExactMatch);
    let body = map.to_trade_json();
    assert_eq!(sent(&body, "map_filters", "map_iiq"), json!({ "min": 13, "max": 13 }));
    assert_eq!(sent(&body, "map_filters", "map_iir"), json!({ "min": 8, "max": 8 }));
    assert_eq!(sent(&body, "map_filters", "map_packsize"), json!({ "min": 5, "max": 5 }));
    let quick = suggest(Game::Poe1, "map_armoured_map", Profile::QuickPrice);
    let iiq = quick.filter("map_filters", "map_iiq").unwrap();
    assert_eq!((iiq.enabled, iiq.item_value, &iiq.value), (false, Some(13.0), &FilterValue::at_least(13.0)));

    // Alternate map quality and "more" bonuses are pseudo stats.
    let cards = suggest(Game::Poe1, "map_map_quality_cards", Profile::ExactMatch);
    assert_eq!(stat(&cards, "pseudo.pseudo_map_more_card_drops").min, Some(50.0));
    assert_eq!(stat(&cards, "pseudo.pseudo_map_quality_cards").min, Some(20.0));
    assert!(stat(&cards, "pseudo.pseudo_map_quality_cards").enabled);
    assert!(!stat(&suggest(Game::Poe1, "map_map_quality_cards", Profile::QuickPrice), "pseudo.pseudo_map_quality_cards").enabled);
    for (fixture, id) in [
        ("map_map_quality_currency", "pseudo.pseudo_map_quality_currency"),
        ("map_map_quality_scarabs", "pseudo.pseudo_map_quality_scarabs"),
        ("map_map_quality_pack_size", "pseudo.pseudo_map_quality_pack_size"),
        ("map_map_quality_rarity", "pseudo.pseudo_map_quality_rarity"),
    ] {
        assert!(item(Game::Poe1, fixture).pseudos.iter().any(|p| p.id == id), "{fixture}");
    }

    // PoE2: `Monster Rarity` is recognised, revives and drop chance are offered.
    let way = item(Game::Poe2, "waystone_barren_frontier");
    let info = way.map.as_ref().unwrap();
    assert_eq!((info.rarity, info.rare_monsters, info.revives, info.drop_chance), (Some(40), Some(103), Some(0), Some(120)));
    let body = PriceQuery::suggest(&way, Profile::ExactMatch, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&body, "map_filters", "map_rare_monsters"), json!({ "min": 103, "max": 103 }));
    assert_eq!(sent(&body, "map_filters", "map_iir"), json!({ "min": 40, "max": 40 }));
    assert_eq!(sent(&body, "map_filters", "map_revives"), json!({ "min": 0, "max": 0 }));
    assert_eq!(sent(&body, "map_filters", "map_bonus"), json!({ "min": 120, "max": 120 }));
    let route = PriceQuery::suggest(&item(Game::Poe2, "ee2_waystone_desolate_route"), Profile::ExactMatch, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&route, "map_filters", "map_packsize"), json!({ "min": 34, "max": 34 }));
    assert_eq!(sent(&route, "map_filters", "map_rare_monsters"), json!({ "min": 28, "max": 28 }));
    assert_eq!(sent(&route, "map_filters", "map_revives"), json!({ "min": 2, "max": 2 }));
}

/// Finding 12: requirements, socket colours, memory strands, flags, alternate quality.
#[test]
fn equipment_properties_reach_the_query() {
    let boots = item(Game::Poe1, "boot_sorcerer_boots");
    assert_eq!(boots.memory_strands, Some(61));
    let colours = boots.sockets.as_ref().unwrap().colours();
    assert_eq!((colours.red, colours.green, colours.blue, colours.white), (0, 0, 3, 0));
    let q = PriceQuery::suggest(&boots, Profile::QuickPrice, &QueryDefaults::default());
    let body = q.to_trade_json();
    assert_eq!(sent(&body, "misc_filters", "memory_level"), json!({ "min": 61 }), "a normal base with strands is priced on them");
    // Requirements and colours are offered, off by default.
    assert!(body["query"]["filters"]["req_filters"].is_null());
    let lvl = q.filter("req_filters", "lvl").unwrap();
    assert_eq!((&lvl.value, lvl.item_value), (&FilterValue::at_most(67.0), Some(67.0)));
    assert_eq!(q.filter("req_filters", "int").unwrap().item_value, Some(123.0));
    let mut with = q.clone();
    for (group, id) in [("req_filters", "int"), ("socket_filters", "sockets")] {
        with.filters.extra.iter_mut().find(|f| f.group == group && f.id == id).unwrap().enabled = true;
    }
    with.filters.sockets = RangeFilter::at_least(3.0);
    let body = with.to_trade_json();
    assert_eq!(sent(&body, "req_filters", "int"), json!({ "max": 123 }));
    assert_eq!(sent(&body, "socket_filters", "sockets"), json!({ "min": 3, "b": 3 }), "colours merge with the socket count");

    // Twice corrupted (both games).
    let ring = suggest(Game::Poe1, "accessory_twice_corrupted_ring", Profile::QuickPrice).to_trade_json();
    assert_eq!(sent(&ring, "misc_filters", "twice_corrupted"), json!({ "option": "true" }));
    assert_eq!(sent(&ring, "misc_filters", "corrupted"), json!({ "option": "true" }));
    let hh = suggest(Game::Poe2, "accessory_twice_corrupted_headhunter", Profile::QuickPrice).to_trade_json();
    assert_eq!(sent(&hh, "misc_filters", "twice_corrupted"), json!({ "option": "true" }));
    assert!(sent(&suggest(Game::Poe2, "accessory_corrupted_headhunter", Profile::QuickPrice).to_trade_json(), "misc_filters", "twice_corrupted").is_null());

    // Bench crafts and desecrated modifiers are offered as item flags.
    let crafted = suggest(Game::Poe1, "synthetic_veiled_crafted_amulet", Profile::QuickPrice);
    assert_eq!(crafted.filter("misc_filters", "crafted").map(|f| f.enabled), Some(false));
    let desecrated = suggest(Game::Poe2, "ee2_weapon_storm_core_all_modifier_types", Profile::ExactMatch).to_trade_json();
    assert_eq!(sent(&desecrated, "misc_filters", "desecrated"), json!({ "option": "true" }));
    assert!(sent(&desecrated, "equipment_filters", "damage").is_null(), "average damage is offered but off");

    // PoE2 unidentified tier.
    let unid = item(Game::Poe2, "ee2_accessory_unidentified_tier_sapphire_ring");
    assert!(unid.flags.unidentified);
    assert_eq!(unid.unidentified_tier, Some(4));
    let body = PriceQuery::suggest(&unid, Profile::QuickPrice, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&body, "misc_filters", "unidentified_tier"), json!({ "min": 4 }));
    assert_eq!(sent(&body, "misc_filters", "identified"), json!({ "option": "false" }));

    // Stack size is populated for stackables (off by default).
    let splinter = suggest(Game::Poe1, "map_ultimatum_thread", Profile::QuickPrice);
    assert_eq!((splinter.filters.stack_size.enabled, splinter.filters.stack_size.min), (false, Some(34.0)));

    // Corpses: type and implicit lines (currency rarity used to drop them).
    let corpse = item(Game::Poe1, "corpse_perfect_needle_horror");
    assert_eq!(corpse.corpse_type.as_deref(), Some("Demon"));
    assert_eq!(corpse.modifiers.len(), 3);
    let body = PriceQuery::suggest(&corpse, Profile::QuickPrice, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&body, "misc_filters", "corpse_type"), json!({ "option": "demon" }));

    // Gems: Vaal flag, experience progress, awakened category.
    let vaal = suggest(Game::Poe1, "gem_vaal_double_strike", Profile::QuickPrice).to_trade_json();
    assert_eq!(sent(&vaal, "misc_filters", "gem_vaal"), json!({ "option": "true" }));
    let awakened = item(Game::Poe1, "synthetic_gem_awakened_multistrike_support");
    assert_eq!((awakened.base_type.as_str(), awakened.category.as_deref()), ("Awakened Multistrike Support", Some("gem.supportgemplus")));
    assert_eq!(awakened.gem.as_ref().unwrap().experience_percent(), Some(35.6));
    let q = PriceQuery::suggest(&awakened, Profile::QuickPrice, &QueryDefaults::default());
    assert_eq!(q.filter("misc_filters", "gem_level_progress").unwrap().item_value, Some(35.6));
    assert_eq!(sent(&q.to_trade_json(), "misc_filters", "gem_level"), json!({ "min": 4 }));

    // Incubators and Facetor's Lenses.
    let incubator = item(Game::Poe1, "synthetic_currency_diviners_incubator");
    assert_eq!((incubator.base_type.as_str(), incubator.category.as_deref(), incubator.item_level), ("Diviner's Incubator", Some("currency.incubator"), Some(84)));
    assert_eq!(incubator.stack_size.map(|s| s.count), Some(3));
    let lens = item(Game::Poe1, "synthetic_currency_facetors_lens");
    assert_eq!(lens.stored_experience, Some(1_250_000_000.0));
    let body = PriceQuery::suggest(&lens, Profile::QuickPrice, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&body, "misc_filters", "stored_experience"), json!({ "min": 1250000000 }));

    // Scourged items keep their scourge modifiers.
    let scourged = item(Game::Poe1, "synthetic_accessory_scourged_ring");
    assert!(scourged.flags.scourged);
    assert_eq!(scourged.mods_of(ModKind::Scourge).count(), 2);
    assert!(scourged.mods_of(ModKind::Scourge).all(|m| m.stat.as_ref().is_some_and(|s| s.group == "scourge")));

    // Catalysed jewellery: alternate quality is a pseudo stat.
    let mut found = false;
    for (name, text) in all_fixtures(Game::Poe1) {
        let it = parse_item(&text, Game::Poe1, data(Game::Poe1)).unwrap();
        if it.quality_type.is_some() && it.category.as_deref().is_some_and(|c| c.starts_with("accessory")) {
            assert!(it.pseudos.iter().any(|p| p.id.starts_with("pseudo.pseudo_jewellery_")), "{name}: {:?}", it.quality_type);
            found = true;
        }
    }
    assert!(found, "some fixture is catalysed jewellery");
}

/// Finding 13: Chronicle of Atzoatl rooms.
#[test]
fn temple_rooms_reach_the_query() {
    let temple = item(Game::Poe1, "map_chronicleof_atzoatl");
    assert_eq!(temple.temple.len(), 12);
    assert_eq!(temple.temple.iter().filter(|r| !r.open).map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["Banquet Hall", "Apex of Atzoatl"]);
    assert_eq!(temple.temple[2], TempleRoom { name: "Locus of Corruption (Tier 3)".into(), tier: Some(3), open: true });
    assert!(temple.other_text.iter().all(|t| !t.contains("Open Rooms")), "rooms are no longer unknown text");
    let q = PriceQuery::suggest(&temple, Profile::QuickPrice, &QueryDefaults::default());
    let rooms: Vec<&StatFilter> = q.stats.iter().filter(|s| s.id.starts_with("pseudo.pseudo_temple_")).collect();
    assert_eq!(rooms.len(), 12, "every room is offered");
    let on: Vec<&str> = rooms.iter().filter(|s| s.enabled).map(|s| s.text.as_str()).collect();
    assert_eq!(on, vec!["Has Room: Locus of Corruption (Tier 3)", "Has Room: Apex of Ascension (Tier 3)"], "valuable open rooms are searched; the obstructed apex is not");
    let body = q.to_trade_json();
    let filters = body["query"]["stats"][0]["filters"].as_array().unwrap();
    assert!(filters.contains(&json!({ "id": "pseudo.pseudo_temple_corruption_room_3", "value": { "option": 1 }, "disabled": false })), "{filters:?}");
    let apex = stat(&q, "pseudo.pseudo_temple_apex");
    assert_eq!((apex.option, apex.text.as_str()), (Some(2), "Has Room: Apex of Atzoatl (obstructed)"));

    let other = suggest(Game::Poe1, "map_chronicleof_atzoatl_room_filters", Profile::QuickPrice);
    let on: Vec<&str> = other.stats.iter().filter(|s| s.enabled).map(|s| s.text.as_str()).collect();
    assert_eq!(on, vec!["Has Room: Doryani's Institute (Tier 3)", "Has Room: Locus of Corruption (Tier 3)", "Has Room: Apex of Atzoatl"]);
}

/// Finding 28: Inscribed Ultimatums and Forbidden Tomes (synthetic texts, see the fixture README).
#[test]
fn ultimatum_and_sanctum_reach_the_query() {
    let ult = item(Game::Poe1, "synthetic_inscribed_ultimatum_currency");
    assert_eq!(ult.base_type, "Inscribed Ultimatum");
    let info = ult.ultimatum.as_ref().unwrap();
    assert_eq!(info.challenge.as_deref(), Some("Stand in the Stone Circles"));
    assert_eq!((info.sacrifice.as_deref(), info.sacrifice_count), (Some("Divine Orb"), Some(2)));
    assert_eq!(info.reward.as_deref(), Some("Doubles sacrificed Currency"));
    assert_eq!(ult.area_level, Some(83));
    assert!(ult.heist.is_none(), "`Requires Sacrifice` is not a heist job");
    let mods: Vec<&str> = ult.modifiers.iter().filter_map(|m| m.stat.as_ref()).map(|s| s.ids[0].split('.').next().unwrap()).collect();
    assert_eq!(mods, vec!["ultimatum"; 4], "the arena modifiers match the ultimatum stat group");
    let q = PriceQuery::suggest(&ult, Profile::QuickPrice, &QueryDefaults::default());
    let body = q.to_trade_json();
    assert_eq!(body["query"]["type"], "Inscribed Ultimatum");
    assert_eq!(sent(&body, "ultimatum_filters", "ultimatum_reward"), json!({ "option": "DoubleCurrency" }));
    assert_eq!(sent(&body, "ultimatum_filters", "ultimatum_input"), json!({ "option": "Divine Orb" }));
    assert!(sent(&body, "ultimatum_filters", "ultimatum_challenge").is_null());
    assert_eq!(q.filter("ultimatum_filters", "ultimatum_challenge").unwrap().value, FilterValue::Option("Conquer".into()));
    let exact = PriceQuery::suggest(&ult, Profile::ExactMatch, &QueryDefaults::default()).to_trade_json();
    assert_eq!(sent(&exact, "ultimatum_filters", "ultimatum_challenge"), json!({ "option": "Conquer" }));

    let unique = suggest(Game::Poe1, "synthetic_inscribed_ultimatum_unique", Profile::QuickPrice).to_trade_json();
    assert_eq!(sent(&unique, "ultimatum_filters", "ultimatum_reward"), json!({ "option": "ExchangeUnique" }));
    assert_eq!(sent(&unique, "ultimatum_filters", "ultimatum_output"), json!({ "option": "Voidforge" }));
    assert_eq!(sent(&unique, "ultimatum_filters", "ultimatum_input"), json!({ "option": "Tabula Rasa" }));

    // The real Forbidden Tome text has no run state: nothing is invented.
    let tome = item(Game::Poe1, "sanctum_forbidden_tome");
    assert!(tome.sanctum.is_none());
    let body = PriceQuery::suggest(&tome, Profile::QuickPrice, &QueryDefaults::default()).to_trade_json();
    assert!(body["query"]["filters"]["sanctum_filters"].is_null());
    assert_eq!(sent(&body, "map_filters", "area_level"), json!({ "min": 83 }));
    // If the text does state it, it is searched.
    let run = item(Game::Poe1, "synthetic_sanctum_forbidden_tome_in_progress");
    assert_eq!(run.sanctum, Some(SanctumInfo { resolve: Some(187), max_resolve: Some(243), inspiration: Some(62), aureus: Some(1240) }));
    let body = PriceQuery::suggest(&run, Profile::QuickPrice, &QueryDefaults::default()).to_trade_json();
    assert_eq!(body["query"]["filters"]["sanctum_filters"]["filters"], json!({ "sanctum_resolve": { "min": 187 }, "sanctum_max_resolve": { "min": 243 }, "sanctum_inspiration": { "min": 62 }, "sanctum_gold": { "min": 1240 } }));

    // Mirrored Tablet reflections only exist as pseudo stats; they are matched and searched.
    let tablet = suggest(Game::Poe1, "synthetic_map_mirrored_tablet", Profile::QuickPrice);
    let kalandra = stat(&tablet, "pseudo.lake_36591");
    assert_eq!((kalandra.text.as_str(), kalandra.enabled, kalandra.min), ("Reflection of Kalandra (Difficulty #)", true, Some(9.0)));
    assert_eq!(tablet.stats.iter().filter(|s| s.id.starts_with("pseudo.lake_") && s.enabled).count(), 4);
}

/// Findings 15 and 16: the query model.
#[test]
fn query_model_covers_price_groups_and_custom_stats() {
    let ring = item(Game::Poe1, "accessory_twice_corrupted_ring");
    let mut q = PriceQuery::suggest(&ring, Profile::QuickPrice, &QueryDefaults::default());
    // Price bounds, currency, collapse, listed, status, sale type, account, fee.
    q.filters.price = PriceFilter { currency: Some("divine".into()), min: Some(1.0), max: Some(5.5) };
    q.filters.collapse_by_account = true;
    q.filters.listed_within = Some(ListedWithin::Months2);
    q.filters.account = Some(" Seller#1234 ".into());
    q.filters.sale_type = Some("priced_with_info".into());
    q.filters.gold_fee = RangeFilter { enabled: true, min: None, max: Some(5000.0) };
    q.status = ListingStatus::Available;
    let body = q.to_trade_json();
    assert_eq!(body["query"]["status"], json!({ "option": "available" }));
    assert_eq!(
        body["query"]["filters"]["trade_filters"]["filters"],
        json!({
            "indexed": { "option": "2months" },
            "price": { "option": "divine", "min": 1, "max": 5.5 },
            "collapse": { "option": "true" },
            "account": { "input": "Seller#1234" },
            "sale_type": { "option": "priced_with_info" },
            "fee": { "max": 5000 },
        })
    );
    // Any currency of the static document is offered for the price, schema options first.
    let schema = schema(Game::Poe1);
    let currencies = price_currency_options(&schema, data(Game::Poe1));
    assert_eq!(currencies[0].id, None);
    assert_eq!(currencies[1].id.as_deref(), Some("chaos_divine"));
    for id in ["mirror", "exalted", "divine", "chaos", "annul"] {
        assert_eq!(currencies.iter().filter(|c| c.id.as_deref() == Some(id)).count(), 1, "{id}");
    }
    assert!(currencies.len() > 50);
    let poe2 = price_currency_options(&self::schema(Game::Poe2), data(Game::Poe2));
    assert_eq!(poe2[1].id.as_deref(), Some("exalted_divine"));

    // A filter the item does not have: "identified: no", through the schema.
    let def = schema.find("misc_filters", "identified").unwrap();
    assert!(q.set_filter(def, FilterValue::bool(false)));
    assert_eq!(sent(&q.to_trade_json(), "misc_filters", "identified"), json!({ "option": "false" }));
    q.filters.extra.retain(|f| !(f.group == "misc_filters" && f.id == "identified"));
    assert!(sent(&q.to_trade_json(), "misc_filters", "identified").is_null());
    // The status can be set through the schema as well.
    assert!(q.set_filter(schema.find("status_filters", "status").unwrap(), FilterValue::Option("securable".into())));
    assert_eq!(q.status, ListingStatus::Securable);

    // A stat the item does not have.
    let found = data(Game::Poe1).search_stats("increased movement speed", 50);
    assert_eq!(found[0].text, "#% increased Movement Speed");
    let ms = found.iter().find(|s| s.id.starts_with("explicit.")).unwrap();
    let mut q = PriceQuery::suggest(&ring, Profile::QuickPrice, &QueryDefaults::default());
    q.stats.iter_mut().for_each(|s| s.enabled = false);
    let added = q.add_stat(ms);
    q.stats[added].min = Some(25.0);
    assert_eq!(q.stats[added].source, StatSource::Custom);
    assert_eq!(q.to_trade_json()["query"]["stats"], json!([{ "type": "and", "filters": [{ "id": ms.id, "value": { "min": 25 }, "disabled": false }] }]));

    // Stat groups of every type.
    let id_of = |q: &PriceQuery, text: &str| q.stats.iter().position(|s| s.text == text).unwrap_or_else(|| panic!("{text}"));
    let (attrs, int, regen, adds) = (
        id_of(&q, "+# to all Attributes"),
        id_of(&q, "+# to Intelligence"),
        id_of(&q, "#% increased Mana Regeneration Rate"),
        id_of(&q, "Adds # to # Physical Damage to Attacks"),
    );
    for i in [attrs, int, regen, adds] {
        q.stats[i].enabled = true;
    }
    let count = q.add_stat_group(StatGroupKind::Count);
    q.stat_groups[count].min = Some(1.0);
    q.stat_groups[count].max = Some(2.0);
    q.set_stat_group(attrs, count);
    q.set_stat_group(int, count);
    let not = q.add_stat_group(StatGroupKind::Not);
    q.set_stat_group(regen, not);
    let weight = q.add_stat_group(StatGroupKind::WeightedSum);
    q.stat_groups[weight].min = Some(40.0);
    q.set_stat_group(adds, weight);
    q.stats[adds].weight = Some(2.0);
    q.stats[adds].min = None;
    let conditional = q.add_stat_group(StatGroupKind::If);
    q.set_stat_group(added, conditional);
    let stats = q.to_trade_json()["query"]["stats"].clone();
    let ids = |i: usize| -> Vec<String> { stats[i]["filters"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect() };
    assert_eq!(stats.as_array().unwrap().iter().map(|g| g["type"].as_str().unwrap()).collect::<Vec<_>>(), vec!["and", "count", "not", "weight", "if"]);
    assert_eq!(stats[0]["filters"], json!([]));
    assert_eq!(stats[1]["value"], json!({ "min": 1, "max": 2 }));
    assert_eq!(ids(1), vec![q.stats[attrs].id.clone(), q.stats[int].id.clone()]);
    assert_eq!(ids(2), vec![q.stats[regen].id.clone()]);
    assert_eq!(stats[3], json!({ "type": "weight", "value": { "min": 40 }, "filters": [{ "id": q.stats[adds].id, "value": { "weight": 2 }, "disabled": false }] }));
    assert_eq!(ids(4), vec![ms.id.clone()]);
    assert_eq!(StatGroupKind::WeightedSumV2.api_type(), "weight2");
    // Removing a group returns its stats to the default group.
    q.remove_stat_group(count);
    assert_eq!((q.stats[attrs].group, q.stats[regen].group, q.stat_groups.len()), (0, 1, 4));
    q.remove_stat_group(0);
    assert_eq!(q.stat_groups.len(), 4, "the default group cannot be removed");

    // Each stat row carries the item's own value, its roll range and tier.
    let gloves = PriceQuery::suggest(&item(Game::Poe1, "synthetic_eldritch_gloves"), Profile::QuickPrice, &QueryDefaults::default());
    let life = gloves.stats.iter().find(|s| s.text == "+# to maximum Life").unwrap();
    assert_eq!((life.value, life.roll, life.tier, &life.values), (Some(85.0), Some(RollRange { min: 85.0, max: 99.0 }), Some(2), &vec![85.0]));
    let bow = PriceQuery::suggest(&item(Game::Poe2, "ee2_weapon_storm_core_all_modifier_types"), Profile::QuickPrice, &QueryDefaults::default());
    let adds = bow.stats.iter().find(|s| s.kind == Some(ModKind::Fractured)).unwrap();
    assert_eq!(adds.values, vec![10.0, 273.0]);
    assert_eq!(adds.ranges, vec![Some(RollRange { min: 1.0, max: 16.0 }), Some(RollRange { min: 239.0, max: 300.0 })]);
    assert_eq!((adds.value, adds.roll), (Some(141.5), Some(RollRange { min: 120.0, max: 158.0 })), "two-number stats are searched by their average");
    // An inverted stat's range is inverted with it.
    let tablet = PriceQuery::suggest(&item(Game::Poe2, "tablet_voidtouched_invocation"), Profile::QuickPrice, &QueryDefaults::default());
    let tribute = tablet.stats.iter().find(|s| s.text.contains("Tribute")).unwrap();
    assert_eq!((tribute.value, tribute.roll), (Some(-28.0), Some(RollRange { min: -30.0, max: -20.0 })));
}

/// Finding 25: a fractured modifier that a pseudo total counts is still searched as fractured.
#[test]
fn fractured_modifier_absorbed_by_a_pseudo_stays_enabled() {
    let belt = item(Game::Poe1, "accessory_honour_leash");
    let q = PriceQuery::suggest(&belt, Profile::QuickPrice, &QueryDefaults::default());
    let chaos = q.stats.iter().find(|s| s.id == "pseudo.pseudo_total_chaos_resistance").unwrap();
    assert!(chaos.enabled);
    let StatSource::Pseudo(p) = chaos.source else { panic!() };
    let fractured = q.stats.iter().find(|s| s.kind == Some(ModKind::Fractured)).unwrap();
    let StatSource::Modifier(m) = fractured.source else { panic!() };
    assert!(belt.pseudos[p].sources.contains(&m), "the fixture's fractured modifier is absorbed by the chaos total");
    assert!(fractured.enabled);
}

/// Finding 17: bulk exchange.
#[test]
fn bulk_exchange_quantity_stock_and_offers() {
    let thread = item(Game::Poe1, "map_ultimatum_thread");
    let mut q = PriceQuery::suggest(&thread, Profile::QuickPrice, &QueryDefaults::default());
    let ex = q.exchange.as_mut().expect("a stackable fragment is a bulk item");
    assert_eq!(ex.quantity, Some(34), "the stack in hand is the default quantity");
    assert_eq!(ex.minimum, None, "but no minimum stock is demanded unless asked");
    ex.have = vec!["chaos".into(), "divine".into(), "exalted".into()];
    ex.want_quantity(Some(40));
    ex.collapse_by_account = true;
    ex.include_unfulfillable = true;
    let body = q.to_exchange_json().unwrap();
    assert_eq!(
        body["query"],
        json!({ "status": { "option": "online" }, "have": ["chaos", "divine", "exalted"], "want": [thread.exchange_id.clone().unwrap()], "minimum": 40, "fulfillable": null, "collapse": true })
    );
    q.exchange.as_mut().unwrap().want_quantity(None);
    assert!(q.to_exchange_json().unwrap()["query"].get("minimum").is_none());

    // Lots: an offer of 8 items for 3 chaos with 100 in stock, wanting 40 → 5 lots.
    let lots = exchange_lots(8.0, 3.0, 100.0, 40.0).unwrap();
    assert_eq!((lots.lots, lots.receive, lots.pay, lots.covers_wanted), (5, 40.0, 15.0, true));
    assert_eq!(lots.unit_price, 0.375);
    // Rounded up to whole lots.
    let lots = exchange_lots(8.0, 3.0, 100.0, 41.0).unwrap();
    assert_eq!((lots.lots, lots.receive, lots.pay), (6, 48.0, 18.0));
    // Capped by stock.
    let lots = exchange_lots(8.0, 3.0, 20.0, 40.0).unwrap();
    assert_eq!((lots.lots, lots.receive, lots.covers_wanted), (2, 16.0, false));
    assert_eq!(exchange_lots(8.0, 3.0, 7.0, 40.0), None, "stock below one lot");
    assert_eq!(exchange_lots(0.0, 3.0, 7.0, 40.0), None);
    assert_eq!(exchange_lots(1.0, 150.0, 3.0, 0.0).unwrap().lots, 1, "no quantity means one lot");

    // Free-text exchange requests.
    let d = data(Game::Poe1);
    assert_eq!(resolve_exchange(d, "", "Divine Orb").unwrap(), ExchangeQuery::new(vec!["chaos".into()], vec!["divine".into()]));
    assert_eq!(resolve_exchange(d, "chaos, Exalted Orb", "the void").unwrap().have, vec!["chaos", "exalted"]);
    let empty = resolve_exchange(d, "Chaos Orb", "  ").unwrap_err();
    assert_eq!(empty, ExchangeError::NothingWanted);
    assert_eq!(empty.to_string(), "Enter what you want to buy on the bulk exchange.");
    let unknown = resolve_exchange(d, "", "Orb of Nonsense").unwrap_err();
    assert_eq!(unknown.to_string(), "“Orb of Nonsense” is not something the bulk exchange knows. Use the name shown in game.");
    assert_eq!(resolve_exchange(d, "divine", "Divine Orb").unwrap_err(), ExchangeError::SameItem("Divine Orb".into()));
    // A name with a comma in it is one name, also in a list.
    assert_eq!(resolve_exchange(d, "", "Farrul, First of the Plains").unwrap().want, vec!["farrul-first-of-the-plains"]);
    assert_eq!(resolve_exchange(d, "", "Brush, Paint and Palette,Saqawal, First of the Sky, divine").unwrap().want, vec!["brush-paint-and-palette", "saqawal-first-of-the-sky", "divine"]);
    assert_eq!(resolve_exchange(d, "", "Farrul, Nonsense").unwrap_err(), ExchangeError::Unknown("Farrul".into()));
    // An empty "pay with" is the user's own usual list, without what is being bought.
    let usual = ["divine".to_owned(), "no-such-currency".to_owned(), "exalted".to_owned()];
    assert_eq!(resolve_exchange_paying(d, " ", "Exalted Orb", &usual).unwrap().have, vec!["divine"]);
    assert_eq!(resolve_exchange_paying(d, "", "Divine Orb", &usual[..1]).unwrap().have, vec!["chaos"], "nothing of it left: the game's usual");
    assert_eq!(resolve_exchange_paying(d, "chaos", "Divine Orb", &usual).unwrap().have, vec!["chaos"], "what was typed wins");
    // Have-currency choices come from the static document.
    assert!(d.static_by_id("mirror").is_some());
    assert_eq!(default_exchange_have(Game::Poe2), vec!["exalted", "divine", "chaos"]);
}

/// Finding 25: the market text search resolves unique names.
#[test]
fn market_text_resolves_uniques() {
    let d = data(Game::Poe1);
    let Some(MarketTarget::Unique(hh)) = d.market_target("headhunter") else { panic!("{:?}", d.market_target("headhunter")) };
    assert_eq!((hh.name.as_deref(), hh.base_type.as_str()), (Some("Headhunter"), "Leather Belt"));
    let q = PriceQuery::for_market_target(Game::Poe1, &MarketTarget::Unique(hh), &QueryDefaults::default());
    let body = q.to_trade_json();
    assert_eq!((body["query"]["name"].as_str(), body["query"]["type"].as_str()), (Some("Headhunter"), Some("Leather Belt")));
    assert_eq!(body["query"]["stats"], json!([{ "type": "and", "filters": [] }]));
    assert!(matches!(d.market_target(" Chaos Orb "), Some(MarketTarget::Exchange(e)) if e.id == "chaos"));
    let chaos = PriceQuery::for_market_target(Game::Poe1, &d.market_target("Chaos Orb").unwrap(), &QueryDefaults::default());
    assert_eq!(chaos.to_exchange_json().unwrap()["query"], json!({ "status": { "option": "online" }, "have": ["divine"], "want": ["chaos"] }));
    // Nothing of the user's own list left to pay with: the game's usual currencies.
    let only_divine = QueryDefaults { exchange_have: vec!["divine".into()], ..QueryDefaults::default() };
    let divine = PriceQuery::for_market_target(Game::Poe1, &d.market_target("Divine Orb").unwrap(), &only_divine);
    assert_eq!(divine.exchange.unwrap().have, ["chaos"]);
    let copied = parse_item("Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20\n", Game::Poe1, d).unwrap();
    assert_eq!(PriceQuery::suggest(&copied, Profile::QuickPrice, &only_divine).exchange.unwrap().have, ["chaos"]);
    assert!(matches!(d.market_target("Vaal Regalia"), Some(MarketTarget::Item(e)) if e.base_type == "Vaal Regalia"));
    assert!(matches!(d.market_target("Kinetic Blast of Clustering"), Some(MarketTarget::Item(e)) if e.disc.is_some()));
    assert_eq!(d.market_target("some words that name nothing"), None);
    assert_eq!(d.market_target("  "), None);
    assert!(matches!(data(Game::Poe2).market_target("Megalomaniac"), Some(MarketTarget::Unique(_))));
}
