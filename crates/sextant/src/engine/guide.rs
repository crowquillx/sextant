//! The levelling guide: which character's route is loaded, the commands that move through it,
//! and the views of it (the HUD card and Tools → Guide).
//!
//! Zone layout pictures are not bundled: the ones the route names belong to another project and
//! carry no licence that would allow shipping them. [`existing_layout_images`] is the hook for a
//! folder of the user's own: when it holds the files the route names for the current zone, they
//! are shown under the step.

use std::path::{Path, PathBuf};

use sextant_core::Game;
use sextant_log::{Bandit, CampaignProgress, CampaignStep, EventKind, GuideStore, LogEvent, RouteOptions, StepRef};

use super::Engine;
use super::guide_edit::{self, MergedStep, RowOp};
use crate::ui::model::*;

/// The setting's spelling of each bandit choice, in `Bandit::ALL` order.
pub const BANDIT_IDS: [&str; 4] = ["kill-all", "alira", "kraityn", "oak"];
pub const BANDIT_LABELS: [&str; 4] = ["Kill all", "Help Alira", "Help Kraityn", "Help Oak"];

pub fn bandit_index(id: &str) -> usize {
    BANDIT_IDS.iter().position(|b| b.eq_ignore_ascii_case(id.trim())).unwrap_or(0)
}

/// `Act 3 · The City of Sarn`.
pub fn act_label(game: Game, act: u8) -> String {
    match sextant_log::route(game).iter().find(|a| a.number == act).map(|a| a.title).filter(|t| !t.is_empty()) {
        Some(title) => format!("Act {act} · {title}"),
        None => format!("Act {act}"),
    }
}

/// The files of `dir` that the route names as layout pictures of an area, in the route's order.
///
/// `dir` may be the folder that holds the pictures itself, or one that has them in a `zones`
/// (Path of Exile) or `zones 2` (Path of Exile 2) folder, or in `poe1` / `poe2`, directly or
/// under `img/GUI/act-decoder`. Nothing is downloaded and nothing is shown for a file that is
/// not there.
pub fn existing_layout_images(dir: &Path, game: Game, area_id: &str) -> Vec<PathBuf> {
    let names = sextant_log::layout_images(game, area_id);
    if names.is_empty() {
        return Vec::new();
    }
    let (zones, short) = match game {
        Game::Poe1 => ("zones", "poe1"),
        Game::Poe2 => ("zones 2", "poe2"),
    };
    let places = [dir.to_path_buf(), dir.join(zones), dir.join(short), dir.join("img/GUI/act-decoder").join(zones)];
    let Some(place) = places.iter().find(|p| names.iter().any(|n| p.join(n).is_file())) else { return Vec::new() };
    names.iter().map(|n| place.join(n)).filter(|p| p.is_file()).collect()
}

pub fn step_tags(step: &CampaignStep) -> Vec<Tag> {
    let mut tags = Vec::new();
    for (on, label, tone) in [
        (step.waypoint, "Waypoint", Tone::Info),
        (step.has_waypoint && !step.waypoint, "Has waypoint", Tone::Neutral),
        (step.trial, "Trial", Tone::Accent),
        (step.lab, "Lab", Tone::Accent),
        (step.quest_reward, "Reward", Tone::Good),
        (step.boss, "Boss", Tone::Bad),
        (step.town, "Town", Tone::Neutral),
        (step.uncertain, "Unverified", Tone::Warn),
    ] {
        if on {
            tags.push(Tag::new(label, tone));
        }
    }
    tags
}

