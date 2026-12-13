//! User-configurable window recognition.
//!
//! The built-in rules ([`is_game_window`](super::is_game_window)) cover
//! Steam, Proton and plain Wine. Other launchers (Lutris wrappers, Bottles,
//! custom Wine prefixes with a virtual desktop) can give the game window any
//! class at all, so the user can add rules of their own:
//!
//! ```
//! use sextant_platform::windows::{Game, GameMatcher, WindowRule};
//!
//! let matcher = GameMatcher::new(vec![
//!     WindowRule::new(Game::Poe2, Some("lutris-poe2"), None)?,
//!     WindowRule::new(Game::Poe1, Some("explorer.exe"), Some("Path of Exile*"))?,
//! ]);
//! assert_eq!(matcher.classify("Lutris-PoE2", "anything"), Some(Game::Poe2));
//! assert_eq!(matcher.classify("explorer.exe", "Path of Exile - Wine desktop"), Some(Game::Poe1));
//! // Built-in rules still apply after the user's.
//! assert_eq!(matcher.classify("steam_app_238960", ""), Some(Game::Poe1));
//! # Ok::<(), sextant_platform::Error>(())
//! ```

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::windows::{Game, is_game_window};

/// One user rule: windows whose class and title match belong to `game`.
///
/// Patterns are compared case-insensitively after trimming. `*` matches any
/// run of characters (including none); a pattern without `*` must match the
/// whole string. An absent or blank pattern matches anything, but a rule
/// needs at least one pattern.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRule {
    /// The game such a window belongs to.
    pub game: Game,
    /// Pattern for the window class / Wayland app id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Pattern for the window title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl WindowRule {
    /// Builds a rule, rejecting one that would match every window.
    pub fn new(game: Game, class: Option<&str>, title: Option<&str>) -> Result<WindowRule> {
        let rule = WindowRule {
            game,
            class: class.map(str::to_string),
            title: title.map(str::to_string),
        };
        rule.validate()?;
        Ok(rule)
    }

    /// Checks that the rule cannot match every window.
    pub fn validate(&self) -> Result<()> {
        let open = |pattern: &Option<String>| {
            pattern
                .as_deref()
                .is_none_or(|p| p.trim().chars().all(|c| c == '*'))
        };
        if open(&self.class) && open(&self.title) {
            return Err(Error::Parse(
                "a window rule needs a class or a title pattern that is more than `*`: \
                 otherwise every window would count as the game"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Whether a window with this class and title matches.
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        // A blank pattern is no pattern: it passed `validate` as one that matches anything.
        fn pattern(p: &Option<String>) -> Option<&str> {
            p.as_deref().filter(|p| !p.trim().is_empty())
        }
        self.validate().is_ok()
            && pattern(&self.class).is_none_or(|p| glob(p, app_id))
            && pattern(&self.title).is_none_or(|p| glob(p, title))
    }
}

/// Case-insensitive match of `text` against `pattern`, where `*` is a wildcard.
fn glob(pattern: &str, text: &str) -> bool {
    let pattern = pattern.trim().to_lowercase();
    let text = text.trim().to_lowercase();
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) {
        return false;
    }
    let mut rest = &text[first.len()..];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// The user's window rules followed by the built-in ones.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GameMatcher {
    rules: Vec<WindowRule>,
}

impl GameMatcher {
    /// A matcher with the given user rules (earlier rules win). Rules that
    /// would match every window are ignored by [`classify`](Self::classify);
    /// [`invalid_rules`](Self::invalid_rules) lists them.
    pub fn new(rules: Vec<WindowRule>) -> GameMatcher {
        GameMatcher { rules }
    }

    /// The user rules.
    pub fn rules(&self) -> &[WindowRule] {
        &self.rules
    }

    /// Indices of rules that match everything and are therefore ignored.
    pub fn invalid_rules(&self) -> Vec<usize> {
        self.rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.validate().is_err())
            .map(|(index, _)| index)
            .collect()
    }

    /// Which game a window belongs to: the first matching user rule, else
    /// the built-in rules.
    pub fn classify(&self, app_id: &str, title: &str) -> Option<Game> {
        self.rules
            .iter()
            .find(|rule| rule.matches(app_id, title))
            .map(|rule| rule.game)
            .or_else(|| is_game_window(app_id, title))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globbing() {
        assert!(glob("Path of Exile", " path of exile "));
        assert!(!glob("Path of Exile", "Path of Exile 2"));
        assert!(glob("path of exile*", "Path of Exile 2"));
        assert!(glob("*exile*", "Path of Exile 2"));
        assert!(glob("*.exe", "PathOfExile.exe"));
        assert!(!glob("*.exe", "PathOfExile.exe.bak"));
        assert!(glob("a*b*c", "aXbYc"));
        assert!(glob("a*b*c", "abc"));
        assert!(!glob("a*b*c", "acb"));
        assert!(!glob("ab*ab", "ab"));
        assert!(glob("ab*ab", "abab"));
        assert!(glob("", ""));
        assert!(!glob("", "x"));
    }

    #[test]
    fn user_rules_win_and_built_ins_remain() {
        let matcher = GameMatcher::new(vec![
            WindowRule::new(Game::Poe2, Some("steam_app_238960"), None).unwrap(),
            WindowRule::new(Game::Poe1, None, Some("PoE (Lutris)")).unwrap(),
        ]);
        // A user rule can even override a built-in one.
        assert_eq!(matcher.classify("steam_app_238960", ""), Some(Game::Poe2));
        assert_eq!(matcher.classify("lutris", "poe (lutris)"), Some(Game::Poe1));
        assert_eq!(
            matcher.classify("steam_app_2694490", ""),
            Some(Game::Poe2)
        );
        assert_eq!(matcher.classify("firefox", "Path of Exile"), None);
        assert_eq!(GameMatcher::default().classify("gamescope", "Path of Exile"), Some(Game::Poe1));
    }

    #[test]
    fn catch_all_rules_are_rejected_and_ignored() {
        assert!(WindowRule::new(Game::Poe1, None, None).is_err());
        assert!(WindowRule::new(Game::Poe1, Some("*"), Some(" ** ")).is_err());
        assert!(WindowRule::new(Game::Poe1, Some(""), None).is_err());
        // A blank class next to a title is no class, not "a window without a class".
        let rule = WindowRule::new(Game::Poe1, Some("  "), Some("Path of Exile (Lutris)")).unwrap();
        assert!(rule.matches("lutris-wine", "Path of Exile (Lutris)") && rule.matches("", "path of exile (lutris)"));
        assert!(!rule.matches("lutris-wine", "Path of Exile 2"));
        // Deserialised rules bypass the constructor; they must still be inert.
        let matcher: GameMatcher =
            serde_json::from_str(r#"[{"game":"poe1","class":"*"},{"game":"poe2","title":"My PoE2"}]"#)
                .unwrap();
        assert_eq!(matcher.invalid_rules(), vec![0]);
        assert_eq!(matcher.classify("firefox", "news"), None);
        assert_eq!(matcher.classify("anything", "my poe2"), Some(Game::Poe2));
        assert_eq!(
            serde_json::to_string(&matcher).unwrap(),
            r#"[{"game":"poe1","class":"*"},{"game":"poe2","title":"My PoE2"}]"#
        );
    }
}
