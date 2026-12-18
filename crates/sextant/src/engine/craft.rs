//! The Inspect tab's "Craft with": what a Path of Exile 2 currency can do to the inspected item.
//! The rules and odds are `sextant_core::craft`'s; here they get prices, icons and words.

use sextant_core::craft::{Added, Bench, Choice, Omen, Orb, Outcome, data};
use sextant_core::item::Affix;
use sextant_core::modref::{ModTable, defence_tag, rune_tags};
use sextant_core::{Game, GameData, ParsedItem};
use sextant_net::ninja::PriceIndex;

use super::Engine;
use super::extra::{entry_money, icon_url};
use crate::ui::icons;
use crate::ui::model::*;

/// What a name of a currency looks like and is worth.
pub(super) struct Shop<'a> {
    pub game: Game,
    pub data: Option<&'a GameData>,
    pub prices: Option<&'a PriceIndex>,
    /// Icons used: registry key, url.
    pub wanted: Vec<(String, String)>,
}

impl Shop<'_> {
    pub fn icon(&mut self, name: &str) -> String {
        let Some(entry) = self.data.and_then(|d| d.static_by_name(name)) else { return String::new() };
        let Some(url) = entry.image.as_deref().and_then(icon_url) else { return String::new() };
        let key = icons::currency_key(self.game == Game::Poe2, &entry.id);
        self.wanted.push((key.clone(), url));
        key
    }

    pub fn price(&self, name: &str) -> Option<Money> {
        self.prices?.lookup_all(name).first().and_then(|e| entry_money(self.game, e))
    }
}

/// `7.6%`; `<0.1%` rather than a zero for what can happen.
pub(super) fn percent(chance: f64) -> String {
    let p = chance * 100.0;
    if p > 0.0 && p < 0.05 {
        "<0.1%".into()
    } else if p >= 99.95 {
        "100%".into()
    } else {
        format!("{p:.1}%")
    }
}

fn tier_span(best: u32, worst: u32) -> String {
    if best == worst { format!("T{best}") } else { format!("T{best}–{worst}") }
}

/// The crafting view of an item, and the icons it shows. Empty for what cannot be crafted.
pub(super) fn craft_view(table: &ModTable, item: &ParsedItem, choice: &mut Option<Choice>, data: Option<&GameData>, prices: Option<&PriceIndex>) -> (CraftView, Vec<(String, String)>) {
    // Bases that share a name differ in their defences. A rune can open a pool of its own.
    let opened = rune_tags(item);
    let opened: Vec<&str> = opened.iter().map(String::as_str).collect();
    let bench = table
        .for_base_tagged(&item.base_type, defence_tag(&item.defences).as_deref(), item.item_level, &opened)
        .and_then(|mods| Bench::new(table, mods, item));
    let Some(bench) = bench else { return Default::default() };
    // An omen hidden for this item (such as Catalysing on armour) must not stay on unseen.
    if let Some(c) = choice.as_mut() {
        let usable = bench.omens(c.orb);
        c.omens.retain(|o| usable.contains(o));
    }
    let mut shop = Shop { game: Game::Poe2, data, prices, wanted: Vec::new() };
    let orbs = Orb::ALL
        .into_iter()
        .map(|orb| {
            let icon = match (orb, bench.grades(orb).first()) {
                (Orb::Essence, Some(g)) if g.name == "Liquid Emotions" => shop.icon("Liquid Paranoia"),
                (Orb::Essence, _) => shop.icon("Essence of the Body"),
                (_, Some(g)) => shop.icon(&g.name),
                (_, None) => String::new(),
            };
            CraftOrb { label: bench.label(orb).into(), icon, on: choice.as_ref().is_some_and(|c| c.orb == orb), blocked: bench.blocked(orb).unwrap_or_default() }
        })
        .collect();
    let chosen = choice.as_ref().map(|c| {
        let mut chosen = chosen_view(&bench, c, &mut shop);
        if c.orb == Orb::Chance && chosen.blocked.is_empty() {
            chance(table, item, c, data, &mut chosen);
        }
        chosen
    });
    (CraftView { orbs, chosen }, shop.wanted)
}

