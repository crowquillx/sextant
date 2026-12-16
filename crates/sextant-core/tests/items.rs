mod common;
use common::*;
use sextant_core::*;

fn stat_ids(item: &ParsedItem) -> Vec<&str> {
    item.modifiers.iter().filter_map(|m| m.stat.as_ref()).map(|s| s.ids[0].as_str()).collect()
}

fn find<'a>(item: &'a ParsedItem, text: &str) -> &'a Modifier {
    item.modifiers.iter().find(|m| m.text.contains(text)).unwrap_or_else(|| panic!("no modifier containing {text:?}"))
}

#[test]
fn rejects_non_items() {
    let d = data(Game::Poe1);
    assert_eq!(parse_item("", Game::Poe1, d), Err(ParseError::Empty));
    assert_eq!(parse_item("hello world\nthis is chat", Game::Poe1, d), Err(ParseError::NotAnItem));
    assert_eq!(parse_item("Rarity: Rare\n--------\nfoo", Game::Poe1, d), Err(ParseError::MissingName));
}

#[test]
fn scarabs_with_a_suffix_are_scarabs() {
    let text = "Item Class: Map Fragments\nRarity: Normal\nAbyss Scarab of Multitudes\n--------\nStack Size: 1/20\n--------\nArea contains 4 additional Abyss Cracks\n";
    let item = parse_item(text, Game::Poe1, data(Game::Poe1)).unwrap();
    assert_eq!(item.category.as_deref(), Some("map.scarab"));
}

#[test]
fn a_line_with_very_many_numbers_does_not_upset_the_parser() {
    let numbers: Vec<String> = (1..=40).map(|n| n.to_string()).collect();
    let text = format!("Item Class: Rings\nRarity: Rare\nDoom Loop\nGold Ring\n--------\nItem Level: 80\n--------\nAdds {} Fire Damage\n", numbers.join(" to "));
    let item = parse_item(&text, Game::Poe1, data(Game::Poe1)).unwrap();
    assert_eq!(item.modifiers.len(), 1);
}

#[test]
fn tolerates_crlf_and_unknown_sections() {
    let text = fixture(Game::Poe1, "glove_death_nails").replace('\n', "\r\n") + "--------\r\nSome Future Section: 12\r\nWho knows\r\n";
    let item = parse_item(&text, Game::Poe1, data(Game::Poe1)).unwrap();
    assert_eq!(item.name.as_deref(), Some("Death Nails"));
    assert_eq!(item.base_type, "Assassin's Mitts");
    assert!(item.other_text.iter().any(|t| t.contains("Who knows")));
}

#[test]
fn poe1_rare_armour_advanced_with_influence() {
    let item = item(Game::Poe1, "glove_dragon_talons");
    assert!(item.advanced);
    assert_eq!(item.rarity, Rarity::Rare);
    assert_eq!(item.item_class.as_deref(), Some("Gloves"));
    assert_eq!(item.name.as_deref(), Some("Dragon Talons"));
    assert_eq!(item.base_type, "Vaal Gauntlets");
    assert_eq!(item.category.as_deref(), Some("armour.gloves"));
    assert_eq!(item.item_level, Some(85));
    assert_eq!(item.defences.armour, Some(234.0));
    assert_eq!(item.requirements, Requirements { level: Some(68), strength: Some(100), dexterity: None, intelligence: None });
    let sockets = item.sockets.as_ref().unwrap();
    assert_eq!((sockets.count, sockets.links), (3, 3));
    assert_eq!(item.influences, vec![Influence::Elder]);
    assert!(item.is_armour() && !item.is_weapon());

    let light = find(&item, "Lightning Damage to Attacks");
    assert_eq!(light.kind, ModKind::Explicit);
    assert_eq!(light.text, "Adds 2 to 41 Lightning Damage to Attacks");
    assert_eq!(light.values, vec![2.0, 41.0]);
    assert_eq!(light.ranges, vec![Some(RollRange { min: 1.0, max: 4.0 }), Some(RollRange { min: 40.0, max: 43.0 })]);
    let info = light.info.as_ref().unwrap();
    assert_eq!((info.name.as_deref(), info.affix, info.tier), (Some("Arcing"), Some(Affix::Prefix), Some(1)));
    assert_eq!(info.tags, vec!["Damage", "Elemental", "Lightning", "Attack"]);
    assert_eq!(light.stat.as_ref().unwrap().value, Some(21.5));

    // Two stats under one annotation line, the first with an "Unscalable Value" marker.
    let support = find(&item, "Supported by Level 18");
    let accuracy = find(&item, "Global Accuracy Rating");
    assert_eq!(support.group, accuracy.group);
    assert_eq!(support.text, "Socketed Gems are Supported by Level 18 Additional Accuracy Support");
    assert!(support.matched() && accuracy.matched());
    assert_eq!(accuracy.info.as_ref().unwrap().name.as_deref(), Some("of the Elder"));
    assert!(item.modifiers.iter().all(Modifier::matched));
}

#[test]
fn poe1_rare_weapon_dps() {
    let item = item(Game::Poe1, "weapon_phoenix_bane");
    assert_eq!(item.category.as_deref(), Some("weapon.rapier"));
    let w = item.weapon.as_ref().unwrap();
    assert_eq!(w.physical.as_ref().map(|d| (d.min, d.max)), Some((37.0, 71.0)));
    assert_eq!(w.elemental.len(), 2);
    assert_eq!(w.crit_chance, Some(7.04));
    assert_eq!(w.attacks_per_second, Some(1.71));
    let dps = item.dps().unwrap();
    assert_eq!((dps.physical, dps.elemental, dps.total), (92.3, 295.8, 388.2));
    // Local variants are chosen on weapons.
    let phys = find(&item, "Adds 9 to 20 Physical Damage").stat.as_ref().unwrap();
    assert!(phys.local);
    assert_eq!(phys.ids, vec!["explicit.stat_1940865751"]);
    let aps = find(&item, "increased Attack Speed").stat.as_ref().unwrap();
    assert_eq!(aps.ids, vec!["explicit.stat_210067635"]);
    let crafted = find(&item, "increased Lightning Damage");
    assert_eq!(crafted.kind, ModKind::Crafted);
    assert!(crafted.stat.as_ref().unwrap().ids[0].starts_with("crafted."));
    let implicit = find(&item, "Global Critical Strike Multiplier");
    assert_eq!(implicit.kind, ModKind::Implicit);
    assert!(implicit.stat.as_ref().unwrap().ids[0].starts_with("implicit."));
}

