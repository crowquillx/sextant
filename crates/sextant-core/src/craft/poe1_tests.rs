use super::*;
use crate::data::GameData;

fn read(path: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(path)).unwrap()
}

fn table() -> &'static ModTable {
    static TABLE: std::sync::LazyLock<ModTable> = std::sync::LazyLock::new(|| {
        let f = |what: &str| read(&format!("reference/poe1_{what}.json"));
        let recipes = [f("crafting_bench_options"), f("essences"), f("fossils")];
        ModTable::from_repoe_with(Game::Poe1, &f("base_items"), Some([&recipes[0], &recipes[1], &recipes[2]]), &f("mods"), &[&f("stat_translations")]).unwrap()
    });
    &TABLE
}

static DATA: std::sync::LazyLock<GameData> = std::sync::LazyLock::new(|| {
    let f = |what: &str| read(&format!("api/trade_data_{what}.json"));
    GameData::from_json(Game::Poe1, &f("stats"), &f("items"), &f("static")).unwrap()
});

/// An item of a base, with the lines of its modifiers.
fn bench_at(rarity: &str, class: &str, base: &str, level: u32, implicits: &str, mods: &str, after: &str) -> Bench<'static> {
    let name = if rarity == "Rare" { "Doom Loop\n" } else { "" };
    let section = |text: &str| if text.is_empty() { String::new() } else { format!("--------\n{text}\n") };
    let text = format!("Item Class: {class}\nRarity: {rarity}\n{name}{base}\n--------\nItem Level: {level}\n{}{}{}", section(implicits), section(mods), section(after));
    let item = crate::parse_item(&text, Game::Poe1, &DATA).unwrap();
    assert_eq!(item.base_type, base);
    let class = table().base(base).unwrap().item_class.clone();
    let tags = influence_tags(&class, &item.influences);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    Bench::new(table(), table().for_base(base, Some(level), &tags).unwrap(), &item).unwrap()
}

fn robe(rarity: &str, mods: &str) -> Bench<'static> {
    bench_at(rarity, "Body Armours", "Vaal Regalia", 86, "", mods, "")
}

fn gloves(implicits: &str, mods: &str, after: &str) -> Bench<'static> {
    bench_at("Rare", "Gloves", "Sorcerer Gloves", 86, implicits, mods, after)
}

fn with(craft: Craft, grade: usize) -> Choice {
    Choice { grade, ..Choice::new(craft) }
}

fn total(list: &[Added]) -> f64 {
    list.iter().filter_map(|a| a.chance).sum()
}

/// Life alone, not the modifiers that have it as their second line.
fn is_life(a: &Added) -> bool {
    a.text.starts_with("+(") && !a.text.contains('\n') && a.text.ends_with("to maximum Life")
}

const LIFE: &str = "{ Prefix Modifier \"Hale\" (Tier: 13) — Life }\n+8(3-9) to maximum Life";
const INTELLIGENCE: &str = "{ Suffix Modifier \"of the Pupil\" (Tier: 9) — Attribute }\n+10(8-12) to Intelligence";

/// Draws one after the other, as the game does.
fn simulated(draws: &[Draw], free: [u32; 2], counts: &[(f64, u32)], runs: u32) -> Vec<f64> {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut hits = vec![0u32; draws.len()];
    for _ in 0..runs {
        let mut pick = random();
        let n = counts.iter().find(|c| { pick -= c.0; pick <= 0.0 }).unwrap_or(&counts[counts.len() - 1]).1;
        let (mut left, mut taken) = (free, vec![]);
        for _ in 0..n {
            let open: Vec<usize> = (0..draws.len()).filter(|&i| left[draws[i].side] > 0 && !taken.contains(&draws[i].unit)).collect();
            let sum: f64 = open.iter().map(|&i| draws[i].weight).sum();
            let mut at = random() * sum;
            let Some(&i) = open.iter().find(|&&i| { at -= draws[i].weight; at <= 0.0 }).or(open.last()) else { break };
            hits[i] += 1;
            left[draws[i].side] -= 1;
            taken.push(draws[i].unit);
        }
    }
    hits.into_iter().map(|h| f64::from(h) / f64::from(runs)).collect()
}

#[test]
fn several_draws_match_a_simulation() {
    // Weights from tiny to huge, two of a unit on one side, one unit with a member on each.
    let weights = [(0, 0, 1000.0), (0, 1, 250.0), (0, 2, 4000.0), (0, 2, 500.0), (0, 3, 25.0), (0, 4, 1000.0), (1, 5, 1000.0), (1, 6, 8000.0), (1, 7, 300.0), (1, 4, 1000.0), (1, 8, 50.0), (1, 9, 700.0)];
    let draws = weights.map(|(side, unit, weight)| Draw { side, unit, weight });
    let mixed = [(8.0 / 12.0, 4), (3.0 / 12.0, 5), (1.0 / 12.0, 6)];
    for (free, counts) in [([3, 3], &mixed[..]), ([1, 3], &mixed), ([0, 3], &[(1.0, 3)]), ([2, 2], &[(0.65, 3), (0.35, 4)]), ([1, 1], &[(0.5, 1), (0.5, 2)]), ([3, 2], &[(1.0, 1)])] {
        let (exact, drawn) = (rolled(&draws, free, counts), simulated(&draws, free, counts, 200_000));
        for (i, (a, b)) in exact.iter().zip(&drawn).enumerate() {
            assert!((a - b).abs() < 0.005, "free {free:?} counts {counts:?} draw {i}: {a} against {b}\n{exact:?}\n{drawn:?}");
        }
    }
    // One draw is the plain share of the weight, and a side that is full is out.
    let one = rolled(&draws, [0, 2], &[(1.0, 1)]);
    let sum: f64 = draws.iter().filter(|d| d.side == 1).map(|d| d.weight).sum();
    assert!(draws.iter().zip(&one).all(|(d, p)| (p - if d.side == 1 { d.weight / sum } else { 0.0 }).abs() < 1e-5), "{one:?}");
    // More draws than there is to draw gives everything.
    assert!(rolled(&draws[6..9], [3, 3], &[(1.0, 6)]).iter().all(|p| (p - 1.0).abs() < 1e-4));
    assert!(rolled(&[], [3, 3], &mixed).is_empty() && rolled(&draws, [3, 3], &[(1.0, 0)]).iter().all(|p| *p == 0.0));
}

/// The other method of this module, which follows the draws set by set.
#[test]
fn several_draws_match_the_set_by_set_count() {
    let b = robe("Normal", "");
    let pool: Vec<super::super::Candidate> = b.mods.prefixes.iter().chain(&b.mods.suffixes).map(|family| super::super::Candidate { family, tiers: Vec::new() }).collect();
    let weights: Vec<f64> = pool.iter().map(|c| c.family.allowed_weight() as f64).collect();
    let open: Vec<usize> = (0..pool.len()).collect();
    let by_set = super::super::appearances_from(&pool, &weights, &weights, &open, [1, 3], 3);
    let mods = b.candidates(&b.mods, |_, _| 1.0);
    let units = b.units(&mods);
    let draws: Vec<Draw> = mods.iter().zip(&units).map(|(c, &unit)| Draw { side: c.side(), unit, weight: c.weight }).collect();
    let ours = rolled(&draws, [1, 3], &[(1.0, 3)]);
    assert_eq!(ours.len(), by_set.len());
    for (a, (i, b)) in ours.iter().zip(by_set) {
        assert!((a - b).abs() < 1e-4, "{}: {a} against {b}", pool[i].family.template);
    }
}