/// The uniques an Orb of Chance can make of an item, as far as the trade site's list tells: it
/// does not say which of them only come from a certain boss.
fn chance(table: &ModTable, item: &ParsedItem, choice: &Choice, data: Option<&GameData>, view: &mut CraftChosen) {
    let Some(data) = data else { return };
    let class = |base: &str| table.base(base).map(|b| b.item_class.as_str());
    let any_base = choice.omens.contains(&Omen::Ancients);
    let mut names: Vec<(String, String)> = data
        .items
        .iter()
        .filter(|e| e.unique && if any_base { class(&e.base_type).is_some() && class(&e.base_type) == class(&item.base_type) } else { e.base_type == item.base_type })
        .filter_map(|e| Some((if any_base { format!("{}, {}", e.name.as_ref()?, e.base_type) } else { e.name.clone()? }, String::new())))
        .collect();
    names.sort();
    names.dedup();
    if names.is_empty() {
        view.blocked = if any_base {
            "No unique item is known for this item class.".into()
        } else {
            format!("No unique item is known to have the base {}.", item.base_type)
        };
        return;
    }
    view.notes.push("These are the uniques the trade site lists. Some only come from a certain boss or activity, and the orb cannot make those.".into());
    view.results = names;
}

fn chosen_view(bench: &Bench, choice: &Choice, shop: &mut Shop) -> CraftChosen {
    let out = bench.outcome(choice);
    let grades = bench.grades(choice.orb);
    let at = choice.grade.min(grades.len().saturating_sub(1));
    let name = grades.get(at).map(|g| g.name.clone()).unwrap_or_default();
    // Upgrading rarity changes the slot limits, so the item's present counts would mislead.
    let upgraded = matches!(choice.orb, Orb::Transmutation | Orb::Alchemy | Orb::Regal);
    let slot = |affix: Affix| {
        let side = if affix == Affix::Prefix { "Prefixes" } else { "Suffixes" };
        let (used, limit) = bench.slots(affix);
        if upgraded { side.to_owned() } else { format!("{side} {used}/{limit}") }
    };
    let mut notes = out.notes.clone();
    if out.adds.iter().any(|a| a.chance.is_some()) {
        notes.push(format!(
            "The chances are estimates. The game does not publish how often its modifiers roll, so they go by what players have measured, as poe2db lists it (taken for version {}).",
            data::version()
        ));
    }
    CraftChosen {
        price: shop.price(&name),
        blocked: out.blocked.clone().unwrap_or_default(),
        grades: if grades.len() > 1 {
            grades
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let limit = match (g.min_level, g.max_item_level) {
                        (0, None) => String::new(),
                        (0, Some(max)) => format!(" · items up to level {max}"),
                        (min, _) => format!(" · modifier level {min}+"),
                    };
                    CraftGrade { label: g.label.into(), help: format!("{}{limit}", g.name), on: i == at }
                })
                .collect()
        } else {
            Vec::new()
        },
        omens_title: "Omens".into(),
        omens: bench
            .omens(choice.orb)
            .iter()
            .map(|&omen| {
                let name = omen.name(choice.orb);
                CraftOmen { label: omen.label(choice.orb).into(), icon: shop.icon(&name), price: shop.price(&name), on: choice.omens.contains(&omen), name }
            })
            .collect(),
        results: results(&out),
        targets_title: match choice.orb {
            Orb::Fracturing => "Can lock".into(),
            Orb::Flux => "Can change".into(),
            _ => "Can remove".into(),
        },
        targets: out.targets.iter().map(|t| (bench.current[t.index].text.clone(), percent(t.chance))).collect(),
        sides: [Affix::Prefix, Affix::Suffix].into_iter().filter_map(|affix| side_view(&out, affix, slot(affix))).chain(implicit_sides(&out)).collect(),
        essences: out
            .essences
            .iter()
            .map(|e| CraftEssence {
                name: e.name.clone(),
                icon: shop.icon(&e.name),
                price: shop.price(&e.name),
                cost: String::new(),
                text: e.text.clone(),
                side: e.affix.map_or("", |a| if a == Affix::Prefix { "prefix" } else { "suffix" }).into(),
                blocked: e.blocked.clone().unwrap_or_default(),
            })
            .collect(),
        notes,
        name,
    }
}