#[test]
fn global_attack_speed_on_gloves_is_not_local() {
    let item = item(Game::Poe1, "synthetic_eldritch_gloves");
    let aps = find(&item, "increased Attack Speed");
    assert_eq!(aps.kind, ModKind::Crafted);
    let s = aps.stat.as_ref().unwrap();
    assert!(!s.local);
    assert_eq!(s.ids, vec!["crafted.stat_681332047"]);
    assert_eq!(aps.info.as_ref().unwrap().rank, Some(3));
    // ... while flat energy shield on an armour piece is the local stat.
    assert!(find(&item, "maximum Energy Shield").stat.as_ref().unwrap().local);
    // Eldritch implicits.
    assert_eq!(item.influences, vec![Influence::SearingExarch, Influence::EaterOfWorlds]);
    let exarch = find(&item, "increased Fire Damage");
    assert_eq!(exarch.kind, ModKind::Implicit);
    let info = exarch.info.as_ref().unwrap();
    assert_eq!((info.eldritch, info.eldritch_tier.as_deref()), (Some(Influence::SearingExarch), Some("Greater")));
    assert_eq!(item.quality, Some(20));
}

#[test]
fn poe1_unique_with_variable_rolls() {
    let item = item(Game::Poe1, "accessory_ventor_gamble");
    assert_eq!(item.rarity, Rarity::Unique);
    assert_eq!(item.name.as_deref(), Some("Ventor's Gamble"));
    assert_eq!(item.base_type, "Gold Ring");
    assert!(item.known);
    let fire = find(&item, "to Fire Resistance");
    assert!(fire.info.as_ref().unwrap().unique);
    assert_eq!(fire.ranges, vec![Some(RollRange { min: -25.0, max: 50.0 })]);
    assert_eq!(fire.stat.as_ref().unwrap().value, Some(14.0));
    // "reduced" on the item, "increased" in the stats document: inverted with a negated value.
    let res = find(&item, "Mana Reservation Efficiency");
    let s = res.stat.as_ref().unwrap();
    assert!(s.inverted);
    assert_eq!(s.value, Some(-7.0));
    assert!(s.text.contains("increased"));
    assert_eq!(res.ranges, vec![Some(RollRange { min: -15.0, max: 15.0 })]);
    assert!(item.modifiers.iter().all(Modifier::matched));
    // "+13% to Item Rarity" (implicit) and "+21% to Item Rarity" add up to the site's rarity total.
    let rarity = compute_item_pseudos(data(Game::Poe1), &item).into_iter().find(|p| p.id == "pseudo.pseudo_increased_rarity").expect("a rarity total");
    assert_eq!(rarity.value, 34.0);
    assert_eq!(item.mods_of(ModKind::Implicit).count(), 1);
}

#[test]
fn poe1_foulborn_unique_and_unidentified() {
    let foul = item(Game::Poe1, "bodyarmour_ghostwrithe");
    assert_eq!(foul.name.as_deref(), Some("Ghostwrithe"));
    assert!(foul.flags.foulborn);
    assert_eq!(foul.mods_of(ModKind::Mutated).count(), 2);
    assert_eq!(foul.sockets.as_ref().unwrap().links, 6);
    assert_eq!(foul.price_note, Some(PriceNote { kind: "b/o".into(), amount: 400.0, currency: "chaos".into() }));

    let unid = item(Game::Poe1, "weapon_ornate_mace");
    assert!(unid.flags.unidentified);
    assert_eq!(unid.name, None);
    assert_eq!(unid.base_type, "Ornate Mace");
    assert_eq!(unid.influences, vec![Influence::Hunter]);
    assert_eq!(unid.requirements.strength, Some(161));
    assert_eq!(unid.modifiers.len(), 1);
}

#[test]
fn poe1_magic_items_derive_base_type() {
    let axe = item(Game::Poe1, "weapon_frosted_vaal_axeof_recuperation");
    assert_eq!(axe.rarity, Rarity::Magic);
    assert_eq!(axe.name, None);
    assert_eq!(axe.base_type, "Vaal Axe");
    assert_eq!(axe.magic_name.as_deref(), Some("Frosted Vaal Axe of Recuperation"));
    assert_eq!(axe.display_name(), "Frosted Vaal Axe of Recuperation");
    assert_eq!(axe.mods_of(ModKind::Implicit).count(), 1, "reminder text in parentheses is skipped");
    assert_eq!(axe.sockets.as_ref().unwrap().links, 3);
    assert_eq!(axe.sockets.as_ref().unwrap().count, 6);

    let flask = item(Game::Poe1, "flask_flagellants_bismuth_flaskofthe_rabbit");
    assert_eq!(flask.base_type, "Bismuth Flask");
    let info = flask.flask.as_ref().unwrap();
    assert_eq!((info.kind, info.duration, info.charges_per_use, info.max_charges, info.current_charges), (FlaskKind::Flask, Some(8.5), Some(15), Some(40), Some(0)));
    assert_eq!(flask.modifiers.len(), 3);
    assert!(flask.modifiers.iter().all(|m| m.kind == ModKind::Explicit && m.matched()));

    let superior = item(Game::Poe1, "flask_superior_sacred_hybrid_flask");
    assert_eq!(superior.base_type, "Sacred Hybrid Flask");
    assert!(superior.flags.superior);

    let tincture = item(Game::Poe1, "flask_poisonberry_tincture");
    assert_eq!(tincture.flask.as_ref().unwrap().kind, FlaskKind::Tincture);
    assert_eq!(tincture.mods_of(ModKind::Implicit).count(), 2);
}

#[test]
fn poe1_gems() {
    let enlighten = item(Game::Poe1, "gem_enlighten_support");
    assert_eq!(enlighten.rarity, Rarity::Gem);
    assert_eq!(enlighten.base_type, "Enlighten Support");
    let gem = enlighten.gem.as_ref().unwrap();
    assert_eq!(gem.level, Some(4));
    assert_eq!(gem.tags, vec!["Exceptional", "Support"]);
    assert_eq!(enlighten.quality, Some(20));
    assert_eq!(enlighten.requirements.level, Some(60));
    assert!(enlighten.modifiers.is_empty(), "gem description lines are not modifiers");

    let transfigured = item(Game::Poe1, "gem_kinetic_blastof_clustering");
    assert_eq!(transfigured.base_type, "Kinetic Blast");
    assert_eq!(transfigured.discriminator.as_deref(), Some("alt_x"));
    assert!(transfigured.gem.as_ref().unwrap().transfigured);
    assert_eq!(transfigured.gem.as_ref().unwrap().experience.as_deref(), Some("127,372/554,379"));

    let vaal = item(Game::Poe1, "gem_vaal_double_strike");
    assert_eq!(vaal.base_type, "Vaal Double Strike");
    assert!(vaal.gem.as_ref().unwrap().vaal);
    assert!(vaal.flags.corrupted);
    assert_eq!(vaal.price_note.as_ref().map(|p| (p.kind.as_str(), p.amount)), Some(("price", 2.0)));
}

