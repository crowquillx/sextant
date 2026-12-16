use super::*;

fn fixture(name: &str) -> String {
    let path = format!("{}/../../testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn table() -> ModTable {
    let f = |what: &str| fixture(&format!("reference/poe2_{what}.json"));
    ModTable::from_repoe(Game::Poe2, &f("base_items"), &f("mods"), &[&f("stat_translations")]).unwrap()
}

fn parse(text: &str) -> ParsedItem {
    let f = |what: &str| fixture(&format!("api/trade2_data_{what}.json"));
    let data = crate::GameData::from_json(Game::Poe2, &f("stats"), &f("items"), &f("static")).unwrap();
    crate::parse_item(text, Game::Poe2, &data).unwrap()
}

fn bench(text: &str) -> Bench {
    let (table, item) = (table(), parse(text));
    let mods = table.for_base(&item.base_type, item.item_level, &[]).unwrap_or_else(|| panic!("no base {}", item.base_type));
    Bench::new(&table, mods, &item).expect("craftable")
}

fn ring(rarity: &str, level: u32, mods: &str) -> Bench {
    let head = if rarity == "Rare" { "Doom Loop\nSapphire Ring" } else { "Sapphire Ring" };
    bench(&format!("Item Class: Rings\nRarity: {rarity}\n{head}\n--------\nItem Level: {level}\n--------\n{{ Implicit Modifier — Elemental, Cold, Resistance }}\n+25(20-30)% to Cold Resistance\n{}{mods}", if mods.is_empty() { "" } else { "--------\n" }))
}

const LIFE: &str = "{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n";
const MANA: &str = "{ Prefix Modifier \"Beryl\" (Tier: 11) — Mana }\n+12(10-14) to maximum Mana\n";
const FIRE: &str = "{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }\n+8(6-10)% to Fire Resistance\n";
const STRENGTH: &str = "{ Suffix Modifier \"of the Brute\" (Tier: 8) — Attribute }\n+6(5-8) to Strength\n";

fn with(orb: Orb, grade: usize, omens: &[Omen]) -> Choice {
    Choice { orb, grade, omens: omens.iter().copied().collect() }
}

fn total(out: &Outcome) -> f64 {
    out.adds.iter().filter_map(|a| a.chance).sum()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn currencies_need_the_right_rarity() {
    let usable = |b: &Bench| Orb::ALL.into_iter().filter(|o| b.blocked(*o).is_none()).collect::<Vec<_>>();
    assert_eq!(usable(&ring("Normal", 80, "")), [Orb::Transmutation, Orb::Alchemy, Orb::Divine, Orb::Chance, Orb::Vaal]);
    assert_eq!(usable(&ring("Magic", 80, LIFE)), [Orb::Augmentation, Orb::Regal, Orb::Alchemy, Orb::Annulment, Orb::Essence, Orb::Divine, Orb::Vaal]);
    let full = ring("Magic", 80, &[LIFE, FIRE].concat());
    assert!(full.blocked(Orb::Augmentation).unwrap().contains("taken"));
    assert_eq!(usable(&ring("Rare", 80, &[LIFE, MANA, FIRE].concat())), [Orb::Exalted, Orb::Chaos, Orb::Annulment, Orb::Essence, Orb::Bone, Orb::Flux, Orb::Divine, Orb::Vaal]);
    assert!(usable(&ring("Rare", 80, &[LIFE, MANA, FIRE, STRENGTH].concat())).contains(&Orb::Fracturing));
    let corrupted = ring("Rare", 80, &format!("{LIFE}--------\nCorrupted\n"));
    assert_eq!(usable(&corrupted), [Orb::Vaal]);
    assert!(corrupted.outcome(&Choice::new(Orb::Exalted)).blocked.unwrap().contains("Corrupted"));
}

#[test]
fn the_item_is_read_with_its_slots() {
    let b = ring("Rare", 80, &[LIFE, MANA, FIRE].concat());
    assert_eq!((b.slots(Affix::Prefix), b.slots(Affix::Suffix)), ((2, 3), (1, 3)));
    assert_eq!(b.current.iter().map(|c| c.level).collect::<Vec<_>>(), [Some(1), Some(1), Some(1)]);
    assert_eq!(b.current[0].tags, ["life"]);
    // A magic item has one of each.
    assert_eq!(ring("Magic", 80, LIFE).slots(Affix::Prefix), (1, 1));
}

#[test]
fn an_exalted_orb_adds_what_fits() {
    let b = ring("Rare", 80, &[LIFE, MANA, FIRE].concat());
    let out = b.outcome(&Choice::new(Orb::Exalted));
    assert!(out.blocked.is_none() && out.targets.is_empty());
    assert!(close(total(&out), 1.0), "{}", total(&out));
    let has = |text: &str| out.adds.iter().any(|a| a.text.contains(text));
    assert!(has("to Cold Resistance") && has("to Strength"));
    assert!(!has("to maximum Life") && !has("to maximum Mana") && !has("to Fire Resistance"), "a modifier's group comes once");
    // Tiers above the item level are out; each tier's chance adds up to the modifier's.
    assert!(out.adds.iter().flat_map(|a| &a.tiers).all(|t| t.level <= 80));
    for a in out.adds.iter().filter(|a| a.chance.is_some()) {
        assert!(close(a.tiers.iter().filter_map(|t| t.chance).sum(), a.chance.unwrap()), "{}", a.text);
    }
    // An omen keeps it to one side.
    let pre = b.outcome(&with(Orb::Exalted, 0, &[Omen::Sinistral]));
    assert!(pre.adds.iter().all(|a| a.affix == Affix::Prefix) && close(total(&pre), 1.0));
    // With no room on that side, it cannot be used.
    let three = [LIFE, MANA, "{ Prefix Modifier \"Glinting\" (Tier: 9) — Damage, Physical, Attack }\nAdds 1(1-2) to 3(3-3) Physical Damage to Attacks\n"].concat();
    let full = ring("Rare", 80, &three);
    assert_eq!(full.slots(Affix::Prefix), (3, 3));
    assert!(full.outcome(&with(Orb::Exalted, 0, &[Omen::Sinistral])).blocked.unwrap().contains("prefix"));
    assert!(full.outcome(&Choice::new(Orb::Exalted)).adds.iter().all(|a| a.affix == Affix::Suffix));
}

#[test]
fn better_orbs_drop_low_tiers_but_no_modifier() {
    let b = ring("Rare", 80, LIFE);
    let (plain, perfect) = (b.outcome(&Choice::new(Orb::Exalted)), b.outcome(&with(Orb::Exalted, 2, &[])));
    assert_eq!(plain.adds.len(), perfect.adds.len());
    assert!(close(total(&perfect), 1.0));
    for a in &perfect.adds {
        assert!(a.tiers.iter().all(|t| t.level >= 50) || a.tiers.len() == 1, "{}: {:?}", a.text, a.tiers);
    }
    // Below its modifier level the orb does not work; right at it, a modifier without a tier of
    // that level keeps its best one.
    assert!(ring("Rare", 49, LIFE).outcome(&with(Orb::Exalted, 2, &[])).blocked.unwrap().contains("50"));
    let low = ring("Rare", 50, LIFE).outcome(&with(Orb::Exalted, 2, &[]));
    assert!(low.blocked.is_none() && low.adds.iter().any(|a| a.tiers.len() == 1 && a.tiers[0].level < 50));
    assert_eq!(b.grades(Orb::Exalted)[1].name, "Greater Exalted Orb");
    assert_eq!(b.grades(Orb::Transmutation)[2].min_level, 70);
}

/// The chance of two draws against the sum over both orders worked out by hand.
#[test]
fn two_at_once_is_exact() {
    let b = ring("Rare", 80, &[LIFE, FIRE].concat());
    let one = b.outcome(&with(Orb::Exalted, 0, &[Omen::Dextral]));
    let two = b.outcome(&with(Orb::Exalted, 0, &[Omen::Dextral, Omen::Greater]));
    assert!(close(total(&two), 2.0), "{}", total(&two));
    let first: Vec<(&str, f64)> = one.adds.iter().filter_map(|a| Some((a.text.as_str(), a.chance?))).collect();
    let strength = first.iter().find(|(t, _)| t.contains("to Strength")).unwrap().1;
    // No suffix of a ring shares a group with Strength or with one another, save the ones listed
    // twice; check that assumption before relying on it.
    let groups: Vec<_> = b.mods.suffixes.iter().flat_map(|f| f.groups.clone()).collect();
    let distinct: BTreeSet<_> = groups.iter().cloned().collect();
    if groups.len() == distinct.len() {
        let by_hand = strength + first.iter().filter(|(t, _)| !t.contains("to Strength")).map(|(_, p)| p * strength / (1.0 - p)).sum::<f64>();
        let got = two.adds.iter().find(|a| a.text.contains("to Strength")).unwrap().chance.unwrap();
        assert!(close(got, by_hand), "{got} {by_hand}");
    } else {
        panic!("suffix groups overlap: {groups:?}");
    }
}

#[test]
fn a_chaos_orb_swaps_one_for_another() {
    let b = ring("Rare", 80, &[LIFE, MANA, FIRE].concat());
    let out = b.outcome(&Choice::new(Orb::Chaos));
    assert_eq!(out.targets.len(), 3);
    assert!(close(out.targets.iter().map(|t| t.chance).sum(), 1.0) && close(total(&out), 1.0));
    // What it removed may come back: life can only return when life was what went.
    let chance = |o: &Outcome, text: &str| o.adds.iter().find(|a| a.text.contains(text)).and_then(|a| a.chance);
    let life = chance(&out, "to maximum Life").unwrap();
    assert!(life > 0.0 && life < chance(&out, "to Strength").unwrap());
    let suffix = b.outcome(&with(Orb::Chaos, 0, &[Omen::Dextral]));
    assert_eq!(suffix.targets, [Target { index: 2, chance: 1.0 }]);
    assert!(chance(&suffix, "to maximum Life").is_none() && chance(&suffix, "to Fire Resistance").is_some());
    // Whittling takes the lowest level; a fractured modifier is never removed.
    let better = "{ Suffix Modifier \"of the Whelpling\" (Tier: 8) — Elemental, Fire, Resistance }\n+8(6-10)% to Fire Resistance (fractured)\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n{ Suffix Modifier \"of the Bear\" (Tier: 6) — Attribute }\n+14(13-16) to Strength\n";
    let b = ring("Rare", 80, better);
    assert_eq!(b.outcome(&Choice::new(Orb::Chaos)).targets.len(), 2);
    assert_eq!(b.outcome(&with(Orb::Chaos, 0, &[Omen::Whittling])).targets, [Target { index: 1, chance: 1.0 }]);
    assert!(b.blocked(Orb::Fracturing).unwrap().contains("already"));
}

#[test]
fn alchemy_rolls_four() {
    let b = ring("Normal", 80, "");
    let out = b.outcome(&Choice::new(Orb::Alchemy));
    assert!(close(total(&out), 4.0), "{}", total(&out));
    assert!(out.adds.iter().all(|a| a.chance.is_none_or(|c| c > 0.0 && c < 1.0)));
    let prefixes = |o: &Outcome| o.adds.iter().filter(|a| a.affix == Affix::Prefix).filter_map(|a| a.chance).sum::<f64>();
    let most = b.outcome(&with(Orb::Alchemy, 0, &[Omen::Sinistral]));
    assert!(close(prefixes(&most), 3.0) && close(total(&most), 4.0));
    // A magic item's own modifiers are replaced, so they may come again.
    let magic = ring("Magic", 80, LIFE).outcome(&Choice::new(Orb::Alchemy));
    assert!(magic.adds.iter().any(|a| a.text.contains("to maximum Life")));
}

#[test]
fn homogenising_keeps_to_the_types_on_the_item() {
    let b = ring("Rare", 80, FIRE);
    let out = b.outcome(&with(Orb::Exalted, 0, &[Omen::Homogenising]));
    assert!(out.adds.iter().any(|a| a.text.contains("Cold Resistance")));
    assert!(!out.adds.iter().any(|a| a.text.contains("to Strength") || a.text.contains("maximum Life")));
    assert!(close(total(&out), 1.0));
}

#[test]
fn bones_bring_desecrated_modifiers() {
    let b = ring("Rare", 80, &[LIFE, MANA, FIRE].concat());
    assert_eq!(b.grades(Orb::Bone).iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Gnawed Collarbone", "Preserved Collarbone", "Ancient Collarbone", "Altered Collarbone"]);
    assert!(b.outcome(&Choice::new(Orb::Bone)).blocked.unwrap().contains("64"));
    let out = b.outcome(&with(Orb::Bone, 1, &[]));
    assert!(out.adds.iter().any(|a| a.lord.is_some()) && out.adds.iter().any(|a| !a.desecrated) && out.adds.iter().all(|a| a.chance.is_none()));
    let kurgal = b.outcome(&with(Orb::Bone, 1, &[Omen::Blackblooded, Omen::Dextral]));
    assert!(!kurgal.adds.is_empty() && kurgal.adds.iter().all(|a| a.lord == Some(Lord::Kurgal) && a.affix == Affix::Suffix));
    // Below the lords' modifier level there are none of theirs.
    assert!(ring("Rare", 40, LIFE).outcome(&Choice::new(Orb::Bone)).adds.iter().all(|a| a.lord.is_none()));
}

#[test]
fn essences_list_what_they_guarantee() {
    let magic = ring("Magic", 80, LIFE).outcome(&Choice::new(Orb::Essence));
    let body = magic.essences.iter().find(|e| e.name == "Lesser Essence of the Body").unwrap();
    assert_eq!((body.text.as_str(), body.blocked.as_deref()), ("+(20-29) to maximum Life", Some("the item has one of its kind")));
    assert!(magic.essences.iter().any(|e| e.name == "Greater Essence of Ruin" && e.blocked.is_none()));
    assert!(!magic.essences.iter().any(|e| e.name.starts_with("Perfect")));
    let rare = ring("Rare", 80, LIFE).outcome(&Choice::new(Orb::Essence));
    assert!(rare.essences.iter().any(|e| e.name == "Perfect Essence of the Mind"));
    assert!(!rare.essences.iter().any(|e| e.name.starts_with("Greater")));
}

#[test]
fn nothing_left_to_add_is_said() {
    let mut b = ring("Rare", 80, LIFE);
    (b.mods.prefixes, b.mods.suffixes) = (Vec::new(), Vec::new());
    assert!(b.outcome(&Choice::new(Orb::Exalted)).blocked.unwrap().contains("No further modifier"));
}

#[test]
fn the_altered_collarbone_adds_otherworldly_modifiers() {
    let b = ring("Rare", 80, &[LIFE, MANA, FIRE].concat());
    let (plain, altered) = (b.outcome(&with(Orb::Bone, 1, &[])), b.outcome(&with(Orb::Bone, 3, &[])));
    assert_eq!(plain.adds, altered.adds);
    assert!(plain.implicits.is_empty());
    let counts: Vec<_> = altered.implicits.iter().map(|(t, l)| (t.as_str(), l.len())).collect();
    assert_eq!(counts, [("Otherworldly prefixes", 8), ("Otherworldly suffixes", 8)]);
    // A lord's omen leaves only the lord's.
    assert!(b.outcome(&with(Orb::Bone, 3, &[Omen::Liege])).implicits.is_empty());
}

#[test]
fn alloys_are_for_rare_items_and_mind_the_omens() {
    let b = ring("Rare", 80, &[LIFE, MANA, FIRE].concat());
    let alloys = b.outcome(&with(Orb::Essence, 1, &[])).essences;
    assert_eq!(alloys.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Runic Alloy", "Swift Alloy", "Sovereign Alloy"]);
    assert!(alloys.iter().all(|e| e.blocked.is_none()));
    assert_eq!(ring("Magic", 80, LIFE).grades(Orb::Essence).len(), 1);
    // Three prefixes, and a suffix is what goes: no room for another prefix.
    let full = ring("Rare", 80, &[LIFE, MANA, "{ Prefix Modifier \"Glinting\" (Tier: 9) — Damage, Physical, Attack }\nAdds 1(1-2) to 3(3-3) Physical Damage to Attacks\n", FIRE].concat());
    let swift = |o: &Outcome, name: &str| o.essences.iter().find(|e| e.name == name).unwrap().blocked.clone();
    let out = full.outcome(&with(Orb::Essence, 1, &[Omen::Dextral]));
    assert!(swift(&out, "Runic Alloy").is_some() && swift(&out, "Swift Alloy").is_none());
}

fn jewel(mods: &str) -> Bench {
    bench(&format!("Item Class: Jewels\nRarity: Rare\nDoom Cut\nSapphire\n--------\nItem Level: 80\n--------\n{mods}"))
}

#[test]
fn liquid_emotions_go_by_the_jewel() {
    let b = jewel("{ Prefix Modifier \"Shimmering\" — Defences, Energy Shield }\n15(12-18)% increased maximum Energy Shield\n");
    assert_eq!(b.label(Orb::Essence), "Emotion");
    let out = b.outcome(&Choice::new(Orb::Essence));
    assert!(out.essences.iter().all(|e| e.name.contains("Liquid") && !e.name.starts_with("Ancient")), "{:?}", out.essences);
    let text = |name: &str| out.essences.iter().find(|e| e.name == name).map(|e| e.text.as_str());
    assert_eq!(text("Diluted Liquid Guilt"), Some("(8-12)% increased Cold Damage"));
    assert_eq!(out.essences.iter().filter(|e| e.name == "Potent Liquid Contempt").count(), 2);
}

/// The chances against the weights: those of the catalyst's type count five times at 20%.
#[test]
fn catalysts_favour_their_type() {
    let text = |quality: &str| format!("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\n{quality}--------\nItem Level: 80\n--------\n{LIFE}");
    let b = bench(&text("Quality (Attribute Modifiers): +20% (augmented)\n"));
    let odds = |o: &Outcome| o.adds.iter().find(|a| a.text.contains("to Strength")).unwrap().chance.unwrap();
    let of_type = |o: &Outcome| o.adds.iter().filter(|a| ["Strength", "Dexterity", "Intelligence", "all Attributes"].iter().any(|t| a.text.ends_with(&format!("to {t}")))).filter_map(|a| a.chance).sum::<f64>();
    let (plain, with_omen) = (b.outcome(&Choice::new(Orb::Exalted)), b.outcome(&with(Orb::Exalted, 0, &[Omen::Catalysing])));
    let share = of_type(&plain);
    assert!(close(total(&with_omen), 1.0) && close(odds(&with_omen), 5.0 * odds(&plain) / (1.0 + 4.0 * share)), "{} {} {share}", odds(&plain), odds(&with_omen));
    assert!(with_omen.notes.iter().any(|n| n.contains("5.0 times")));
    // Only the first of two.
    let two = b.outcome(&with(Orb::Exalted, 0, &[Omen::Catalysing, Omen::Greater]));
    assert!(close(total(&two), 2.0) && odds(&two) < 2.0 * odds(&with_omen));
    assert!((catalysing(40) - 7.5).abs() < 1e-9 && (catalysing(10) - 3.0).abs() < 1e-9);
    // Without that quality it does nothing, and says so.
    let bare = ring("Rare", 80, LIFE);
    let out = bare.outcome(&with(Orb::Exalted, 0, &[Omen::Catalysing]));
    assert!(out.notes.iter().any(|n| n.contains("no catalyst quality")) && out.adds == bare.outcome(&Choice::new(Orb::Exalted)).adds);
    assert!(bare.omens(Orb::Exalted).contains(&Omen::Catalysing));
    for (shown, tag) in [("Attack Modifiers", "attack"), ("Defence Modifiers", "defences"), ("Armour, Evasion and Energy Shield Modifiers", "defences"), ("Caster Modifiers", "caster")] {
        assert_eq!(catalyst_tag(shown), Some(tag));
    }
}

#[test]
fn a_flux_turns_one_resistance_into_another() {
    let lightning = "{ Suffix Modifier \"of the Cloud\" (Tier: 8) — Elemental, Lightning, Resistance }\n+8(6-10)% to Lightning Resistance\n";
    let b = ring("Rare", 80, &[LIFE, FIRE, lightning].concat());
    assert_eq!(b.outcome(&with(Orb::Flux, 1, &[])).targets, [Target { index: 1, chance: 0.5 }, Target { index: 2, chance: 0.5 }]);
    assert!(b.outcome(&with(Orb::Flux, 0, &[])).blocked.unwrap().contains("Fire"));
    assert_eq!(b.outcome(&with(Orb::Flux, 3, &[])).targets.len(), 2);
    assert!(ring("Rare", 80, LIFE).blocked(Orb::Flux).is_some());
}

#[test]
fn a_vaal_orb_does_one_of_four_things() {
    let sum = |o: &Outcome| o.results.iter().filter_map(|r| r.1).sum::<f64>();
    let b = ring("Rare", 80, LIFE);
    let out = b.outcome(&Choice::new(Orb::Vaal));
    // A ring has no socket to gain, so nothing happens twice as often.
    assert!(out.results.len() == 3 && close(sum(&out), 1.0) && out.results[0].1 == Some(0.5), "{:?}", out.results);
    assert_eq!((out.implicits[0].0.as_str(), out.implicits[0].1.len()), ("Corruption enchantments", 12));
    assert!(out.implicits[0].1.iter().all(|a| a.chance.is_none()));
    let jewel = jewel("{ Prefix Modifier \"Shimmering\" — Defences, Energy Shield }\n15(12-18)% increased maximum Energy Shield\n").outcome(&Choice::new(Orb::Vaal));
    assert!(jewel.results.len() == 4 && close(sum(&jewel), 1.0) && jewel.implicits[0].1.len() == 11);
    // Once corrupted there is the Architect's Orb, once.
    let corrupted = ring("Rare", 80, &format!("{LIFE}--------\nCorrupted\n"));
    assert_eq!((corrupted.label(Orb::Vaal), corrupted.grades(Orb::Vaal)[0].name.as_str()), ("Architect", "Architect's Orb"));
    assert!(close(sum(&corrupted.outcome(&Choice::new(Orb::Vaal))), 1.0));
    assert!(ring("Rare", 80, &format!("{LIFE}--------\nTwice Corrupted\n")).blocked(Orb::Vaal).unwrap().contains("twice"));
    // Nobody knows the odds on a waystone.
    let map = bench("Item Class: Waystones\nRarity: Normal\nWaystone (Tier 15)\n--------\nItem Level: 80\n").outcome(&Choice::new(Orb::Vaal));
    assert!(map.results.len() == 4 && map.results.iter().all(|r| r.1.is_none()) && map.implicits.is_empty());
}

#[test]
fn a_divine_orb_says_what_it_rerolls() {
    let b = ring("Rare", 80, LIFE);
    let note = |omens: &[Omen]| b.outcome(&with(Orb::Divine, 0, omens)).notes.join(" ");
    assert!(note(&[]).contains("implicit ones too") && note(&[Omen::Blessed]).contains("Only") && note(&[Omen::Sanctification]).contains("78% to 122%"));
    assert!(ring("Magic", 80, LIFE).outcome(&with(Orb::Divine, 0, &[Omen::Sanctification])).blocked.unwrap().contains("Rare"));
}

/// Items copied from the game.
#[test]
fn real_items_are_read_whole() {
    let belt = bench(&fixture("items/poe2/accessory_gloom_lash.txt"));
    assert_eq!((belt.slots(Affix::Prefix), belt.slots(Affix::Suffix)), ((3, 3), (3, 3)));
    let kurgal = &belt.current[0];
    assert!(kurgal.desecrated && !kurgal.groups.is_empty() && kurgal.level == Some(65), "{kurgal:?}");
    assert!(belt.blocked(Orb::Exalted).is_some() && belt.blocked(Orb::Bone).unwrap().contains("already"));
    let light = belt.outcome(&with(Orb::Annulment, 0, &[Omen::Light]));
    assert_eq!(light.targets, [Target { index: 0, chance: 1.0 }]);
    let two = belt.outcome(&with(Orb::Annulment, 0, &[Omen::Greater]));
    assert!(close(two.targets.iter().map(|t| t.chance).sum(), 2.0));
    // Five of the six can be fractured.
    assert_eq!(belt.outcome(&Choice::new(Orb::Fracturing)).targets.len(), 5);
}

#[test]
fn the_plain_copy_is_read_too() {
    let b = bench("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n+25% to Cold Resistance (implicit)\n--------\n+12 to maximum Life\n+8% to Fire Resistance\n");
    assert_eq!((b.slots(Affix::Prefix), b.slots(Affix::Suffix)), ((1, 3), (1, 3)));
}

/// A modifier that is not recognised still takes a slot, and a granted skill takes none.
#[test]
fn unread_lines_are_counted_for_what_they_are() {
    let mods = "{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n";
    let with_skill = ring("Rare", 80, &format!("Grants Skill: Level 18 Cackling Companions\n--------\n{mods}"));
    assert_eq!(with_skill.current.len(), 1, "{:?}", with_skill.current);
    let plain = bench(&format!("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n+25% to Cold Resistance (implicit)\n--------\n{}", (0..6).map(|i| format!("Nobody knows what number {i} does\n")).collect::<String>()));
    assert!(plain.current.len() == 6 && plain.blocked(Orb::Exalted).is_some());
    assert!(plain.outcome(&Choice::new(Orb::Annulment)).notes.iter().any(|n| n.contains("approximate")));
}

#[test]
fn bases_can_change_the_slots() {
    let item = parse("Item Class: Rings\nRarity: Rare\nDoom Loop\nDusk Ring\n--------\nItem Level: 80\n--------\n{ Implicit Modifier }\n+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed\n--------\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n");
    assert_eq!(allowance(&item), [1, -1]);
}

#[test]
fn pools_say_what_is_known_of_them() {
    let tags = |t: &[&str]| t.iter().map(|t| t.to_string()).collect::<Vec<_>>();
    assert_eq!(data::pool("Ring", &tags(&["ring", "default"])), ("Ring".into(), Coverage::Known));
    assert_eq!(data::pool("Boots", &tags(&["boots", "str_dex_armour", "armour"])), ("Boots/str_dex_armour".into(), Coverage::Known));
    assert_eq!(data::pool("Claw", &tags(&["claw"])).1, Coverage::Estimated);
    for class in ["Jewel", "Map", "LifeFlask", "TowerAugmentation"] {
        assert_eq!(data::pool(class, &[]).1, Coverage::Unknown, "{class}");
    }
    assert_eq!(data::weight("Strength1", "Ring"), Some(1000));
    assert_eq!(data::weight("Strength1", "Crossbow"), Some(500));
    assert_eq!(data::weight("NoSuchModifier", "Ring"), None);
    assert!(data::ESSENCES.len() > 120 && !data::version().is_empty());
}

#[test]
fn omens_that_contradict_replace_each_other() {
    let mut c = Choice::new(Orb::Bone);
    c.toggle(Omen::Sinistral);
    c.toggle(Omen::Liege);
    c.toggle(Omen::Dextral);
    c.toggle(Omen::Sovereign);
    assert_eq!(c.omens.iter().copied().collect::<Vec<_>>(), [Omen::Dextral, Omen::Sovereign]);
    c.toggle(Omen::Dextral);
    assert_eq!(c.omens.len(), 1);
    assert_eq!(Omen::Sinistral.name(Orb::Exalted), "Omen of Sinistral Exaltation");
    assert_eq!(Omen::Greater.name(Orb::Annulment), "Omen of Greater Annulment");
}

#[test]
fn an_essence_needs_something_it_can_remove() {
    let fixed = LIFE.replacen("{ ", "{ Fractured ", 1).replacen("Life\n", "Life (fractured)\n", 1);
    let one = ring("Rare", 80, &[fixed.as_str(), FIRE].concat());
    assert!(one.current[0].fractured);
    for grade in [0, 1] {
        let out = one.outcome(&with(Orb::Essence, grade, &[Omen::Sinistral]));
        assert!(out.essences.is_empty() && out.blocked.unwrap().contains("no prefix it could remove"));
        assert!(one.outcome(&with(Orb::Essence, grade, &[])).blocked.is_none());
    }
    // Three prefixes that stay: only a suffix can make way, which leaves no room for a prefix.
    let damage = "{ Prefix Modifier \"Glinting\" (Tier: 9) — Damage, Physical, Attack }\nAdds 1(1-2) to 3(3-3) Physical Damage to Attacks\n";
    let stay = |text: &str| format!("{} (fractured)\n", text.trim_end().replacen("{ ", "{ Fractured ", 1));
    let full = ring("Rare", 80, &[stay(LIFE), stay(MANA), stay(damage), FIRE.into()].concat());
    let out = full.outcome(&with(Orb::Essence, 1, &[]));
    let why = |name: &str| out.essences.iter().find(|e| e.name == name).unwrap().blocked.clone();
    assert!(why("Runic Alloy").is_some() && why("Swift Alloy").is_none());
}

#[test]
fn plain_copy_does_not_merge_ordinary_modifier_into_desecrated() {
    let table = table();
    let mods = table.for_base("Sapphire Ring", Some(80), &[]).unwrap();
    let des = table.desecrated(&mods);
    let concrete = |template: &str| {
        let mut out = String::new();
        let mut chars = template.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '(' {
                while let Some(&n) = chars.peek() {
                    chars.next();
                    if n == '-' {
                        break;
                    }
                    out.push(n);
                }
                for n in chars.by_ref() {
                    if n == ')' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    let (d0, m0) = (concrete(&des.prefixes[0].tiers[0].text), concrete(&mods.prefixes[0].tiers[0].text));
    let b = bench(&format!("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{d0}\n{m0}\n"));
    assert_eq!(b.current.len(), 2, "{:?}", b.current);
    assert_eq!(b.slots(Affix::Prefix), (2, 3));
}

/// Two desecrated modifiers of one type for different lords are separate choices.
#[test]
fn desecrated_modifiers_of_different_lords_stay_separate() {
    let belt = bench("Item Class: Belts\nRarity: Rare\nDoom Loop\nUtility Belt\n--------\nItem Level: 80\n");
    let out = belt.outcome(&with(Orb::Bone, 1, &[]));
    let chance = out.adds.iter().filter(|a| a.text.contains("Flasks you use")).collect::<Vec<_>>();
    assert_eq!(chance.len(), 2, "{:?}", chance.iter().map(|a| (&a.text, a.lord)).collect::<Vec<_>>());
    assert!(chance.iter().any(|a| a.lord == Some(Lord::Ulaman) && a.text.contains("(10-18)%")));
    assert!(chance.iter().any(|a| a.lord == Some(Lord::Kurgal) && a.text.contains("(10-15)%")));
    let ulaman = belt.outcome(&with(Orb::Bone, 1, &[Omen::Sovereign]));
    assert!(ulaman.adds.iter().any(|a| a.lord == Some(Lord::Ulaman) && a.text.contains("(10-18)%")));
    assert!(!ulaman.adds.iter().any(|a| a.lord == Some(Lord::Kurgal)));
    let kurgal = belt.outcome(&with(Orb::Bone, 1, &[Omen::Blackblooded]));
    assert!(kurgal.adds.iter().any(|a| a.lord == Some(Lord::Kurgal) && a.text.contains("(10-15)%")));
    assert!(!kurgal.adds.iter().any(|a| a.lord == Some(Lord::Ulaman)));
}

/// A modifier's added tag rules out modifiers whose weight list gives it zero.
#[test]
fn a_modifier_adding_a_tag_rules_out_what_it_blocks() {
    let mods = r#"{
        "Alpha":{"domain":"item","generation_type":"prefix","groups":["GA"],"name":"Alpha","required_level":1,"type":"TA","text":"+10 to Alpha","implicit_tags":["life"],"adds_tags":["blocks_b"],"spawn_weights":[{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]},
        "Beta":{"domain":"item","generation_type":"prefix","groups":["GB"],"name":"Beta","required_level":1,"type":"TB","text":"+10 to Beta","implicit_tags":["mana"],"adds_tags":[],"spawn_weights":[{"tag":"blocks_b","weight":0},{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]},
        "Gamma":{"domain":"item","generation_type":"prefix","groups":["GC"],"name":"Gamma","required_level":1,"type":"TC","text":"+10 to Gamma","implicit_tags":["fire"],"adds_tags":[],"spawn_weights":[{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]}
    }"#;
    let t = ModTable::from_repoe(Game::Poe2, &fixture("reference/poe2_base_items.json"), mods, &[]).unwrap();
    let item = parse("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Alpha\" }\n+10 to Alpha\n");
    let b = Bench::new(&t, t.for_base("Sapphire Ring", Some(80), &[]).unwrap(), &item).unwrap();
    assert_eq!(b.current[0].text, "+10 to Alpha");
    let out = b.outcome(&Choice::new(Orb::Exalted));
    let texts = out.adds.iter().map(|a| a.text.as_str()).collect::<Vec<_>>();
    assert!(texts.iter().any(|t| t.contains("Gamma")), "{texts:?}");
    assert!(!texts.iter().any(|t| t.contains("Beta")), "{texts:?}");
    // Removing the modifier that adds the tag makes what it blocked possible again.
    let item = parse("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Alpha\" }\n+10 to Alpha\n{ Prefix Modifier \"Gamma\" }\n+10 to Gamma\n");
    let b = Bench::new(&t, t.for_base("Sapphire Ring", Some(80), &[]).unwrap(), &item).unwrap();
    let out = b.outcome(&Choice::new(Orb::Chaos));
    let texts = out.adds.iter().map(|a| a.text.as_str()).collect::<Vec<_>>();
    assert!(texts.iter().any(|t| t.contains("Beta")), "{texts:?}");
    // So can a bone on a full item, unless what adds the tag is sure to stay.
    let full = |first: &str| {
        let filler = |side: &str, n: usize| format!("{{ {side} Modifier \"Filler\" }}\n+{n} to Filler{n}\n");
        let mods = [filler("Prefix", 2), filler("Prefix", 3), filler("Suffix", 4), filler("Suffix", 5), filler("Suffix", 6)].concat();
        let item = parse(&format!("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{first}\n{mods}"));
        let b = Bench::new(&t, t.for_base("Sapphire Ring", Some(80), &[]).unwrap(), &item).unwrap();
        assert_eq!(b.free(b.rare_limits, None), [0, 0]);
        b.outcome(&with(Orb::Bone, 1, &[])).adds.iter().any(|a| a.text.contains("Beta"))
    };
    assert!(full("{ Prefix Modifier \"Alpha\" }\n+10 to Alpha"));
    assert!(!full("{ Fractured Prefix Modifier \"Alpha\" }\n+10 to Alpha (fractured)"));
}

#[test]
fn plain_copies_keep_desecrated_and_crafted_hybrids_whole() {
    let t = table();
    let jewel = parse("Item Class: Jewels\nRarity: Rare\nDoom Cut\nSapphire\n--------\nItem Level: 80\n--------\n8% increased Armour (desecrated)\n6% increased Spell Damage (desecrated)\n");
    let b = Bench::new(&t, t.for_base("Sapphire", Some(80), &[]).unwrap(), &jewel).unwrap();
    assert_eq!(b.current.len(), 1, "{:?}", b.current.iter().map(|c| &c.text).collect::<Vec<_>>());
    assert_eq!((b.current[0].desecrated, b.slots(Affix::Prefix)), (true, (1, 2)));

    // Without the mark they are two ordinary ones, each of which rolls here too.
    let jewel = parse("Item Class: Jewels\nRarity: Rare\nDoom Cut\nSapphire\n--------\nItem Level: 80\n--------\n8% increased maximum Energy Shield\n6% increased Spell Damage\n");
    let b = Bench::new(&t, t.for_base("Sapphire", Some(80), &[]).unwrap(), &jewel).unwrap();
    assert_eq!((b.current.len(), b.current.iter().any(|c| c.desecrated)), (2, false), "{:?}", b.current);

    let mut mods = t.for_base("Sapphire", Some(80), &[]).unwrap();
    mods.base = "Time-Lost Sapphire".into();
    let mut desecrated = t.desecrated(&mods);
    let mut otherworldly = t.pool(pools::OTHERWORLDLY, &mods, mods.item_level, &["breach_desecration"]);
    let jewel = parse(
        "Item Class: Jewels\nRarity: Rare\nDoom Cut\nSapphire\n--------\nItem Level: 80\n--------\nIncreases and Reductions to (crafted)\nFire and Lightning Damage in Radius are transformed to apply to Cold Damage (crafted)\n",
    );
    let (current, _) = current_mods(&mut mods, &mut desecrated, &mut otherworldly, &jewel);
    assert_eq!(current.len(), 1, "{:?}", current.iter().map(|c| &c.text).collect::<Vec<_>>());
    assert_eq!(current[0].groups, ["TransformIncreasedDamageInRadius"]);
    assert_eq!(current[0].affix, Some(Affix::Prefix));

    // A crafted two-line modifier whose first line also looks like an ordinary one.
    let mut mods = t.for_base("Sapphire Ring", Some(80), &[]).unwrap();
    mods.item_class = "Staff".into();
    mods.base = "Staff".into();
    let mut desecrated = t.desecrated(&mods);
    let mut otherworldly = t.pool(pools::OTHERWORLDLY, &mods, mods.item_level, &["breach_desecration"]);
    let staff = parse("Item Class: Staves\nRarity: Rare\nDoom Staff\nStaff\n--------\nItem Level: 80\n--------\n+(142-188) to maximum Mana (crafted)\n+1 to Level of all Spell Skills (crafted)\n");
    let (current, _) = current_mods(&mut mods, &mut desecrated, &mut otherworldly, &staff);
    assert_eq!(current.len(), 1, "{:?}", current.iter().map(|c| &c.text).collect::<Vec<_>>());
    assert!(current[0].text.contains('\n') && current[0].affix == Some(Affix::Prefix));
}

#[test]
fn otherworldly_modifiers_are_read_as_desecrated() {
    let b = bench("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{ Desecrated Prefix Modifier \"Fire Breather's\" }\nGain 8% of Damage as Extra Fire Damage with Spells\n");
    assert_eq!(b.current.len(), 1);
    assert_eq!((b.current[0].desecrated, b.current[0].level), (true, Some(1)));
    assert_eq!(b.current[0].groups, ["FireDamage"]);
    assert!(b.blocked(Orb::Bone).unwrap().contains("desecrated"));
}

#[test]
fn catalysing_omen_is_ignored_on_items_without_catalysts() {
    let body = bench("Item Class: Body Armours\nRarity: Rare\nDoom Coat\nFeathered Raiment\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n");
    assert!(!body.omens(Orb::Exalted).contains(&Omen::Catalysing));
    let out = body.outcome(&with(Orb::Exalted, 0, &[Omen::Catalysing]));
    assert!(!out.notes.iter().any(|n| n.contains("Catalysing")), "{:?}", out.notes);
}

/// A rare ring of level 80 without modifiers, on which only these can roll: id and side, each in a
/// group of its own. The ids the measured weights know have one.
fn bare_ring(mods: &[(&str, &str)]) -> Bench {
    let entry = |(id, side): &(&str, &str)| {
        format!(
            r#""{id}":{{"domain":"item","generation_type":"{side}","groups":["{id}"],"name":"{id}","required_level":1,"type":"{id}","text":"+10 to {id}","implicit_tags":[],"adds_tags":[],"spawn_weights":[{{"tag":"ring","weight":1}}],"stats":[]}}"#
        )
    };
    let mods = format!("{{{}}}", mods.iter().map(entry).collect::<Vec<_>>().join(","));
    let t = ModTable::from_repoe(Game::Poe2, &fixture("reference/poe2_base_items.json"), &mods, &[]).unwrap();
    let item = parse("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n");
    Bench::new(&t, t.for_base("Sapphire Ring", Some(80), &[]).unwrap(), &item).unwrap()
}

/// A chance is a share of the weights that were measured. A gap or two make it too high, which is
/// said; with more than one in four missing it would mislead, so none is shown.
#[test]
fn gaps_in_the_weights_limit_what_the_chances_say() {
    let known = [("IncreasedLife1", "prefix"), ("IncreasedMana1", "prefix"), ("Strength1", "suffix"), ("Dexterity1", "suffix")];
    let unknown = [("NobodyKnows1", "prefix"), ("NobodyKnows2", "suffix"), ("NobodyKnows3", "suffix")];
    let out = |k: usize, u: usize| bare_ring(&[&known[..k], &unknown[..u]].concat()).outcome(&Choice::new(Orb::Exalted));
    let says = |o: &Outcome, what: &str| o.notes.iter().any(|n| n.contains(what));
    let whole = out(4, 0);
    assert!(!whole.at_most && close(total(&whole), 1.0) && !says(&whole, "Nobody"), "{:?}", whole.notes);
    let few = out(3, 1);
    assert!(few.at_most && says(&few, "the true ones are lower") && close(total(&few), 1.0), "{:?}", few.notes);
    assert_eq!(few.adds.iter().filter(|a| a.chance.is_none()).map(|a| a.text.as_str()).collect::<Vec<_>>(), ["+10 to NobodyKnows1"]);
    let many = out(4, 2);
    assert!(!many.at_most && says(&many, "how often 2 of these 6 modifiers roll"), "{:?}", many.notes);
    assert!(many.adds.len() == 6 && many.adds.iter().all(|a| a.chance.is_none() && a.tiers.iter().all(|t| t.chance.is_none())));
    let none = out(0, 3);
    assert!(!none.at_most && none.adds.len() == 3 && says(&none, "how often these modifiers roll, so no chances"), "{:?}", none.notes);
}

#[test]
fn a_ring_whose_weights_are_all_measured_shows_plain_chances() {
    let b = ring("Rare", 80, LIFE);
    let side = |omen: Omen| b.outcome(&with(Orb::Exalted, 0, &[omen]));
    let (prefixes, suffixes) = (side(Omen::Sinistral), side(Omen::Dextral));
    for out in [&prefixes, &suffixes] {
        let gaps = out.adds.iter().filter(|a| a.chance.is_none()).count();
        assert_eq!(out.at_most, gaps > 0, "{gaps} gaps: {:?}", out.notes);
        assert!(gaps * MOST_UNMEASURED <= out.adds.len() && close(total(out), 1.0));
    }
}

/// Equally likely modifiers stand in the same order at every look.
#[test]
fn the_same_question_has_the_same_answer() {
    let look = || ring("Rare", 80, LIFE).outcome(&with(Orb::Exalted, 0, &[Omen::Greater]));
    let first = look();
    for _ in 0..5 {
        assert_eq!(look(), first);
    }
}

/// The name on the item is whose a desecrated modifier is. Where the data gives it to another lord
/// as well, both of their omens list it, with a word about the doubt.
#[test]
fn a_lord_is_told_by_the_name() {
    let t = table();
    let named = |m: &ModEntry| Lord::ALL.into_iter().find(|l| m.name.contains(l.label()));
    let of: Vec<_> = t.mods().iter().filter(|m| m.domain == crate::modref::DESECRATED_DOMAIN).map(|m| (named(m), Lord::of(m))).collect();
    assert!(of.iter().filter(|(name, _)| name.is_some()).count() > 30);
    assert!(of.iter().all(|(name, lord)| *lord == name.map(|n| (n, None))), "{of:?}");

    let entry = |id: &str, name: &str, tag: &str| {
        format!(
            r#""{id}":{{"domain":"desecrated","generation_type":"suffix","groups":["{id}"],"name":"{name}","required_level":65,"type":"{id}","text":"+10 to {id}","implicit_tags":[],"adds_tags":[],"spawn_weights":[{{"tag":"ring","weight":1}},{{"tag":"default","weight":0}},{{"tag":"{tag}","weight":1}}],"stats":[]}}"#
        )
    };
    let mods = format!("{{{},{}}}", entry("Sure", "of Ulaman", "ulaman_mod"), entry("Doubtful", "of Amanamu", "ulaman_mod"));
    let t = ModTable::from_repoe(Game::Poe2, &fixture("reference/poe2_base_items.json"), &mods, &[]).unwrap();
    let item = parse("Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n");
    let b = Bench::new(&t, t.for_base("Sapphire Ring", Some(80), &[]).unwrap(), &item).unwrap();
    let out = |omens: &[Omen]| b.outcome(&with(Orb::Bone, 1, omens));
    let list = |o: &Outcome| o.adds.iter().map(|a| (a.text.trim_start_matches("+10 to ").to_owned(), a.lord.unwrap(), a.rival)).collect::<Vec<_>>();
    let doubtful = ("Doubtful".to_owned(), Lord::Amanamu, Some(Lord::Ulaman));
    assert_eq!(list(&out(&[Omen::Liege])), std::slice::from_ref(&doubtful));
    let mut both = list(&out(&[Omen::Sovereign]));
    both.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(both, [doubtful, ("Sure".to_owned(), Lord::Ulaman, None)]);
    assert!(list(&out(&[Omen::Blackblooded])).is_empty());
    assert!(out(&[]).notes.iter().any(|n| n.contains("not certain which omen")) && !ring("Rare", 80, LIFE).outcome(&with(Orb::Bone, 1, &[])).notes.iter().any(|n| n.contains("not certain")));
}

const DAMAGE: &str = "{ Prefix Modifier \"Glinting\" (Tier: 9) — Damage, Physical, Attack }\nAdds 1(1-2) to 3(3-3) Physical Damage to Attacks\n";
const LIGHTNING: &str = "{ Suffix Modifier \"of the Cloud\" (Tier: 8) — Elemental, Lightning, Resistance }\n+8(6-10)% to Lightning Resistance\n";

/// The game says that desecrating always takes the Mark of the Abyssal Lord away.
#[test]
fn the_mark_of_the_abyssal_lord_is_what_goes() {
    let mark = "{ Prefix Modifier \"Abyssal\" }\nBears the Mark of the Abyssal Lord\n";
    let full = ring("Rare", 80, &[LIFE, MANA, mark, FIRE, STRENGTH, LIGHTNING].concat());
    assert_eq!((full.slots(Affix::Prefix), full.slots(Affix::Suffix)), ((3, 3), (3, 3)));
    let out = full.outcome(&with(Orb::Bone, 1, &[]));
    // Its place is the only one that gets free, and Life and Mana stay.
    assert!(!out.adds.is_empty() && out.adds.iter().all(|a| a.affix == Affix::Prefix), "{:?}", out.adds.iter().map(|a| &a.text).collect::<Vec<_>>());
    assert!(!out.adds.iter().any(|a| !a.desecrated && (a.text.ends_with("to maximum Life") || a.text.ends_with("to maximum Mana"))));
    let says = |o: &Outcome, what: &str| o.notes.iter().any(|n| n.contains(what));
    assert!(says(&out, "is the modifier that goes") && !says(&out, "a random"), "{:?}", out.notes);
    // Without it any of the six may go, so what it was may come back.
    let plain = ring("Rare", 80, &[LIFE, MANA, DAMAGE, FIRE, STRENGTH, LIGHTNING].concat()).outcome(&with(Orb::Bone, 1, &[]));
    assert!(says(&plain, "a random modifier is removed") && plain.adds.iter().any(|a| a.affix == Affix::Suffix) && plain.adds.iter().any(|a| !a.desecrated && a.text.ends_with("to maximum Life")));
    // And an item has the Mark once.
    let other = full.outcome(&with(Orb::Essence, 0, &[]));
    assert!(other.essences.iter().filter(|e| e.text.contains("Mark of the Abyssal Lord")).all(|e| e.blocked.is_some()));
    let without = ring("Rare", 80, &[LIFE, FIRE].concat()).outcome(&with(Orb::Essence, 0, &[]));
    assert!(without.essences.iter().any(|e| e.text.contains("Mark of the Abyssal Lord") && e.blocked.is_none()));
}

/// What is sure to stay on a full item keeps ruling out its own kind.
#[test]
fn a_bone_on_a_full_item_heeds_what_stays() {
    let fixed = format!("{} (fractured)\n", LIFE.trim_end().replacen("{ ", "{ Fractured ", 1));
    let comes = |b: &Bench, omens: &[Omen], what: &str| b.outcome(&with(Orb::Bone, 1, omens)).adds.iter().any(|a| !a.desecrated && a.text.ends_with(what));
    let (loose, held) = (ring("Rare", 80, &[LIFE, MANA, DAMAGE, FIRE, STRENGTH, LIGHTNING].concat()), ring("Rare", 80, &[fixed.as_str(), MANA, DAMAGE, FIRE, STRENGTH, LIGHTNING].concat()));
    assert!(held.current[0].fractured && comes(&loose, &[], "to maximum Life") && !comes(&held, &[], "to maximum Life"));
    assert!(comes(&held, &[], "to maximum Mana"));
    // An omen that names one side leaves the other as it is.
    assert!(comes(&loose, &[Omen::Sinistral], "to maximum Life") && !comes(&loose, &[Omen::Sinistral], "to Strength"));
    assert!(comes(&loose, &[Omen::Dextral], "to Strength") && !comes(&loose, &[Omen::Dextral], "to maximum Life"));
}

/// "The same type" goes by the types the game prints, whichever way the item was copied.
#[test]
fn types_are_those_the_game_prints() {
    for (tag, is) in [("life", true), ("energy_shield", true), ("attribute", true), ("defences", false), ("drop", false), ("block", false), ("flask", false)] {
        assert_eq!(is_type(tag), is, "{tag}");
    }
    let body = |mods: &str| bench(&format!("Item Class: Body Armours\nRarity: Rare\nDoom Coat\nFeathered Raiment\n--------\nItem Level: 80\n--------\n{mods}"));
    let advanced = body("{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n");
    let plain = body("+12 to maximum Life\n");
    assert_eq!((&advanced.current[0].tags, &plain.current[0].tags), (&vec!["life".to_owned()], &vec!["life".to_owned()]));
    let same = |b: &Bench| b.outcome(&with(Orb::Exalted, 0, &[Omen::Homogenising])).adds.into_iter().map(|a| a.text).collect::<Vec<_>>();
    assert!(!same(&plain).is_empty());
    assert_eq!(same(&advanced), same(&plain));
    // Every type of the modifiers on the item is one the game prints.
    let belt = bench(&fixture("items/poe2/accessory_gloom_lash.txt"));
    assert!(belt.current.iter().flat_map(|c| &c.tags).all(|t| is_type(t)), "{:?}", belt.current);
}

#[test]
fn an_essence_for_a_full_side_takes_one_of_that_side() {
    let note = |b: &Bench, omens: &[Omen]| b.outcome(&with(Orb::Essence, 0, omens)).notes.join(" ");
    let full = ring("Rare", 80, &[LIFE, MANA, DAMAGE, FIRE].concat());
    assert!(note(&full, &[]).contains("Every prefix slot is taken, so what adds a prefix removes a prefix."), "{}", note(&full, &[]));
    assert!(!note(&full, &[]).contains("Every suffix"));
    // The omen says itself what goes, and with room on both sides anything may.
    assert!(!note(&full, &[Omen::Sinistral]).contains("is taken"));
    assert!(!note(&ring("Rare", 80, &[LIFE, FIRE].concat()), &[]).contains("is taken"));
}

/// Some of what essences and emotions add is fractured: the descriptions of the items say so.
#[test]
fn what_comes_fractured_is_said() {
    let says = |b: &Bench, grade: usize, what: &str| b.outcome(&with(Orb::Essence, grade, &[])).notes.iter().any(|n| n.contains(what));
    let b = ring("Rare", 80, &[LIFE, FIRE].concat());
    assert!(says(&b, 0, "What Essence of the Breach adds is fractured") && says(&b, 0, "also a crafted one"));
    assert!(!says(&b, 1, "fractured"), "no alloy does");
    let jewel = jewel("{ Prefix Modifier \"Shimmering\" — Defences, Energy Shield }\n15(12-18)% increased maximum Energy Shield\n");
    assert!(says(&jewel, 0, "What Potent Liquid Contempt adds is fractured") && !says(&jewel, 0, "also a crafted one"));
    for name in data::FRACTURES {
        assert!(data::ESSENCES.iter().any(|e| e.name == name), "{name}");
    }
}
