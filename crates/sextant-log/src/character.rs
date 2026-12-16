//! Working out which character in the log is the player's own.
//!
//! `Client.txt` logs level-ups and deaths of everyone in the area, and never says which
//! name is "you". The evidence it does give:
//!
//! * a configured name (the only certain source);
//! * `Name has joined the area.` / `has left the area.` are only ever written about
//!   *other* players;
//! * the reply to `/whois` carries a level and class without waiting for a level-up.
//!
//! [`CharacterIdentity`] combines these: without a configured name it follows the first
//! character seen levelling or dying that has never been seen joining or leaving, and drops
//! that guess the moment the name shows up in a join/leave line.

use crate::event::{EventKind, LogEvent, ServerKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Whether two spellings name the same character. A name typed into the settings may have the
/// wrong case, and nobody plays two characters that differ in nothing else.
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    a == b || a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// What is known about the player's character.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownCharacter {
    /// Character name.
    pub name: String,
    /// Class or ascendancy, once a level-up or `/whois` reply showed it.
    pub class: Option<String>,
    /// Level, once a level-up or `/whois` reply showed it.
    pub level: Option<u32>,
    /// League, from a `/whois` reply.
    pub league: Option<String>,
    /// The name was configured rather than guessed.
    pub configured: bool,
}

/// Decides whether a name in the log is the player's own character.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterIdentity {
    configured: Option<String>,
    /// Names seen in join/leave lines since the last login: certainly not us.
    others: BTreeSet<String>,
    /// The guessed or configured character.
    current: Option<KnownCharacter>,
    /// Every name accepted as ours and not disproved since (several after relogging).
    mine: BTreeSet<String>,
}

impl CharacterIdentity {
    /// Nothing known.
    pub fn new() -> Self {
        Self::default()
    }

    /// Names the player's character (`None` returns to guessing).
    pub fn set_character(&mut self, name: Option<String>) {
        // Un-configuring keeps the character as a guess; another name replaces it.
        if let Some(name) = &name
            && self.current.as_ref().is_some_and(|c| !same_name(&c.name, name))
        {
            self.current = None;
        }
        if let Some(name) = &name {
            self.others.retain(|o| !same_name(o, name));
            self.mine.insert(name.clone());
            if self.current.is_none() {
                self.current = Some(KnownCharacter { name: name.clone(), class: None, level: None, league: None, configured: true });
            }
        }
        if let Some(c) = &mut self.current {
            c.configured = name.is_some();
        }
        self.configured = name;
    }

    /// The configured name.
    pub fn configured(&self) -> Option<&str> {
        self.configured.as_deref()
    }

    /// The player's character as far as known.
    pub fn character(&self) -> Option<&KnownCharacter> {
        self.current.as_ref()
    }

    /// Names seen joining or leaving the area (other players).
    pub fn others(&self) -> impl Iterator<Item = &str> {
        self.others.iter().map(String::as_str)
    }

    /// Whether `name` was accepted as the player's character at some point and not disproved.
    pub fn was_mine(&self, name: &str) -> bool {
        self.mine.contains(name)
    }

    /// Whether `name` is the player's character. Read-only: an unknown name is "maybe"
    /// (`true`) only while nothing is configured or guessed.
    pub fn is_me(&self, name: &str) -> bool {
        match (&self.configured, &self.current) {
            (Some(c), _) => same_name(c, name),
            (None, _) if self.others.contains(name) => false,
            (None, Some(cur)) => cur.name == name,
            (None, None) => true,
        }
    }

