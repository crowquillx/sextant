//! The small things that are neither settings nor game data but should survive a restart:
//! the overlay master switch, the hidden HUD, the stopwatch, who whispered last, and which
//! parts of the active build are shown.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sextant_core::Game;

use super::Engine;
use crate::config::Config;
use crate::ui::model::Tone;

/// A running stopwatch is written this often, so a crash loses at most this much of it.
const RUNNING_STEP: u64 = 30;

/// What of one game's active build is shown. Kept only for the build it was chosen in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeptShown {
    pub build: Option<u64>,
    pub set: Option<usize>,
    pub spec: Option<usize>,
    pub skill_set: Option<usize>,
    pub config_set: Option<usize>,
    pub compare: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub overlays_off: bool,
    pub hud_hidden: bool,
    /// Who whispered last in either game, as versions before 0.1.10 wrote it; read once into
    /// [`Kept::last_whispers`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_whisper: Option<String>,
    /// Who whispered last, per game.
    pub last_whispers: [Option<String>; 2],
    /// Seconds on the stopwatch, once it has been used. It comes back paused.
    pub stopwatch: Option<u64>,
    pub shown: [KeptShown; 2],
    /// The game played last, so a start with neither game in front opens on it rather than on
    /// the other one.
    pub game: Option<Game>,
    /// Market history entries with a star, per game.
    pub stars: [Vec<String>; 2],
}

/// The game played last time, if the state file (or its backup) says. Only reads: a damaged
/// file is dealt with by [`Engine::restore_kept`], which must still find it where it is.
pub fn kept_game() -> Option<Game> {
    let path = kept_path();
    let read = |p: &std::path::Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Kept>(&t).ok());
    read(&path).or_else(|| read(&path.with_file_name("overlay-state.json.bak"))).and_then(|k| k.game)
}

impl Kept {
    /// The last whisperer per game. One from a file that kept a single name for both games
    /// goes to the game played last, where it most likely came from.
    fn whispers(&self) -> [Option<String>; 2] {
        let mut out = self.last_whispers.clone();
        if let (Some(name), true) = (&self.last_whisper, out.iter().all(Option::is_none)) {
            out[self.game.unwrap_or(Game::Poe1) as usize] = Some(name.clone());
        }
        out
    }
}

impl KeptShown {
    /// Indexes mean something only inside the build they were chosen in.
    fn belongs_to(&self, active: Option<u64>) -> bool {
        self.build.is_some() && self.build == active
    }
}

/// The stopwatch value to write: exact when paused, in coarse steps while it runs.
fn written_secs(secs: u64, running: bool, exact: bool) -> u64 {
    if running && !exact { secs / RUNNING_STEP * RUNNING_STEP } else { secs }
}

pub fn kept_path() -> PathBuf {
    Config::state_dir().join("overlay-state.json")
}

impl Engine {
    /// The state as it would be written now. A running stopwatch is rounded down to
    /// [`RUNNING_STEP`] unless `exact`, so that it is not written every second.
    pub(super) fn kept_now(&self, exact: bool) -> Kept {
        let secs = self.stopwatch.elapsed().as_secs();
        let stopwatch = self.stopwatch.view().map(|(_, running)| written_secs(secs, running, exact));
        let shown = Game::ALL.map(|game| {
            let i = game as usize;
            let b = &self.builds;
            match b.library.active[i] {
                Some(id) => KeptShown { build: Some(id), set: b.set[i], spec: b.spec[i], skill_set: b.skill_set[i], config_set: b.config_set[i], compare: b.compare[i] },
                None => KeptShown::default(),
            }
        });
        Kept { overlays_off: !self.enabled, hud_hidden: self.hud_hidden, last_whisper: None, last_whispers: self.last_whisper.clone(), stopwatch, shown, game: Some(self.active), stars: self.stars.clone() }
    }