pub(super) fn results(out: &Outcome) -> Vec<(String, String)> {
    out.results.iter().map(|(what, chance)| (what.clone(), chance.map(percent).unwrap_or_default())).collect()
}

pub(super) fn side_view(out: &Outcome, affix: Affix, slots: String) -> Option<CraftSide> {
    let list: Vec<&Added> = out.adds.iter().filter(|a| a.affix == affix).collect();
    side(&list, out.adds.iter().any(|a| a.chance.is_some()), out.at_most, slots)
}

pub(super) fn implicit_sides(out: &Outcome) -> Vec<CraftSide> {
    let view = |(title, list): &(String, Vec<Added>)| {
        let mut view = side(&list.iter().collect::<Vec<_>>(), list.iter().any(|a| a.chance.is_some()), false, String::new())?;
        view.title = format!("{title} · {} possible", view.rows.len());
        // Most come in one tier, and a column of "T1" says nothing.
        if view.rows.iter().all(|r| r.tiers.len() < 2) {
            view.rows.iter_mut().for_each(|r| r.span.clear());
        }
        Some(view)
    };
    out.implicits.iter().filter_map(view).collect()
}

fn side(list: &[&Added], any_known: bool, at_most: bool, title: String) -> Option<CraftSide> {
    let known = |c: f64| match percent(c) {
        p if at_most && !p.starts_with('<') => format!("≤{p}"),
        p => p,
    };
    // Where nothing on this base has a weight, a column of question marks says nothing.
    let chance = |c: Option<f64>| c.map(known).unwrap_or_else(|| if any_known { "?".into() } else { String::new() });
    let rows: Vec<CraftRow> = list
        .iter()
        .map(|a| CraftRow {
            text: a.text.clone(),
            chance: chance(a.chance),
            span: match (a.tiers.first(), a.tiers.last()) {
                (Some(best), Some(worst)) => tier_span(best.tier, worst.tier),
                _ => String::new(),
            },
            mark: match a.lord {
                Some(lord) if a.rival.is_some() => format!("{}?", lord.label()),
                Some(lord) => lord.label().into(),
                None if a.desecrated => "Desecrated".into(),
                None => String::new(),
            },
            tiers: a.tiers.iter().map(|t| CraftTier { label: format!("T{}", t.tier), level: t.level, text: t.text.clone(), chance: t.chance.map(known).unwrap_or_default() }).collect(),
        })
        .collect();
    (!rows.is_empty()).then(|| CraftSide { title: format!("{title} · {} can be added", rows.len()), rows })
}

/// What the Inspect tab's crafting chips ask for, by their place in the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CraftOp {
    /// Pick a currency; the one picked already is put away.
    Pick(usize),
    /// Pick its version.
    Grade(usize),
    /// Turn one of the things used along with it on or off.
    Extra(usize),
}

/// The choice after an operation.
pub(super) fn apply(choice: Option<Choice>, op: CraftOp) -> Option<Choice> {
    match (choice, op) {
        (choice, CraftOp::Pick(i)) => match Orb::ALL.get(i) {
            Some(&orb) if choice.as_ref().is_some_and(|c| c.orb == orb) => None,
            // A Gnawed bone is no use on the items this is mostly for.
            Some(&orb) => Some(Choice { grade: usize::from(orb == Orb::Bone), ..Choice::new(orb) }),
            None => choice,
        },
        (Some(c), CraftOp::Grade(grade)) => Some(Choice { grade, ..c }),
        (Some(mut c), CraftOp::Extra(i)) => {
            if let Some(&omen) = c.orb.omens().get(i) {
                c.toggle(omen);
            }
            Some(c)
        }
        (None, _) => None,
    }
}