/// A sure first modifier, then the rest, against going through every first one on its own.
#[test]
fn a_sure_modifier_comes_first() {
    let b = gloves("", "", "");
    let mods = b.candidates(&b.mods, |_, _| 1.0);
    let units = b.units(&mods);
    for tag in ["resistance", "attribute", "life", "attack"] {
        let heads: Vec<usize> = (0..mods.len()).filter(|&i| has(&mods[i].family.tags, tag)).collect();
        let total: f64 = heads.iter().map(|&i| mods[i].weight).sum();
        let mut expected = vec![0.0; mods.len()];
        for &head in &heads {
            let share = mods[head].weight / total;
            expected[head] += share;
            let mut free = [3, 3];
            free[mods[head].side()] -= 1;
            let rest: Vec<usize> = (0..mods.len()).filter(|&i| units[i] != units[head]).collect();
            let draws: Vec<Draw> = rest.iter().map(|&i| Draw { side: mods[i].side(), unit: units[i], weight: mods[i].weight }).collect();
            for (&i, chance) in rest.iter().zip(rolled(&draws, free, &[(8.0 / 12.0, 3), (3.0 / 12.0, 4), (1.0 / 12.0, 5)])) {
                expected[i] += share * chance;
            }
        }
        let first = |f: &ModFamily| has(&f.tags, tag);
        let Some(adds) = b.reforge([3, 3], &b.totals([3, 3]), |_, _| 1.0, Some(&first)) else {
            assert!(heads.is_empty(), "{tag}");
            continue;
        };
        for (c, chance) in mods.iter().zip(expected) {
            let text = &c.tiers[0].0.text;
            let got: f64 = adds.iter().filter(|a| a.affix == c.family.affix && a.text == *text).filter_map(|a| a.chance).sum();
            assert!((got - chance).abs() < 1e-3, "{tag}, {text}: {got} against {chance}");
        }
    }
}

#[test]
fn reforges_add_up_to_the_number_of_modifiers() {
    let chaos = robe("Rare", "+20 to maximum Life").outcome(&Choice::new(Craft::Chaos));
    assert!(chaos.blocked.is_none());
    // 4 at 8, 5 at 3, 6 at 1 of 12.
    assert!((total(&chaos.adds) - 53.0 / 12.0).abs() < 0.01, "{}", total(&chaos.adds));
    let alteration = robe("Magic", "+20 to maximum Life").outcome(&Choice::new(Craft::Alteration));
    assert!((total(&alteration.adds) - 1.5).abs() < 0.01);
    for a in &chaos.adds {
        let tiers: f64 = a.tiers.iter().filter_map(|t| t.chance).sum();
        assert!((tiers - a.chance.unwrap()).abs() < 1e-9 && a.chance.unwrap() > 0.0);
    }
    let jewel = bench_at("Rare", "Jewels", "Cobalt Jewel", 10, "", "8% increased maximum Life", "").outcome(&Choice::new(Craft::Chaos));
    assert!((total(&jewel.adds) - 3.35).abs() < 0.01, "{}", total(&jewel.adds));
    assert!(jewel.notes.iter().any(|n| n.contains("65 to 35")));
}

#[test]
fn single_draws_go_by_weight_and_skip_taken_groups() {
    let b = robe("Rare", &format!("{LIFE}\n{INTELLIGENCE}"));
    assert_eq!((b.slots(Affix::Prefix), b.slots(Affix::Suffix)), ((1, 3), (1, 3)));
    let exalt = b.outcome(&Choice::new(Craft::Exalted));
    assert!((total(&exalt.adds) - 1.0).abs() < 1e-4);
    assert!(!exalt.adds.iter().any(|a| is_life(a) || a.text.ends_with("to Intelligence")));
    let mods = table().for_base("Vaal Regalia", Some(86), &[]).unwrap();
    let other = mods.prefixes.iter().find(|f| f.groups != ["IncreasedLife"]).unwrap();
    let life = mods.prefixes.iter().find(|f| f.mod_type == "IncreasedLife").unwrap().allowed_weight();
    let intelligence = mods.suffixes.iter().find(|f| f.mod_type == "Intelligence").unwrap().allowed_weight();
    let all = mods.total_weight(Affix::Prefix) + mods.total_weight(Affix::Suffix) - life - intelligence;
    let got = exalt.adds.iter().find(|a| a.text == other.tiers[0].text).unwrap().chance.unwrap();
    assert!((got - other.allowed_weight() as f64 / all as f64).abs() < 1e-5);
    assert!(robe("Magic", LIFE).outcome(&Choice::new(Craft::Augmentation)).adds.iter().all(|a| a.affix == Affix::Suffix));
    assert!(robe("Magic", LIFE).blocked(Craft::Exalted).unwrap().contains("Rare"));
    assert!(robe("Magic", &format!("{LIFE}\n{INTELLIGENCE}")).blocked(Craft::Augmentation).unwrap().contains("taken"));
}

#[test]
fn what_cannot_be_changed_stays() {
    let locked = robe("Rare", &format!("{LIFE}\n{{ Master Crafted Suffix Modifier \"of Crafting\" }}\nPrefixes Cannot Be Changed (crafted)\n{INTELLIGENCE}"));
    assert_eq!(locked.locks, [Lock::All, Lock::Open]);
    let scour = locked.outcome(&Choice::new(Craft::Scouring));
    assert_eq!(scour.targets.iter().map(|t| t.index).collect::<Vec<_>>(), [1, 2]);
    let annul = locked.outcome(&Choice::new(Craft::Annulment));
    assert!(annul.targets.iter().all(|t| t.index > 0 && t.chance == 0.5));
    let chaos = locked.outcome(&Choice::new(Craft::Chaos));
    assert!((total(&chaos.adds) - 41.0 / 12.0).abs() < 0.01, "one of the 4 to 6 stays: {}", total(&chaos.adds));
    assert!(!chaos.adds.iter().any(is_life));
    for craft in [Craft::Essence, Craft::Fossil] {
        assert!(locked.blocked(craft).unwrap().contains("cannot be changed"));
    }
    // One of two prefixes, at random.
    let mana = "{ Prefix Modifier \"Beryl\" (Tier: 12) — Mana }\n+16(15-19) to maximum Mana";
    let some = robe("Rare", &format!("{LIFE}\n{mana}\n{{ Master Crafted Suffix Modifier \"of Crafting\" }}\n1 Prefix Modifier cannot be changed (crafted)"));
    assert_eq!(some.locks, [Lock::Some(1), Lock::Open]);
    let chances: Vec<f64> = some.outcome(&Choice::new(Craft::Scouring)).targets.iter().map(|t| t.chance).collect();
    assert_eq!(chances, [0.5, 0.5, 1.0]);
    assert!(some.outcome(&Choice::new(Craft::Chaos)).adds.iter().any(is_life));
    // Fractured modifiers stay too.
    let fractured = robe("Rare", "{ Fractured Prefix Modifier \"Hale\" (Tier: 13) — Life }\n+8(3-9) to maximum Life (fractured)");
    assert!(fractured.blocked(Craft::Annulment).is_some() && fractured.blocked(Craft::Influence).is_some());
    assert!((total(&fractured.outcome(&Choice::new(Craft::Chaos)).adds) - 41.0 / 12.0).abs() < 0.01);
}