    /// Puts back what [`Engine::save_kept`] wrote. Called once at start, after the library is loaded.
    pub(super) fn restore_kept(&mut self) {
        let path = kept_path();
        if path.exists() {
            let kept: Kept = crate::store::load(&path, "Overlay state");
            self.apply_kept(kept);
        }
        self.kept_saved = self.kept_now(false);
    }

    pub(super) fn apply_kept(&mut self, kept: Kept) {
        self.enabled = !kept.overlays_off;
        self.hud_hidden = kept.hud_hidden;
        self.last_whisper = kept.whispers();
        self.stars = kept.stars;
        if let Some(secs) = kept.stopwatch {
            self.stopwatch.restore(Duration::from_secs(secs));
        }
        for (i, shown) in kept.shown.into_iter().enumerate() {
            if shown.belongs_to(self.builds.library.active[i]) {
                let b = &mut self.builds;
                (b.set[i], b.spec[i], b.skill_set[i], b.config_set[i], b.compare[i]) = (shown.set, shown.spec, shown.skill_set, shown.config_set, shown.compare);
            }
        }
        if !self.enabled {
            // Otherwise a start with nothing on screen looks like a broken program.
            self.toast("Overlays are off, as you left them. The overlay hotkey turns them back on.", Tone::Neutral, 6);
        }
    }

    /// Writes the state when it differs from what the file holds.
    pub(super) fn save_kept(&mut self, exact: bool) {
        let now = self.kept_now(exact);
        if now != self.kept_saved && crate::store::save_reporting(&kept_path(), "Overlay state", &now, false) {
            self.kept_saved = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tools::Stopwatch;

    #[test]
    fn the_state_round_trips_and_old_files_still_load() {
        let kept = Kept {
            overlays_off: true,
            hud_hidden: true,
            last_whisper: None,
            last_whispers: [None, Some("SomeExile".into())],
            stopwatch: Some(754),
            shown: [KeptShown { build: Some(3), set: Some(1), spec: Some(2), skill_set: None, config_set: Some(0), compare: Some(1) }, KeptShown::default()],
            game: Some(Game::Poe2),
            stars: [vec!["Currency|Divine Orb".into()], Vec::new()],
        };
        let text = serde_json::to_string(&kept).unwrap();
        assert_eq!(serde_json::from_str::<Kept>(&text).unwrap(), kept);
        // A file from a version that knew fewer fields loads with the rest at their defaults.
        let old: Kept = serde_json::from_str(r#"{"hud_hidden":true}"#).unwrap();
        assert_eq!(old, Kept { hud_hidden: true, ..Kept::default() });
        // One whisperer for both games, as 0.1.9 kept it, belongs to the game played last.
        let old: Kept = serde_json::from_str(r#"{"last_whisper":"Buyer","game":"poe2"}"#).unwrap();
        assert_eq!(old.whispers(), [None, Some("Buyer".to_owned())]);
        assert!(!serde_json::to_string(&kept).unwrap().contains("\"last_whisper\""));
    }

    #[test]
    fn choices_follow_their_build_only() {
        let shown = KeptShown { build: Some(3), spec: Some(2), ..KeptShown::default() };
        assert!(shown.belongs_to(Some(3)));
        assert!(!shown.belongs_to(Some(4)), "another build has other stages");
        assert!(!shown.belongs_to(None));
        assert!(!KeptShown::default().belongs_to(None), "nothing was chosen without a build");
    }

    #[test]
    fn a_running_stopwatch_is_written_in_steps_and_comes_back_paused() {
        assert_eq!(written_secs(89, true, false), 60);
        assert_eq!(written_secs(89, true, true), 89, "the last write before exit is exact");
        assert_eq!(written_secs(89, false, false), 89);
        let mut w = Stopwatch::default();
        assert_eq!(w.view(), None, "an unused stopwatch is not shown and not written");
        w.restore(Duration::from_secs(754));
        assert!(!w.running());
        assert_eq!(w.elapsed().as_secs(), 754);
        assert_eq!(w.view().map(|(_, running)| running), Some(false));
    }
}
