//! The account's own characters, as the official site answers for them: the list, and one
//! character's gear, gems, passives and jewels as a [`Build`].
//!
//! Written after what Path of Building and Path of Building 2 read in `Classes/ImportTab.lua`, and
//! after recorded items of the trade API, which have the same shape. It has not been run against a
//! live character: the site needs a logged-in session or a public profile.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::item_text::MARKS;
use super::{Build, BuildError, BuildExtras, BuildItem, BuildOrigin, BuildSource, Gem, ItemSet, SkillGroup, TreeSpec, json_text, own_rune, slot_order};
use crate::game::Game;
use crate::tree::{PassiveTree, plain_text};

/// One row of `character-window/get-characters`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterEntry {
    /// Character name.
    pub name: String,
    /// League.
    pub league: String,
    /// Class or ascendancy as the site names it (`Juggernaut`).
    pub class: String,
    /// Level.
    pub level: u32,
    /// The site's class number.
    pub class_id: Option<u32>,
    /// Ascendancy number within the class, 0 for none.
    pub ascendancy_class: Option<u32>,
    /// Realm, when the row has one.
    pub realm: Option<String>,
}

/// Parses the account's character list (`character-window/get-characters`), in the order the
/// site gives it.
pub fn parse_character_list(json: &str) -> Result<Vec<CharacterEntry>, BuildError> {
    let value: Value = serde_json::from_str(json.trim()).map_err(|e| BuildError::Json(format!("the character list is not valid JSON ({e})")))?;
    if let Some(error) = value.get("error") {
        return Err(BuildError::Json(format!("the site answered with an error: {}", error.get("message").and_then(Value::as_str).unwrap_or("no message"))));
    }
    let rows = value.as_array().or_else(|| value.get("characters").and_then(Value::as_array)).ok_or_else(|| BuildError::Json("the character list is not a list".into()))?;
    Ok(rows
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|c| {
            Some(CharacterEntry {
                name: json_text(c, "name")?,
                league: json_text(c, "league").unwrap_or_default(),
                class: json_text(c, "class").unwrap_or_default(),
                level: number(c, "level").unwrap_or(0),
                class_id: number(c, "classId"),
                ascendancy_class: number(c, "ascendancyClass"),
                realm: json_text(c, "realm"),
            })
        })
        .collect())
}

fn number(obj: &Map<String, Value>, key: &str) -> Option<u32> {
    obj.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

fn list<'a>(obj: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    obj.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn objects<'a>(obj: &'a Map<String, Value>, key: &str) -> impl Iterator<Item = &'a Map<String, Value>> {
    list(obj, key).iter().filter_map(Value::as_object)
}

fn flag(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Text without the site's markup: `<<set:MS>>` in front of names, `[Key|Shown]` links and
/// `<underline>{…}` spans.
fn text(s: &str) -> String {
    let mut out = s.to_string();
    while let (Some(a), Some(b)) = (out.find("<<"), out.find(">>")) {
        if b < a {
            break;
        }
        out.replace_range(a..b + 2, "");
    }
    plain_text(out.trim())
}

/// The lines of a list of modifiers. A modifier is an object since 3.29, `{"description": "…",
/// "flags": {"fractured": true}}`; before, it was the text alone, and a list of its own
/// (`fracturedMods`) said the kind.
fn mod_lines(item: &Map<String, Value>, key: &str, mark: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    for entry in list(item, key) {
        let description = entry.as_str().or_else(|| entry.get("description")?.as_str());
        let flagged = |name: &str| entry.get("flags").and_then(|f| f.get(name)).and_then(Value::as_bool) == Some(true);
        let mark = mark.or_else(|| MARKS.iter().copied().find(|m| flagged(m)));
        for line in description.unwrap_or_default().split('\n').map(text).filter(|l| !l.is_empty()) {
            out.push(match mark {
                Some(mark) => format!("{line} ({mark})"),
                None => line,
            });
        }
    }
    out
}

/// An entry of `properties`, `requirements` or `grantedSkills` as `(label, value)`:
/// `{"name": "Level", "values": [["20 (Max)", 0]]}`. A label may hold its values' places
/// (`Weapon Range: {0} metres`).
fn property(entry: &Value) -> Option<(String, String)> {
    let values: Vec<String> = entry.get("values")?.as_array()?.iter().filter_map(|v| v.get(0)?.as_str()).map(text).collect();
    if values.is_empty() {
        return None;
    }
    let label = text(entry.get("name")?.as_str()?);
    if !label.contains("{0}") {
        return Some((label, values.join(", ")));
    }
    let filled = values.iter().enumerate().fold(label, |l, (i, v)| l.replace(&format!("{{{i}}}"), v));
    Some(match filled.split_once(": ") {
        Some((label, value)) => (label.to_string(), value.to_string()),
        None => (filled, String::new()),
    })
}

fn properties(item: &Map<String, Value>, key: &str) -> Vec<(String, String)> {
    list(item, key).iter().filter_map(property).collect()
}

fn value_of<'a>(properties: &'a [(String, String)], label: &str) -> Option<&'a str> {
    properties.iter().find(|(l, _)| l == label).map(|(_, v)| v.as_str())
}

fn first_number(text: &str) -> Option<u32> {
    text.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty())?.parse().ok()
}