#[test]
fn poe1_currency_and_cards_are_bulk() {
    let chaos = item(Game::Poe1, "currency_chaos_orb");
    assert_eq!(chaos.rarity, Rarity::Currency);
    assert_eq!(chaos.stack_size, Some(StackSize { count: 1, max: 10 }));
    assert_eq!(chaos.exchange_id.as_deref(), Some("chaos"));
    assert!(chaos.is_bulk());
    assert_eq!(chaos.note.as_deref(), Some("~b/o 2 blessed"));

    let card = item(Game::Poe1, "divinationcard_the_saints_treasure");
    assert_eq!(card.rarity, Rarity::DivinationCard);
    assert_eq!(card.base_type, "The Saint's Treasure");
    assert_eq!(card.category.as_deref(), Some("card"));
    assert_eq!(card.exchange_id.as_deref(), Some("the-saints-treasure"));
    assert!(card.is_bulk());

    let fragment = item(Game::Poe1, "map_divine_vessel");
    assert!(fragment.is_bulk());
    let rare = item(Game::Poe1, "glove_death_nails");
    assert!(!rare.is_bulk());
}

#[test]
fn poe1_maps() {
    let map = item(Game::Poe1, "map_malevolent_secrets");
    assert_eq!(map.base_type, "Map");
    assert_eq!(map.discriminator.as_deref(), Some("map"));
    let info = map.map.as_ref().unwrap();
    assert_eq!((info.tier, info.quantity, info.rarity, info.pack_size), (Some(16), Some(101), Some(62), Some(39)));
    assert_eq!((info.more_maps, info.more_scarabs, info.more_currency, info.monster_level), (Some(110), Some(35), Some(45), Some(83)));
    assert!(map.flags.corrupted);
    assert_eq!(map.mods_of(ModKind::Implicit).count(), 1);
    assert_eq!(map.mods_of(ModKind::Explicit).count(), 9);
    assert!(!map.is_bulk());
    // 100% map modifiers drop the "#% chance" wording.
    let charge = find(&map, "Endurance Charge when hit").stat.as_ref().unwrap();
    assert_eq!(charge.value, Some(100.0));

    let blighted = item(Game::Poe1, "map_blighted_map_tier13");
    let info = blighted.map.as_ref().unwrap();
    assert!(info.blighted && !info.blight_ravaged);
    assert_eq!((info.tier, info.area.as_deref()), (Some(13), Some("Necropolis")));
    assert_eq!(blighted.base_type, "Map");
    assert_eq!(blighted.exchange_id, None);
    let ravaged = item(Game::Poe1, "map_blight_ravaged_map_tier16");
    assert!(ravaged.map.as_ref().unwrap().blight_ravaged);
    // Its implicit block starts with `Monster Level: 85 (implicit)`: a modifier, not a property.
    let implicits: Vec<&str> = ravaged.mods_of(ModKind::Implicit).map(|m| m.text.as_str()).collect();
    assert!(implicits.contains(&"200% more Monster Life") && implicits.contains(&"20% increased Monster Movement Speed"), "{implicits:?}");
    assert!(ravaged.properties.iter().any(|p| p.name == "Monster Level" && p.value == "85"));
    let advanced = fixture(Game::Poe1, "map_blight_ravaged_map_tier16")
        .replace("Monster Level: 85 (implicit)\n", "{ Implicit Modifier }\nMonster Level: 85\n")
        .replace(" (implicit)", "");
    let parsed = parse_item(&advanced, Game::Poe1, data(Game::Poe1)).unwrap();
    assert!(parsed.mods_of(ModKind::Implicit).any(|m| m.text == "200% more Monster Life"), "{:?}", parsed.modifiers);

    let magic = item(Game::Poe1, "map_armoured_map");
    assert_eq!((magic.base_type.as_str(), magic.map.as_ref().unwrap().tier), ("Map", Some(2)));

    let unique = item(Game::Poe1, "map_olmec_sanctum");
    assert_eq!((unique.name.as_deref(), unique.base_type.as_str()), (Some("Olmec's Sanctum"), "Map"));

    let adv = item(Game::Poe1, "map_torture_direction");
    let boss = find(&adv, "Unique Boss deals");
    assert_eq!(boss.info.as_ref().unwrap().name.as_deref(), Some("Overlord's"));
    assert!(find(&adv, "Stalker Sentinel").info.as_ref().unwrap().header.starts_with("Rare-only"));
}

#[test]
fn poe1_jewels_and_cluster_jewels() {
    let cluster = item(Game::Poe1, "jewel_foe_eye");
    assert_eq!(cluster.category.as_deref(), Some("jewel.cluster"));
    let info = cluster.cluster_jewel.as_ref().unwrap();
    assert_eq!((info.passives, info.jewel_sockets), (Some(8), Some(2)));
    assert_eq!(info.small_passive_grants, vec!["12% increased Physical Damage"]);
    assert_eq!(cluster.mods_of(ModKind::Enchant).count(), 3, "parenthesised reminder lines are skipped");
    let grant = find(&cluster, "Added Small Passive Skills grant:").stat.as_ref().unwrap();
    assert_eq!(grant.ids, vec!["enchant.stat_3948993189|12"]);
    assert_eq!(grant.value, None);
    assert!(cluster.modifiers.iter().all(Modifier::matched));

    let simple = item(Game::Poe1, "jewel_chimeric_sliver");
    let info = simple.cluster_jewel.as_ref().unwrap();
    assert_eq!(info.passives, Some(11));
    assert_eq!(info.notables, vec!["Heavy Hitter"]);
    assert_eq!(info.small_passive_grants.len(), 2);

    let abyss = item(Game::Poe1, "jewel_grim_gaze");
    assert_eq!(abyss.category.as_deref(), Some("jewel.abyss"));
    assert!(abyss.flags.fractured);
    let fractured = find(&abyss, "chance to Hinder");
    assert_eq!(fractured.kind, ModKind::Fractured);
    assert!(fractured.stat.as_ref().unwrap().ids[0].starts_with("fractured."));
    assert_eq!(fractured.info.as_ref().unwrap().affix, Some(Affix::Suffix));

    let timeless = item(Game::Poe1, "jewel_elegant_hubris");
    let seed = find(&timeless, "Commissioned").stat.as_ref().unwrap();
    assert_eq!((seed.ids[0].as_str(), seed.value), ("explicit.pseudo_timeless_jewel_cadiro", Some(65560.0)));
}