    /// Feeds one event. Returns `true` when the event is about the player's own character
    /// (a level-up, death or `/whois` reply naming it).
    pub fn feed(&mut self, ev: &LogEvent) -> bool {
        match &ev.kind {
            EventKind::PlayerJoined { player } | EventKind::PlayerLeft { player } => {
                if !self.configured.as_deref().is_some_and(|c| same_name(c, player)) {
                    self.others.insert(player.clone());
                    self.mine.remove(player);
                    if self.current.as_ref().is_some_and(|c| &c.name == player) {
                        self.current = None; // the guess was a party member
                    }
                }
                false
            }
            EventKind::LevelUp { character, class, level } => {
                if !self.is_me(character) {
                    return false;
                }
                let configured = self.configured.is_some();
                let cur = self.current.get_or_insert_with(|| KnownCharacter { name: character.clone(), class: None, level: None, league: None, configured });
                cur.class = Some(class.clone());
                cur.level = Some(*level);
                self.mine.insert(character.clone());
                true
            }
            EventKind::Death { character } | EventKind::Suicide { character } => {
                if !self.is_me(character) {
                    return false;
                }
                let configured = self.configured.is_some();
                self.current.get_or_insert_with(|| KnownCharacter { name: character.clone(), class: None, level: None, league: None, configured });
                self.mine.insert(character.clone());
                true
            }
            EventKind::Whois { character, level, class, league, .. } => {
                // A reply about a stranger must not create a guess; only a known name counts.
                match &mut self.current {
                    Some(cur) if same_name(&cur.name, character) => {
                        cur.class = Some(class.clone());
                        cur.level = Some(*level);
                        cur.league = Some(league.clone());
                        true
                    }
                    _ => false,
                }
            }
            EventKind::Connecting { server: ServerKind::Login, .. } => {
                // Character selection: another character may be played next.
                self.others.clear();
                if self.configured.is_none() {
                    self.current = None;
                }
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::parse_line;
    use sextant_core::game::Game;

    fn ev(payload: &str) -> LogEvent {
        parse_line(&format!("2026/04/10 22:32:44 2461429000 3ef232c2 [INFO Client 43800] {payload}"), Game::Poe2).unwrap_or_else(|| panic!("unparsed: {payload}"))
    }

    #[test]
    fn party_members_are_ruled_out_by_join_lines() {
        let mut id = CharacterIdentity::new();
        assert!(id.is_me("Anyone"));
        // A friend who was already in the area levels first and is taken for us…
        assert!(id.feed(&ev(": Friend (Monk) is now level 9")));
        assert_eq!(id.character().unwrap().name, "Friend");
        assert!(!id.feed(&ev(": Kiwi (Huntress) is now level 3")));
        // …until the log shows the friend leaving: that can only be someone else.
        assert!(!id.feed(&ev(": Friend has left the area.")));
        assert!(id.character().is_none() && !id.was_mine("Friend"));
        assert!(id.feed(&ev(": Kiwi (Huntress) is now level 4")));
        assert!(!id.feed(&ev(": Friend has been slain.")));
        assert!(id.feed(&ev(": Kiwi has been slain.")));
        let me = id.character().unwrap();
        assert_eq!((me.name.as_str(), me.level, me.class.as_deref(), me.configured), ("Kiwi", Some(4), Some("Huntress"), false));
        assert_eq!(id.others().collect::<Vec<_>>(), vec!["Friend"]);
        // Back at character selection the guess starts over.
        id.feed(&ev("Connected to fra01.login.pathofexile.com in 16ms."));
        assert!(id.character().is_none() && id.was_mine("Kiwi"));
    }

    #[test]
    fn whois_gives_level_and_class_of_the_configured_character() {
        let mut id = CharacterIdentity::new();
        // Real PoE2 /whois reply (poe2campaigntracker). A stranger's reply creates no guess.
        let reply = ev(": PETE_CAMPAIGN_PRAC is a level 1 Sorceress in the Fate of the Vaal league and is currently playing in The Riverbank.");
        assert!(!id.feed(&reply));
        assert!(id.character().is_none());
        id.set_character(Some("PETE_CAMPAIGN_PRAC".into()));
        assert!(id.feed(&reply));
        let me = id.character().unwrap();
        assert_eq!((me.level, me.class.as_deref(), me.league.as_deref(), me.configured), (Some(1), Some("Sorceress"), Some("Fate of the Vaal"), true));
        assert!(!id.is_me("Friend") && id.is_me("PETE_CAMPAIGN_PRAC"));
        // The configured character survives the login screen and cannot be "another player".
        id.feed(&ev("Connected to fra01.login.pathofexile.com in 16ms."));
        id.feed(&ev(": PETE_CAMPAIGN_PRAC has joined the area."));
        assert!(id.is_me("PETE_CAMPAIGN_PRAC"));
        assert!(id.feed(&ev(": PETE_CAMPAIGN_PRAC (Sorceress) is now level 2")));
        id.set_character(None);
        assert!(id.configured().is_none() && !id.character().unwrap().configured);
    }

    #[test]
    fn a_name_typed_in_the_wrong_case_is_the_same_character() {
        let mut id = CharacterIdentity::new();
        id.set_character(Some("pete_campaign_prac".into()));
        assert!(id.feed(&ev(": PETE_CAMPAIGN_PRAC (Sorceress) is now level 2")));
        assert!(id.feed(&ev(": PETE_CAMPAIGN_PRAC has been slain.")));
        // The game's own line about joining cannot make the configured character a stranger.
        id.feed(&ev(": PETE_CAMPAIGN_PRAC has joined the area."));
        assert!(id.is_me("PETE_CAMPAIGN_PRAC") && !id.is_me("PETE_CAMPAIGN_PRAC2") && id.others().next().is_none());
        assert_eq!(id.character().unwrap().level, Some(2));
        assert!(same_name("ÉLODIE", "élodie") && !same_name("Elodie", "Élodie"));
    }
}