/// One item as a [`BuildItem`].
fn site_item(item: &Map<String, Value>) -> BuildItem {
    let name = text(item.get("name").and_then(Value::as_str).unwrap_or_default());
    let type_line = text(item.get("typeLine").and_then(Value::as_str).unwrap_or_default());
    let base = json_text(item, "baseType").map_or_else(|| type_line.trim_start_matches("Synthesised ").trim_start_matches("Vestigial ").to_string(), |b| text(&b));
    let rarity = match item.get("frameType").and_then(Value::as_u64) {
        // 11 to 14 are Path of Exile 2's frames of the same rarities.
        Some(0 | 11) => "Normal",
        Some(1 | 12) => "Magic",
        Some(2 | 13) => "Rare",
        Some(3 | 14) => "Unique",
        Some(9 | 10) => "Relic",
        _ => "",
    };
    let facts = properties(item, "properties");
    let mut out = BuildItem {
        name: if name.is_empty() { type_line } else { name },
        base,
        rarity: rarity.to_string(),
        unique: matches!(rarity, "Unique" | "Relic"),
        quality: value_of(&facts, "Quality").and_then(first_number),
        item_level: number(item, "ilvl").filter(|l| *l > 0),
        level_req: value_of(&properties(item, "requirements"), "Level").and_then(first_number),
        corrupted: flag(item, "corrupted"),
        slot_x: number(item, "x"),
        slot_y: number(item, "y"),
        ..BuildItem::default()
    };
    // Enchantments, runes and implicits lead, as in Path of Building's item text.
    for (key, mark) in [("enchantMods", Some("enchant")), ("runeMods", Some("rune")), ("scourgeMods", Some("scourge")), ("implicitMods", None)] {
        out.mods.extend(mod_lines(item, key, mark));
    }
    out.mods.extend(properties(item, "grantedSkills").into_iter().map(|(label, value)| format!("{label}: {value}")));
    out.implicit_count = out.mods.len();
    for (key, mark) in [
        ("fracturedMods", Some("fractured")),
        ("explicitMods", None),
        ("desecratedMods", Some("desecrated")),
        ("craftedMods", Some("crafted")),
        ("crucibleMods", Some("crucible")),
        ("mutatedMods", Some("mutated")),
        ("utilityMods", None),
    ] {
        out.mods.extend(mod_lines(item, key, mark));
    }
    let mut sockets = String::new();
    let mut last_group = None;
    for socket in list(item, "sockets") {
        // Path of Exile 2's sockets have a type and no links.
        let shown = match socket.get("type").and_then(Value::as_str) {
            Some("jewel") => "J",
            Some(_) => "S",
            None => socket.get("sColour").and_then(Value::as_str).unwrap_or("?"),
        };
        let group = socket.get("sColour").and(socket.get("group")).and_then(Value::as_u64);
        if !sockets.is_empty() {
            sockets.push(if group.is_some() && group == last_group { '-' } else { ' ' });
        }
        sockets.push_str(shown);
        last_group = group;
    }
    out.sockets = (!sockets.is_empty()).then_some(sockets);
    for (name, on) in item.get("influences").and_then(Value::as_object).into_iter().flatten() {
        if on.as_bool() == Some(true) {
            let first = name.chars().next().map_or(0, char::len_utf8);
            out.influences.push(format!("{}{}", name[..first].to_uppercase(), &name[first..]));
        }
    }
    for (key, label) in [
        ("fractured", "Fractured"),
        ("synthesised", "Synthesised"),
        ("vestigial", "Vestigial"),
        ("mirrored", "Mirrored"),
        ("duplicated", "Mirrored"),
        ("split", "Split"),
        ("searing", "Searing Exarch"),
        ("tangled", "Eater of Worlds"),
        ("sanctified", "Sanctified"),
        ("doubleCorrupted", "Twice Corrupted"),
    ] {
        if flag(item, key) && !out.influences.iter().any(|l| l == label) {
            out.influences.push(label.to_string());
        }
    }
    out.facts = facts.into_iter().filter(|(label, _)| label != "Quality").collect();
    if item.get("identified").and_then(Value::as_bool) == Some(false) {
        out.facts.push(("Unidentified".into(), "yes".into()));
    }
    out
}

/// Path of Building's name for the slot an item is worn in; `None` for the bag and the cursor.
fn slot_name(inventory: &str, x: u32, game: Game) -> Option<String> {
    Some(match inventory {
        "Weapon" => "Weapon 1".into(),
        "Offhand" => "Weapon 2".into(),
        "Weapon2" => "Weapon 1 Swap".into(),
        "Offhand2" => "Weapon 2 Swap".into(),
        "Weapon3" => "Weapon 1 Set 3".into(),
        "Offhand3" => "Weapon 2 Set 3".into(),
        "Helm" => "Helmet".into(),
        "BodyArmour" => "Body Armour".into(),
        "Gloves" | "Boots" | "Amulet" | "Belt" | "Trinket" => inventory.to_string(),
        "Ring" => "Ring 1".into(),
        "Ring2" => "Ring 2".into(),
        "Ring3" => "Ring 3".into(),
        "BrequelGrafts" => "Graft 1".into(),
        "BrequelGrafts2" => "Graft 2".into(),
        "IncursionArmRight" => "Arm 1".into(),
        "IncursionArmLeft" => "Arm 2".into(),
        "IncursionLegRight" => "Leg 1".into(),
        "IncursionLegLeft" => "Leg 2".into(),
        "AssassinCoin1" => "Prospero's Coin 1".into(),
        "AssassinCoin2" => "Prospero's Coin 2".into(),
        // Path of Exile 2 keeps its charms in the flask inventory, after the two flasks.
        "Flask" if game == Game::Poe2 && x > 1 => format!("Charm {}", x - 1),
        "Flask" => format!("Flask {}", x + 1),
        _ => return None,
    })
}

