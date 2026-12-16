//! The Inspect tab's "Craft with" for Path of Exile 1. The rules and odds are
//! `sextant_core::craft::poe1`'s; here they get prices, icons and words.

use sextant_core::craft::poe1::{Bench, Choice, Craft};
use sextant_core::item::Affix;
use sextant_core::modref::ModTable;
use sextant_core::{Game, GameData, ParsedItem};
use sextant_net::ninja::PriceIndex;

use super::craft::{CraftOp, Shop, implicit_sides, percent, results, side_view};
use super::reference::item_base_mods;
use crate::ui::model::*;

/// What is picked, and the list the fossil chips stand for (it depends on the item).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Picked {
    pub choice: Option<Choice>,
    extras: Vec<String>,
}

/// What stands for a craft that is no currency of its own.
fn picture(craft: Craft) -> &'static str {
    match craft {
        Craft::Bench => "Orb of Scouring",
        Craft::Essence => "Deafening Essence of Greed",
        Craft::Fossil => "Pristine Fossil",
        Craft::Reforge => "Wild Crystallised Lifeforce",
        Craft::Swap => "Sacred Crystallised Lifeforce",
        Craft::Implicit => "Grand Eldritch Ember",
        // Beasts have no picture on the trade site.
        Craft::Beast => "Bestiary Thread",
        _ => "",
    }
}

/// The crafting view of an item, and the icons it shows. Empty for what cannot be crafted.
pub(super) fn craft_view(table: &ModTable, item: &ParsedItem, picked: &mut Picked, data: Option<&GameData>, prices: Option<&PriceIndex>) -> (CraftView, Vec<(String, String)>) {
    let Some((mods, cluster)) = item_base_mods(table, item) else { return Default::default() };
    let odd_cluster = item.base_type.ends_with("Cluster Jewel") && cluster.is_none();
    let Some(bench) = Bench::new(table, mods, item) else { return Default::default() };
    // A fossil that does not work on this item would hold its place in the resonator unseen.
    if let Some(c) = &mut picked.choice {
        let usable: Vec<String> = bench.extras(c.craft).into_iter().map(|e| e.name).collect();
        c.extras.retain(|name| usable.contains(name));
        picked.extras = usable;
    } else {
        picked.extras.clear();
    }
    let mut shop = Shop { game: Game::Poe1, data, prices, wanted: Vec::new() };
    let orbs = Craft::ALL
        .into_iter()
        .map(|craft| {
            let icon = match picture(craft) {
                "" => craft.grades().first().map(|g| shop.icon(&g.name)).unwrap_or_default(),
                name => shop.icon(name),
            };
            CraftOrb { label: craft.label().into(), icon, on: picked.choice.as_ref().is_some_and(|c| c.craft == craft), blocked: bench.blocked(craft).unwrap_or_default() }
        })
        .collect();
    let chosen = picked.choice.clone().map(|c| {
        let mut view = chosen_view(&bench, &c, &mut shop);
        if odd_cluster && !view.sides.is_empty() {
            view.notes.push("This cluster jewel's enchantment was not recognised, so its notables are missing and the chances are too high.".into());
        }
        view
    });
    (CraftView { orbs, chosen }, shop.wanted)
}

