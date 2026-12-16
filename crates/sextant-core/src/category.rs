//! Mapping from the game's `Item Class:` line to trade category option ids.

use crate::Game;

const POE1: &[(&str, &str)] = &[
    ("Claws", "weapon.claw"),
    ("Daggers", "weapon.basedagger"),
    ("Rune Daggers", "weapon.runedagger"),
    ("One Hand Swords", "weapon.basesword"),
    ("Thrusting One Hand Swords", "weapon.rapier"),
    ("One Hand Axes", "weapon.oneaxe"),
    ("One Hand Maces", "weapon.basemace"),
    ("Sceptres", "weapon.sceptre"),
    ("Bows", "weapon.bow"),
    ("Staves", "weapon.basestaff"),
    ("Warstaves", "weapon.warstaff"),
    ("Two Hand Swords", "weapon.twosword"),
    ("Two Hand Axes", "weapon.twoaxe"),
    ("Two Hand Maces", "weapon.twomace"),
    ("Wands", "weapon.wand"),
    ("Fishing Rods", "weapon.rod"),
    ("Body Armours", "armour.chest"),
    ("Boots", "armour.boots"),
    ("Gloves", "armour.gloves"),
    ("Helmets", "armour.helmet"),
    ("Shields", "armour.shield"),
    ("Quivers", "armour.quiver"),
    ("Amulets", "accessory.amulet"),
    ("Belts", "accessory.belt"),
    ("Rings", "accessory.ring"),
    ("Trinkets", "accessory.trinket"),
    ("Skill Gems", "gem.activegem"),
    ("Support Gems", "gem.supportgem"),
    ("Jewels", "jewel.base"),
    ("Abyss Jewels", "jewel.abyss"),
    ("Life Flasks", "flask"),
    ("Mana Flasks", "flask"),
    ("Hybrid Flasks", "flask"),
    ("Utility Flasks", "flask"),
    ("Maps", "map"),
    ("Map Fragments", "map.fragment"),
    ("Divination Cards", "card"),
    ("Stackable Currency", "currency"),
    ("Delve Stackable Socketable Currency", "currency.resonator"),
    ("Incubators", "currency.incubator"),
    ("Heist Targets", "currency.heistobjective"),
    ("Pieces", "currency.piece"),
    ("Heist Gear", "heistequipment.heistweapon"),
    ("Heist Tools", "heistequipment.heisttool"),
    ("Heist Cloaks", "heistequipment.heistutility"),
    ("Heist Brooches", "heistequipment.heistreward"),
    ("Contracts", "heistmission.contract"),
    ("Blueprints", "heistmission.blueprint"),
    ("Expedition Logbooks", "logbook"),
    ("Relics", "sanctum.relic"),
    ("Sanctum Research", "sanctum.research"),
    ("Tinctures", "tincture"),
    ("Corpses", "corpse"),
    ("Idols", "idol"),
    ("Grafts", "graft"),
    ("Wombgifts", "wombgift"),
    ("Chart", "chart"),
    ("Charts", "chart"),
    ("Memories", "memoryline"),
    ("Leaguestones", "leaguestone"),
];

const POE2: &[(&str, &str)] = &[
    ("Claws", "weapon.claw"),
    ("Daggers", "weapon.dagger"),
    ("One Hand Swords", "weapon.onesword"),
    ("One Hand Axes", "weapon.oneaxe"),
    ("One Hand Maces", "weapon.onemace"),
    ("Spears", "weapon.spear"),
    ("Flails", "weapon.flail"),
    ("Two Hand Swords", "weapon.twosword"),
    ("Two Hand Axes", "weapon.twoaxe"),
    ("Two Hand Maces", "weapon.twomace"),
    ("Quarterstaves", "weapon.warstaff"),
    ("Talismans", "weapon.talisman"),
    ("Bows", "weapon.bow"),
    ("Crossbows", "weapon.crossbow"),
    ("Wands", "weapon.wand"),
    ("Sceptres", "weapon.sceptre"),
    ("Staves", "weapon.staff"),
    ("Fishing Rods", "weapon.rod"),
    ("Traps", "weapon.trap"),
    ("Helmets", "armour.helmet"),
    ("Body Armours", "armour.chest"),
    ("Gloves", "armour.gloves"),
    ("Boots", "armour.boots"),
    ("Quivers", "armour.quiver"),
    ("Shields", "armour.shield"),
    ("Tower Shields", "armour.shield"),
    ("Targes", "armour.shield"),
    ("Crest Shields", "armour.shield"),
    ("Foci", "armour.focus"),
    ("Bucklers", "armour.buckler"),
    ("Amulets", "accessory.amulet"),
    ("Belts", "accessory.belt"),
    ("Rings", "accessory.ring"),
    ("Skill Gems", "gem.activegem"),
    ("Support Gems", "gem.supportgem"),
    ("Meta Gems", "gem.metagem"),
    ("Jewels", "jewel"),
    ("Life Flasks", "flask.life"),
    ("Mana Flasks", "flask.mana"),
    ("Charms", "flask.charm"),
    ("Waystones", "map.waystone"),
    ("Map Fragments", "map.fragment"),
    ("Expedition Logbooks", "map.logbook"),
    ("Expedition Logbook", "map.logbook"),
    ("Breachstones", "map.breachstone"),
    ("Trial Coins", "map.barya"),
    ("Pinnacle Keys", "map.bosskey"),
    ("Inscribed Ultimatum", "map.ultimatum"),
    ("Tablet", "map.tablet"),
    ("Tablets", "map.tablet"),
    ("Relics", "sanctum.relic"),
    ("Stackable Currency", "currency"),
    ("Omen", "currency.omen"),
    ("Omens", "currency.omen"),
    ("Augment", "currency.socketable"),
    ("Socketable", "currency.socketable"),
];

/// Every `(item class, category id)` pair known for a game. Exposed for tests and UI pickers.
pub fn category_table(game: Game) -> &'static [(&'static str, &'static str)] {
    match game {
        Game::Poe1 => POE1,
        Game::Poe2 => POE2,
    }
}

/// Trade category option id for an item class (e.g. `Body Armours` -> `armour.chest`).
pub fn trade_category(game: Game, item_class: &str, base_type: &str) -> Option<&'static str> {
    if game == Game::Poe1 {
        if item_class == "Jewels" && base_type.contains("Cluster Jewel") {
            return Some("jewel.cluster");
        }
        if item_class == "Misc Map Items" && base_type.ends_with("Invitation") {
            return Some("map.invitation");
        }
        // `Abyss Scarab`, `Abyss Scarab of Multitudes`.
        if item_class == "Map Fragments" && base_type.split_whitespace().any(|w| w == "Scarab") {
            return Some("map.scarab");
        }
        if item_class == "Map Fragments" && base_type.ends_with("Breachstone") {
            return Some("map.breachstone");
        }
        if item_class == "Support Gems" && base_type.starts_with("Awakened ") {
            return Some("gem.supportgemplus");
        }
    }
    category_table(game).iter().find(|(class, _)| *class == item_class).map(|(_, cat)| *cat)
}

/// True for weapon categories (fishing rods included).
pub fn is_weapon_category(category: &str) -> bool {
    category.starts_with("weapon")
}

/// True for armour categories with local defences (quivers excluded).
pub fn is_armour_category(category: &str) -> bool {
    category.starts_with("armour") && category != "armour.quiver"
}