/// A gem, socketed in an item (Path of Exile) or listed with the character's skills (2).
fn gem(g: &Map<String, Value>) -> Option<Gem> {
    let type_line = text(g.get("typeLine").and_then(Value::as_str).unwrap_or_default());
    // The type line of a transfigured gem is the ordinary gem's; `hybrid` has its own name.
    // A Vaal gem has its ordinary half there.
    let hybrid = g.get("hybrid").and_then(Value::as_object).filter(|h| !flag(h, "isVaalGem")).and_then(|h| json_text(h, "baseTypeName")).map(|n| text(&n));
    let name = hybrid.unwrap_or(type_line);
    if name.is_empty() {
        return None;
    }
    let facts = properties(g, "properties");
    // Path of Exile 2 lists what a gem's level is made of: "20 Levels from Gem".
    let own_level = facts.iter().find(|(_, v)| v.ends_with(" from Gem")).and_then(|(_, v)| first_number(v));
    Some(Gem {
        support: flag(g, "support") || name.ends_with(" Support"),
        level: own_level.or_else(|| value_of(&facts, "Level").and_then(first_number)),
        quality: value_of(&facts, "Quality").and_then(first_number).unwrap_or(0),
        corrupted: flag(g, "corrupted"),
        enabled: true,
        name,
        ..Gem::default()
    })
}

fn skill_group(gems: Vec<Gem>, slot: Option<&str>) -> Option<SkillGroup> {
    let label = gems.iter().find(|g| !g.support).or(gems.first())?.name.clone();
    Some(SkillGroup { label, active: true, enabled: true, slot: slot.map(str::to_string), gems, ..SkillGroup::default() })
}

/// The equipment with what is socketed in it, and the skills.
fn equipment(game: Game, items: &Map<String, Value>) -> (ItemSet, Vec<SkillGroup>) {
    let mut slots: Vec<(String, BuildItem)> = Vec::new();
    let mut skills: Vec<SkillGroup> = Vec::new();
    let mut other: Vec<(String, String)> = Vec::new();
    for obj in objects(items, "items").chain(objects(items, "equipment")) {
        let inventory = obj.get("inventoryId").and_then(Value::as_str).unwrap_or_default();
        // The runes a Path of Exile 2 character has on itself, in the order of their slots.
        if inventory == "Chakra"
            && let Some(slot) = ["Helmet Rune #1", "Body Armour Rune #1", "Body Armour Rune #2", "Gloves Rune #1", "Boots Rune #1"].get(number(obj, "x").unwrap_or(0) as usize)
        {
            other.push(own_rune(slot, site_item(obj).base));
        }
        let Some(slot) = slot_name(inventory, number(obj, "x").unwrap_or(0), game) else { continue };
        let mut item = site_item(obj);
        let sockets = list(obj, "sockets");
        let mut groups: Vec<(u64, Vec<Gem>)> = Vec::new();
        let mut jewels = 0;
        for s in objects(obj, "socketedItems") {
            let socket = number(s, "socket").unwrap_or(0) as usize;
            if game == Game::Poe2 {
                // Runes and soul cores, or jewels in the sockets that take them.
                let socketed = site_item(s);
                if sockets.get(socket).and_then(|x| x.get("type")).and_then(Value::as_str) == Some("jewel") || matches!(socketed.base.as_str(), "Diamond" | "Emerald" | "Ruby" | "Sapphire") {
                    jewels += 1;
                    slots.push((format!("{slot} Jewel Socket {jewels}"), socketed));
                } else {
                    item.runes.push(socketed.base);
                }
            } else if flag(s, "abyssJewel") {
                jewels += 1;
                slots.push((format!("{slot} Abyssal Socket {jewels}"), site_item(s)));
            } else if let Some(gem) = gem(s) {
                let group = sockets.get(socket).and_then(|x| x.get("group")).and_then(Value::as_u64).unwrap_or(0);
                match groups.iter_mut().find(|(g, _)| *g == group) {
                    Some((_, gems)) => gems.push(gem),
                    None => groups.push((group, vec![gem])),
                }
            }
        }
        skills.extend(groups.into_iter().filter_map(|(_, gems)| skill_group(gems, Some(&slot))));
        slots.push((slot, item));
    }
    // Path of Exile 2 lists the skills apart from the gear, each with its supports.
    for skill in objects(items, "skills") {
        let gems: Vec<Gem> = gem(skill).into_iter().chain(objects(skill, "socketedItems").filter_map(gem)).collect();
        skills.extend(skill_group(gems, None));
    }
    slots.sort_by_key(|(name, _)| slot_order(name));
    // The main skill is not recorded; the group with the most links is the best guess.
    if let Some(main) = skills.iter_mut().rev().filter(|g| g.gems.iter().any(|x| !x.support)).max_by_key(|g| g.gems.len()) {
        main.main = true;
    }
    (ItemSet { title: "Imported".into(), active: true, slots, other, ..ItemSet::default() }, skills)
}