fn chosen_view(bench: &Bench, choice: &Choice, shop: &mut Shop) -> CraftChosen {
    let out = bench.outcome(choice);
    let grades = choice.craft.grades();
    let at = choice.grade.min(grades.len().saturating_sub(1));
    let name = grades[at].name.clone();
    // What is on the item now says nothing about a reforge or a rarity upgrade.
    let reforged = matches!(choice.craft, Craft::Transmutation | Craft::Alteration | Craft::Regal | Craft::Alchemy | Craft::Chaos | Craft::Fossil | Craft::Reforge | Craft::Veiled)
        || (choice.craft == Craft::Eldritch && at == 0);
    let slot = |affix: Affix| {
        let side = if affix == Affix::Prefix { "Prefixes" } else { "Suffixes" };
        let (used, limit) = bench.slots(affix);
        if reforged { side.to_owned() } else { format!("{side} {used}/{limit}") }
    };
    let mut notes = out.notes.clone();
    if out.adds.iter().chain(out.implicits.iter().flat_map(|(_, l)| l)).any(|a| a.chance.is_some()) {
        notes.push("Chances are worked out from the game's own spawn weights, as RePoE exports them.".into());
    }
    let cost = |cost: &[(String, u32)]| cost.iter().map(|(name, n)| format!("{n} {name}")).collect::<Vec<_>>().join(" + ");
    CraftChosen {
        price: shop.price(&name),
        blocked: out.blocked.clone().unwrap_or_default(),
        grades: if grades.len() > 1 { grades.iter().enumerate().map(|(i, g)| CraftGrade { label: g.label.into(), help: g.name.clone(), on: i == at }).collect() } else { Vec::new() },
        omens_title: "Fossils".into(),
        omens: bench
            .extras(choice.craft)
            .into_iter()
            .map(|e| CraftOmen {
                icon: shop.icon(&e.name),
                price: shop.price(&e.name),
                on: choice.extras.contains(&e.name),
                name: format!("{}: {}", e.name, e.help),
                label: e.label,
            })
            .collect(),
        results: results(&out),
        targets_title: match choice.craft {
            Craft::Fracturing => "Can lock".into(),
            Craft::Dominance => "Can remove, or raise one of the others".into(),
            _ => "Can remove".into(),
        },
        targets: out.targets.iter().map(|t| (bench.current[t.index].text.clone(), percent(t.chance))).collect(),
        sides: [Affix::Prefix, Affix::Suffix].into_iter().filter_map(|affix| side_view(&out, affix, slot(affix))).chain(implicit_sides(&out)).collect(),
        essences: out
            .essences
            .iter()
            .map(|e| {
                let essence = choice.craft == Craft::Essence;
                CraftEssence {
                    icon: if essence { shop.icon(&e.name) } else { String::new() },
                    price: if essence { shop.price(&e.name) } else { None },
                    cost: cost(&e.cost),
                    name: e.name.clone(),
                    text: e.text.clone(),
                    side: e.affix.map_or("", |a| if a == Affix::Prefix { "prefix" } else { "suffix" }).into(),
                    blocked: e.blocked.clone().unwrap_or_default(),
                }
            })
            .collect(),
        notes,
        name,
    }
}