#[test]
fn poe1_fractured_crafted_enchanted_belt() {
    let item = item(Game::Poe1, "accessory_honour_leash");
    assert!(item.flags.fractured && item.flags.split);
    assert_eq!(item.quality, Some(20));
    assert_eq!(item.quality_type.as_deref(), Some("Resistance Modifiers"));
    let kinds: Vec<ModKind> = item.modifiers.iter().map(|m| m.kind).collect();
    assert_eq!(
        kinds,
        vec![ModKind::Enchant, ModKind::Implicit, ModKind::Fractured, ModKind::Explicit, ModKind::Explicit, ModKind::Explicit, ModKind::Explicit, ModKind::Crafted]
    );
    let ids = stat_ids(&item);
    assert!(ids.contains(&"fractured.stat_2923486259"));
    assert!(ids.iter().any(|i| i.starts_with("crafted.")));
    assert!(ids.iter().any(|i| i.starts_with("enchant.")));
    // Pseudo totals and what they absorb.
    let res = item.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_resistance").unwrap();
    assert_eq!(res.value, 89.0);
    assert_eq!(res.sources.len(), 2);
    let ele = item.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_elemental_resistance").unwrap();
    assert_eq!(ele.value, 56.0);
    let life = item.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_life").unwrap();
    // 136 flat life plus 25 strength at 1 life per 2 strength, as the trade site totals it.
    assert_eq!((life.value, life.text.as_str()), (148.0, "+# total maximum Life"));
    assert_eq!(life.sources.len(), 1, "strength feeds the total but is not replaced by it");
    assert_eq!(life.contributors.len(), 2);
    assert_eq!(item.modifiers[life.sources[0]].text, "+136 to maximum Life");
    assert_eq!(item.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_strength").unwrap().value, 25.0);
}

#[test]
fn poe1_corrupted_with_implicit_and_misc_flags() {
    let ring = item(Game::Poe1, "accessory_twice_corrupted_ring");
    assert!(ring.flags.corrupted && ring.flags.twice_corrupted);
    let implicit = find(&ring, "Anger has");
    assert_eq!(implicit.kind, ModKind::Implicit);
    assert!(implicit.matched());
    let attrs = ring.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_intelligence").unwrap();
    assert_eq!(attrs.value, 47.0);
    assert_eq!(ring.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_all_attributes").unwrap().value, 16.0);

    let helm = item(Game::Poe1, "helmet_havoc_ward");
    assert!(helm.flags.corrupted);
    assert_eq!(find(&helm, "can Shock but not Ignite").kind, ModKind::Implicit);

    let synth = item(Game::Poe1, "synthetic_synthesised_ring");
    assert!(synth.flags.synthesised && synth.flags.mirrored && synth.flags.veiled);
    assert_eq!(synth.base_type, "Two-Stone Ring");
    assert_eq!(synth.mods_of(ModKind::Implicit).count(), 2);
    let ele = synth.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_elemental_resistance").unwrap();
    assert_eq!(ele.value, 55.0, "dual resistance counts twice");

    let amulet = item(Game::Poe1, "synthetic_veiled_crafted_amulet");
    assert_eq!(amulet.influences, vec![Influence::Shaper, Influence::Elder]);
    assert_eq!(amulet.price_note, Some(PriceNote { kind: "b/o".into(), amount: 1.5, currency: "divine".into() }));
    let ele = amulet.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_elemental_resistance").unwrap();
    assert_eq!(ele.value, 36.0, "all elemental resistances counts three times");
    assert_eq!(amulet.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_strength").unwrap().value, 14.0);
}

#[test]
fn poe1_heist_logbook_and_misc() {
    let contract = item(Game::Poe1, "heist_contract_records_office");
    assert_eq!(contract.base_type, "Contract: Records Office");
    assert_eq!(contract.area_level, Some(83));
    let heist = contract.heist.as_ref().unwrap();
    assert_eq!(heist.client.as_deref(), Some("Marcine Clavus"));
    assert_eq!(heist.jobs, vec![("Counter-Thaumaturgy".to_string(), 5)]);
    assert!(heist.target.as_deref().unwrap().starts_with("Enigmatic Assembly"));

    let logbook = item(Game::Poe1, "expedition_bleak_myth");
    assert_eq!(logbook.area_level, Some(83));
    assert_eq!(logbook.logbook.len(), 2);
    assert_eq!(logbook.logbook[0].area, "Battleground Graves");
    assert_eq!(logbook.logbook[0].faction.as_deref(), Some("Druids of the Broken Circle"));
    assert_eq!(logbook.logbook[1].mods.len(), 3);
    assert_eq!(logbook.mods_of(ModKind::Implicit).count(), 6);
    assert_eq!(logbook.mods_of(ModKind::Explicit).count(), 6);
    assert_eq!(logbook.map.as_ref().unwrap().quantity, Some(80));
}

#[test]
fn poe2_rare_armour_runes_and_desecrated_advanced() {
    let item = item(Game::Poe2, "armour_pain_guardian");
    assert!(item.advanced);
    assert_eq!((item.name.as_deref(), item.base_type.as_str()), (Some("Pain Guardian"), "Sacramental Robe"));
    assert_eq!(item.defences.energy_shield, Some(600.0));
    assert_eq!(item.defences.ward, Some(30.0));
    assert_eq!(item.requirements, Requirements { level: Some(75), strength: None, dexterity: None, intelligence: Some(84) });
    let sockets = item.sockets.as_ref().unwrap();
    assert_eq!((sockets.rune_sockets, sockets.count), (2, 2));
    assert_eq!(item.mods_of(ModKind::Rune).count(), 2);
    assert!(item.mods_of(ModKind::Rune).all(|m| m.stat.as_ref().unwrap().ids[0].starts_with("rune.")));
    let des: Vec<&Modifier> = item.mods_of(ModKind::Desecrated).collect();
    assert_eq!(des.len(), 2, "one desecrated annotation, two stats");
    assert!(des.iter().all(|m| m.stat.as_ref().unwrap().ids[0].starts_with("desecrated.")));
    assert_eq!(des[0].info.as_ref().unwrap().name.as_deref(), Some("Pope's"));
    assert_eq!(des[0].group, des[1].group);
    let crafted = item.mods_of(ModKind::Crafted).next().unwrap();
    assert!(crafted.stat.as_ref().unwrap().ids[0].starts_with("crafted."));
    assert_eq!(crafted.info.as_ref().unwrap().tier, None);
    let regen = find(&item, "Life Regeneration per second");
    assert_eq!(regen.values, vec![4.7]);
    assert_eq!(regen.ranges, vec![Some(RollRange { min: 4.1, max: 6.0 })]);
    let req = find(&item, "Attribute Requirements").stat.as_ref().unwrap();
    assert!(req.inverted);
    assert_eq!(req.value, Some(-30.0));
    assert!(item.modifiers.iter().all(Modifier::matched));
}

#[test]
fn poe2_simple_format_runes_desecrated_fractured() {
    let boots = item(Game::Poe2, "boot_victory_hoof");
    assert!(!boots.advanced);
    assert_eq!(boots.mods_of(ModKind::Rune).count(), 1);
    assert_eq!(boots.mods_of(ModKind::Desecrated).count(), 2);
    assert_eq!(boots.mods_of(ModKind::Explicit).count(), 5);
    assert_eq!(boots.requirements, Requirements { level: Some(59), strength: Some(44), dexterity: Some(44), intelligence: None });
    // PoE2 stat texts have no leading plus sign.
    let life = find(&boots, "maximum Life").stat.as_ref().unwrap();
    assert_eq!((life.ids[0].as_str(), life.text.as_str(), life.value), ("explicit.stat_3299347043", "# to maximum Life", Some(83.0)));
    // Runes count towards the pseudo totals.
    let ele = boots.pseudos.iter().find(|p| p.id == "pseudo.pseudo_total_elemental_resistance").unwrap();
    assert_eq!(ele.value, 90.0);
    assert_eq!(ele.sources.len(), 4);
    // Local armour on an armour piece.
    let armour = find(&boots, "to Armour").stat.as_ref().unwrap();
    assert!(armour.local);
    assert!(armour.ids[0].starts_with("desecrated."));

    let xbow = item(Game::Poe2, "weapon_dragon_core");
    assert!(xbow.flags.fractured);
    assert_eq!(find(&xbow, "increased Attack Speed").kind, ModKind::Fractured);
    assert_eq!(find(&xbow, "Adds 54 to 94 Physical Damage").kind, ModKind::Desecrated);
    assert_eq!(find(&xbow, "Grenade Skills").kind, ModKind::Implicit);
    let bolts = find(&xbow, "additional bolts").stat.as_ref().unwrap();
    assert_eq!((bolts.text.as_str(), bolts.value), ("Loads an additional bolt", Some(2.0)));
    let w = xbow.weapon.as_ref().unwrap();
    assert_eq!(w.physical.as_ref().map(|d| (d.min, d.max)), Some((414.0, 1043.0)));
    assert_eq!(w.reload_time, Some(0.6));
    assert_eq!(xbow.dps().unwrap().physical, 1508.0);
    assert_eq!(xbow.price_note.as_ref().map(|p| p.currency.as_str()), Some("mirror"));
}

#[test]
fn poe2_weapon_elements_and_sanctified() {
    let staff = item(Game::Poe2, "weapon_kraken_pillar");
    let w = staff.weapon.as_ref().unwrap();
    let elements: Vec<&str> = w.elemental.iter().map(|d| d.element.as_str()).collect();
    assert_eq!(elements, vec!["fire", "cold", "lightning"]);
    assert_eq!(staff.category.as_deref(), Some("weapon.warstaff"));
    assert_eq!(staff.mods_of(ModKind::Enchant).count(), 1);
    assert!(staff.flags.corrupted);
    let dps = staff.dps().unwrap();
    assert_eq!(dps.physical, 114.7);
    assert_eq!(dps.elemental, 101.5);

    let xbow = item(Game::Poe2, "weapon_gloom_core");
    assert!(xbow.flags.sanctified);
    assert_eq!(xbow.weapon.as_ref().unwrap().elemental[0].element, "fire");
    let lvl = find(&xbow, "Level of all Attack Skills");
    assert_eq!(lvl.kind, ModKind::Crafted);
    assert_eq!(lvl.ranges, vec![Some(RollRange { min: 3.0, max: 3.0 })]);
}

#[test]
fn poe2_unique_corrupted_enchant() {
    let helm = item(Game::Poe2, "helmet_ironride");
    assert_eq!((helm.name.as_deref(), helm.base_type.as_str()), (Some("Ironride"), "Visored Helm"));
    assert!(helm.flags.corrupted);
    let ench = find(&helm, "Mana Regeneration Rate");
    assert_eq!(ench.kind, ModKind::Enchant);
    assert!(ench.stat.as_ref().unwrap().ids[0].starts_with("enchant."));
    assert_eq!(find(&helm, "no Accuracy Penalty").text, "You have no Accuracy Penalty at Distance");
    assert_eq!(helm.sockets.as_ref().unwrap().rune_sockets, 1);
}

#[test]
fn poe2_waystone_tablet_gem_charm_currency() {
    let way = item(Game::Poe2, "waystone_barren_resolve");
    assert_eq!(way.base_type, "Waystone (Tier 15)");
    assert_eq!(way.category.as_deref(), Some("map.waystone"));
    let info = way.map.as_ref().unwrap();
    assert_eq!((info.tier, info.revives, info.rarity, info.pack_size, info.drop_chance), (Some(15), Some(0), Some(26), Some(22), Some(100)));
    assert!(way.flags.corrupted);
    assert_eq!(way.modifiers.len(), 10);
    let cd = find(&way, "Cooldown Recovery Rate");
    assert_eq!(cd.values, vec![29.0]);

    let simple = item(Game::Poe2, "waystone_putrid_navigation");
    assert_eq!(simple.map.as_ref().unwrap().tier, Some(13));
    assert_eq!(simple.modifiers.len(), 8);

    let tablet = item(Game::Poe2, "tablet_voidtouched_invocation_6");
    assert_eq!(tablet.category.as_deref(), Some("map.tablet"));
    let uses = tablet.mods_of(ModKind::Implicit).next().unwrap();
    assert_eq!(uses.text, "Adds an Otherworldy Breach to a Map\n10 uses remaining", "multi-line stat");
    assert_eq!(uses.stat.as_ref().unwrap().value, Some(10.0));

    let gem = item(Game::Poe2, "gem_heraldo_ice");
    assert_eq!(gem.base_type, "Herald of Ice");
    assert_eq!(gem.gem.as_ref().unwrap().level, Some(18));
    assert_eq!(gem.sockets.as_ref().unwrap().gem_sockets, 4);
    assert_eq!(gem.requirements.level, Some(78));
    assert!(gem.modifiers.is_empty());
    let no_class = item(Game::Poe2, "gem_caston_critical");
    assert_eq!(no_class.item_class, None);
    assert_eq!(no_class.gem.as_ref().unwrap().level, Some(20));
    assert_eq!(no_class.category.as_deref(), Some("gem"));

    let charm = item(Game::Poe2, "flask_analysts_stone_charmofthe_practitioner");
    assert_eq!(charm.base_type, "Stone Charm");
    assert_eq!(charm.flask.as_ref().unwrap().kind, FlaskKind::Charm);
    assert_eq!(charm.flask.as_ref().unwrap().duration, Some(3.6));
    let duration = find(&charm, "increased Duration").stat.as_ref().unwrap();
    assert_eq!(duration.text, "#% increased Duration", "the (Charm) scoped stat is chosen for charms");
    let fewer = find(&charm, "reduced Charges per use").stat.as_ref().unwrap();
    assert_eq!(fewer.value.map(f64::abs), Some(19.0));

    let alloy = item(Game::Poe2, "currency_swift_alloy");
    assert_eq!(alloy.stack_size, Some(StackSize { count: 6, max: 10 }));
    assert!(alloy.is_bulk());
    assert_eq!(alloy.exchange_id.as_deref(), Some("swift-alloy"));
    let uncut = item(Game::Poe2, "gem_uncut_spirit_gem_level16");
    assert_eq!(uncut.exchange_id.as_deref(), Some("uncut-spirit-gem-16"));

    let quiver = item(Game::Poe2, "offhand_fire_quiver");
    assert_eq!(quiver.base_type, "Fire Quiver", "the 'cannot use this item' banner is ignored");
    assert_eq!(quiver.rarity, Rarity::Normal);
}

#[test]
fn poe2_magic_base_types() {
    for (file, base) in [
        ("weapon_chalybeous_ashen_staffofthe_augur", "Ashen Staff"),
        ("weapon_precise_ironhead_spear", "Ironhead Spear"),
        ("offhand_hale_wooden_buckler", "Wooden Buckler"),
        ("jewel_clashing_rubyof_valour", "Ruby"),
        ("flask_simmering_ultimate_life_flaskofthe_distiller", "Ultimate Life Flask"),
        ("sanctum_layered_urn_relicof_eluding", "Urn Relic"),
    ] {
        let item = item(Game::Poe2, file);
        assert_eq!(item.rarity, Rarity::Magic, "{file}");
        assert_eq!(item.base_type, base, "{file}");
        assert!(item.known, "{file}");
    }
}

#[test]
fn catalyst_scaling_note_and_replacement_dash() {
    let belt = item(Game::Poe2, "accessory_gloom_lash");
    let res = find(&belt, "to Lightning Resistance");
    let info = res.info.as_ref().unwrap();
    assert_eq!(info.tags, vec!["Elemental", "Lightning", "Resistance"]);
    assert_eq!((info.increased, info.note.as_deref()), (Some(22.0), None));
    // The header's numbers are those that were rolled: 33(31-35) is the tier of the game data. The
    // item has 22% more of it, cut off after the point, and a plain copy and the trade site say so.
    assert_eq!((res.text.as_str(), res.values[0], res.ranges[0]), ("+40% to Lightning Resistance", 40.0, Some(RollRange { min: 37.0, max: 42.0 })));
    assert_eq!(res.rolled.as_deref(), Some("+33% to Lightning Resistance"));
    assert_eq!(res.stat.as_ref().unwrap().value, Some(40.0));
    let pseudo = |id: &str| belt.pseudos.iter().find(|p| p.id == id).map(|p| p.value);
    assert_eq!((pseudo("pseudo.pseudo_total_elemental_resistance"), pseudo("pseudo.pseudo_total_chaos_resistance")), (Some(75.0), Some(15.0)));
    // What raises the others is not raised itself, and what has no such mark is as it was rolled.
    let raises = find(&belt, "Explicit Resistance Modifier magnitudes");
    assert_eq!((raises.values[0], raises.rolled.as_deref()), (22.0, None));
    assert!(belt.modifiers.iter().filter(|m| m.info.as_ref().is_some_and(|i| i.increased.is_none())).all(|m| m.rolled.is_none()));
    assert_eq!(find(&belt, "Explicit Resistance Modifier magnitudes").kind, ModKind::Crafted);
    assert_eq!(find(&belt, "Physical Thorns damage").values, vec![136.0, 154.0]);

    // This fixture has U+FFFD where the game wrote an em dash.
    let shield = item(Game::Poe1, "offhand_gloom_spell");
    let es = find(&shield, "42% increased Energy Shield");
    assert_eq!(es.info.as_ref().unwrap().tags, vec!["Defences", "Energy Shield"]);
    assert!(es.stat.as_ref().unwrap().local);
    assert_eq!(shield.defences.block, Some(43.0));
}

#[test]
fn stat_matcher_units() {
    let d1 = data(Game::Poe1);
    let ctx = MatchContext::new(ModKind::Explicit);
    let m = match_stat(d1, "+92 to maximum Life", &ctx).unwrap();
    assert_eq!((m.ids[0].as_str(), m.value), ("explicit.stat_3299347043", Some(92.0)));
    let m = match_stat(d1, "Adds 10 to 20 Physical Damage to Attacks", &ctx).unwrap();
    assert_eq!((m.value, m.values.clone()), (Some(15.0), vec![10.0, 20.0]));
    let m = match_stat(d1, "Regenerate 1.9 Life per second", &ctx).unwrap();
    assert_eq!(m.value, Some(1.9));
    let m = match_stat(d1, "Players have -12% to all maximum Resistances", &ctx).unwrap();
    assert_eq!(m.value, Some(-12.0));
    // Same text, different group per kind.
    for (kind, prefix) in [(ModKind::Implicit, "implicit."), (ModKind::Crafted, "crafted."), (ModKind::Fractured, "fractured."), (ModKind::Scourge, "scourge.")] {
        let m = match_stat(d1, "+30% to Lightning Resistance", &MatchContext::new(kind)).unwrap();
        assert!(m.ids[0].starts_with(prefix), "{kind:?} -> {:?}", m.ids);
    }
    // Literal numbers that are part of the stat text stay literal.
    let m = match_stat(d1, "Adds 5 to 9 Physical Damage to Attacks per 25 Dexterity", &ctx).unwrap();
    assert_eq!(m.values, vec![5.0, 9.0]);
    // Multi-line stats.
    let m = match_stat(d1, "Monsters' Action Speed cannot be modified to below Base Value\nMonsters' Movement Speed cannot be modified to below Base Value", &ctx).unwrap();
    assert_eq!(m.ids[0], "explicit.stat_798009319");
    // Local selection depends on the item.
    let weapon = MatchContext { weapon: true, ..ctx };
    assert!(match_stat(d1, "12% increased Attack Speed", &weapon).unwrap().local);
    assert!(!match_stat(d1, "12% increased Attack Speed", &ctx).unwrap().local);
    let armour = MatchContext { armour: true, ..ctx };
    assert!(match_stat(d1, "80% increased Armour", &armour).unwrap().local);
    assert!(!match_stat(d1, "80% increased Armour", &weapon).unwrap().local);
    // Singular / plural.
    let m = match_stat(d1, "Has 1 Abyssal Socket", &ctx).unwrap();
    assert_eq!(m.value, Some(1.0));
    // Option-type stats are expanded per option.
    let m = match_stat(d1, "Searing Exarch Implicit Modifier (Greater)", &MatchContext::new(ModKind::Implicit)).unwrap();
    assert_eq!((m.ids[0].as_str(), m.option), ("pseudo.pseudo_searing_implicit_tier", Some(2)));
    assert!(match_stat(d1, "This is not a modifier at all", &ctx).is_none());

    let d2 = data(Game::Poe2);
    let m = match_stat(d2, "+31% to Cold Resistance", &MatchContext::new(ModKind::Rune)).unwrap();
    assert!(m.ids[0].starts_with("rune."));
    let m = match_stat(d2, "Players have 40% less Recovery Rate of Life and Energy Shield", &ctx).unwrap();
    assert!(!m.inverted);
    let m = match_stat(d2, "Allocates Barbaric Strength", &ctx).unwrap();
    assert_eq!(m.ids[0], "explicit.stat_2954116742|50562");
}

/// The id, value and sign a text of a game gets.
fn matched(game: Game, kind: ModKind, text: &str) -> (String, Option<f64>, bool) {
    let m = match_stat(data(game), text, &MatchContext::new(kind)).unwrap_or_else(|| panic!("nothing for {text}"));
    (m.ids[0].clone(), m.value, m.inverted)
}

/// The game words a modifier by its value, the trade site lists one of the texts.
#[test]
fn other_wordings_of_a_stat() {
    use ModKind::{Desecrated, Explicit, Implicit};
    for (game, kind, text, id, value, inverted) in [
        // Certain: the site has "#% chance to".
        (Game::Poe1, Explicit, "Intimidate Enemies for 4 seconds on Hit", "explicit.stat_78985352", 100.0, false),
        (Game::Poe1, Implicit, "Hits ignore Enemy Physical Damage Reduction", "implicit.stat_2839577586", 100.0, false),
        (Game::Poe2, Explicit, "Intimidate Enemies for 4 seconds on Hit", "explicit.stat_78985352", 100.0, false),
        // One: the site has "# additional Arrows".
        (Game::Poe1, Explicit, "Bow Attacks fire an additional Arrow", "explicit.stat_3885405204", 1.0, false),
        (Game::Poe1, Explicit, "Bow Attacks fire 2 additional Arrows", "explicit.stat_3885405204", 2.0, false),
        (Game::Poe2, Desecrated, "Bow Attacks fire an additional Arrow", "desecrated.stat_3885405204", 1.0, false),
        // The other way round: the site has "faster".
        (Game::Poe1, Implicit, "Withered you Inflict expires 20% slower", "implicit.stat_1625982517", -20.0, true),
        (Game::Poe2, Explicit, "Archon recovery period expires 15% slower", "explicit.stat_2586152168", -15.0, true),
    ] {
        assert_eq!(matched(game, kind, text), (id.to_string(), Some(value), inverted), "{text}");
    }
    // A value the text does not show has no place in it, so no roll range either.
    let m = match_stat(data(Game::Poe1), "Intimidate Enemies for 4 seconds on Hit", &MatchContext::new(Explicit)).unwrap();
    assert_eq!((m.places.len(), m.foreign), (0, false));
    // On a tablet the same text belongs to two modifiers, and a search has to accept either.
    let m = match_stat(data(Game::Poe2), "Map contains 2 additional Strongboxes", &MatchContext::new(Explicit)).unwrap();
    assert_eq!((m.ids, m.value), (vec!["explicit.stat_3240183538".to_string(), "explicit.stat_3040603554".to_string()], Some(2.0)));
}

/// A number after the first is a condition unless the two are a range. It was averaged.
#[test]
fn only_ranges_are_averaged() {
    let d = data(Game::Poe1);
    for (text, value, places) in [
        ("50% chance to Trigger Socketed Spells when you Spend at least 100 Mana on an\nUpfront Cost to Use or Trigger a Skill, with a 0.1 second Cooldown", 50.0, vec![0, 1]),
        ("15% increased Movement Speed for 9 seconds on Throwing a Trap", 15.0, vec![0, 1]),
        ("Adds 10 to 20 Physical Damage to Attacks", 15.0, vec![0, 1]),
    ] {
        let m = match_stat(d, text, &MatchContext::new(ModKind::Explicit)).unwrap();
        assert_eq!((m.value, m.places), (Some(value), places), "{text}");
    }
}

/// Two kinds of modifiers can have one text, where one of them has a number the site does not ask for.
#[test]
fn a_modifiers_own_kind_comes_first() {
    for (game, kind, text, id) in [
        (Game::Poe1, ModKind::Explicit, "+40% to Maximum Effect of Shock", "explicit.stat_4007740198"),
        (Game::Poe1, ModKind::Explicit, "Cast Level 20 Fire Burst on Hit", "explicit.stat_1621470436"),
        (Game::Poe1, ModKind::Enchant, "Cast Level 20 Fire Burst on Hit", "enchant.stat_1606553462"),
        (Game::Poe1, ModKind::Implicit, "Arrows Pierce 1 additional Target", "implicit.stat_3492025235"),
        (Game::Poe2, ModKind::Explicit, "+100% of Armour also applies to Lightning Damage", "explicit.stat_2134207902"),
        (Game::Poe2, ModKind::Rune, "+20% of Armour also applies to Lightning Damage", "rune.stat_2200571612"),
    ] {
        let m = match_stat(data(game), text, &MatchContext::new(kind)).unwrap();
        assert_eq!((m.ids[0].as_str(), m.foreign), (id, false), "{text}");
    }
    // What the site lists for other kinds only counts in the totals, but cannot be asked for.
    let m = match_stat(data(Game::Poe2), "Curse Enemies with Enfeeble on Block", &MatchContext::new(ModKind::Rune)).unwrap();
    assert_eq!((m.ids[0].as_str(), m.value, m.foreign), ("explicit.stat_3830953767", Some(100.0), true));
}

/// The Searing Exarch's and the Eater of Worlds' implicits are for the character, not the piece they
/// are on.
#[test]
fn eldritch_implicits_are_never_local() {
    let copied = |influence: &str, implicit: &str| {
        format!("Item Class: Body Armours\nRarity: Rare\nDoom Shell\nGlorious Plate\n--------\nArmour: 800\n--------\nItem Level: 85\n--------\n{implicit} (implicit)\n--------\n+92 to maximum Life\n--------\n{influence}\n")
    };
    let first = |text: &str| {
        let item = parse_item(text, Game::Poe1, data(Game::Poe1)).unwrap();
        item.modifiers.iter().find(|m| m.kind == ModKind::Implicit).and_then(|m| m.stat.clone()).unwrap()
    };
    for influence in ["Searing Exarch Item", "Eater of Worlds Item"] {
        let m = first(&copied(influence, "20% increased Armour"));
        assert_eq!((m.ids[0].as_str(), m.local), ("implicit.stat_2866361420", false), "{influence}");
        assert_eq!(first(&copied(influence, "20% increased Evasion Rating")).ids[0], "implicit.stat_2106365538");
    }
    assert_eq!(first(&copied("Synthesised Item", "20% increased Armour")).ids[0], "implicit.stat_1062208444");
}

#[test]
fn categories_exist_in_the_filter_documents() {
    for game in Game::ALL {
        let prefix = if game == Game::Poe1 { "trade" } else { "trade2" };
        let doc = std::fs::read_to_string(format!("{}/testdata/{prefix}_data_filters.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let v: serde_json::Value = serde_json::from_str(&doc).unwrap();
        let mut known = Vec::new();
        for group in v["result"].as_array().unwrap() {
            for filter in group["filters"].as_array().unwrap() {
                if filter["id"] == "category" {
                    for o in filter["option"]["options"].as_array().unwrap() {
                        if let Some(id) = o["id"].as_str() {
                            known.push(id.to_string());
                        }
                    }
                }
            }
        }
        assert!(known.len() > 20);
        for (class, cat) in category_table(game) {
            assert!(known.iter().any(|k| k == cat), "{}: {class} -> {cat} is not a trade category", game.short());
        }
        for extra in ["jewel.cluster", "map.invitation", "map.scarab", "map.breachstone", "gem.supportgemplus"] {
            if game == Game::Poe1 {
                assert!(known.iter().any(|k| k == extra), "{extra}");
            }
        }
    }
}

#[test]
fn map_danger_analysis() {
    let map = item(Game::Poe1, "map_malevolent_secrets");
    let rules = default_danger_rules(Game::Poe1);
    assert!(rules.iter().all(DangerRule::is_valid));
    let warnings = analyze_map_mods(&map, &rules);
    assert!(warnings.iter().any(|w| w.label == "Less defences" && w.text.contains("27% less Defences")));
    assert!(warnings.iter().any(|w| w.label == "Meteor on flask use" && w.text.contains("Meteor")));
    assert!(warnings.windows(2).all(|w| w[0].severity >= w[1].severity), "most severe first");

    let way = item(Game::Poe2, "waystone_putrid_navigation");
    let warnings = analyze_map_mods(&way, &default_danger_rules(Game::Poe2));
    let labels: Vec<&str> = warnings.iter().map(|w| w.label.as_str()).collect();
    assert!(labels.contains(&"Less recovery"), "{labels:?}");
    assert!(labels.contains(&"Less curse effect"), "{labels:?}");
    assert!(labels.contains(&"Ignited ground"), "{labels:?}");

    // User rules: substring and regex, most severe wins, disabled / invalid rules never match.
    let mut custom = vec![
        DangerRule::substring("consecrated ground", Severity::Info, "Consecrated"),
        DangerRule::regex(r"patches of \w+ ground", Severity::Deadly, "Ground"),
        DangerRule::regex(r"([unclosed", Severity::Deadly, "Broken"),
    ];
    assert!(!custom[2].is_valid());
    let warnings = analyze_map_mods(&map, &custom);
    assert_eq!(warnings.len(), 1);
    assert_eq!((warnings[0].label.as_str(), warnings[0].severity, warnings[0].rule_index), ("Ground", Severity::Deadly, 1));
    assert_eq!(map.modifiers[warnings[0].mod_index].text, "Area has patches of Consecrated Ground");
    custom[1].enabled = false;
    assert_eq!(analyze_map_mods(&map, &custom)[0].label, "Consecrated");

    let reflect = "Item Class: Maps\nRarity: Magic\nMirrored Map (Tier 5)\n--------\nItem Level: 72\n--------\nMonsters reflect 18% of Elemental Damage\nPlayers cannot Regenerate Life, Mana or Energy Shield\n";
    let reflect = parse_item(reflect, Game::Poe1, data(Game::Poe1)).unwrap();
    let warnings = analyze_map_mods(&reflect, &rules);
    assert_eq!(warnings.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(), vec!["Elemental reflect", "No regen"]);
    assert!(warnings.iter().all(|w| w.severity == Severity::Deadly));
}

#[test]
fn helper_links() {
    let unique = item(Game::Poe1, "accessory_ventor_gamble");
    assert_eq!(wiki_url(&unique), "https://www.poewiki.net/wiki/Ventor%27s_Gamble");
    assert_eq!(poedb_url(&unique), "https://poedb.tw/us/Ventors_Gamble");
    assert_eq!(craft_of_exile_url(&unique), None);
    let rare = item(Game::Poe2, "armour_pain_guardian");
    assert_eq!(wiki_url(&rare), "https://www.poe2wiki.net/wiki/Sacramental_Robe");
    assert_eq!(poedb_url(&rare), "https://poe2db.tw/us/Sacramental_Robe");
    assert!(craft_of_exile_url(&rare).unwrap().contains("game=poe2"));
    // Pages seen on the site on 2026-12-15; a name without one gets an empty answer.
    let copied = |game: Game, class: &str, rarity: &str, name: &str| {
        let text = format!("Item Class: {class}\nRarity: {rarity}\n{name}\n--------\nItem Level: 80\n");
        poedb_url(&parse_item(&text, game, data(game)).unwrap())
    };
    for (game, class, rarity, name, url) in [
        (Game::Poe1, "Warstaves", "Normal", "Maelström Staff", "https://poedb.tw/us/Maelstr%C3%B6m_Staff"),
        (Game::Poe1, "One Hand Maces", "Unique", "Mjölner\nGavel", "https://poedb.tw/us/Mj%C3%B6lner"),
        (Game::Poe1, "Maps", "Normal", "Map (Tier 16)", "https://poedb.tw/us/Maps"),
        (Game::Poe1, "Contracts", "Normal", "Contract: Mansion", "https://poedb.tw/us/search?q=Contract:+Mansion"),
        (Game::Poe2, "Waystones", "Normal", "Waystone (Tier 15)", "https://poe2db.tw/us/Waystones"),
        (Game::Poe2, "Uncut Skill Gems", "Currency", "Uncut Skill Gem (Level 19)", "https://poe2db.tw/us/Uncut_Skill_Gem"),
        (Game::Poe2, "Stackable Currency", "Currency", "Divine Orb", "https://poe2db.tw/us/Divine_Orb"),
    ] {
        assert_eq!(copied(game, class, rarity, name), url, "{name}");
    }
    assert_eq!(trade_site_url(Game::Poe1, "Hardcore Covens", "abc123"), "https://www.pathofexile.com/trade/search/Hardcore%20Covens/abc123");
    assert_eq!(trade_site_url(Game::Poe2, "Standard", "xyz"), "https://www.pathofexile.com/trade2/search/poe2/Standard/xyz");
    assert_eq!(trade_search_path(Game::Poe2, "Standard"), "/api/trade2/search/poe2/Standard");
    assert_eq!(trade_exchange_path(Game::Poe1, "Standard"), "/api/trade/exchange/Standard");
}