/// The passive tree. The jewels that cannot be placed go to the spare items.
fn passive_tree(game: Game, p: &Map<String, Value>, tree: Option<&PassiveTree>, extras: &mut BuildExtras) -> TreeSpec {
    let ids = |key: &str| list(p, key).iter().filter_map(Value::as_u64).map(|n| n.to_string()).collect::<Vec<_>>();
    let mut nodes = ids("hashes");
    nodes.extend(ids("hashes_ex"));
    let mut spec = TreeSpec { title: "Imported".into(), active: true, cluster_hash_format: Some(2), ..TreeSpec::default() };
    // `specialisations` (Path of Exile 2): the passives of each weapon set.
    for (key, ids) in p.get("specialisations").and_then(Value::as_object).into_iter().flatten() {
        let Some(set) = first_number(key).filter(|set| *set > 0) else { continue };
        for id in ids.as_array().into_iter().flatten().filter_map(Value::as_u64) {
            spec.weapon_sets.push((id as u32, set));
            if !nodes.contains(&id.to_string()) {
                nodes.push(id.to_string());
            }
        }
    }
    // Masteries: `{"node": effect}`; older answers list `effect << 16 | node` numbers.
    match p.get("mastery_effects") {
        Some(Value::Object(map)) => {
            for (node, effect) in map {
                if let (Ok(node), Some(effect)) = (node.parse::<u32>(), effect.as_u64().or_else(|| effect.as_str()?.parse().ok()))
                    && effect < 65536
                {
                    spec.mastery_effects.push((node, effect as u32));
                }
            }
        }
        Some(Value::Array(list)) => {
            for packed in list.iter().filter_map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())) {
                spec.mastery_effects.push(((packed & 0xffff) as u32, (packed >> 16) as u32));
            }
        }
        _ => {}
    }
    spec.mastery_effects.sort_unstable();
    // Tattoos and runegrafts; in Path of Exile 2 the attribute taken on an attribute passive and
    // the option taken on a passive with several.
    for (node, over) in p.get("skill_overrides").and_then(Value::as_object).into_iter().flatten() {
        let (Ok(node), Some(over)) = (node.parse::<u32>(), over.as_object()) else { continue };
        let (name, stats) = (json_text(over, "name").unwrap_or_default(), mod_lines(over, "stats", None));
        let known = tree.and_then(|t| t.node(node));
        if game == Game::Poe2 && known.map_or(matches!(name.as_str(), "Strength" | "Dexterity" | "Intelligence"), |n| n.attribute) {
            spec.attributes.push((node, name));
        } else if let Some(effect) = known.and_then(|n| n.mastery_effects.iter().find(|e| !stats.is_empty() && e.stats == stats)) {
            spec.mastery_effects.push((node, effect.effect));
        } else {
            spec.overrides.push((node, name, stats));
        }
    }
    spec.secondary_ascendancy = number(p, "alternate_ascendancy").filter(|n| *n > 0);
    if let Some(name) = json_text(p, "alternate_ascendancy") {
        spec.other.push(("alternate_ascendancy".into(), name));
    }
    let sockets = tree.map(PassiveTree::jewel_slots).unwrap_or_default();
    for jewel in objects(p, "items").chain(objects(p, "jewels")) {
        match number(jewel, "x").and_then(|x| sockets.get(x as usize)) {
            Some(socket) => spec.jewels.push((*socket, site_item(jewel))),
            None => extras.spare_items.push(site_item(jewel)),
        }
    }
    // What the game says each socketed jewel does (radius, cluster subgraph), kept verbatim.
    for (index, data) in p.get("jewel_data").and_then(Value::as_object).into_iter().flatten() {
        extras.other.push((format!("jewel_data.{index}"), data.to_string()));
    }
    spec.node_count = nodes.len();
    spec.nodes = nodes;
    spec
}