/// The choice after an operation.
pub(super) fn apply(picked: &mut Picked, op: CraftOp) {
    match op {
        CraftOp::Pick(i) => {
            let Some(&craft) = Craft::ALL.get(i) else { return };
            let again = picked.choice.as_ref().is_some_and(|c| c.craft == craft);
            *picked = Picked { choice: (!again).then(|| Choice::new(craft)), extras: Vec::new() };
        }
        CraftOp::Grade(grade) => {
            if let Some(c) = &mut picked.choice {
                c.grade = grade;
            }
        }
        CraftOp::Extra(i) => {
            if let (Some(c), Some(name)) = (&mut picked.choice, picked.extras.get(i)) {
                c.toggle(name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(path)).unwrap()
    }

    fn table() -> ModTable {
        let f = |what: &str| read(&format!("reference/poe1_{what}.json"));
        let recipes = [f("crafting_bench_options"), f("essences"), f("fossils")];
        ModTable::from_repoe_with(Game::Poe1, &f("base_items"), Some([&recipes[0], &recipes[1], &recipes[2]]), &f("mods"), &[&f("stat_translations")]).unwrap()
    }

    fn data() -> GameData {
        let f = |what: &str| read(&format!("api/trade_data_{what}.json"));
        GameData::from_json(Game::Poe1, &f("stats"), &f("items"), &f("static")).unwrap()
    }

    fn pick(craft: Craft) -> CraftOp {
        CraftOp::Pick(Craft::ALL.iter().position(|c| *c == craft).unwrap())
    }

    const RING: &str = "Item Class: Rings\nRarity: Rare\nDoom Loop\nPaua Ring\n--------\nItem Level: 80\n--------\n+20 to maximum Mana (implicit)\n--------\n+12 to maximum Life\n";

    #[test]
    fn a_picked_craft_shows_what_it_does() {
        let (table, data) = (table(), data());
        let item = sextant_core::parse_item(RING, Game::Poe1, &data).unwrap();
        let mut picked = Picked::default();
        let mut view = |op: Option<CraftOp>| {
            op.into_iter().for_each(|op| apply(&mut picked, op));
            craft_view(&table, &item, &mut picked, Some(&data), None).0
        };
        let bare = view(None);
        assert!(bare.chosen.is_none() && bare.orbs.len() == Craft::ALL.len());
        assert!(bare.orbs.iter().all(|o| !o.icon.is_empty()), "{:?}", bare.orbs.iter().filter(|o| o.icon.is_empty()).map(|o| &o.label).collect::<Vec<_>>());
        let exalt = view(Some(pick(Craft::Exalted))).chosen.unwrap();
        assert_eq!((exalt.name.as_str(), exalt.blocked.as_str()), ("Exalted Orb", ""));
        assert!(exalt.sides[0].title.starts_with("Prefixes 1/3 · "), "{}", exalt.sides[0].title);
        assert!(exalt.notes.iter().any(|n| n.contains("RePoE")));
        assert!(view(Some(pick(Craft::Exalted))).chosen.is_none(), "picking it again puts it away");
        // Fossils are chips of their own, by the list last shown.
        let fossils = view(Some(pick(Craft::Fossil))).chosen.unwrap();
        assert!(!fossils.omens.is_empty() && fossils.sides.is_empty());
        let at = fossils.omens.iter().position(|o| o.label == "Pristine").unwrap();
        let pristine = view(Some(CraftOp::Extra(at))).chosen.unwrap();
        assert!(pristine.omens[at].on && !pristine.sides.is_empty());
        let bench = view(Some(pick(Craft::Bench))).chosen.unwrap();
        assert!(bench.essences.iter().any(|e| e.cost == "2 Divine Orb" && e.name == "Can have up to 3 Crafted Modifiers"), "{:?}", bench.essences);
        assert!(view(Some(pick(Craft::Essence))).chosen.unwrap().essences.iter().all(|e| e.name.starts_with("Deafening") && !e.icon.is_empty()));
    }

    #[test]
    fn fossils_that_do_not_fit_the_next_item_are_put_back() {
        let (table, data) = (table(), data());
        let robe = sextant_core::parse_item(&RING.replace("Rings", "Body Armours").replace("Paua Ring", "Vaal Regalia"), Game::Poe1, &data).unwrap();
        let ring = sextant_core::parse_item(RING, Game::Poe1, &data).unwrap();
        let fossils = |item: &ParsedItem| {
            let mut p = Picked { choice: Some(Choice::new(Craft::Fossil)), extras: Vec::new() };
            craft_view(&table, item, &mut p, Some(&data), None);
            p.extras
        };
        let (on_robe, on_ring) = (fossils(&robe), fossils(&ring));
        let only_robe: Vec<&String> = on_robe.iter().filter(|f| !on_ring.contains(f)).collect();
        assert!(!only_robe.is_empty());
        let mut picked = Picked { choice: Some(Choice::new(Craft::Fossil)), extras: Vec::new() };
        for name in only_robe.iter().take(1).copied().chain(on_robe.iter().filter(|f| on_ring.contains(f)).take(3)) {
            picked.choice.as_mut().unwrap().toggle(name);
        }
        craft_view(&table, &ring, &mut picked, Some(&data), None);
        assert_eq!(picked.choice.as_ref().unwrap().extras.len(), 3);
        let free = on_ring.iter().position(|f| !picked.choice.as_ref().unwrap().extras.contains(f)).unwrap();
        apply(&mut picked, CraftOp::Extra(free));
        assert!(picked.choice.unwrap().extras.contains(&on_ring[free]), "there is room for a fourth");
    }

    /// Every currency shown is found on the trade site by its name, which is how it gets its icon
    /// and price.
    #[test]
    fn currencies_are_named_as_the_trade_site_names_them() {
        let (table, data) = (table(), data());
        let groups = [Craft::Bench, Craft::Essence, Craft::Fossil, Craft::Reforge, Craft::Swap];
        let grades = Craft::ALL.into_iter().filter(|c| !groups.contains(c)).flat_map(|c| c.grades()).map(|g| g.name);
        let recipes = table.recipes();
        let names = grades.chain(recipes.essences.iter().map(|e| e.name.clone())).chain(recipes.fossils.iter().map(|f| f.name.clone()));
        let missing: Vec<String> = names.filter(|n| data.static_by_name(n).is_none()).collect();
        assert_eq!(missing, ["Unveiling"]);
    }

    #[test]
    fn regal_heading_does_not_show_magic_slot_limit() {
        let (table, data) = (table(), data());
        let magic = sextant_core::parse_item(
            "Item Class: Rings\nRarity: Magic\nPaua Ring\n--------\nItem Level: 80\n--------\n+20 to maximum Mana (implicit)\n--------\n+12 to maximum Life\n",
            Game::Poe1,
            &data,
        )
        .unwrap();
        let mut picked = Picked { choice: Some(Choice::new(Craft::Regal)), extras: Vec::new() };
        let v = craft_view(&table, &magic, &mut picked, Some(&data), None).0.chosen.unwrap();
        assert!(v.sides[0].title.starts_with("Prefixes · "), "{}", v.sides[0].title);
    }
}