#[test]
fn cannot_roll_attack_or_caster() {
    let b = bench_at("Rare", "Wands", "Imbued Wand", 84, "", "{ Master Crafted Suffix Modifier \"of Crafting\" }\nCannot roll Attack Modifiers (crafted)", "");
    let free = bench_at("Rare", "Wands", "Imbued Wand", 84, "", "", "");
    let attack = |b: &Bench| b.outcome(&Choice::new(Craft::Exalted)).adds.iter().any(|a| a.text.contains("Attack Speed"));
    assert!(attack(&free) && !attack(&b));
}

#[test]
fn influence_brings_its_own_modifiers() {
    let b = robe("Rare", LIFE);
    let shaper = b.outcome(&with(Craft::Influence, 0));
    assert!(!shaper.adds.is_empty() && (total(&shaper.adds) - 1.0).abs() < 1e-4);
    let plain = b.outcome(&Choice::new(Craft::Exalted));
    assert!(shaper.adds.iter().all(|a| !plain.adds.contains(a)));
    let shaped = bench_at("Rare", "Body Armours", "Vaal Regalia", 86, "", LIFE, "Shaper Item");
    assert!(shaped.blocked(Craft::Influence).unwrap().contains("already"));
    assert!(shaped.blocked(Craft::Implicit).unwrap().contains("influenced"));
    let guaranteed = shaped.outcome(&with(Craft::Reforge, 15));
    assert!(guaranteed.blocked.is_none() && (total(&guaranteed.adds) - 53.0 / 12.0).abs() < 0.01);
}

#[test]
fn eldritch_currency() {
    let b = gloves("", &format!("{LIFE}\n{INTELLIGENCE}"), "");
    for (grade, text) in [(0, "8% increased Attack Speed"), (2, "10% increased Attack Speed")] {
        let out = b.outcome(&with(Craft::Implicit, grade));
        let (title, list) = &out.implicits[0];
        assert!(title.starts_with("Searing Exarch") && (total(list) - 1.0).abs() < 1e-9);
        assert!(list.iter().any(|a| a.text == text), "{grade}: {:?}", list.iter().map(|a| &a.text).collect::<Vec<_>>());
        assert!(list.iter().all(|a| a.tiers.iter().all(|t| t.tier == 6 - grade as u32)), "{grade}: {:?}", list.iter().map(|a| &a.tiers).collect::<Vec<_>>());
    }
    assert!(b.blocked(Craft::Eldritch).is_some());
    let exarch = "{ Searing Exarch Implicit Modifier (Grand) — Attack, Speed }\n10% increased Attack Speed (implicit)";
    let eater = "{ Eater of Worlds Implicit Modifier (Lesser) — Mana }\n5% increased Mana Reservation Efficiency of Skills (implicit)";
    let b = gloves(&format!("{exarch}\n{eater}"), &format!("{LIFE}\n{INTELLIGENCE}"), "Searing Exarch Item\nEater of Worlds Item");
    assert_eq!(b.dominant(), Ok(Affix::Prefix));
    let chaos = b.outcome(&with(Craft::Eldritch, 0));
    assert!(chaos.adds.iter().all(|a| a.affix == Affix::Prefix));
    assert!((total(&chaos.adds) - 3.0).abs() < 0.01, "4 to 6 less the one suffix, at most three: {}", total(&chaos.adds));
    let exalt = b.outcome(&with(Craft::Eldritch, 1));
    assert!(exalt.adds.iter().all(|a| a.affix == Affix::Prefix) && (total(&exalt.adds) - 1.0).abs() < 1e-4);
    assert_eq!(b.outcome(&with(Craft::Eldritch, 2)).targets, [Target { index: 0, chance: 1.0 }]);
    assert!(b.blocked(Craft::Influence).is_some());
}