/// Builds a [`Build`] from the official site's character API, the way Path of Building's
/// "Import from website" does:
///
/// * `items_json`: the answer of `character-window/get-items` (`{items: [...], character: {...}}`).
///   Equipment goes into one item set; the gems socketed in it become one skill group per
///   group of linked sockets. Path of Exile 2 lists its skills apart, under `skills`.
/// * `passives_json`: the answer of `character-window/get-passive-skills`
///   (`{hashes, hashes_ex, mastery_effects, items, skill_overrides, jewel_data,
///   alternate_ascendancy, specialisations}`). `hashes_ex` are cluster-jewel passives in the
///   game's current numbering; `items` are the jewels, whose `x` counts the tree's jewel sockets.
/// * `tree`: the current tree. It says which class an ascendancy belongs to (the site names only
///   the ascendancy) and where each jewel sits; without it the class stays the ascendancy's name
///   and the jewels are kept in [`BuildExtras::spare_items`].
///
/// Either document may be absent. Items in other inventories than the equipment (the bag,
/// the cursor) are left out, as Path of Building does.
pub fn parse_character(game: Game, items_json: Option<&str>, passives_json: Option<&str>, tree: Option<&PassiveTree>) -> Result<Build, BuildError> {
    let parse = |text: &str, what: &str| -> Result<Map<String, Value>, BuildError> {
        let value: Value = serde_json::from_str(text.trim()).map_err(|e| BuildError::Json(format!("the character's {what} are not valid JSON ({e})")))?;
        if let Some(error) = value.get("error") {
            return Err(BuildError::Json(format!("the site answered with an error: {}", error.get("message").and_then(Value::as_str).unwrap_or("no message"))));
        }
        match value {
            Value::Object(map) => Ok(map),
            _ => Err(BuildError::Json(format!("the site has no {what} for this character (the profile or its characters tab may be private)"))),
        }
    };
    let items = items_json.map(|t| parse(t, "items")).transpose()?;
    let passives = passives_json.map(|t| parse(t, "passives")).transpose()?;
    if items.is_none() && passives.is_none() {
        return Err(BuildError::Empty);
    }
    let empty = Map::new();
    let character = items.as_ref().and_then(|i| i.get("character")).and_then(Value::as_object).unwrap_or(&empty);
    // An ascended character's class is the ascendancy, by its name ("Juggernaut") or the game's id
    // ("Monk3"). The tree knows whose it is.
    let mut class = json_text(character, "class").unwrap_or_default();
    let mut ascendancy = None;
    if let Some(tree) = tree.filter(|t| !t.classes().iter().any(|c| c.name.eq_ignore_ascii_case(&class)))
        && let Some((parent, found)) = tree.class_of_ascendancy(&class).zip(tree.ascendancy(None, &class))
    {
        ascendancy = Some(found.name.clone());
        class = parent.name.clone();
    }
    let level = number(character, "level");
    let mut extras = BuildExtras::default();
    for (key, value) in character {
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        extras.other.push((format!("character.{key}"), text));
    }
    extras.origin = Some(BuildOrigin { league: json_text(character, "league"), realm: json_text(character, "realm"), ..BuildOrigin::default() });

    if let Some((items, passives)) = items.as_ref().zip(passives.as_ref()) {
        extras.site = Some(site_document(character, ascendancy.as_deref().unwrap_or(&class), level, items, passives));
    }

    let (gear, skill_groups) = items.as_ref().map(|i| equipment(game, i)).unwrap_or_default();
    let trees: Vec<TreeSpec> = passives.as_ref().map(|p| passive_tree(game, p, tree, &mut extras)).into_iter().collect();

    let who = ascendancy.as_ref().unwrap_or(&class);
    let who = if who.is_empty() { "character" } else { who.as_str() };
    let name = match (json_text(character, "name"), level) {
        (Some(n), _) => n,
        (None, Some(l)) => format!("Level {l} {who}"),
        (None, None) => format!("Imported {who}"),
    };
    Ok(Build {
        game,
        name,
        author: None,
        link: None,
        class,
        ascendancy,
        level,
        source: BuildSource::PathOfBuilding,
        notes: String::new(),
        skill_groups,
        item_sets: if gear.slots.is_empty() && gear.other.is_empty() { Vec::new() } else { vec![gear] },
        trees,
        summary: Vec::new(),
        extras,
    })
}