/// Which route variants a step belongs to, when it is not part of all of them:
/// `League start only`, `Rerun only`, `Alira only`, `Not when helping Oak`…
pub fn variant_note(step: &CampaignStep) -> Option<String> {
    let v = step.variants;
    let (fresh, rerun) = (v & 0x0F, v >> 4);
    if fresh == 0x0F && rerun == 0x0F {
        return None;
    }
    let mut parts = Vec::new();
    match (fresh != 0, rerun != 0) {
        (true, false) => parts.push("League start only".to_owned()),
        (false, true) => parts.push("Rerun only".to_owned()),
        _ => {}
    }
    // The bandit choices the step exists for, in either kind of run.
    let bandits = fresh | rerun;
    if bandits != 0x0F && bandits != 0 {
        const NAMES: [&str; 4] = ["Kill all", "Alira", "Kraityn", "Oak"];
        let on: Vec<&str> = (0..4).filter(|i| bandits & (1 << i) != 0).map(|i| NAMES[i]).collect();
        let off: Vec<&str> = (0..4).filter(|i| bandits & (1 << i) == 0).map(|i| NAMES[i]).collect();
        parts.push(if on.len() == 1 { format!("Bandits: {} only", on[0]) } else if off.len() == 1 { format!("Bandits: not {}", off[0]) } else { format!("Bandits: {}", on.join(" or ")) });
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The boss whose death makes the waypoint of `area_id` appear, where there is one.
pub fn waypoint_boss(area_id: &str) -> Option<&'static str> {
    sextant_log::kill_waypoints().iter().find(|(_, areas)| areas.iter().any(|a| a.eq_ignore_ascii_case(area_id))).map(|(boss, _)| *boss)
}

/// What a step's level means for a character of `level`: text and how much it matters.
pub fn step_level(step: &CampaignStep, level: Option<u32>) -> (String, Tone) {
    let mut parts = Vec::new();
    if let Some(area) = step.level {
        parts.push(format!("Area level {area}"));
    }
    let mut tone = Tone::Neutral;
    if let Some((lo, hi)) = step.recommended {
        parts.push(if lo == hi { format!("recommended level {lo}") } else { format!("recommended levels {lo}–{hi}") });
        if let (Some(level), Some((lo, hi))) = (level, step.recommended_levels()) {
            let level = level as f32;
            if level < lo {
                parts.push(format!("you are {} below", plural((lo - level).ceil() as u32, "level")));
                tone = Tone::Warn;
            } else if level > hi {
                parts.push(format!("you are {} above", plural((level - hi).floor().max(1.0) as u32, "level")));
                tone = Tone::Info;
            } else {
                parts.push("you are on level".to_owned());
                tone = Tone::Good;
            }
        }
    }
    (parts.join(" · "), tone)
}

fn plural(n: u32, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The objectives to show of a step as the guide shown has it.
fn tasks_of(merged: &MergedStep, optional: bool) -> Vec<(String, bool, Vec<String>)> {
    merged.visible().filter(|t| optional || !t.optional).map(|t| (t.text.clone(), t.optional, t.hints.clone())).collect()
}

/// Keeps the first of each equal entry: several unnamed rewards of one kind read as one.
fn dedup<T: PartialEq>(list: Vec<T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for item in list {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// What kind of thing an unnamed reward is, from its game path (`Armours/Boots/BootsStrDex6`).
/// The route data names gems only; for the rest the kind is more use than the raw id.
pub fn reward_kind(item: &str) -> String {
    let mut parts = item.rsplit('/');
    let id = parts.next().unwrap_or(item);
    let dir = parts.next().unwrap_or("");
    let kind = match dir {
        "Amulets" | "BanditAmulets" => "Amulet",
        "Belts" => "Belt",
        "Rings" => "Ring",
        "BodyArmours" => "Body armour",
        "Boots" => "Boots",
        "Gloves" => "Gloves",
        "Helmets" => "Helmet",
        "Shields" => "Shield",
        "Flasks" => "Flask",
        "Jewels" => "Jewel",
        "Quivers" => "Quiver",
        "SkillBooks" => "Skill book",
        "Currency" => "Currency",
        "Maps" => "Map",
        "Bows" => "Bow",
        "Claws" => "Claw",
        "Daggers" => "Dagger",
        "Staves" => "Staff",
        "Wands" => "Wand",
        "OneHandAxes" => "One-handed axe",
        "OneHandMaces" => "One-handed mace",
        "OneHandSwords" => "One-handed sword",
        "OneHandThrustingSwords" => "Rapier",
        "TwoHandAxes" => "Two-handed axe",
        "TwoHandMaces" => "Two-handed mace",
        "TwoHandSwords" => "Two-handed sword",
        _ => return id.to_owned(),
    };
    // Armour pieces say which attributes they are for: BootsStrDex6 -> Str/Dex.
    let tail = id.trim_end_matches(|c: char| c.is_ascii_digit());
    let attrs: Vec<&str> = ["Str", "Dex", "Int"].into_iter().filter(|a| tail.ends_with(a) || tail.contains(&format!("{a}Dex")) || tail.contains(&format!("{a}Int"))).collect();
    if attrs.is_empty() || !matches!(dir, "BodyArmours" | "Boots" | "Gloves" | "Helmets" | "Shields") { kind.to_owned() } else { format!("{kind} ({})", attrs.join("/")) }
}

/// The reward offers of a step for `class` (every reward when the class is unknown), less the
/// kinds in `hidden` (see [`guide_edit::reward_shown`]). The quest itself is always listed.
pub fn quest_rewards(step: &CampaignStep, class: &str, hidden: &[String]) -> Vec<QuestRewards> {
    let known = sextant_log::class_bit(class).is_some();
    step.quest_rewards()
        .into_iter()
        .map(|(quest, offer)| {
            let name = |r: &sextant_log::Reward| r.name.map(str::to_owned).unwrap_or_else(|| reward_kind(r.item));
            let wanted = |r: &&sextant_log::Reward| !known || r.for_class(class);
            let choose_all = dedup(offer.quest.iter().filter(wanted).map(|r| (name(r), r.name.is_some(), guide_edit::reward_shown(r, false, hidden))).collect());
            let vendor_all: Vec<(String, bool)> = offer.vendor.iter().filter(wanted).map(|r| (if r.npc.is_empty() || r.npc == offer.npc { name(r) } else { format!("{} ({})", name(r), r.npc) }, guide_edit::reward_shown(r, true, hidden))).collect();
            let hidden = choose_all.iter().filter(|c| !c.2).count() + vendor_all.iter().filter(|v| !v.1).count();
            QuestRewards {
                quest: quest.name.to_owned(),
                npc: offer.npc.to_owned(),
                choose: choose_all.into_iter().filter(|c| c.2).map(|(n, gem, _)| (n, gem)).collect(),
                vendor: vendor_all.into_iter().filter(|v| v.1).map(|(n, _)| n).collect(),
                hidden,
            }
        })
        .collect()
}

/// The HUD's line for each quest reward: what to pick, and how many the filter left out.
pub fn reward_lines(quests: &[QuestRewards]) -> Vec<String> {
    quests
        .iter()
        .filter(|q| !q.choose.is_empty() || q.hidden > 0)
        .map(|q| {
            let picks = q.choose.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ");
            match (picks.is_empty(), q.hidden) {
                (false, 0) => format!("{}: {picks}", q.quest),
                (false, n) => format!("{}: {picks} (+{n} filtered)", q.quest),
                (true, n) => format!("{}: {n} filtered", q.quest),
            }
        })
        .collect()
}

fn where_text(game: Game, state: &sextant_log::GuideState) -> String {
    if state.finished {
        return "Campaign complete".to_owned();
    }
    let progress = CampaignProgress::from_state(state);
    match progress.current() {
        Some(s) => format!("{} · {}", act_label(game, s.act), s.step.zone),
        None => "Not started".to_owned(),
    }
}

/// Changes a saved guide where it stands, for when the loaded one may have followed another
/// character since. Says whether there was one.
fn change_saved(guides: &mut GuideStore, game: Game, name: &str, change: impl Fn(&mut CampaignProgress)) -> bool {
    let Some(mut saved) = guides.load(game, name) else { return false };
    change(&mut saved);
    guides.save(name, &saved);
    true
}

impl Engine {
    /// The route variant chosen in settings.
    pub(super) fn route_options(&self) -> RouteOptions {
        RouteOptions { bandit: Bandit::ALL[bandit_index(&self.cfg.hud.bandit)], league_start: self.cfg.hud.league_start }
    }

    /// Applies a change of the route settings to the guides that are loaded. Characters that
    /// are not being played keep the route they were saved with.
    pub(super) fn apply_guide_config(&mut self) {
        let options = self.route_options();
        if self.logs.route == Some(options) {
            return;
        }
        let first = self.logs.route.is_none();
        self.logs.route = Some(options);
        if first {
            // Start-up: the loaded guides carry their own options.
            return;
        }
        self.set_guide_options(options);
    }

    /// Moves every loaded guide to these route options.
    fn set_guide_options(&mut self, options: RouteOptions) {
        for game in Game::ALL {
            if self.g(game).campaign.options() != options {
                self.change_guide(game, |c| c.set_options(options));
            }
        }
    }

    /// Remembers the loaded guide under its character.
    pub(super) fn store_guide(&mut self, game: Game) {
        let name = self.g(game).log.book.guide_character.clone();
        let progress = self.g(game).campaign.clone();
        if self.logs.guides.get(game, &name) != Some(&progress.state()) {
            self.logs.guides.save(&name, &progress);
            self.logs.guides_dirty = true;
        }
    }

    /// Remembers the loaded guide, unless what moved it may be another character's steps.
    pub(super) fn store_played_guide(&mut self, game: Game) {
        let ctx = self.g(game);
        if ctx.log.book.guide_is_played(&ctx.session) {
            self.store_guide(game);
        }
    }

    /// Changes how the loaded guide runs, not where it stands.
    fn change_guide(&mut self, game: Game, change: impl Fn(&mut CampaignProgress)) {
        change(&mut self.g_mut(game).campaign);
        let book = &self.g(game).log.book;
        if book.guide_is_played(&self.g(game).session) {
            self.store_guide(game);
        } else {
            let name = book.guide_character.clone();
            self.logs.guides_dirty |= change_saved(&mut self.logs.guides, game, &name, change);
        }
    }

    /// Makes the loaded guide the one of the character being played.
    pub(super) fn sync_guide(&mut self, game: Game) {
        let Some(name) = self.g(game).session.character().map(|c| c.name.clone()) else { return };
        let loaded = self.g(game).log.book.guide_character.clone();
        if name == loaded {
            return;
        }
        let area = self.g(game).session.current_area().and_then(|a| a.area_id.clone());
        let saved = self.logs.guides.load(game, &name);
        if loaded.is_empty() {
            // The guide ran without a name until the log showed who is playing. A character
            // that was started in this guide keeps it; otherwise the further of the two wins.
            let fresh = self.g(game).log.book.guide_fresh;
            if let Some(saved) = saved.filter(|s| !fresh && s.position() > self.g(game).campaign.position()) {
                self.g_mut(game).campaign = saved;
            }
            self.logs.guides.remove(game, "");
        } else {
            // The loaded guide was kept at every step its character was known to take; what
            // moved it since (zones after a login, before the log named who plays) is the
            // next character's, and is not stored under the old name.
            let mut next = saved.unwrap_or_else(|| CampaignProgress::with_options(game, self.route_options()));
            if let Some(area) = &area
                && next.auto_resync()
            {
                next.resync_to_area(area);
            }
            self.g_mut(game).campaign = next;
        }
        let book = &mut self.g_mut(game).log.book;
        book.guide_character = name;
        book.guide_fresh = false;
        self.g_mut(game).log.touch();
        self.store_guide(game);
    }

    /// A new character: the route's first area is entered while nobody is known to be playing
    /// (the client forgets the character at the login screen) and the loaded guide is far along.
    pub(super) fn guide_new_character(&mut self, game: Game, ev: &LogEvent) {
        if !matches!(ev.kind, EventKind::AreaGenerated { .. } | EventKind::AreaEntered { .. }) {
            return;
        }
        let ctx = self.g(game);
        if ctx.session.character().is_some() || ctx.campaign.position() <= 2 {
            return;
        }
        let Some(area) = ctx.session.current_area().and_then(|a| a.area_id.clone()) else { return };
        let options = self.route_options();
        let fresh = CampaignProgress::with_options(game, options);
        if !fresh.steps().first().is_some_and(|s| s.step.area_id.eq_ignore_ascii_case(&area)) {
            return;
        }
        self.store_played_guide(game);
        let ctx = self.g_mut(game);
        ctx.campaign = fresh;
        ctx.campaign.feed(ev);
        ctx.log.book.guide_character = String::new();
        ctx.log.book.guide_fresh = true;
        ctx.log.touch();
        self.toast("New character: the guide starts from the beginning.", crate::ui::model::Tone::Info, 5);
    }

    fn guide_changed(&mut self, game: Game) {
        self.store_guide(game);
        self.show_guide(game);
    }

    fn show_guide(&mut self, game: Game) {
        self.g_mut(game).log.touch();
        self.refresh_hud();
        self.refresh_log_panel();
    }

    pub(super) fn guide_step(&mut self, by: i32) {
        let game = self.active;
        let c = &mut self.g_mut(game).campaign;
        if by < 0 { c.back() } else { c.advance() }
        self.guide_changed(game);
    }

    pub(super) fn guide_act(&mut self, act: u8) {
        let game = self.active;
        if !self.g_mut(game).campaign.set_act(act) {
            self.toast(format!("The route has no Act {act}."), Tone::Warn, 3);
        }
        self.guide_changed(game);
    }

    pub(super) fn guide_reset(&mut self) {
        let game = self.active;
        self.g_mut(game).campaign.reset();
        self.guide_changed(game);
    }

    pub(super) fn guide_jump(&mut self, pos: usize) {
        let game = self.active;
        self.g_mut(game).campaign.set_position(pos);
        self.guide_changed(game);
    }

    pub(super) fn guide_here(&mut self) {
        let game = self.active;
        let area = self.g(game).session.current_area().and_then(|a| a.area_id.clone());
        match area {
            Some(area) if self.g_mut(game).campaign.resync_to_area(&area) => {}
            Some(_) => self.toast("The area you are in is not a step of the route.", Tone::Warn, 4),
            None => self.toast("The game log has not recorded an area yet.", Tone::Warn, 4),
        }
        self.guide_changed(game);
    }

    pub(super) fn guide_auto_resync(&mut self, on: bool) {
        let game = self.active;
        self.change_guide(game, |c| c.set_auto_resync(on));
        self.show_guide(game);
    }

    /// The route variant was picked in the panel: it becomes the setting too.
    pub(super) fn guide_options(&mut self, bandit: usize, league_start: bool) {
        let game = self.active;
        // Only Path of Exile has bandits: the other game's panel has no choice to send.
        if game == Game::Poe1 {
            self.cfg.hud.bandit = BANDIT_IDS[bandit.min(BANDIT_IDS.len() - 1)].to_owned();
        }
        self.cfg.hud.league_start = league_start;
        self.save_settings();
        let options = self.route_options();
        self.logs.route = Some(options);
        // Both games' loaded guides follow, as they do when Settings changes the options.
        self.set_guide_options(options);
        self.show_guide(game);
    }

    pub(super) fn guide_forget(&mut self, name: String) {
        let game = self.active;
        if self.logs.guides.remove(game, &name).is_some() {
            self.logs.guides_dirty = true;
            self.toast(format!("Cleared saved guide progress for {}.", if name.is_empty() { "the unnamed character" } else { &name }), Tone::Neutral, 3);
        }
        self.refresh_log_panel();
    }

    /// A step as the guide shown for `game` has it.
    pub(super) fn guide_merge(&self, game: Game, s: &StepRef) -> MergedStep {
        let edit = self.logs.book.selected(game).and_then(|g| g.areas.get(&guide_edit::step_key(game, s)));
        guide_edit::merge(s.step, edit)
    }

    /// Something about the user's guides changed: save soon and show it. Progress is untouched.
    fn guide_book_changed(&mut self) {
        self.logs.book_dirty = true;
        self.refresh_hud();
        self.refresh_log_panel();
    }

    pub(super) fn guide_select(&mut self, id: Option<String>) {
        self.logs.book.select(self.active, id.as_deref());
        self.guide_book_changed();
    }

    /// A new guide of the user's own, starting as a copy of the one shown.
    pub(super) fn guide_new(&mut self) {
        let game = self.active;
        let (name, areas) = match self.logs.book.selected(game) {
            Some(g) => (format!("{} copy", g.name), g.areas.clone()),
            None => ("My guide".to_owned(), Default::default()),
        };
        match self.logs.book.add(game, &name, areas) {
            Some(g) => {
                let name = g.name.clone();
                self.toast(format!("Created “{name}”. Edit any step with Edit; the built-in route stays unchanged."), Tone::Good, 4);
            }
            None => self.toast(format!("You have {} guides already; delete one first.", guide_edit::MAX_GUIDES), Tone::Warn, 4),
        }
        self.guide_book_changed();
    }

    pub(super) fn guide_rename(&mut self, name: String) {
        let game = self.active;
        let Some(id) = self.logs.book.selected(game).map(|g| g.id.clone()) else { return };
        let name = self.logs.book.unique_name(game, &guide_edit::clean(&name, guide_edit::MAX_NAME), Some(&id));
        if let Some(g) = self.logs.book.selected_mut(game) {
            g.name = name;
        }
        self.guide_book_changed();
    }

    pub(super) fn guide_delete(&mut self) {
        let Some(id) = self.logs.book.selected(self.active).map(|g| g.id.clone()) else { return };
        if let Some(g) = self.logs.book.remove(&id) {
            self.toast(format!("Deleted “{}”. Switched back to the built-in route.", g.name), Tone::Neutral, 4);
        }
        self.guide_book_changed();
    }

    /// Copies the guide shown as a code (see [`guide_edit::encode`]).
    pub(super) fn guide_export(&mut self) {
        let Some(g) = self.logs.book.selected(self.active) else {
            return self.toast("The built-in route has nothing to share: create a custom guide first.", Tone::Warn, 4);
        };
        let (code, name) = (guide_edit::encode(g), g.name.clone());
        match self.clipboard.as_ref().map(|cb| cb.set_text(&code)) {
            Some(Ok(())) => self.toast(format!("Copied “{name}” as a code. Import it under Tools → Guide."), Tone::Good, 4),
            Some(Err(e)) => self.toast(format!("Could not copy: {e}"), Tone::Bad, 4),
            None => self.toast("Clipboard is unavailable. See Settings → System for details.", Tone::Bad, 4),
        }
    }

    /// Adds the guide in the code on the clipboard, checked whole before anything is kept.
    pub(super) fn guide_import(&mut self) {
        let game = self.active;
        let text = self.clipboard.as_ref().and_then(|cb| cb.get_text().ok().flatten()).unwrap_or_default();
        if !guide_edit::is_code(&text) {
            return self.toast("No guide code found on the clipboard; guide codes start with “sextant-guide:”.", Tone::Warn, 4);
        }
        let (name, areas) = match guide_edit::decode(&text, game) {
            Ok(read) => read,
            Err(e) => return self.toast(e, Tone::Warn, 5),
        };
        let unknown = areas.keys().filter(|k| guide_edit::find_step(game, k).is_none()).count();
        match self.logs.book.add(game, &name, areas) {
            Some(g) => {
                let name = g.name.clone();
                let note = match unknown {
                    0 => String::new(),
                    1 => " 1 area is not in this version's route; it is kept for a later version.".to_owned(),
                    n => format!(" {n} areas are not in this version's route; they are kept for a later version."),
                };
                self.toast(format!("Added “{name}”.{note}"), Tone::Good, 5);
            }
            None => self.toast(format!("You have {} guides already; delete one first.", guide_edit::MAX_GUIDES), Tone::Warn, 4),
        }
        self.guide_book_changed();
    }

    /// Shows a step in the editor (`None`: the current step). The character stays where it is.
    pub(super) fn guide_browse(&mut self, pos: Option<usize>) {
        let game = self.active;
        self.logs.browse[game as usize] = pos.and_then(|p| self.g(game).campaign.steps().get(p).map(|s| guide_edit::step_key(game, s)));
        self.refresh_log_panel();
    }

    /// Keeps the editor on the step being typed into; nothing changes when it is already on
    /// a step browsed to.
    pub(super) fn guide_pin(&mut self, key: String) {
        let game = self.active;
        if self.logs.browse[game as usize].is_none() {
            self.logs.browse[game as usize] = Some(key);
            self.refresh_log_panel();
        }
    }

    /// Changes the edit of one area in the guide of the user's own that is shown; the shipped
    /// route is never changed, so editing it first makes a guide of the user's own.
    fn guide_edit_area(&mut self, key: &str, change: impl FnOnce(&CampaignStep, Option<&guide_edit::AreaEdit>) -> Option<guide_edit::AreaEdit>) {
        let game = self.active;
        let Some(step) = guide_edit::find_step(game, key) else { return };
        if self.logs.book.selected(game).is_none() {
            let Some(name) = self.logs.book.add(game, "My guide", Default::default()).map(|g| g.name.clone()) else {
                return self.toast(format!("You have {} guides already; delete one first.", guide_edit::MAX_GUIDES), Tone::Warn, 4);
            };
            self.toast(format!("Your edits go into a custom guide, “{name}”. The built-in route stays unchanged."), Tone::Info, 5);
        }
        let Some(g) = self.logs.book.selected_mut(game) else { return };
        match change(step.step, g.areas.get(key)) {
            Some(edit) if g.areas.len() < guide_edit::MAX_AREAS || g.areas.contains_key(key) => {
                g.areas.insert(key.to_owned(), edit);
            }
            Some(_) => {
                return self.toast(format!("This guide already has edits for {} areas; that edit was not kept.", guide_edit::MAX_AREAS), Tone::Warn, 5);
            }
            None => {
                g.areas.remove(key);
            }
        }
        self.guide_book_changed();
    }

    pub(super) fn guide_note(&mut self, key: String, text: String) {
        self.guide_edit_area(&key, |_, edit| guide_edit::edit_note(edit, &text));
    }

    pub(super) fn guide_edit_rows(&mut self, key: String, op: RowOp) {
        self.guide_edit_area(&key, |step, edit| guide_edit::edit_rows(step, edit, &op));
    }

    pub(super) fn guide_restore_area(&mut self, key: String) {
        if let Some(g) = self.logs.book.selected_mut(self.active) {
            g.areas.remove(&key);
        }
        self.guide_book_changed();
    }

    /// Shows or hides a kind of quest reward in the guide and on the HUD.
    pub(super) fn guide_rewards(&mut self, kind: String, shown: bool) {
        if !guide_edit::REWARD_FILTERS.iter().any(|(id, _)| *id == kind) {
            return;
        }
        let hidden = &mut self.cfg.hud.hide_rewards;
        hidden.retain(|h| *h != kind);
        if !shown {
            hidden.push(kind);
        }
        self.save_settings();
        self.refresh_hud();
        self.refresh_log_panel();
    }

    /// The character's class, empty when the log has not shown it.
    pub(super) fn character_class(&self, game: Game) -> String {
        let ctx = self.g(game);
        ctx.level.character().map(|c| c.class.clone()).filter(|c| !c.is_empty()).or_else(|| ctx.session.character().and_then(|c| c.class.clone())).unwrap_or_default()
    }

    /// Whether the guide card belongs on screen: in a zone or town of the campaign, and in the
    /// area of the step being played even when that is not one (Aspirants' Plaza, the endgame
    /// town the route ends in). Not once the route is finished, and not before an area is known.
    pub(super) fn guide_in_area(&self, game: Game) -> bool {
        let ctx = self.g(game);
        let Some(area) = ctx.session.current_area().filter(|_| !ctx.campaign.finished()) else { return false };
        let at_step = ctx.campaign.current().is_some_and(|cur| match &area.area_id {
            Some(id) => sextant_log::normalize_area_id(id).eq_ignore_ascii_case(cur.step.area_id),
            None => area.name == cur.step.zone,
        });
        at_step || area.area_id.as_deref().is_some_and(|id| sextant_log::is_campaign_area(game, id))
    }

    /// The guide card of the HUD.
    pub(super) fn hud_guide(&self, view: &mut HudView) {
        let game = self.active;
        let hud = &self.cfg.hud;
        let ctx = self.g(game);
        let level = self.character_level(game);
        let class = self.character_class(game);
        let current = ctx.campaign.current();
        if let Some(cur) = current {
            view.act = act_label(game, cur.act);
            view.progress = format!("{} / {}", ctx.campaign.position() + 1, ctx.campaign.len());
            (view.step_level, view.step_level_tone) = step_level(cur.step, level);
        } else if ctx.campaign.finished() {
            view.act = "Campaign complete".into();
        }
        let steps = current.into_iter().chain(ctx.campaign.upcoming(6).iter().copied());
        for (i, s) in steps.enumerate() {
            if i > 0 && s.step.optional && !hud.optional_steps {
                continue;
            }
            if view.steps.len() >= 4 {
                break;
            }
            // The step being played is spelled out; later ones are only named.
            let merged = self.guide_merge(game, &s);
            let tasks = if i == 0 { tasks_of(&merged, hud.optional_steps) } else { Vec::new() };
            let objective = merged.objective(s.step);
            let text = if i == 0 && !tasks.is_empty() {
                s.step.zone.to_owned()
            } else if i == 0 {
                objective
            } else {
                format!("{} · {objective}", s.step.zone)
            };
            let (note, rewards) = if i == 0 { (merged.note.clone(), reward_lines(&quest_rewards(s.step, &class, &hud.hide_rewards))) } else { (String::new(), Vec::new()) };
            view.steps.push(GuideStep { text, zone: s.step.zone.to_owned(), current: i == 0, done: false, optional: s.step.optional, tags: step_tags(s.step), tasks, note, rewards });
        }
        if let Some(level) = level {
            view.gems = self.upcoming_gems(game, level);
        }
    }

    /// Decodes the user's layout pictures of an area and returns their registry keys.
    fn layout_keys(&mut self, game: Game, area_id: &str) -> (Vec<String>, String) {
        let Some(dir) = self.cfg.hud.layout_dir.clone() else { return (Vec::new(), String::new()) };
        let wanted = sextant_log::layout_images(game, area_id).len();
        if wanted == 0 {
            return (Vec::new(), String::new());
        }
        if !dir.is_dir() {
            return (Vec::new(), format!("The layout picture folder {} does not exist.", dir.display()));
        }
        let files = existing_layout_images(&dir, game, area_id);
        if files.is_empty() {
            let msg = if wanted == 1 {
                format!("The route names 1 layout picture for this area; it was not found in {}.", dir.display())
            } else {
                format!("The route names {} for this area; none of them were found in {}.", plural(wanted as u32, "layout picture"), dir.display())
            };
            return (Vec::new(), msg);
        }
        let mut keys = Vec::new();
        let mut failed = Vec::new();
        for file in &files {
            let key = file.display().to_string();
            if !crate::ui::panel_log::has_layout(&key) {
                let cache = self.logs.images.get_or_insert_with(|| rune::ImageCache::new(std::sync::Arc::new(|| {})));
                let image = cache.file_scaled(file, 360.0, 2.0);
                match image.wait() {
                    Ok(_) => crate::ui::panel_log::put_layout(&key, image.pixels().clone()),
                    Err(e) => {
                        failed.push(format!("{}: {e}", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
                        continue;
                    }
                }
            }
            keys.push(key);
        }
        let note = if failed.is_empty() { format!("{} of {} from {}", keys.len(), wanted, dir.display()) } else { format!("Could not read {}", failed.join("; ")) };
        (keys, note)
    }

    /// Tools → Guide.
    pub(super) fn guide_panel_view(&mut self, game: Game) -> GuidePanelView {
        let area_id = self.g(game).campaign.current().map(|s| s.step.area_id.to_owned());
        let (images, images_note) = match &area_id {
            Some(id) => self.layout_keys(game, id),
            None => (Vec::new(), String::new()),
        };
        let ctx = self.g(game);
        let c = &ctx.campaign;
        let level = self.character_level(game);
        let class = self.character_class(game);
        let name = ctx.log.book.guide_character.clone();
        let character = match (name.is_empty(), level, class.is_empty()) {
            (true, _, _) => "No character named yet: the guide follows whoever is playing".to_owned(),
            (false, Some(l), false) => format!("{name} · level {l} {class}"),
            (false, Some(l), true) => format!("{name} · level {l}"),
            (false, None, false) => format!("{name} · {class}"),
            (false, None, true) => name.clone(),
        };
        let current = c.current();
        // The step the editor shows: browsed to, else the current one. Browsing shows its act
        // without moving the character.
        let browse_key = self.logs.browse[game as usize].clone();
        let browsed = browse_key.as_deref().and_then(|k| c.steps().iter().position(|s| guide_edit::step_key(game, s) == k));
        let edited = browsed.map(|i| c.steps()[i]).or(current);
        let shown_act = edited.map(|s| s.act).or_else(|| c.steps().last().map(|s| s.act)).unwrap_or(1);
        let mut acts: Vec<(u8, String, bool)> = Vec::new();
        for s in c.steps() {
            if acts.last().is_none_or(|a| a.0 != s.act) {
                let title = sextant_log::route(game).iter().find(|a| a.number == s.act).map(|a| a.title).unwrap_or("");
                acts.push((s.act, title.to_owned(), s.act == shown_act));
            }
        }
        let pos = c.position();
        let editing = edited.map(|s| guide_edit::step_key(game, &s));
        let row = |i: usize, s: &StepRef| {
            let merged = self.guide_merge(game, s);
            let key = guide_edit::step_key(game, s);
            GuideRow {
                pos: i,
                zone: s.step.zone.to_owned(),
                objective: merged.objective(s.step),
                level: s.step.level.map(|l| l.to_string()).unwrap_or_default(),
                state: if c.finished() || i < pos { 0 } else if i == pos { 1 } else { 2 },
                optional: s.step.optional,
                tags: step_tags(s.step),
                edited: merged.edited,
                browsed: browse_key.is_some() && editing.as_deref() == Some(key.as_str()),
                key,
            }
        };
        let steps = c.steps().iter().enumerate().filter(|(_, s)| s.act == shown_act).map(|(i, s)| row(i, s)).collect();
        let here = ctx
            .session
            .current_area()
            .filter(|a| a.area_id.as_deref().is_some_and(|id| current.is_none_or(|s| !s.step.area_id.eq_ignore_ascii_case(id)) && c.steps().iter().any(|s| s.step.area_id.eq_ignore_ascii_case(id))))
            .map(|a| a.name.clone())
            .unwrap_or_default();
        let prefix = format!("{}:", game.short());
        let saved = self
            .logs
            .guides
            .characters
            .iter()
            .filter_map(|(key, state)| key.strip_prefix(&prefix).map(|n| (n.to_owned(), state)))
            .filter(|(n, _)| *n != name)
            .map(|(n, state)| (n, where_text(game, state)))
            .collect();
        let mut view = GuidePanelView {
            character,
            class: if sextant_log::class_bit(&class).is_some() { class.clone() } else { String::new() },
            acts,
            progress: if c.finished() { format!("All {} steps done", c.len()) } else { format!("Step {} of {} · {:.0}%", pos + 1, c.len(), c.fraction() * 100.0) },
            fraction: c.fraction(),
            finished: c.finished(),
            bandit: (game == Game::Poe1).then(|| Bandit::ALL.iter().position(|b| *b == c.options().bandit).unwrap_or(0)),
            league_start: c.options().league_start,
            auto_resync: c.auto_resync(),
            here,
            steps,
            saved,
            images,
            images_note,
            start_gems: sextant_log::class_start_gems(&class).map(|(a, b)| (a.name.to_owned(), b.name.to_owned())),
            guides: self.logs.book.guides.iter().filter(|g| g.game == game).map(|g| (g.id.clone(), g.name.clone())).collect(),
            guide: self.logs.book.selected(game).map(|g| g.id.clone()),
            // Only the Path of Exile route has reward data to filter.
            rewards: guide_edit::REWARD_FILTERS.iter().filter(|_| game == Game::Poe1).map(|(id, label)| ((*id).to_owned(), (*label).to_owned(), !self.cfg.hud.hide_rewards.iter().any(|h| h == id))).collect(),
            ..GuidePanelView::default()
        };
        if let Some(s) = edited {
            let merged = self.guide_merge(game, &s);
            let at = c.steps().iter().position(|o| o.act == s.act && o.index == s.index).unwrap_or(0);
            view.edit = Some(GuideEditView {
                key: guide_edit::step_key(game, &s),
                zone: s.step.zone.to_owned(),
                place: format!("{} · step {} of {}", act_label(game, s.act), at + 1, c.len()),
                current: current.is_some_and(|cur| cur.act == s.act && cur.index == s.index),
                note: merged.note.clone(),
                rows: merged.tasks.iter().map(|t| GuideEditRow { text: t.text.clone(), custom: matches!(t.id, guide_edit::TaskId::Custom(_)), hidden: t.hidden, optional: t.optional }).collect(),
                missing: merged.missing,
                edited: merged.edited,
            });
        }
        if let Some(cur) = current {
            view.zone = cur.step.zone.to_owned();
            (view.level, view.level_tone) = step_level(cur.step, level);
            view.tags = step_tags(cur.step);
            if cur.step.optional {
                view.tags.insert(0, Tag::new("Optional", Tone::Neutral));
            }
            if let Some(note) = variant_note(cur.step) {
                view.tags.push(Tag::new(note, Tone::Neutral));
            }
            if let Some(boss) = waypoint_boss(cur.step.area_id) {
                view.tags.push(Tag::new(format!("Waypoint appears after {boss}"), Tone::Info));
            }
            view.side_zones = cur.step.side_zones.iter().map(|z| (*z).to_owned()).collect();
            let merged = self.guide_merge(game, &cur);
            view.objective = merged.objective(cur.step);
            view.tasks = tasks_of(&merged, true);
            view.note = merged.note;
            view.quests = quest_rewards(cur.step, &class, &self.cfg.hud.hide_rewards);
            view.recipes = cur.step.recipes.iter().map(|r| (*r).to_owned()).collect();
        }
        if let Some(level) = level {
            view.build_gems = self.upcoming_gems(game, level);
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_log::steps_for;

    #[test]
    fn a_route_change_leaves_a_saved_guide_where_it_stands() {
        let mut saved = CampaignProgress::new(Game::Poe1);
        assert!(saved.set_act(3));
        let mut store = GuideStore::default();
        store.save("Alva", &saved);
        let options = RouteOptions { league_start: !saved.options().league_start, ..saved.options() };
        assert!(change_saved(&mut store, Game::Poe1, "Alva", |c| c.set_options(options)));
        let state = store.get(Game::Poe1, "Alva").unwrap();
        assert_eq!((state.act, state.options), (3, options));
        assert!(!change_saved(&mut store, Game::Poe1, "Zana", |c| c.set_options(options)));
        assert_eq!(store.characters.len(), 1);
    }

    #[test]
    fn a_guide_survives_the_state_file_per_character() {
        let options = RouteOptions { bandit: Bandit::Alira, league_start: false };
        let mut a = CampaignProgress::with_options(Game::Poe1, options);
        assert!(a.set_act(3));
        a.advance();
        a.set_auto_resync(false);
        let mut b = CampaignProgress::new(Game::Poe2);
        b.advance();
        let mut store = GuideStore::default();
        store.save("Mira", &a);
        store.save("Mira", &b);
        store.save("", &CampaignProgress::new(Game::Poe1));
        // Through the same JSON the state file holds.
        let text = serde_json::to_string_pretty(&store).unwrap();
        let back: GuideStore = serde_json::from_str(&text).unwrap();
        assert_eq!(back, store);
        let a2 = back.load(Game::Poe1, "Mira").unwrap();
        assert_eq!(a2.state(), a.state());
        assert_eq!(a2.options(), options);
        assert_eq!(a2.position(), a.position());
        assert!(!a2.auto_resync());
        assert_eq!(a2.current().map(|s| s.act), Some(3));
        assert_eq!(back.load(Game::Poe2, "Mira").unwrap().position(), 1, "the same name in the other game is another guide");
        assert!(back.load(Game::Poe1, "Nobody").is_none());
        let mut back = back;
        assert!(back.remove(Game::Poe1, "Mira").is_some());
        assert!(back.load(Game::Poe1, "Mira").is_none());
        assert!(back.load(Game::Poe2, "Mira").is_some());
    }

    #[test]
    fn options_acts_and_reset_move_the_guide() {
        let mut c = CampaignProgress::new(Game::Poe1);
        let all = c.len();
        assert_eq!(all, steps_for(Game::Poe1, RouteOptions::default()).len());
        assert!(c.set_act(2));
        assert_eq!(c.current().unwrap().act, 2);
        // Another variant is another list of steps, and the guide stays in its act.
        c.set_options(RouteOptions { bandit: Bandit::Oak, league_start: false });
        assert_eq!(c.len(), steps_for(Game::Poe1, RouteOptions { bandit: Bandit::Oak, league_start: false }).len());
        assert_eq!(c.current().unwrap().act, 2);
        assert!(!c.set_act(99));
        c.reset();
        assert_eq!(c.position(), 0);
        assert!(!c.finished());
        // Jumping to the area the character stands in.
        let target = c.steps()[5].step.area_id;
        assert!(c.resync_to_area(target));
        assert!(c.current().unwrap().step.area_id.eq_ignore_ascii_case(target));
        assert!(!c.resync_to_area("NotAnArea"));
    }

    #[test]
    fn steps_say_which_variants_they_belong_to() {
        let steps: Vec<&CampaignStep> = sextant_log::route(Game::Poe1).iter().flat_map(|a| a.steps.iter()).collect();
        assert!(steps.iter().any(|s| variant_note(s).is_none()), "most steps are in every variant");
        let mut notes: Vec<String> = steps.iter().filter_map(|s| variant_note(s)).collect();
        notes.sort();
        notes.dedup();
        assert!(notes.iter().any(|n| n.contains("League start only")), "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("Bandits:")), "{notes:?}");
        // A note never contradicts the route the step is in.
        for s in &steps {
            let Some(note) = variant_note(s) else { continue };
            let league_start = RouteOptions { bandit: Bandit::KillAll, league_start: true };
            if note.contains("Rerun only") {
                assert!(Bandit::ALL.iter().all(|b| !s.in_route(RouteOptions { bandit: *b, ..league_start })), "{note}");
            }
            if note.contains("Bandits: Alira only") {
                assert!(!s.in_route(league_start) && !s.in_route(RouteOptions { bandit: Bandit::Oak, league_start: false }), "{note}");
            }
        }
        // Waypoints that only appear after a boss are named by that boss.
        let (boss, areas) = sextant_log::kill_waypoints().first().expect("the table is not empty");
        assert_eq!(waypoint_boss(&areas[0].to_uppercase()), Some(*boss));
        assert_eq!(waypoint_boss("NotAnArea"), None);
    }

    #[test]
    fn settings_spell_every_bandit() {
        assert_eq!(BANDIT_IDS.len(), Bandit::ALL.len());
        for (i, id) in BANDIT_IDS.iter().enumerate() {
            assert_eq!(bandit_index(id), i);
        }
        assert_eq!(bandit_index("nonsense"), 0, "an unknown value is the default, kill all");
        assert_eq!(bandit_index(&crate::config::Config::default().hud.bandit), 0);
    }

    #[test]
    fn rewards_are_filtered_by_class_and_shown_whole_without_one() {
        let step = sextant_log::route(Game::Poe1).iter().flat_map(|a| a.steps.iter()).find(|s| s.quest_rewards().iter().any(|(_, o)| o.quest.len() > 3 && o.quest.iter().any(|r| r.classes != 0x7F))).expect("a step with class-specific rewards");
        let all: usize = quest_rewards(step, "", &[]).iter().map(|q| q.choose.len()).sum();
        let witch: usize = quest_rewards(step, "Witch", &[]).iter().map(|q| q.choose.len()).sum();
        let necro: usize = quest_rewards(step, "Necromancer", &[]).iter().map(|q| q.choose.len()).sum();
        let unknown: usize = quest_rewards(step, "Huntress", &[]).iter().map(|q| q.choose.len()).sum();
        assert!(witch > 0 && witch < all, "{witch} of {all}");
        assert_eq!(necro, witch, "an ascendancy is its base class");
        assert_eq!(unknown, all, "a class the table does not know sees everything");
        assert!(sextant_log::class_start_gems("Witch").is_some());
        assert!(sextant_log::class_start_gems("").is_none());
    }

    #[test]
    fn the_step_level_says_where_the_character_stands() {
        let step = Game::ALL.iter().flat_map(|g| sextant_log::route(*g).iter()).flat_map(|a| a.steps.iter()).find(|s| s.recommended_levels().is_some_and(|(lo, _)| lo >= 5.0)).expect("a step with a recommended level");
        let (lo, hi) = step.recommended_levels().unwrap();
        let (text, tone) = step_level(step, Some(lo as u32 - 2));
        assert!(text.contains("below") && tone == Tone::Warn, "{text}");
        let (text, tone) = step_level(step, Some(hi as u32 + 3));
        assert!(text.contains("above") && tone == Tone::Info, "{text}");
        let (text, tone) = step_level(step, None);
        assert!(text.contains("recommended level") && !text.contains("you are") && tone == Tone::Neutral, "{text}");
    }

    #[test]
    fn layout_pictures_come_only_from_the_users_folder() {
        // An area the route names pictures for.
        let (area, names) = sextant_log::route(Game::Poe1).iter().flat_map(|a| a.steps.iter()).map(|s| (s.area_id, sextant_log::layout_images(Game::Poe1, s.area_id))).find(|(_, n)| n.len() >= 2).expect("an area with layout pictures");
        let dir = std::env::temp_dir().join(format!("sextant-layouts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("zones")).unwrap();
        assert!(existing_layout_images(&dir, Game::Poe1, area).is_empty(), "an empty folder shows nothing");
        // Only the second picture is there: only that one is returned.
        std::fs::write(dir.join("zones").join(names[1]), b"not really a jpeg").unwrap();
        std::fs::write(dir.join("zones").join("unrelated.jpg"), b"x").unwrap();
        let found = existing_layout_images(&dir, Game::Poe1, area);
        assert_eq!(found, vec![dir.join("zones").join(names[1])]);
        // The folder with the pictures itself works too, and wins over its sub-folders.
        std::fs::write(dir.join(names[0]), b"x").unwrap();
        assert_eq!(existing_layout_images(&dir, Game::Poe1, area), vec![dir.join(names[0])]);
        assert_eq!(existing_layout_images(&dir.join("zones"), Game::Poe1, area), vec![dir.join("zones").join(names[1])]);
        assert!(existing_layout_images(&dir, Game::Poe1, "NotAnArea").is_empty());
        assert!(existing_layout_images(&dir.join("missing"), Game::Poe1, area).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_reward_filter_and_the_class_filter_work_together() {
        let step = sextant_log::route(Game::Poe1).iter().flat_map(|a| a.steps.iter()).find(|s| s.quest_rewards().iter().any(|(_, o)| o.quest.iter().filter(|r| r.name.is_some()).count() > 3 && !o.vendor.is_empty())).expect("a step with gem rewards and vendor stock");
        let all = quest_rewards(step, "Witch", &[]);
        assert!(all.iter().all(|q| q.hidden == 0), "everything is shown by default");
        let no_gems = quest_rewards(step, "Witch", &["gem".into()]);
        assert!(no_gems.iter().all(|q| q.choose.iter().all(|(_, gem)| !gem)));
        assert!(no_gems.iter().map(|q| q.hidden).sum::<usize>() > 0);
        assert_eq!(no_gems.len(), all.len(), "the quest itself is still listed");
        let witch_gems: usize = all.iter().map(|q| q.choose.iter().filter(|c| c.1).count()).sum();
        let every_gem: usize = quest_rewards(step, "", &[]).iter().map(|q| q.choose.iter().filter(|c| c.1).count()).sum();
        assert!(witch_gems < every_gem, "the class still narrows what is offered");
        let no_vendor = quest_rewards(step, "Witch", &["vendor".into()]);
        assert!(no_vendor.iter().all(|q| q.vendor.is_empty()));
        let lines = reward_lines(&no_gems);
        assert!(lines.iter().any(|l| l.contains("filtered")), "{lines:?}");
    }

    #[test]
    fn editing_a_guide_never_moves_the_character() {
        let mut c = CampaignProgress::new(Game::Poe1);
        assert!(c.set_act(2));
        c.advance();
        let (pos, len, state) = (c.position(), c.len(), c.state());
        // Every objective of every step hidden, notes everywhere: the route is the same route.
        let mut book = guide_edit::GuideBook::default();
        let mut areas = std::collections::BTreeMap::new();
        for s in c.steps() {
            let mut e = None;
            for i in 0..s.step.tasks.len() {
                e = guide_edit::edit_rows(s.step, e.as_ref(), &RowOp::Hide(i));
            }
            if let Some(e) = guide_edit::edit_note(e.as_ref(), "note") {
                areas.insert(guide_edit::step_key(Game::Poe1, s), e);
            }
        }
        book.add(Game::Poe1, "Everything hidden", areas);
        let g = book.selected(Game::Poe1).unwrap();
        for s in c.steps() {
            let m = guide_edit::merge(s.step, g.areas.get(&guide_edit::step_key(Game::Poe1, s)));
            assert_eq!(m.visible().count(), 0);
            assert_eq!(m.note, "note");
        }
        assert_eq!((c.position(), c.len(), c.state()), (pos, len, state));
        // Restoring one area leaves the others.
        let first = guide_edit::step_key(Game::Poe1, &c.steps()[0]);
        let mut g = g.clone();
        g.areas.remove(&first);
        assert_eq!(g.areas.len(), c.len() - 1);
        // Starting the route over keeps the guide.
        c.reset();
        assert_eq!(book.selected(Game::Poe1).unwrap().areas.len(), c.len());
    }

    #[test]
    fn the_users_guides_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("sextant-guide-book-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("guide-edits.json");
        let s = sextant_log::steps_for(Game::Poe2, RouteOptions::default())[3];
        let mut book = guide_edit::GuideBook::default();
        let edit = guide_edit::edit_note(None, "Talk to the hooded one").unwrap();
        book.add(Game::Poe2, "Mine", std::collections::BTreeMap::from([(guide_edit::step_key(Game::Poe2, &s), edit)]));
        assert!(crate::store::save_reporting(&path, "Your guides", &book, false));
        let back: guide_edit::GuideBook = crate::store::load(&path, "Your guides");
        assert_eq!(back, book);
        assert_eq!(back.selected(Game::Poe2).map(|g| g.name.as_str()), Some("Mine"));
        let missing: guide_edit::GuideBook = crate::store::load(&dir.join("none.json"), "Your guides");
        assert!(missing.guides.is_empty(), "no file: the shipped route, nothing else");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unnamed_rewards_are_named_by_kind() {
        assert_eq!(reward_kind("Armours/Boots/BootsStrDex6"), "Boots (Str/Dex)");
        assert_eq!(reward_kind("Armours/BodyArmours/BodyInt13"), "Body armour (Int)");
        assert_eq!(reward_kind("QuestItems/SkillBooks/Book-a2q5"), "Skill book");
        assert_eq!(reward_kind("Rings/Ring4"), "Ring");
        assert_eq!(reward_kind("Something/Else9"), "Else9");
        assert_eq!(dedup(vec!["Ring", "Belt", "Ring"]), vec!["Ring", "Belt"]);
    }
}