#[test]
fn essences_by_tier() {
    let b = robe("Rare", LIFE);
    assert!(b.outcome(&with(Craft::Essence, 0)).blocked.unwrap().contains("Normal"));
    let best = b.outcome(&Choice::new(Craft::Essence));
    let greed = best.essences.iter().find(|e| e.name == "Deafening Essence of Greed").unwrap();
    assert!(greed.text.contains("maximum Life") && greed.affix == Some(Affix::Prefix) && greed.blocked.is_none());
    let corrupted = b.outcome(&with(Craft::Essence, 7));
    assert_eq!(corrupted.essences.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Essence of Horror", "Essence of Insanity"]);
    let low = robe("Normal", "").outcome(&with(Craft::Essence, 0));
    assert!(low.essences.iter().all(|e| e.name.starts_with("Whispering")) && low.notes.iter().any(|n| n.contains("level 35")));
    assert!(bench_at("Rare", "Jewels", "Cobalt Jewel", 80, "", "8% increased maximum Life", "").blocked(Craft::Essence).is_some());
}

#[test]
fn fossils_change_the_weights() {
    let b = robe("Rare", LIFE);
    let mut choice = Choice::new(Craft::Fossil);
    assert!(b.outcome(&choice).adds.is_empty());
    let chance = |out: &Outcome, text: &str| out.adds.iter().find(|a| a.text.ends_with(text)).and_then(|a| a.chance).unwrap_or(0.0);
    let chaos = b.outcome(&Choice::new(Craft::Chaos));
    choice.toggle("Pristine Fossil");
    let pristine = b.outcome(&choice);
    assert!(chance(&pristine, "to maximum Life") > 1.5 * chance(&chaos, "to maximum Life"));
    assert!(chance(&chaos, "increased Energy Shield") > 0.0 && chance(&pristine, "increased Energy Shield") == 0.0);
    choice.toggle("Hollow Fossil");
    let hollow = b.outcome(&choice);
    assert!((chance(&hollow, "Abyssal Socket") - 1.0).abs() < 1e-9 && (total(&hollow.adds) - 53.0 / 12.0).abs() < 0.01);
    let mut faceted = Choice::new(Craft::Fossil);
    faceted.toggle("Faceted Fossil");
    assert!(chance(&b.outcome(&faceted), "Socketed Strength Gems") > 0.0);
    let mut glyphic = Choice::new(Craft::Fossil);
    glyphic.toggle("Glyphic Fossil");
    let glyphic = b.outcome(&glyphic);
    assert_eq!(glyphic.implicits[0].1.len(), 2);
    assert!((total(&glyphic.adds) - 41.0 / 12.0).abs() < 0.01);
    // A resonator holds four.
    let extras = b.extras(Craft::Fossil);
    assert!(!extras.iter().any(|e| e.label == "Tangled"));
    extras.iter().for_each(|e| choice.toggle(&e.name));
    assert!(choice.extras.len() <= 4);
}

#[test]
fn harvest_guarantees_a_type() {
    let b = robe("Rare", LIFE);
    let life = b.outcome(&with(Craft::Reforge, 0));
    assert!((total(&life.adds) - 53.0 / 12.0).abs() < 0.01);
    let tagged = |f: &ModFamily| has(&f.tags, "life");
    let of_life: f64 = {
        let texts: Vec<&str> = b.mods.prefixes.iter().chain(&b.mods.suffixes).filter(|f| tagged(f)).map(|f| f.best_allowed().unwrap().text.as_str()).collect();
        life.adds.iter().filter(|a| texts.contains(&a.text.as_str())).filter_map(|a| a.chance).sum()
    };
    assert!(of_life >= 1.0 - 1e-6, "{of_life}");
    assert!(b.outcome(&with(Craft::Reforge, 15)).blocked.unwrap().contains("Influence"));
    let (more, less) = (b.outcome(&with(Craft::Reforge, 17)), b.outcome(&with(Craft::Reforge, 18)));
    let chance = |o: &Outcome| o.adds.iter().find(|a| is_life(a)).unwrap().chance.unwrap();
    assert!(chance(&more) > 5.0 * chance(&less));
    let drop = bench_at("Rare", "Rings", "Paua Ring", 80, "", LIFE, "").outcome(&with(Craft::Reforge, 16));
    assert!(drop.blocked.is_none() && !drop.adds.is_empty() && drop.notes.iter().any(|n| n.contains("Drop")), "{drop:?}");
    let swap = b.outcome(&with(Craft::Swap, 5));
    assert!((total(&swap.adds) - 1.0).abs() < 1e-4 && swap.targets.len() == 1);
}

#[test]
fn bench_crafts_know_their_place() {
    let plain = robe("Rare", LIFE).outcome(&Choice::new(Craft::Bench));
    let find = |o: &Outcome, text: &str| o.essences.iter().find(|e| e.name.ends_with(text) && !e.name.contains(", ")).cloned().unwrap();
    assert_eq!(find(&plain, "to maximum Life").blocked.as_deref(), Some("the item has one of its kind"));
    assert_eq!(find(&plain, "up to 3 Crafted Modifiers").cost, [("Divine Orb".to_owned(), 2)]);
    assert!(plain.essences.iter().position(|e| e.blocked.is_some()) >= plain.essences.iter().rposition(|e| e.blocked.is_none()));
    let crafted = "{ Master Crafted Prefix Modifier \"Upgraded\" (Rank: 3) — Mana }\n+50(45-54) to maximum Mana (crafted)";
    let one = robe("Rare", &format!("{LIFE}\n{crafted}"));
    assert!(one.traits[1].crafted && one.current[1].groups == ["IncreasedMana"], "{:?}", one.current);
    let out = one.outcome(&Choice::new(Craft::Bench));
    assert!(out.notes.iter().any(|n| n.contains("takes the place")) && find(&out, "to maximum Mana").blocked.is_none());
    let multi = robe("Rare", &format!("{crafted}\n{{ Master Crafted Suffix Modifier \"of Crafting\" }}\nCan have up to 3 Crafted Modifiers (crafted)"));
    assert!(find(&multi.outcome(&Choice::new(Craft::Bench)), "to maximum Mana").blocked.is_some());
}

#[test]
fn veils_and_unveiling() {
    let b = gloves("", LIFE, "");
    let orb = b.outcome(&with(Craft::Veiled, 0));
    assert_eq!(orb.targets.len(), 1);
    assert_eq!(orb.implicits.len(), 2);
    let chaos = b.outcome(&with(Craft::Veiled, 1));
    assert!((total(&chaos.adds) - 41.0 / 12.0).abs() < 0.01);
    assert!(b.outcome(&with(Craft::Veiled, 2)).blocked.unwrap().contains("no veiled"));
    let veiled = gloves("", &format!("{LIFE}\n{{ Suffix Modifier \"of the Veil\" }}\nVeiled Suffix"), "");
    assert_eq!(veiled.slots(Affix::Suffix), (1, 3));
    let out = veiled.outcome(&with(Craft::Veiled, 2));
    assert_eq!(out.implicits.len(), 1);
    assert!((total(&out.implicits[0].1) - 3.0).abs() < 0.01 && out.implicits[0].1.iter().all(|a| a.affix == Affix::Suffix));
}

#[test]
fn vaal_fracture_and_the_rest() {
    let b = robe("Rare", &format!("{LIFE}\n{INTELLIGENCE}"));
    let vaal = b.outcome(&Choice::new(Craft::Vaal));
    assert_eq!(vaal.results.iter().filter_map(|r| r.1).sum::<f64>(), 1.0);
    assert!((total(&vaal.implicits[0].1) - 1.0).abs() < 1e-9 && vaal.implicits[0].0 == "Corrupted implicits");
    assert!(b.blocked(Craft::Fracturing).unwrap().contains("four"));
    assert!(b.blocked(Craft::Dominance).unwrap().contains("two influenced"));
    let wolf = b.outcome(&with(Craft::Beast, 0));
    assert!(wolf.adds.iter().all(|a| a.affix == Affix::Prefix) && wolf.targets == [Target { index: 1, chance: 1.0 }]);
    let flask = bench_at("Magic", "Life Flasks", "Divine Life Flask", 80, "", "", "");
    assert!(flask.blocked(Craft::Regal).unwrap().contains("never") || flask.blocked(Craft::Regal).unwrap().contains("cannot be Rare"));
    assert!(flask.outcome(&Choice::new(Craft::Vaal)).implicits.is_empty() && flask.outcome(&Choice::new(Craft::Alteration)).blocked.is_none());
    assert!(bench_at("Rare", "Body Armours", "Vaal Regalia", 86, "", LIFE, "Corrupted").blocked(Craft::Chaos).unwrap().contains("Corrupted"));
}

/// The note on the odds agrees with the odds listed beside it.
#[test]
fn vaal_calls_only_four_outcomes_equally_likely() {
    let likely = |base: &str| {
        let mut jewel = bench_at("Rare", "Jewels", "Cobalt Jewel", 80, "", "+10 to Strength", "");
        jewel.mods.base = base.to_owned();
        let vaal = jewel.outcome(&Choice::new(Craft::Vaal));
        assert!(!vaal.implicits.is_empty(), "{base}");
        (vaal.results.len(), vaal.notes.iter().any(|n| n.contains("equally likely")))
    };
    assert_eq!(likely("Cobalt Jewel"), (4, true));
    assert_eq!(likely("Prismatic Jewel"), (3, false));
}

#[test]
fn hybrid_lines_and_kept_ways() {
    assert_eq!(subsets(&[1, 2, 3], 2), [vec![1, 2], vec![1, 3], vec![2, 3]]);
    assert_eq!(subsets(&[1], 2), [vec![1]]);
    assert_eq!((lock("Prefixes Cannot Be Changed", "prefix"), lock("2 Suffix Modifiers cannot be changed", "suffix"), lock("Implicit Modifiers Cannot Be Changed", "prefix")), (Some(Lock::All), Some(Lock::Some(2)), None));
    // Two lines of one modifier, in a copy without details.
    let b = robe("Rare", "30% increased Energy Shield\n12% increased Stun and Block Recovery");
    assert_eq!(b.current.len(), 1, "{:?}", b.current);
}

/// One two-line crafted modifier copied without details is one modifier, not two.
#[test]
fn plain_copy_reads_a_two_line_crafted_modifier_as_one() {
    let b = robe("Rare", "12% increased Armour (crafted)\n+8 to maximum Life (crafted)\n+20 to maximum Life");
    assert_eq!(b.current.len(), 2, "{:?}", b.current.iter().map(|c| &c.text).collect::<Vec<_>>());
    assert_eq!(b.slots(Affix::Prefix), (2, 3));
    assert!(b.current[0].text.contains('\n') && !b.current[0].groups.is_empty(), "{:?}", b.current[0]);
    // Two ordinary ones that only look like the lines of an unveiled one are still two.
    for text in ["+20 to maximum Life\n+20 to maximum Mana", "20% increased Energy Shield\n+20 to maximum Life"] {
        let b = robe("Rare", text);
        assert_eq!((b.current.len(), b.slots(Affix::Prefix)), (2, (2, 3)), "{:?}", b.current);
    }
    let wand = bench_at("Rare", "Wands", "Imbued Wand", 84, "", "130% increased Physical Damage\n22% chance to Impale Enemies on Hit with Attacks", "");
    assert_eq!(wand.current.len(), 1, "{:?}", wand.current.iter().map(|c| &c.text).collect::<Vec<_>>());
    assert_eq!((wand.current[0].affix, wand.current[0].groups.as_slice()), (Some(Affix::Prefix), &["LocalPhysicalDamagePercent".to_owned()][..]));
}

#[test]
fn nothing_panics_on_the_bases_at_hand() {
    for base in table().bases() {
        for level in [1, 50, 86] {
            for rarity in ["Normal", "Magic", "Rare"] {
                let text = format!("Item Class: X\nRarity: {rarity}\n{}{}\n--------\nItem Level: {level}\n", if rarity == "Rare" { "Doom Loop\n" } else { "" }, base.name);
                let item = crate::parse_item(&text, Game::Poe1, &DATA).unwrap();
                let Some(b) = Bench::new(table(), table().for_base(&base.name, Some(level), &[]).unwrap(), &item) else { continue };
                for craft in Craft::ALL {
                    for grade in 0..craft.grades().len() {
                        let out = b.outcome(&with(craft, grade));
                        assert!(out.adds.iter().all(|a| a.chance.is_some_and(|c| (0.0..=1.0 + 1e-9).contains(&c))));
                    }
                }
            }
            if base.domain == "area" {
                break;
            }
        }
    }
}

#[test]
fn scouring_says_what_the_item_becomes() {
    let note = |b: Bench| b.outcome(&Choice::new(Craft::Scouring)).notes[0].clone();
    let fixed = |text: &str| text.replacen("{ ", "{ Fractured ", 1) + " (fractured)";
    assert!(note(robe("Rare", &format!("{LIFE}\n{INTELLIGENCE}"))).contains("Normal"));
    assert!(note(robe("Rare", &format!("{}\n{INTELLIGENCE}", fixed(LIFE)))).contains("is Magic"));
    let mana = "{ Prefix Modifier \"Beryl\" (Tier: 12) — Mana }\n+16(15-19) to maximum Mana";
    assert!(note(robe("Rare", &format!("{}\n{mana}\n{}", fixed(LIFE), fixed(INTELLIGENCE)))).contains("item's rarity"));
    let lock = "{ Master Crafted Suffix Modifier \"of Crafting\" }\nPrefixes Cannot Be Changed (crafted)";
    assert!(note(robe("Rare", &format!("{LIFE}\n{lock}"))).contains("is Magic"));
    assert!(note(robe("Rare", &format!("{LIFE}\n{mana}\n{lock}"))).contains("item's rarity"));
}

#[test]
fn a_veil_heeds_what_stays_on_the_item() {
    const DEXTERITY: &str = "{ Suffix Modifier \"of the Mongoose\" (Tier: 9) — Attribute }\n+10(8-12) to Dexterity";
    let dexterity = |b: &Bench, grade: usize| -> f64 {
        let out = b.outcome(&with(Craft::Veiled, grade));
        let (_, list) = out.implicits.iter().find(|(title, _)| title == "Unveiling a suffix").unwrap();
        assert!((total(list) - 3.0).abs() < 0.01, "three are offered whatever stays: {}", total(list));
        list.iter().filter(|a| a.text.contains("Dexterity")).filter_map(|a| a.chance).sum()
    };
    let loose = gloves("", &format!("{LIFE}\n{DEXTERITY}"), "");
    let fixed = gloves("", &format!("{LIFE}\n{} (fractured)", DEXTERITY.replacen("{ ", "{ Fractured ", 1)), "");
    for grade in [0, 1] {
        assert_eq!(dexterity(&fixed, grade), 0.0, "grade {grade}");
    }
    // With nothing of its kind there.
    let veiled = gloves("", &format!("{LIFE}\n{{ Suffix Modifier \"of the Veil\" }}\nVeiled Suffix"), "");
    let free: f64 = veiled.outcome(&with(Craft::Veiled, 2)).implicits[0].1.iter().filter(|a| a.text.contains("Dexterity")).filter_map(|a| a.chance).sum();
    // The Veiled Exalted Orb takes the Dexterity off half the time. The Veiled Chaos Orb always
    // does, but then another of the new modifiers can be Dexterity.
    let (half, always) = (dexterity(&loose, 0), dexterity(&loose, 1));
    assert!((half - free / 2.0).abs() < 1e-9 && always > half && always < free, "{half}, {always} of {free}");
}

/// Three are offered, no two of which share a group. One that shares a group with each of two
/// others does not keep those two apart. Counted by hand: with equal weights the first of four is
/// any of them, and so on.
#[test]
fn what_is_offered_goes_by_pairs() {
    // One group, that and another, the other, and something else.
    let clashes = [[true, true, false, false], [true, true, true, false], [false, true, true, false], [false, false, false, true]].map(|row| row.to_vec());
    let chances = |weights: [f64; 4], open: [bool; 4], draws: u32| {
        let mut out = vec![0.0; 4];
        offered(&weights, &clashes, &open, 1.0, draws, &mut out);
        out
    };
    let close = |a: &[f64], b: [f64; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-12);
    let all = chances([1.0; 4], [true; 4], 3);
    assert!(close(&all, [2.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]), "{all:?}");
    let one = chances([1.0, 2.0, 3.0, 4.0], [true; 4], 1);
    assert!(close(&one, [0.1, 0.2, 0.3, 0.4]), "{one:?}");
    // What is ruled out from the start neither comes nor counts.
    let without = chances([1.0; 4], [true, false, true, true], 3);
    assert!(close(&without, [1.0, 0.0, 1.0, 1.0]), "{without:?}");
    assert!(close(&chances([1.0; 4], [false; 4], 3), [0.0; 4]));
}

/// How often the new modifiers of a reforge take a group, against the method the chances of the
/// modifiers themselves come from.
#[test]
fn a_reforge_takes_groups_as_often_as_it_rolls_them() {
    let b = gloves("", "", "");
    let mods = b.candidates(&b.mods, |_, _| 1.0);
    let units = b.units(&mods);
    let hidden = b.hidden();
    let veils = b.candidates_with(&hidden, [false, false], |_, t| b.plain_veil(t));
    let matters: HashSet<&str> = veils.iter().flat_map(|c| c.family.groups.iter().map(String::as_str)).filter(|g| mods.iter().any(|m| has(&m.family.groups, g))).collect();
    assert!(matters.len() >= 5, "{matters:?}");
    let totals = totals(6);
    // One place is the veiled modifier's.
    for free in [[2, 3], [3, 2]] {
        let start = Start { probability: 1.0, free, groups: Vec::new(), count: 1 };
        let counts: Vec<(f64, u32)> = totals.iter().map(|(p, n)| (*p, n - 1)).collect();
        let draws: Vec<Draw> = mods.iter().zip(&units).map(|(c, &unit)| Draw { side: c.side(), unit, weight: c.weight }).collect();
        let exact = rolled(&draws, free, &counts);
        let cases = groups_rolled(&mods, &start, &totals, &matters);
        assert!((cases.iter().map(|c| c.0).sum::<f64>() - 1.0).abs() < 1e-9);
        for g in &matters {
            let a: f64 = cases.iter().filter(|(_, groups)| has(groups, g)).map(|c| c.0).sum();
            let b: f64 = mods.iter().zip(&exact).filter(|(m, _)| has(&m.family.groups, g)).map(|(_, p)| p).sum();
            assert!((a - b).abs() < 0.005, "{g} with {free:?}: {a} against {b}");
        }
    }
    // What stays on the item is taken in every case, and not drawn again.
    let start = Start { probability: 1.0, free: [2, 3], groups: vec!["Dexterity".into()], count: 2 };
    let cases = groups_rolled(&mods, &start, &totals, &matters);
    assert!(cases.iter().all(|(_, groups)| groups.iter().filter(|g| *g == "Dexterity").count() == 1));
}

/// Maps since 3.30: a base for each tier, and Nightmare Maps that take little and always have six.
fn map_bench(base: &str, mods: &str, after: &str) -> Bench<'static> {
    static MAPS: std::sync::LazyLock<ModTable> = std::sync::LazyLock::new(|| {
        let entry = |id: &str, name: &str, tags: &str| format!(r#""{id}":{{"domain":"area","item_class":"MapKey","name":"{name}","release_state":"released","tags":[{tags}],"implicits":[]}}"#);
        let bases = [
            entry("MapKeyTier16", "Map (Tier 16)", r#""high_level_map","not_for_sale","top_tier_map","map","default""#),
            entry("MapKeyNightmareBoss", "Nightmare Map", r#""high_level_map","not_for_sale","top_tier_map","uber_tier_map","cannot_be_twinned","map_force_6_mods","map","default""#),
        ];
        ModTable::from_repoe(Game::Poe1, &format!("{{{}}}", bases.join(",")), &read("reference/poe1_mods.json"), &[&read("reference/poe1_stat_translations.json")]).unwrap()
    });
    let item = crate::parse_item(&format!("Item Class: Maps\nRarity: Rare\nTerror Grind\n{base}\n--------\nItem Level: 83\n--------\n{mods}\n{after}"), Game::Poe1, &DATA).unwrap();
    let mods = MAPS.for_base(base, Some(83), &[]).unwrap();
    assert_eq!(mods.item_class, "MapKey");
    Bench::new(&MAPS, mods, &item).expect("maps are crafted")
}

#[test]
fn todays_maps_are_crafted() {
    let b = map_bench("Map (Tier 16)", "93% more Monster Life", "");
    assert_eq!((b.slots(Affix::Prefix).1, b.slots(Affix::Suffix).1), (3, 3));
    let chaos = b.outcome(&Choice::new(Craft::Chaos));
    assert!(chaos.blocked.is_none() && (total(&chaos.adds) - 53.0 / 12.0).abs() < 0.01, "{}", total(&chaos.adds));
    assert!(b.blocked(Craft::Scouring).is_none());
    let vaal = b.outcome(&Choice::new(Craft::Vaal));
    assert_eq!(vaal.results.iter().filter_map(|r| r.1).sum::<f64>(), 1.0);
    assert!(vaal.results.iter().any(|r| r.0.contains("a tier higher")));
}

/// A Nightmare Map copied from the game says what it takes.
#[test]
fn a_nightmare_map_takes_little_and_keeps_six() {
    let text = read("items/poe1/map_terror_grind.txt");
    let says = text.lines().find(|l| l.starts_with("Modifiable only with")).unwrap();
    let b = map_bench("Nightmare Map", "93% more Monster Life", &format!("--------\n{says}"));
    let usable: Vec<Craft> = Craft::ALL.into_iter().filter(|c| b.blocked(*c).is_none()).collect();
    assert_eq!(usable, [Craft::Chaos, Craft::Vaal]);
    assert_eq!(b.blocked(Craft::Alteration).unwrap(), "This item takes only Chaos Orbs, Vaal Orbs, Delirium Orbs and Chisels.");
    let chaos = b.outcome(&Choice::new(Craft::Chaos));
    assert!((total(&chaos.adds) - 6.0).abs() < 0.01, "{}", total(&chaos.adds));
    assert!(chaos.notes.iter().any(|n| n.starts_with("Six modifiers.")), "{:?}", chaos.notes);
}

#[test]
fn a_beast_goes_by_its_own_level() {
    let at = |level: u32| bench_at("Rare", "Body Armours", "Vaal Regalia", level, "", &format!("{LIFE}\n{INTELLIGENCE}"), "").outcome(&with(Craft::Beast, 1));
    let (low, high) = (at(20), at(86));
    assert_eq!(low.adds, high.adds);
    let highest = high.adds.iter().flat_map(|a| &a.tiers).map(|t| t.level).max().unwrap();
    assert!(highest > 70 && low.notes.iter().any(|n| n.contains(&format!("level {highest} or more"))));
}

#[test]
fn made_up_text_costs_no_work() {
    assert_eq!((lock("20 Prefix Modifiers cannot be changed", "prefix"), lock("0 Prefix Modifiers cannot be changed", "prefix")), (None, None));
    let data = &*DATA;
    let text = |n: usize| format!("Item Class: Body Armours\nRarity: Rare\nDoom Loop\nVaal Regalia\n--------\nItem Level: 86\n--------\n{}", [LIFE].repeat(n).join("\n"));
    let craftable = |n: usize| Bench::new(table(), table().for_base("Vaal Regalia", Some(86), &[]).unwrap(), &crate::parse_item(&text(n), Game::Poe1, data).unwrap()).is_some();
    assert!(craftable(6) && !craftable(40));
    let wide = robe("Rare", "+2147483647 Prefix Modifiers allowed\n+2147483647 Prefix Modifiers allowed");
    assert!(wide.rare_limits[0] < 10);
    // Partial locks ask for every choice of what they protect, so the limit is lower with them.
    let locked = |n: usize| text(n) + "\n{ Master Crafted Suffix Modifier \"of Crafting\" }\n2 Prefix Modifiers cannot be changed (crafted)";
    let locked = |n: usize| Bench::new(table(), table().for_base("Vaal Regalia", Some(86), &[]).unwrap(), &crate::parse_item(&locked(n), Game::Poe1, data).unwrap()).is_some();
    assert!(craftable(8) && locked(5) && !locked(12));
}

#[test]
fn implicit_cannot_roll_is_not_a_metamod() {
    let b = bench_at("Rare", "Wands", "Imbued Wand", 84, "Cannot roll Caster Modifiers (implicit)", "+20 to maximum Mana", "");
    assert!(b.blocked(Craft::Essence).is_none());
    assert!(b.blocked(Craft::Fossil).is_none());
    let has_spell = |out: &Outcome| out.adds.iter().any(|a| a.text.contains("increased Spell Damage"));
    assert!(!has_spell(&b.outcome(&Choice::new(Craft::Chaos))));
    let mut ch = Choice::new(Craft::Fossil);
    ch.toggle("Aetheric Fossil");
    assert!(!has_spell(&b.outcome(&ch)));
}

#[test]
fn crafted_cannot_roll_only_survives_reforge_when_locked_and_never_bars_unveiling() {
    const NO_ATK: &str = "{ Master Crafted Suffix Modifier \"of Spellcraft\" }\nCannot roll Attack Modifiers (crafted)";
    const LOCK_SUF: &str = "{ Master Crafted Prefix Modifier \"Suffixed\" }\nSuffixes Cannot Be Changed (crafted)";
    let open = bench_at("Rare", "Wands", "Imbued Wand", 84, "", NO_ATK, "");
    let locked = bench_at("Rare", "Wands", "Imbued Wand", 84, "", &format!("{LOCK_SUF}\n{NO_ATK}"), "");
    let has_atk = |out: &Outcome| out.adds.iter().any(|a| a.text.contains("Attack Speed"));
    assert!(!has_atk(&open.outcome(&Choice::new(Craft::Exalted))), "Exalt respects it");
    assert!(has_atk(&open.outcome(&Choice::new(Craft::Chaos))), "Chaos wipes the suffix first");
    assert!(has_atk(&open.outcome(&with(Craft::Reforge, 17))), "Reforge more likely wipes it too");
    assert!(!has_atk(&locked.outcome(&Choice::new(Craft::Chaos))), "kept when suffixes cannot be changed");
    // Veiled orbs and unveiling ignore Cannot roll Attack/Caster Modifiers.
    let g = gloves("", NO_ATK, "");
    let veiled = g.outcome(&with(Craft::Veiled, 0));
    assert!(veiled.implicits.iter().flat_map(|(_, l)| l).any(|a| a.text.contains("Attack") || a.text.contains("Melee")));
}

#[test]
fn harvest_costs_state_rancour_sacred_and_colours() {
    let shaped = bench_at("Rare", "Body Armours", "Vaal Regalia", 86, "", LIFE, "Shaper Item");
    assert!(shaped.outcome(&with(Craft::Reforge, 15)).notes.iter().any(|n| n.contains("Sacred Crystallised Lifeforce")));
    let ring = bench_at("Rare", "Rings", "Paua Ring", 80, "", LIFE, "");
    assert!(ring.outcome(&with(Craft::Reforge, 13)).notes.iter().any(|n| n.contains("2 Crystallised Rancour")));
    let b = robe("Rare", LIFE);
    assert!(b.outcome(&with(Craft::Swap, 0)).notes.iter().any(|n| n.contains("17500 Wild Crystallised Lifeforce")));
    let wand = bench_at("Rare", "Wands", "Imbued Wand", 84, "", "+20 to maximum Mana", "");
    assert!(wand.outcome(&with(Craft::Swap, 9)).notes.iter().any(|n| n.contains("20000 Vivid Crystallised Lifeforce")));
    assert!(wand.outcome(&with(Craft::Swap, 10)).notes.iter().any(|n| n.contains("20000 Primal Crystallised Lifeforce")));
}

#[test]
fn aetheric_fossil_applies_both_more_and_less_to_dual_tag_mods() {
    let jewel = bench_at("Rare", "Jewels", "Cobalt Jewel", 80, "", "+10 to Strength", "");
    let mut aeth = Choice::new(Craft::Fossil);
    aeth.toggle("Aetheric Fossil");
    let out = jewel.outcome(&aeth);
    let acs = out.adds.iter().find(|a| a.text.contains("Attack and Cast Speed")).unwrap().chance.unwrap();
    let cast = out.adds.iter().find(|a| a.text.ends_with("increased Cast Speed")).unwrap().chance.unwrap();
    // Attack+Cast Speed (weight 350 * 10 * 0.15 = 525) is far rarer than pure Cast Speed (500 * 10 = 5000).
    assert!(acs < cast * 0.25, "acs={acs} cast={cast}");
    assert!(out.notes.iter().any(|n| n.contains("not published") && n.contains("disfavours")));
}

#[test]
fn bench_picks_stronger_tier_and_refuses_multiple_crafted_mods() {
    let two = robe(
        "Rare",
        "{ Master Crafted Prefix Modifier \"Upgraded\" }\n+50 to maximum Mana (crafted)\n{ Master Crafted Suffix Modifier \"of the Fox\" }\n+20 to Dexterity (crafted)",
    );
    let out = two.outcome(&Choice::new(Craft::Bench));
    assert!(!out.notes.iter().any(|n| n.contains("takes the place")));
    assert!(out.essences.iter().all(|e| e.blocked.is_some()));
    let one = |kind: &str| robe("Rare", &format!("{{ {kind} Suffix Modifier \"of the Fox\" }}\n+20 to Dexterity (crafted)"));
    assert!(one("Master Crafted").outcome(&Choice::new(Craft::Bench)).essences.iter().any(|e| e.blocked.is_none()));

    // A stronger bench tier with a lower required_level still wins (such as Attack & Cast Speed on Amulets).
    let bench = r#"[
        {"actions":{"add_explicit_mod":"CraftAcs1"},"cost":{"Metadata/Items/Currency/CurrencyRerollMagic":8},"item_classes":["Ring"]},
        {"actions":{"add_explicit_mod":"CraftAcs3"},"cost":{"Metadata/Items/Currency/CurrencyUpgradeToRare":4},"item_classes":["Ring"]}
    ]"#;
    let mods = r#"{
        "CraftAcs1":{"domain":"crafted","generation_type":"suffix","groups":["AttackCastSpeed"],"name":"of Craft","required_level":60,"type":"AttackAndCastSpeed","text":"3% increased Attack and Cast Speed","implicit_tags":[],"spawn_weights":[],"stats":[{"id":"s","min":3,"max":3}]},
        "CraftAcs3":{"domain":"crafted","generation_type":"suffix","groups":["AttackCastSpeed"],"name":"of Craft","required_level":50,"type":"AttackAndCastSpeed","text":"(5-6)% increased Attack and Cast Speed","implicit_tags":[],"spawn_weights":[],"stats":[{"id":"s","min":5,"max":6}]}
    }"#;
    let t = ModTable::from_repoe_with(Game::Poe1, &read("reference/poe1_base_items.json"), Some([bench, "{}", "{}"]), mods, &[]).unwrap();
    let item = crate::parse_item("Item Class: Rings\nRarity: Rare\nDoom Loop\nPaua Ring\n--------\nItem Level: 80\n", Game::Poe1, &DATA).unwrap();
    let b = Bench::new(&t, t.for_base("Paua Ring", Some(80), &[]).unwrap(), &item).unwrap();
    let out = b.outcome(&Choice::new(Craft::Bench));
    assert_eq!(out.essences.len(), 1);
    assert_eq!(out.essences[0].name, "(5-6)% increased Attack and Cast Speed");
}

#[test]
fn dominance_requires_two_unlocked_influenced_modifiers_in_the_same_outcome() {
    const SHAPER_A: &str = "{ Prefix Modifier \"Elevated\" }\n+1 to Level of Socketed Active Skill Gems";
    const SHAPER_B: &str = "{ Prefix Modifier \"Elevated\" }\n+1 to Level of Socketed Support Gems";
    const LOCK_ONE: &str = "{ Master Crafted Suffix Modifier \"of Prefixes\" }\n1 Prefix Modifier cannot be changed (crafted)";
    let two = bench_at("Rare", "Body Armours", "Vaal Regalia", 86, "", &format!("{SHAPER_A}\n{SHAPER_B}\n{LOCK_ONE}"), "Shaper Item");
    assert!(two.outcome(&Choice::new(Craft::Dominance)).blocked.is_some());
    // With a third, ordinary prefix, Dominance works only when that prefix is the locked one.
    let three = bench_at("Rare", "Body Armours", "Vaal Regalia", 86, "", &format!("{SHAPER_A}\n{SHAPER_B}\n{LIFE}\n{LOCK_ONE}"), "Shaper Item");
    let dom = three.outcome(&Choice::new(Craft::Dominance));
    assert!(dom.blocked.is_none() && dom.targets == [Target { index: 0, chance: 0.5 }, Target { index: 1, chance: 0.5 }]);
    assert!(dom.notes.iter().any(|n| n.contains("only be used if")));
}

#[test]
fn glyphic_fossil_lists_only_corrupted_essence_mods_that_fit() {
    let ring = bench_at(
        "Rare",
        "Rings",
        "Paua Ring",
        86,
        "",
        "{ Fractured Suffix Modifier \"of the Brute\" }\n+10 to Strength (fractured)\n{ Fractured Suffix Modifier \"of the Fox\" }\n+10 to Dexterity (fractured)\n{ Fractured Suffix Modifier \"of the Pupil\" }\n+10 to Intelligence (fractured)",
        "",
    );
    let mut ch = Choice::new(Craft::Fossil);
    ch.toggle("Glyphic Fossil");
    let out = ring.outcome(&ch);
    assert!(out.blocked.is_none() && !out.implicits.is_empty());
    assert!(out.implicits[0].1.iter().all(|a| a.affix == Affix::Prefix), "{:?}", out.implicits);
}

#[test]
fn veiled_chaos_allows_an_unprotected_veiled_modifier() {
    let open = gloves("", &format!("{LIFE}\n{{ Suffix Modifier \"of the Veil\" }}\nVeiled Suffix"), "");
    assert!(open.outcome(&with(Craft::Veiled, 0)).blocked.is_some(), "Veiled Exalted still blocks");
    assert!(open.outcome(&with(Craft::Veiled, 1)).blocked.is_none(), "Veiled Chaos rerolls an unprotected veil");
    let locked = gloves("", "{ Master Crafted Prefix Modifier \"Suffixed\" }\nSuffixes Cannot Be Changed (crafted)\n{ Suffix Modifier \"of the Veil\" }\nVeiled Suffix", "");
    assert!(locked.outcome(&with(Craft::Veiled, 1)).blocked.is_some(), "protected veil still blocks");
}

#[test]
fn scouring_blocks_when_locks_protect_every_modifier() {
    let both = robe(
        "Rare",
        "{ Master Crafted Prefix Modifier \"Suffixed\" }\nSuffixes Cannot Be Changed (crafted)\n{ Master Crafted Suffix Modifier \"of Prefixes\" }\nPrefixes Cannot Be Changed (crafted)\n{ Master Crafted Suffix Modifier \"of Crafting\" }\nCan have up to 3 Crafted Modifiers (crafted)",
    );
    assert!(both.outcome(&Choice::new(Craft::Scouring)).blocked.is_some());
}

#[test]
fn reforge_like_and_veiled_chaos_keep_added_tags_of_fractured_modifiers() {
    let mods = r#"{
        "ModA":{"domain":"item","generation_type":"prefix","groups":["GA"],"name":"Alpha","required_level":1,"type":"TA","text":"+10 to Alpha","implicit_tags":[],"adds_tags":["blocks_b"],"spawn_weights":[{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]},
        "ModB":{"domain":"item","generation_type":"prefix","groups":["GB"],"name":"Beta","required_level":1,"type":"TB","text":"+10 to Beta","implicit_tags":[],"adds_tags":[],"spawn_weights":[{"tag":"blocks_b","weight":0},{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]},
        "ModC":{"domain":"item","generation_type":"suffix","groups":["GC"],"name":"of Gamma","required_level":1,"type":"TC","text":"+10 to Gamma","implicit_tags":[],"adds_tags":[],"spawn_weights":[{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]}
    }"#;
    let t = ModTable::from_repoe(Game::Poe1, &read("reference/poe1_base_items.json"), mods, &[]).unwrap();
    let item = crate::parse_item("Item Class: Rings\nRarity: Rare\nDoom Loop\nPaua Ring\n--------\nItem Level: 80\n--------\n{ Fractured Prefix Modifier \"Alpha\" }\n+10 to Alpha (fractured)\n", Game::Poe1, &DATA).unwrap();
    let b = Bench::new(&t, t.for_base("Paua Ring", Some(80), &[]).unwrap(), &item).unwrap();
    assert!(!b.outcome(&with(Craft::Reforge, 17)).adds.iter().any(|a| a.text.contains("Beta")));
    assert!(!b.outcome(&with(Craft::Veiled, 1)).adds.iter().any(|a| a.text.contains("Beta")));
}