/// The character as Path of Building's importer takes it: the shape of the documented character
/// API, which it also makes of the website's two answers. What it reads without checking is always
/// there. The bag and the cursor are left out: they are large and say nothing about the build.
fn site_document(character: &Map<String, Value>, class: &str, level: Option<u32>, items: &Map<String, Value>, passives: &Map<String, Value>) -> String {
    let equipment: Vec<&Value> = list(items, "items").iter().filter(|i| !matches!(i.get("inventoryId").and_then(Value::as_str), Some("MainInventory" | "Cursor") | None)).collect();
    let mut tree = passives.clone();
    let jewels = tree.remove("items").filter(Value::is_array).unwrap_or_else(|| json!([]));
    for key in ["hashes", "hashes_ex", "quest_stats", "mastery_effects", "jewel_data", "skill_overrides", "specialisations"] {
        let entry = tree.entry(key).or_insert(Value::Null);
        if entry.is_null() {
            *entry = json!([]);
        }
    }
    json!({
        "name": json_text(character, "name").unwrap_or_default(),
        "class": class,
        "league": json_text(character, "league").unwrap_or_default(),
        "level": level.unwrap_or(1),
        "equipment": equipment,
        "guardian": list(items, "guardian"),
        "skills": list(items, "skills"),
        "jewels": jewels,
        "passives": tree,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{LevellingStep, NodeKind, TreeLayout};

    fn tree(game: Game) -> PassiveTree {
        PassiveTree::from_json(
            game,
            match game {
                Game::Poe1 => include_str!("../../../../testdata/tree/poe1_3.30.0_trimmed.json"),
                Game::Poe2 => include_str!("../../../../testdata/tree/poe2_1.0.0_trimmed.json"),
            },
        )
        .unwrap()
    }

    fn character(game: Game, items: Value, passives: Value, tree: Option<&PassiveTree>) -> Build {
        parse_character(game, Some(&items.to_string()), Some(&passives.to_string()), tree).unwrap()
    }

    fn slot<'a>(build: &'a Build, name: &str) -> &'a BuildItem {
        &build.item_sets[0].slots.iter().find(|(slot, _)| slot == name).unwrap_or_else(|| panic!("no {name}")).1
    }

    #[test]
    fn the_character_list() {
        let list = parse_character_list(r#"[{"name":"Zap","realm":"pc","class":"Juggernaut","classId":1,"ascendancyClass":1,"level":93,"league":"Standard","experience":1}]"#).unwrap();
        assert_eq!(list, [CharacterEntry { name: "Zap".into(), league: "Standard".into(), class: "Juggernaut".into(), level: 93, class_id: Some(1), ascendancy_class: Some(1), realm: Some("pc".into()) }]);
        assert!(parse_character_list(r#"{"error":{"code":6,"message":"Forbidden"}}"#).unwrap_err().to_string().contains("Forbidden"));
        assert!(parse_character(Game::Poe1, Some("false"), None, None).unwrap_err().to_string().contains("private"));
        assert!(matches!(parse_character(Game::Poe1, None, None, None), Err(BuildError::Empty)));
    }

    /// Shaped after what Path of Building's ImportTab.lua reads from the official site.
    #[test]
    fn gear_gems_passives_and_jewels() {
        let items = json!({
            "character": {"name": "Zap", "league": "Standard", "class": "Juggernaut", "classId": 1, "ascendancyClass": 1, "level": 93},
            "items": [
                {"inventoryId": "BodyArmour", "x": 0, "y": 0, "frameType": 3, "name": "<<set:MS>><<set:M>><<set:S>>Kaom's Heart", "typeLine": "Glorious Plate", "ilvl": 84, "corrupted": true,
                 "properties": [{"name": "Quality", "values": [["+20%", 1]]}, {"name": "Armour", "values": [["1500", 1]]}],
                 "requirements": [{"name": "Level", "values": [["68", 0]]}],
                 "implicitMods": ["+1 to Level of Socketed Gems"], "explicitMods": ["+500 to maximum Life", "Has no Sockets"], "influences": {"shaper": true}},
                {"inventoryId": "Weapon", "x": 0, "y": 0, "frameType": 2, "name": "Doom Bite", "typeLine": "Vaal Axe", "ilvl": 80,
                 "sockets": [{"group": 0, "sColour": "R"}, {"group": 0, "sColour": "R"}, {"group": 1, "sColour": "G"}],
                 "properties": [{"name": "Two Handed Axe", "values": []}, {"name": "Weapon Range: {0} metres", "values": [["1.3", 0]], "displayMode": 3}],
                 "explicitMods": ["Adds 10 to 20 Physical Damage"], "craftedMods": ["10% increased Attack Speed"],
                 "socketedItems": [
                    {"socket": 0, "typeLine": "Cyclone", "support": false, "properties": [{"name": "Level", "values": [["20 (Max)", 0]]}, {"name": "Quality", "values": [["+23%", 1]]}], "hybrid": {"baseTypeName": "Cyclone of Tumult", "isVaalGem": false}},
                    {"socket": 1, "typeLine": "Melee Physical Damage Support", "support": true, "properties": [{"name": "Level", "values": [["20", 0]]}]},
                    {"socket": 2, "typeLine": "Vaal Haste", "support": false, "properties": [{"name": "Level", "values": [["1", 0]]}], "hybrid": {"isVaalGem": true, "baseTypeName": "Haste"}}
                 ]},
                {"inventoryId": "Flask", "x": 2, "y": 0, "frameType": 1, "name": "", "typeLine": "Seething Divine Life Flask", "ilvl": 70},
                {"inventoryId": "MainInventory", "x": 3, "y": 1, "frameType": 0, "name": "", "typeLine": "Scroll of Wisdom", "ilvl": 0}
            ]
        });
        let passives = json!({
            "hashes": [6446, 31628], "hashes_ex": [65744],
            "mastery_effects": {"12345": 777},
            "skill_overrides": {"31628": {"name": "Tattoo of the Ngamahu Warrior", "stats": ["+1% to maximum Fire Resistance"]}},
            "alternate_ascendancy": 2,
            "jewel_data": {"0": {"type": "JewelStr", "radius": 1500}},
            "items": [{"inventoryId": "PassiveJewels", "x": 1, "frameType": 2, "name": "Soul Cut", "typeLine": "Large Cluster Jewel", "ilvl": 84, "enchantMods": ["Adds 8 Passive Skills"], "explicitMods": ["1 Added Passive Skill is Furious Assault"]}]
        });
        let tree = tree(Game::Poe1);
        let build = character(Game::Poe1, items.clone(), passives.clone(), Some(&tree));
        // The site names the ascendancy only; the tree says whose it is.
        assert_eq!((build.name.as_str(), build.class.as_str(), build.ascendancy.as_deref(), build.level), ("Zap", "Marauder", Some("Juggernaut"), Some(93)));
        assert_eq!(build.extras.origin.as_ref().unwrap().league.as_deref(), Some("Standard"));
        assert_eq!(build.item_sets[0].slots.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["Weapon 1", "Body Armour", "Flask 3"]);
        let body = slot(&build, "Body Armour");
        assert_eq!((body.name.as_str(), body.base.as_str(), body.rarity.as_str(), body.unique), ("Kaom's Heart", "Glorious Plate", "Unique", true));
        assert_eq!((body.quality, body.item_level, body.level_req, body.corrupted, body.implicit_count), (Some(20), Some(84), Some(68), true, 1));
        assert_eq!(body.mods, ["+1 to Level of Socketed Gems", "+500 to maximum Life", "Has no Sockets"]);
        assert_eq!(body.influences, ["Shaper"]);
        assert_eq!(body.facts, [("Armour".to_string(), "1500".to_string())]);
        let axe = slot(&build, "Weapon 1");
        assert_eq!(axe.sockets.as_deref(), Some("R-R G"));
        assert_eq!(axe.mods, ["Adds 10 to 20 Physical Damage", "10% increased Attack Speed (crafted)"]);
        assert_eq!(axe.facts, [("Weapon Range".to_string(), "1.3 metres".to_string())]);
        // One skill group per group of linked sockets.
        assert_eq!(build.skill_groups.iter().map(|g| (g.label.as_str(), g.slot.as_deref(), g.main, g.gems.len())).collect::<Vec<_>>(), [("Cyclone of Tumult", Some("Weapon 1"), true, 2), ("Vaal Haste", Some("Weapon 1"), false, 1)]);
        let cyclone = &build.skill_groups[0].gems[0];
        assert_eq!((cyclone.level, cyclone.quality, cyclone.support), (Some(20), 23, false));
        assert!(build.skill_groups[0].gems[1].support);
        let spec = &build.trees[0];
        assert_eq!(spec.nodes, ["6446", "31628", "65744"]);
        assert_eq!(spec.cluster_hash_format, Some(2));
        assert_eq!(spec.mastery_effects, [(12345, 777)]);
        assert_eq!(spec.overrides, [(31628, "Tattoo of the Ngamahu Warrior".to_string(), vec!["+1% to maximum Fire Resistance".to_string()])]);
        assert_eq!(spec.secondary_ascendancy, Some(2));
        assert_eq!(spec.jewels.len(), 1);
        assert_eq!((spec.jewels[0].0, spec.jewels[0].1.name.as_str(), spec.jewels[0].1.base.as_str()), (tree.jewel_slots()[1], "Soul Cut", "Large Cluster Jewel"));
        assert!(build.extras.other.iter().any(|(k, v)| k == "jewel_data.0" && v.contains("JewelStr")));
        // The game's own numbering of cluster passives is used as it is.
        assert!(!build.allocation(0).legacy_cluster_ids);
        // What Path of Building's importer is handed: worn items only, and nothing missing.
        let site: Value = serde_json::from_str(build.extras.site.as_deref().unwrap()).unwrap();
        assert_eq!((site["class"].as_str(), site["level"].as_u64()), (Some("Juggernaut"), Some(93)));
        assert_eq!((site["equipment"].as_array().unwrap().len(), site["jewels"].as_array().unwrap().len()), (3, 1));
        assert!(site["passives"]["items"].is_null() && site["passives"]["quest_stats"].is_array());
        // Without the tree the jewel is kept, unplaced, and the class stays what the site calls it.
        let unplaced = character(Game::Poe1, items, passives, None);
        assert!(unplaced.trees[0].jewels.is_empty());
        assert_eq!(unplaced.extras.spare_items.len(), 1);
        assert_eq!((unplaced.class.as_str(), unplaced.ascendancy), ("Juggernaut", None));
    }

    /// Since 3.29 each modifier is an object that says itself what kind it is (recorded from the
    /// trade API in `testdata/net/poe1_fetch_crafted.json`).
    #[test]
    fn modifiers_that_are_objects() {
        let items = json!({
            "character": {"name": "Zap", "class": "Marauder", "level": 80},
            "items": [{"inventoryId": "Amulet", "frameType": 2, "name": "Pain Locket", "typeLine": "Synthesised Onyx Amulet", "ilvl": 85, "synthesised": true, "fractured": true, "vestigial": true,
                "properties": [{"name": "Quality (Life and Mana Modifiers)", "values": [["+20%", 1]]}],
                "enchantMods": [{"description": "Allocates Heart of Ice", "domain": "enchant"}],
                "implicitMods": [{"description": "+16 to all Attributes", "flags": {"vestigial": true}}],
                "explicitMods": [
                    {"description": "+110 to maximum Life", "flags": {"fractured": true}, "domain": "fractured", "mods": [{"tier": "P2"}]},
                    {"description": "+45% to [Resistances|Fire Resistance]", "domain": "explicit"},
                    {"description": "+30% to Cold Resistance\n5% increased Damage", "flags": {"crafted": true}}
                ]}]
        });
        let build = character(Game::Poe1, items, json!({"hashes": []}), Some(&tree(Game::Poe1)));
        let amulet = slot(&build, "Amulet");
        assert_eq!((amulet.base.as_str(), amulet.implicit_count), ("Onyx Amulet", 2));
        assert_eq!(
            amulet.mods,
            ["Allocates Heart of Ice (enchant)", "+16 to all Attributes (vestigial)", "+110 to maximum Life (fractured)", "+45% to Fire Resistance", "+30% to Cold Resistance (crafted)", "5% increased Damage (crafted)"]
        );
        assert_eq!(amulet.influences, ["Fractured", "Synthesised", "Vestigial"]);
        assert_eq!(amulet.facts, [("Quality (Life and Mana Modifiers)".to_string(), "+20%".to_string())]);
        // Not ascended: the class is the class.
        assert_eq!((build.class.as_str(), build.ascendancy), ("Marauder", None));
    }

    /// The tree of an ascended character has one start, and its route begins there.
    #[test]
    fn an_ascended_character_starts_at_its_class() {
        let tree = tree(Game::Poe1);
        let items = json!({"character": {"name": "Zap", "class": "Juggernaut", "level": 93}, "items": []});
        let build = character(Game::Poe1, items, json!({"hashes": [31628, 9511, 16093, 17988]}), Some(&tree));
        let alloc = build.allocation_in(0, &tree);
        let starts: Vec<_> = TreeLayout::new(&tree, &alloc).nodes.into_iter().filter(|n| n.kind == NodeKind::ClassStart).map(|n| n.name).collect();
        assert_eq!(starts, ["MARAUDER"]);
        let steps: Vec<LevellingStep> = tree.levelling_order(None, &alloc);
        assert_eq!(steps.iter().map(|s| s.ascendancy).collect::<Vec<_>>(), [false, false, true, true], "{steps:?}");
    }

    /// Shaped after what Path of Building 2's ImportTab.lua reads.
    #[test]
    fn a_path_of_exile_2_character() {
        let tree = tree(Game::Poe2);
        let choice = tree.node(60287).unwrap().mastery_effects[1].clone();
        let items = json!({
            "character": {"name": "Pew", "league": "Wraeclast", "class": "Mercenary3", "level": 71},
            "items": [
                {"inventoryId": "Weapon3", "frameType": 2, "name": "Doom Bite", "typeLine": "Bombard Crossbow", "baseType": "Bombard Crossbow", "ilvl": 80,
                 "properties": [{"name": "[Crossbow]", "values": []}, {"name": "[Quality]", "values": [["+20%", 1]]}],
                 "sockets": [{"group": 0, "type": "rune"}, {"group": 1, "type": "rune"}, {"group": 2, "type": "jewel"}],
                 "socketedItems": [
                    {"socket": 0, "typeLine": "Iron Rune", "baseType": "Iron Rune", "frameType": 5},
                    {"socket": 2, "name": "Rune Glare", "typeLine": "Ruby", "baseType": "Ruby", "frameType": 2, "explicitMods": [{"description": "10% increased [Fire] Damage"}]}
                 ],
                 "grantedSkills": [{"name": "Grants Skill", "values": [["Level 11 [Spark]", 0]]}],
                 "runeMods": [{"description": "20% increased [Physical] Damage", "domain": "rune"}],
                 "explicitMods": [{"description": "Adds 10 to 20 [Physical|Physical] Damage", "flags": {"desecrated": true}}]},
                {"inventoryId": "Flask", "x": 2, "frameType": 0, "name": "", "typeLine": "Ruby Charm", "ilvl": 60},
                {"inventoryId": "Chakra", "x": 2, "frameType": 5, "name": "", "typeLine": "Desert Rune", "baseType": "Desert Rune"}
            ],
            "skills": [
                {"typeLine": "Spark", "support": false, "properties": [{"name": "[Level]", "values": [["22", 1]]}, {"name": "", "values": [["20 Levels from Gem", 0]]}, {"name": "[Quality]", "values": [["+20%", 1]]}],
                 "socketedItems": [{"typeLine": "Rapid Attacks I", "support": true, "properties": [{"name": "[Level]", "values": [["1", 0]]}]}]},
                {"typeLine": "Flame Wall", "support": false, "properties": []}
            ]
        });
        let passives = json!({
            "hashes": [20874, 1200, 60287],
            "specialisations": {"set1": [21218], "set2": [], "set3": [58058]},
            "skill_overrides": {"20874": {"name": "Dexterity", "stats": ["+5 to [Dexterity]"]}, "60287": {"name": "Tactical Choice", "stats": [choice.stats[0].clone()]}},
            "items": [{"inventoryId": "PassiveJewels", "x": 0, "frameType": 2, "name": "Storm Eye", "typeLine": "Emerald", "baseType": "Emerald", "ilvl": 70}]
        });
        let build = character(Game::Poe2, items, passives, Some(&tree));
        assert_eq!((build.class.as_str(), build.ascendancy.as_deref()), ("Mercenary", Some("Gemling Legionnaire")));
        assert_eq!(build.item_sets[0].slots.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["Charm 1", "Weapon 1 Set 3", "Weapon 1 Set 3 Jewel Socket 1"]);
        assert_eq!(build.item_sets[0].other, [("Runic Meridians · Body Armour 2".to_string(), "Desert Rune".to_string())]);
        let crossbow = slot(&build, "Weapon 1 Set 3");
        assert_eq!((crossbow.sockets.as_deref(), crossbow.quality, crossbow.runes.as_slice()), (Some("S S J"), Some(20), ["Iron Rune".to_string()].as_slice()));
        assert_eq!(crossbow.mods, ["20% increased Physical Damage (rune)", "Grants Skill: Level 11 Spark", "Adds 10 to 20 Physical Damage (desecrated)"]);
        assert_eq!((build.skill_groups.len(), build.skill_groups[0].main), (2, true));
        let spark = &build.skill_groups[0].gems;
        assert_eq!((spark[0].name.as_str(), spark[0].level, spark[0].quality, spark[1].support), ("Spark", Some(20), 20, true));
        let spec = &build.trees[0];
        assert_eq!(spec.weapon_sets, [(21218, 1), (58058, 3)]);
        assert_eq!(spec.attributes, [(20874, "Dexterity".to_string())]);
        assert_eq!((spec.mastery_effects.as_slice(), spec.overrides.len()), ([(60287, choice.effect)].as_slice(), 0));
        assert_eq!(spec.jewels[0].0, tree.jewel_slots()[0]);
    }
}