impl Engine {
    pub(super) fn craft(&mut self, op: CraftOp) {
        match self.check.as_ref().map(|c| c.item.game) {
            Some(Game::Poe1) => super::craft_poe1::apply(&mut self.craft_poe1, op),
            _ => self.craft_choice = apply(self.craft_choice.take(), op),
        }
        self.refresh_modref();
    }

    /// The crafting view of the item being inspected.
    pub(super) fn craft_for(&mut self, table: &ModTable, item: &ParsedItem) -> CraftView {
        let league = self.check.as_ref().map(|c| c.league.clone()).unwrap_or_default();
        let g = self.g(item.game);
        let (data, prices) = (g.data.clone(), g.prices.clone().filter(|p| p.league == league));
        let (view, wanted) = match item.game {
            Game::Poe1 => super::craft_poe1::craft_view(table, item, &mut self.craft_poe1, data.as_deref(), prices.as_deref()),
            Game::Poe2 => craft_view(table, item, &mut self.craft_choice, data.as_deref(), prices.as_deref()),
        };
        self.want_icons(wanted);
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(orb: Orb) -> CraftOp {
        CraftOp::Pick(Orb::ALL.iter().position(|o| *o == orb).unwrap())
    }

    fn read(path: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(path)).unwrap()
    }

    fn table() -> ModTable {
        let f = |what: &str| read(&format!("reference/poe2_{what}.json"));
        ModTable::from_repoe(Game::Poe2, &f("base_items"), &f("mods"), &[&f("stat_translations")]).unwrap()
    }

    fn data() -> GameData {
        let f = |what: &str| read(&format!("api/trade2_data_{what}.json"));
        GameData::from_json(Game::Poe2, &f("stats"), &f("items"), &f("static")).unwrap()
    }

    const RING: &str = "Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n";

    #[test]
    fn a_picked_currency_shows_what_it_adds() {
        let (table, data) = (table(), data());
        let item = sextant_core::parse_item(RING, Game::Poe2, &data).unwrap();
        let (bare, icons) = craft_view(&table, &item, &mut None, Some(&data), None);
        assert!(bare.chosen.is_none() && bare.orbs.len() == Orb::ALL.len() && !icons.is_empty());
        assert!(bare.orbs.iter().find(|o| o.label == "Regal").unwrap().blocked.contains("Magic"));
        assert!(bare.orbs.iter().all(|o| !o.icon.is_empty()), "every currency is known to the trade site: {:?}", bare.orbs);
        let mut choice = apply(apply(None, pick(Orb::Exalted)), CraftOp::Grade(1));
        let chosen = craft_view(&table, &item, &mut choice, Some(&data), None).0.chosen.unwrap();
        assert_eq!((chosen.name.as_str(), chosen.blocked.as_str()), ("Greater Exalted Orb", ""));
        assert_eq!(chosen.sides.len(), 2);
        assert!(chosen.sides[0].title.starts_with("Prefixes 1/3 · "), "{}", chosen.sides[0].title);
        assert!(chosen.sides.iter().flat_map(|s| &s.rows).all(|r| !r.span.is_empty() && !r.chance.is_empty()));
        assert!(chosen.omens.iter().all(|o| !o.icon.is_empty()), "the omens are named as the game names them: {:?}", chosen.omens);
        assert!(chosen.notes.iter().any(|n| n.starts_with("The chances are estimates.") && n.contains("poe2db")), "{:?}", chosen.notes);
    }

