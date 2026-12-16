//! Uniques that are not all alike: some drop in several versions, some with modifiers picked at
//! random. The trade site finds them by name whichever version they are, so a price needs the lines
//! that tell the copies apart.
//!
//! `versions/poe1.tsv` and `versions/poe2.tsv` hold them (`tools/gen_unique_versions.py` makes them).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::Game;
use crate::data::{fuzzy_key, template_key};
use crate::item::{ModKind, Modifier, ParsedItem, Rarity};
use crate::stats::{Seg, StatMatch, tokenize};

/// What a modifier of a unique says about the copy it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Says {
    /// Nothing: every copy has it, at most with another roll.
    Nothing,
    /// Which version this is, or one of the modifiers it drew.
    Version,
    /// Which version this is, by its number: `Has 2 Abyssal Sockets`.
    Number,
    /// What the timeless jewel does, by a number that is neither high nor low.
    Seed,
}

/// The lines of a unique that are not simply there or not.
#[derive(Default)]
struct Unique {
    /// By [`line_key`]. Whatever is not here tells the version.
    lines: HashMap<String, Says>,
    /// The versions differ in their implicit modifiers or enchantments.
    implicit: bool,
}

/// A line without its numbers, and without what depends on a roll: the game writes `20% reduced`
/// where a roll from -20 to 20 is negative.
fn line_key(line: &str) -> String {
    let template: String = tokenize(line)
        .into_iter()
        .map(|s| match s {
            Seg::Text(text) => text,
            Seg::Num { .. } => "#".to_string(),
        })
        .collect();
    let words: Vec<String> = fuzzy_key(&template_key(&template))
        .split(' ')
        .map(|w| match w {
            "reduced" => "increased".to_string(),
            "less" => "more".to_string(),
            w => w.to_string(),
        })
        .collect();
    words.join(" ")
}

/// Every unique of the tables, by its name in small letters.
fn uniques(game: Game) -> &'static HashMap<String, Unique> {
    static TABLES: [OnceLock<HashMap<String, Unique>>; 2] = [OnceLock::new(), OnceLock::new()];
    let (table, rows) = match game {
        Game::Poe1 => (&TABLES[0], include_str!("versions/poe1.tsv")),
        Game::Poe2 => (&TABLES[1], include_str!("versions/poe2.tsv")),
    };
    table.get_or_init(|| {
        let mut out: HashMap<String, Unique> = HashMap::new();
        for row in rows.lines() {
            let mut columns = row.split('\t');
            let (Some(name), Some(word), Some(line)) = (columns.next(), columns.next(), columns.next()) else { continue };
            let unique = out.entry(name.to_lowercase()).or_default();
            let says = match word {
                "same" => Says::Nothing,
                "number" => Says::Number,
                "seed" => Says::Seed,
                "implicit" => {
                    unique.implicit = true;
                    continue;
                }
                // `random`: the name is all there is to say.
                _ => continue,
            };
            unique.lines.insert(line_key(line), says);
        }
        out
    })
}

fn versions(item: &ParsedItem) -> Option<&'static Unique> {
    uniques(item.game).get(&item.name.as_deref()?.to_lowercase())
}

/// What modifier `m` of a unique, which the trade site knows as `s`, says about the copy.
pub(crate) fn says(item: &ParsedItem, m: &Modifier, s: &StatMatch) -> Says {
    if item.rarity != Rarity::Unique {
        return Says::Nothing;
    }
    match m.kind {
        ModKind::Mutated | ModKind::Fractured => return Says::Version,
        // What an owner adds. Anointments are enchantments.
        ModKind::Rune | ModKind::Scourge | ModKind::Crucible => return Says::Nothing,
        ModKind::Implicit | ModKind::Enchant => {
            // A vestigial unique has another implicit modifier than its base.
            let drawn = m.kind == ModKind::Implicit && item.flags.vestigial;
            return if drawn || versions(item).is_some_and(|u| u.implicit) { Says::Version } else { Says::Nothing };
        }
        _ => {}
    }
    if let Some(unique) = versions(item) {
        let lines: Vec<Says> = m.text.split('\n').map(|line| unique.lines.get(&line_key(line)).copied().unwrap_or(Says::Version)).collect();
        return [Says::Seed, Says::Number, Says::Version].into_iter().find(|s| lines.contains(s)).unwrap_or(Says::Nothing);
    }
    // Uniques this version of Sextant does not know: one line out of a list of choices, or a
    // modifier with the name of a prefix or suffix.
    let text = s.text.as_str();
    let chosen = s.option.is_some()
        || s.ids[0].contains('|')
        || m.info.as_ref().is_some_and(|i| i.affix.is_some())
        || text.starts_with("Allocates ")
        || text.contains("Added Passive Skill is")
        || text.contains("while affected by ")
        || text.contains("Passives in Radius of");
    if chosen { Says::Version } else { Says::Nothing }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_of_uniques_are_sound() {
        for (game, rows) in [(Game::Poe1, include_str!("versions/poe1.tsv")), (Game::Poe2, include_str!("versions/poe2.tsv"))] {
            for row in rows.lines() {
                let columns: Vec<&str> = row.split('\t').collect();
                let [name, word, line] = columns[..] else { panic!("{row}") };
                let unique = &uniques(game)[&name.to_lowercase()];
                match word {
                    "same" | "number" | "seed" => {
                        assert!(unique.lines.contains_key(&line_key(line)), "{row}");
                        assert!(line.contains('#') || word == "same", "{row}");
                    }
                    "implicit" => assert!(unique.implicit && line.is_empty(), "{row}"),
                    _ => assert!(word == "random" && line.is_empty() && unique.lines.is_empty(), "{row}"),
                }
            }
        }
    }

    #[test]
    fn a_line_is_known_whatever_it_rolled() {
        assert_eq!(line_key("10% reduced Cast Speed"), line_key("#% increased cast speed"));
        assert_eq!(line_key("Has 1 Abyssal Socket"), line_key("has # abyssal sockets"));
        assert_eq!(line_key("-12% to all Elemental Resistances"), line_key("#% to all elemental resistances"));
        assert_ne!(line_key("+12% to Cold Resistance"), line_key("#% to fire resistance"));
    }
}