    /// Every name shown is one the trade site lists, so icons and prices are found by it. Five
    /// omens are in the game's files under these names, but the trade site does not list them.
    #[test]
    fn currencies_are_named_as_the_game_names_them() {
        let (table, data) = (table(), data());
        let item = sextant_core::parse_item(RING, Game::Poe2, &data).unwrap();
        let bench = Bench::new(&table, table.for_base(&item.base_type, None, &[]).unwrap(), &item).unwrap();
        // What replaces the Vaal Orb on a corrupted item.
        let corrupted = sextant_core::parse_item(&format!("{}\n--------\nCorrupted\n", RING.trim_end()), Game::Poe2, &data).unwrap();
        let architect = Bench::new(&table, table.for_base(&corrupted.base_type, None, &[]).unwrap(), &corrupted).unwrap().grades(Orb::Vaal);
        assert!(architect.len() == 1 && architect[0].name == "Architect's Orb" && data.static_by_name("Architect's Orb").is_some());
        assert!(data.static_by_name("Ancient Infuser").is_some());
        let mut missing = Vec::new();
        for orb in Orb::ALL.into_iter().filter(|o| *o != Orb::Essence) {
            let names = bench.grades(orb).into_iter().map(|g| g.name).chain(orb.omens().iter().map(|o| o.name(orb)));
            missing.extend(names.filter(|n| data.static_by_name(n).is_none()));
        }
        missing.extend(data::ESSENCES.iter().filter(|e| data.static_by_name(e.name).is_none()).map(|e| e.name.to_owned()));
        let unlisted = ["Omen of Sinistral Coronation", "Omen of Dextral Coronation", "Omen of Sinistral Alchemy", "Omen of Dextral Alchemy", "Omen of Greater Annulment"];
        assert_eq!(missing, unlisted);
    }

    #[test]
    fn an_orb_of_chance_names_the_uniques() {
        let (table, data) = (table(), data());
        let text = RING.replace("Rare\nDoom Loop\n", "Normal\n").split("{ Prefix").next().unwrap().trim_end_matches("--------\n").to_owned();
        let item = sextant_core::parse_item(&text, Game::Poe2, &data).unwrap();
        let view = |omens: &[Omen]| craft_view(&table, &item, &mut Some(Choice { omens: omens.iter().copied().collect(), ..Choice::new(Orb::Chance) }), Some(&data), None).0.chosen.unwrap();
        let own = view(&[]);
        assert!(own.blocked.is_empty() && own.results.iter().any(|r| r.0 == "Dream Fragments"), "{:?}", own);
        assert!(own.results.iter().all(|r| r.1.is_empty()));
        let any = view(&[Omen::Ancients]);
        assert!(any.results.len() >= own.results.len() && any.results.iter().all(|r| r.0.contains(", ")));
        assert!(own.omens.iter().all(|o| !o.icon.is_empty()));
    }

    /// A chance that leaves something out is an upper bound, and a lord the data contradicts is in
    /// doubt: both are written that way.
    #[test]
    fn what_is_not_certain_is_marked() {
        use sextant_core::craft::{AddedTier, Lord};
        let tier = |chance| AddedTier { tier: 1, level: 1, text: "+1 to Strength".into(), chance };
        let one = |chance, lord, rival| Added { affix: Affix::Suffix, text: "+1 to Strength".into(), chance, tiers: vec![tier(chance)], desecrated: true, lord, rival };
        let list = [one(Some(0.25), Some(Lord::Amanamu), Some(Lord::Ulaman)), one(Some(0.0001), Some(Lord::Kurgal), None), one(None, None, None)];
        let shown = |at_most: bool| {
            let out = Outcome { adds: list.to_vec(), at_most, ..Outcome::default() };
            assert!(side_view(&out, Affix::Prefix, String::new()).is_none());
            side_view(&out, Affix::Suffix, "Suffixes".into()).unwrap().rows
        };
        let chances = |rows: &[CraftRow]| rows.iter().map(|r| (r.chance.clone(), r.tiers[0].chance.clone())).collect::<Vec<_>>();
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(chances(&shown(true)), [pair("≤25.0%", "≤25.0%"), pair("<0.1%", "<0.1%"), pair("?", "")]);
        assert_eq!(chances(&shown(false)), [pair("25.0%", "25.0%"), pair("<0.1%", "<0.1%"), pair("?", "")]);
        assert_eq!(shown(true).iter().map(|r| r.mark.as_str()).collect::<Vec<_>>(), ["Amanamu?", "Kurgal", "Desecrated"]);
    }

    #[test]
    fn chips_toggle() {
        let exalt = apply(None, pick(Orb::Exalted));
        assert_eq!(apply(exalt.clone(), pick(Orb::Exalted)), None);
        assert_eq!(apply(None, CraftOp::Grade(2)), None);
        let omen = apply(exalt, CraftOp::Extra(0)).unwrap();
        assert!(omen.omens.contains(&Omen::Sinistral));
        // Another currency starts over: its omens are not the same items.
        let bone = apply(Some(omen), pick(Orb::Bone)).unwrap();
        assert!(bone.omens.is_empty() && bone.grade == 1);
        assert_eq!((percent(0.0757), percent(0.0001), percent(1.0)), ("7.6%".into(), "<0.1%".into(), "100%".into()));
    }

    /// PoE1's currencies are `craft_poe1`'s.
    #[test]
    fn a_poe1_item_is_left_alone() {
        let f = |what: &str| read(&format!("reference/poe1_{what}.json"));
        let table = ModTable::from_repoe(Game::Poe1, &f("base_items"), &f("mods"), &[&f("stat_translations")]).unwrap();
        let api = |what: &str| read(&format!("api/trade_data_{what}.json"));
        let data = GameData::from_json(Game::Poe1, &api("stats"), &api("items"), &api("static")).unwrap();
        let item = sextant_core::parse_item(&read("items/poe1/accessory_victory_eye.txt"), Game::Poe1, &data).unwrap();
        assert_eq!(craft_view(&table, &item, &mut None, Some(&data), None).0, CraftView::default());
    }

    #[test]
    fn hidden_catalysing_omen_is_cleared_and_upgrade_headings_drop_stale_slots() {
        let (table, data) = (table(), data());
        let ring = sextant_core::parse_item(RING, Game::Poe2, &data).unwrap();
        let body = sextant_core::parse_item(
            "Item Class: Body Armours\nRarity: Rare\nDoom Coat\nFeathered Raiment\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n",
            Game::Poe2,
            &data,
        )
        .unwrap();
        let mut choice = Some(Choice { omens: [Omen::Catalysing].into_iter().collect(), ..Choice::new(Orb::Exalted) });
        assert!(craft_view(&table, &ring, &mut choice, Some(&data), None).0.chosen.unwrap().omens.iter().any(|o| o.on));
        let on_body = craft_view(&table, &body, &mut choice, Some(&data), None).0.chosen.unwrap();
        assert!(!choice.as_ref().unwrap().omens.contains(&Omen::Catalysing));
        assert!(!on_body.notes.iter().any(|n| n.contains("Catalysing")), "{:?}", on_body.notes);

        // Normal Transmutation / Alchemy and Magic Regal do not show stale 0/0 or 1/1 slot counts.
        let normal = sextant_core::parse_item("Item Class: Rings\nRarity: Normal\nSapphire Ring\n--------\nItem Level: 80\n", Game::Poe2, &data).unwrap();
        for orb in [Orb::Transmutation, Orb::Alchemy] {
            let mut c = Some(Choice::new(orb));
            let v = craft_view(&table, &normal, &mut c, Some(&data), None).0.chosen.unwrap();
            assert!(v.sides[0].title.starts_with("Prefixes · "), "{orb:?}: {}", v.sides[0].title);
        }
        let magic = sextant_core::parse_item(
            "Item Class: Rings\nRarity: Magic\nSapphire Ring\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n",
            Game::Poe2,
            &data,
        )
        .unwrap();
        let mut c = Some(Choice::new(Orb::Regal));
        let v = craft_view(&table, &magic, &mut c, Some(&data), None).0.chosen.unwrap();
        assert!(v.sides[0].title.starts_with("Prefixes · "), "{}", v.sides[0].title);

        // Omen of the Ancients with no unique in the item class says class, not base.
        let map = sextant_core::parse_item("Item Class: Waystones\nRarity: Normal\nWaystone (Tier 15)\n--------\nItem Level: 80\n", Game::Poe2, &data).unwrap();
        let mut c = Some(Choice { omens: [Omen::Ancients].into_iter().collect(), ..Choice::new(Orb::Chance) });
        let v = craft_view(&table, &map, &mut c, Some(&data), None).0.chosen.unwrap();
        assert!(v.blocked.contains("item class"), "{}", v.blocked);
    }
}
