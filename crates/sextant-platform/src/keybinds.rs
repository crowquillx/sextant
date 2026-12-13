//! Compositor keybind snippets and bind inspection.
//!
//! Registering a shortcut with the GlobalShortcuts portal does not make it
//! fire everywhere. Hyprland's portal backend only *names* the shortcut; the
//! user has to bind a key to it with a `global` bind. sway and niri have no
//! GlobalShortcuts backend at all, so there a key has to run
//! `sextant trigger <action>`.
//!
//! Like the Umbriel generator ([`crate::umbriel::generate_config`]), nothing
//! here touches a configuration file: the results are text for the user to
//! review and paste.
//!
//! ```
//! use sextant_platform::keybinds::{BindRequest, hyprland_snippet};
//!
//! let request = BindRequest::new(vec![("price-check".into(), "alt+d".parse().unwrap())]);
//! let snippet = hyprland_snippet(&request, None);
//! assert!(snippet.contains("bind = ALT, D, global, dev.sextant.Sextant:price-check"));
//! ```
//!
//! On a running Hyprland, [`hyprland_missing_binds`] tells which registered
//! shortcuts have no bind, which is the definite way to learn that a portal
//! hotkey cannot fire.
//!
//! Sources for the formats: Hyprland `src/debug/HyprCtl.cpp` at v0.49.0
//! (`bindsRequest`, `globalShortcutsRequest`) and its wiki pages "Binds" and
//! "Global keybinds"; sway(5) `bindsym`/`bindcode`; niri's "Key Bindings"
//! wiki page. None of this was run against a live Hyprland, sway or niri.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::Result;
use crate::keys::Chord;
use crate::status::BackendState;
#[cfg(target_os = "linux")]
use crate::windows::hyprland;

/// What the snippet generators need to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindRequest {
    /// The application id used with the GlobalShortcuts portal.
    pub app_id: String,
    /// (shortcut id / CLI action name, chord), in display order.
    pub shortcuts: Vec<(String, Chord)>,
    /// The command that runs the application's CLI.
    pub cli: String,
}

impl BindRequest {
    /// A request for Sextant's own app id and CLI name.
    pub fn new(shortcuts: Vec<(String, Chord)>) -> BindRequest {
        BindRequest {
            app_id: "dev.sextant.Sextant".into(),
            shortcuts,
            cli: "sextant".into(),
        }
    }
}

/// One entry of Hyprland's `j/binds` reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HyprlandBind {
    /// The dispatcher (`exec`, `global`, ...).
    pub dispatcher: String,
    /// The dispatcher's argument (`appid:name` for `global`).
    pub arg: String,
    /// The bound key, as written in the configuration (may be empty for `code:` binds).
    pub key: String,
    /// Modifier bit mask in Hyprland's numbering.
    pub modmask: u32,
    /// The submap the bind lives in (empty for the default one).
    pub submap: String,
}

/// Parses Hyprland's `j/binds` reply. Entries without a dispatcher are skipped.
pub fn parse_hyprland_binds(reply: &Value) -> Vec<HyprlandBind> {
    let text = |entry: &Value, key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    reply
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("dispatcher").and_then(Value::as_str).is_some())
        .map(|entry| HyprlandBind {
            dispatcher: text(entry, "dispatcher"),
            arg: text(entry, "arg"),
            key: text(entry, "key"),
            modmask: entry
                .get("modmask")
                .and_then(Value::as_u64)
                .unwrap_or_default() as u32,
            submap: text(entry, "submap"),
        })
        .collect()
}

/// Parses Hyprland's `j/globalshortcuts` reply into the registered names
/// (`<app id>:<shortcut id>`; the app id is empty for applications the
/// portal could not identify).
pub fn parse_hyprland_global_shortcuts(reply: &Value) -> Vec<String> {
    reply
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// The name Hyprland knows shortcut `id` of `app_id` by: the registered name
/// ending in `:<id>` that belongs to the app (or to no app), else the
/// conventional `<app id>:<id>`.
pub fn hyprland_shortcut_name(app_id: &str, id: &str, registered: Option<&[String]>) -> String {
    let conventional = format!("{app_id}:{id}");
    let Some(registered) = registered else {
        return conventional;
    };
    if registered.contains(&conventional) {
        return conventional;
    }
    let anonymous = format!(":{id}");
    if registered.contains(&anonymous) {
        return anonymous;
    }
    conventional
}

/// Which of `ids` cannot fire on Hyprland because no `global` bind points at
/// them, given the binds and the registered shortcut names.
pub fn missing_hyprland_binds(
    app_id: &str,
    ids: &[String],
    binds: &[HyprlandBind],
    registered: &[String],
) -> Vec<String> {
    ids.iter()
        .filter(|id| {
            let name = hyprland_shortcut_name(app_id, id, Some(registered));
            !binds
                .iter()
                .any(|bind| bind.dispatcher == "global" && bind.arg.trim() == name)
        })
        .cloned()
        .collect()
}

/// Hyprland is a Linux compositor: its IPC does not exist elsewhere.
#[cfg(not(target_os = "linux"))]
fn no_hyprland() -> crate::Error {
    crate::Error::unsupported("Hyprland IPC", "Hyprland is a Linux (Wayland) compositor")
}

/// Asks the running Hyprland for its keybinds.
pub fn hyprland_binds() -> Result<Vec<HyprlandBind>> {
    #[cfg(target_os = "linux")]
    {
        let dir = hyprland::socket_dir()?;
        Ok(parse_hyprland_binds(&hyprland::request(&dir, "j/binds")?))
    }
    #[cfg(not(target_os = "linux"))]
    Err(no_hyprland())
}

/// Asks the running Hyprland which global shortcuts applications have registered.
pub fn hyprland_global_shortcuts() -> Result<Vec<String>> {
    #[cfg(target_os = "linux")]
    {
        let dir = hyprland::socket_dir()?;
        Ok(parse_hyprland_global_shortcuts(&hyprland::request(
            &dir,
            "j/globalshortcuts",
        )?))
    }
    #[cfg(not(target_os = "linux"))]
    Err(no_hyprland())
}

/// On a running Hyprland: the shortcut ids among `ids` that no `global` bind
/// triggers. An empty result means every portal hotkey has a key.
///
/// Fails with [`Error::Unsupported`](crate::Error::Unsupported) when this is
/// not a Hyprland session.
pub fn hyprland_missing_binds(app_id: &str, ids: &[String]) -> Result<Vec<String>> {
    let binds = hyprland_binds()?;
    let registered = hyprland_global_shortcuts().unwrap_or_default();
    Ok(missing_hyprland_binds(app_id, ids, &binds, &registered))
}

/// Hyprland `bind` lines for the portal shortcuts, plus commented-out lines
/// that run the CLI instead.
///
/// `registered` is the output of [`hyprland_global_shortcuts`] when
/// available; it makes the names exact when the portal registered the
/// application without an app id.
pub fn hyprland_snippet(request: &BindRequest, registered: Option<&[String]>) -> String {
    let mut out = String::from(
        "# --- Sextant: Hyprland keybinds ---\n\
         # Sextant registers its hotkeys with the GlobalShortcuts portal, but Hyprland only\n\
         # learns their names that way: each needs a `global` bind to get a key.\n\
         # Paste into hyprland.conf; `hyprctl globalshortcuts` lists the registered names.\n",
    );
    for (id, chord) in &request.shortcuts {
        out.push_str(&format!(
            "bind = {}, global, {}\n",
            chord.to_hyprland(),
            hyprland_shortcut_name(&request.app_id, id, registered)
        ));
    }
    out.push_str(
        "\n# Alternative without the portal (xdg-desktop-portal-hyprland not installed):\n\
         # the same keys run the command line instead. Use one set, not both.\n",
    );
    for (id, chord) in &request.shortcuts {
        out.push_str(&format!(
            "# bind = {}, exec, {} trigger {id}\n",
            chord.to_hyprland(),
            request.cli
        ));
    }
    out
}

/// sway / i3 lines that run the CLI (sway has no GlobalShortcuts portal backend).
pub fn sway_snippet(request: &BindRequest) -> String {
    let mut out = String::from(
        "# --- Sextant: sway keybinds ---\n\
         # sway has no GlobalShortcuts portal: these keys run Sextant's command line.\n\
         # Paste into ~/.config/sway/config. --no-repeat keeps a held key from re-firing.\n",
    );
    for (id, chord) in &request.shortcuts {
        let (directive, keys) = chord.to_sway();
        out.push_str(&format!(
            "{directive} --no-repeat {keys} exec {} trigger {id}\n",
            request.cli
        ));
    }
    out
}

/// Quotes a KDL string.
fn kdl_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// niri `binds {}` entries that run the CLI (niri has no GlobalShortcuts portal backend).
pub fn niri_snippet(request: &BindRequest) -> String {
    let mut out = String::from(
        "// --- Sextant: niri keybinds ---\n\
         // niri has no GlobalShortcuts portal: these keys run Sextant's command line.\n\
         // Paste the lines inside the existing `binds { }` block of config.kdl.\n\
         binds {\n",
    );
    for (id, chord) in &request.shortcuts {
        let command: Vec<String> = request
            .cli
            .split_whitespace()
            .chain(["trigger", id.as_str()])
            .map(kdl_string)
            .collect();
        out.push_str(&format!(
            "    {} repeat=false {{ spawn {}; }}\n",
            chord.to_niri(),
            command.join(" ")
        ));
    }
    out.push_str("}\n");
    out
}

/// What is known about whether portal shortcuts reach the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortalHealth {
    /// No shortcut has fired yet and none is known to have been missed.
    Unconfirmed,
    /// Shortcuts are being delivered.
    Healthy,
    /// The chord was physically pressed and the portal stayed silent.
    NotDelivering {
        /// The shortcut that went missing most often.
        id: String,
        /// How often in a row it was pressed without an activation.
        misses: u32,
    },
}

/// Detects a GlobalShortcuts portal that registers shortcuts and never fires
/// them (Hyprland without `global` binds, a portal backend that lost the
/// session, a chord the compositor already uses for something else).
///
/// Pure state fed from two sides:
///
/// * [`physical`](Self::physical): a shadow evdev listener
///   ([`HotkeyListener`](crate::hotkeys::HotkeyListener) with the same
///   chords, which only observes) saw the chord pressed. Needs evdev read
///   access ([`input_access`](crate::hotkeys::input_access)); without it the
///   watchdog can confirm health and never prove failure.
/// * [`fired`](Self::fired): the portal delivered an activation.
///
/// A press that no activation follows within the grace period is a miss;
/// [`THRESHOLD`](Self::THRESHOLD) consecutive misses of one shortcut mean
/// the portal does not deliver, and the application should act on the shadow
/// listener's events from then on ([`should_fall_back`](Self::should_fall_back)).
///
/// ```
/// use std::time::{Duration, Instant};
/// use sextant_platform::keybinds::{PortalHealth, ShortcutWatchdog};
///
/// let mut watchdog = ShortcutWatchdog::new(Duration::from_millis(400));
/// let t0 = Instant::now();
/// watchdog.physical("price-check", t0);
/// watchdog.fired("price-check", t0 + Duration::from_millis(20));
/// assert_eq!(watchdog.poll(t0 + Duration::from_secs(1)), PortalHealth::Healthy);
/// ```
#[derive(Clone, Debug)]
pub struct ShortcutWatchdog {
    grace: Duration,
    /// Physical presses awaiting their activation.
    pending: HashMap<String, Instant>,
    /// Activations that arrived before their physical press was reported.
    early: HashMap<String, Instant>,
    /// Presses the application acted on from the shadow listener ([`fell_back`](Self::fell_back)).
    served: HashMap<String, Instant>,
    misses: HashMap<String, u32>,
    confirmed: HashSet<String>,
}

impl ShortcutWatchdog {
    /// Consecutive misses of one shortcut that count as "not delivering".
    pub const THRESHOLD: u32 = 2;

    /// A watchdog allowing the portal `grace` to deliver an activation.
    /// 400 ms is generous for a D-Bus signal and short enough for the
    /// fallback to feel responsive.
    pub fn new(grace: Duration) -> ShortcutWatchdog {
        ShortcutWatchdog {
            grace,
            pending: HashMap::new(),
            early: HashMap::new(),
            served: HashMap::new(),
            misses: HashMap::new(),
            confirmed: HashSet::new(),
        }
    }

    /// The shadow listener saw shortcut `id`'s chord pressed at `now`.
    pub fn physical(&mut self, id: &str, now: Instant) {
        // The two event sources race: the activation may have come first.
        if let Some(fired) = self.early.remove(id)
            && now.saturating_duration_since(fired) <= self.grace
        {
            return;
        }
        self.pending.entry(id.to_string()).or_insert(now);
    }

    /// The portal activated shortcut `id` at `now`. Returns whether the application should act
    /// on it: not when it already acted on the same press from the shadow listener
    /// ([`fell_back`](Self::fell_back)), which happens when the portal starts delivering again.
    pub fn fired(&mut self, id: &str, now: Instant) -> bool {
        self.confirmed.insert(id.to_string());
        self.misses.remove(id);
        if self.pending.remove(id).is_none() {
            self.early.insert(id.to_string(), now);
        }
        !self.served.remove(id).is_some_and(|at| now.saturating_duration_since(at) <= self.grace)
    }

    /// The application acted on shortcut `id`'s physical press at `now` itself, as
    /// [`should_fall_back`](Self::should_fall_back) said to.
    pub fn fell_back(&mut self, id: &str, now: Instant) {
        self.served.insert(id.to_string(), now);
    }

    /// Accounts for presses whose grace period ran out and returns the
    /// resulting health. Call it periodically, or after the grace period
    /// following a [`physical`](Self::physical) call.
    pub fn poll(&mut self, now: Instant) -> PortalHealth {
        let grace = self.grace;
        let expired: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, pressed)| now.saturating_duration_since(**pressed) > grace)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.pending.remove(&id);
            *self.misses.entry(id).or_insert(0) += 1;
        }
        self.early
            .retain(|_, fired| now.saturating_duration_since(*fired) <= grace);
        self.served
            .retain(|_, at| now.saturating_duration_since(*at) <= grace);
        self.health()
    }

    /// The health as of the last [`poll`](Self::poll).
    pub fn health(&self) -> PortalHealth {
        let worst = self
            .misses
            .iter()
            .filter(|(_, misses)| **misses >= Self::THRESHOLD)
            // Ties are broken by id so that the answer is stable.
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)));
        match worst {
            Some((id, misses)) => PortalHealth::NotDelivering {
                id: id.clone(),
                misses: *misses,
            },
            None if self.confirmed.is_empty() => PortalHealth::Unconfirmed,
            None => PortalHealth::Healthy,
        }
    }

    /// Whether shortcut `id` should be served from the shadow listener:
    /// its own activations went missing, or no shortcut ever fired while
    /// another one is known not to be delivered.
    pub fn should_fall_back(&self, id: &str) -> bool {
        self.misses.get(id).copied().unwrap_or(0) >= Self::THRESHOLD
            || (self.confirmed.is_empty()
                && matches!(self.health(), PortalHealth::NotDelivering { .. }))
    }

    /// Forgets everything (after re-registering shortcuts or changing binds).
    pub fn reset(&mut self) {
        *self = ShortcutWatchdog::new(self.grace);
    }

    /// The health as a settings line. `remedy` is what to tell the user when
    /// shortcuts are not delivered (a bind snippet hint on Hyprland, "check
    /// the shortcut in your desktop's settings" elsewhere).
    pub fn state(&self, remedy: &str) -> BackendState {
        match self.health() {
            PortalHealth::Healthy => BackendState::Working,
            PortalHealth::Unconfirmed => BackendState::degraded_with(
                "shortcuts are registered with the portal, but none has fired yet",
                remedy,
            ),
            PortalHealth::NotDelivering { id, misses } => BackendState::unavailable(
                format!(
                    "the keys for `{id}` were pressed {misses} times and the portal did not deliver them"
                ),
                remedy,
            ),
        }
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn delivered_shortcuts_are_healthy_in_either_order() {
        let mut w = ShortcutWatchdog::new(ms(400));
        let t = Instant::now();
        assert_eq!(w.poll(t), PortalHealth::Unconfirmed);
        // evdev first, portal after.
        w.physical("a", t);
        w.fired("a", t + ms(30));
        assert_eq!(w.poll(t + ms(1000)), PortalHealth::Healthy);
        // Portal first, evdev after: not a miss either.
        w.fired("a", t + ms(2000));
        w.physical("a", t + ms(2010));
        assert_eq!(w.poll(t + ms(3000)), PortalHealth::Healthy);
        assert!(!w.should_fall_back("a"));
        assert!(w.state("x").is_working());
    }

    #[test]
    fn silent_portal_is_detected_after_repeated_misses() {
        let mut w = ShortcutWatchdog::new(ms(400));
        let t = Instant::now();
        w.physical("a", t);
        // Within the grace period nothing is concluded.
        assert_eq!(w.poll(t + ms(300)), PortalHealth::Unconfirmed);
        // One miss could be a chord the user pressed in another context.
        assert_eq!(w.poll(t + ms(500)), PortalHealth::Unconfirmed);
        assert!(!w.should_fall_back("a"));
        w.physical("a", t + ms(1000));
        assert_eq!(
            w.poll(t + ms(1500)),
            PortalHealth::NotDelivering { id: "a".into(), misses: 2 }
        );
        assert!(w.should_fall_back("a"));
        // Nothing ever fired, so the other shortcuts are suspect too.
        assert!(w.should_fall_back("b"));
        let state = w.state("add the binds from Settings → Hotkeys");
        assert_eq!(state.label(), "unavailable");
        assert_eq!(state.remedy(), Some("add the binds from Settings → Hotkeys"));
        // An activation clears the verdict for that shortcut.
        w.fired("a", t + ms(2000));
        assert_eq!(w.poll(t + ms(2100)), PortalHealth::Healthy);
        assert!(!w.should_fall_back("a"));
    }

    #[test]
    fn one_unbound_shortcut_does_not_condemn_working_ones() {
        let mut w = ShortcutWatchdog::new(ms(400));
        let t = Instant::now();
        w.physical("works", t);
        w.fired("works", t + ms(10));
        for n in 0..3 {
            w.physical("unbound", t + ms(1000 * (n + 1)));
            w.poll(t + ms(1000 * (n + 1) + 500));
        }
        assert_eq!(
            w.health(),
            PortalHealth::NotDelivering { id: "unbound".into(), misses: 3 }
        );
        assert!(w.should_fall_back("unbound"));
        assert!(!w.should_fall_back("works"));
        // A held key reported twice before the poll is one press.
        w.reset();
        w.physical("a", t);
        w.physical("a", t + ms(100));
        w.poll(t + ms(1000));
        assert_eq!(w.health(), PortalHealth::Unconfirmed);
    }
    #[test]
    fn a_press_served_from_the_shadow_listener_is_not_run_again_by_the_portal() {
        let mut w = ShortcutWatchdog::new(ms(400));
        let t = Instant::now();
        for n in 0..2 {
            w.physical("unbound", t + ms(1000 * n));
            w.poll(t + ms(1000 * n + 500));
        }
        // Nothing ever fired: a working shortcut falls back too, and its portal activation
        // follows the press that was already acted on.
        let at = t + ms(3000);
        assert!(w.should_fall_back("works"));
        w.physical("works", at);
        w.fell_back("works", at);
        assert!(!w.fired("works", at + ms(30)));
        // The portal now delivers it: the next press is the portal's alone.
        assert!(!w.should_fall_back("works"));
        w.physical("works", at + ms(2000));
        assert!(w.fired("works", at + ms(2030)));
        // An activation long after the served press is a new press.
        w.fell_back("unbound", at + ms(5000));
        w.poll(at + ms(5600));
        assert!(w.fired("unbound", at + ms(5600)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> BindRequest {
        BindRequest::new(vec![
            ("price-check".into(), "alt+d".parse().unwrap()),
            ("hideout".into(), "f5".parse().unwrap()),
            ("stash-search".into(), "ctrl+mouse4".parse().unwrap()),
            ("wiki".into(), "ctrl+numpad1".parse().unwrap()),
        ])
    }

    /// The shape `bindsRequest` prints in Hyprland v0.49.0 (`src/debug/HyprCtl.cpp`).
    fn binds_reply() -> Value {
        json!([
            {"locked": false, "mouse": false, "release": false, "repeat": false, "longPress": false,
             "non_consuming": false, "has_description": false, "modmask": 64, "submap": "",
             "key": "Q", "keycode": 0, "catch_all": false, "description": "",
             "dispatcher": "exec", "arg": "kitty"},
            {"locked": false, "mouse": false, "release": false, "repeat": false, "longPress": false,
             "non_consuming": false, "has_description": false, "modmask": 8, "submap": "",
             "key": "D", "keycode": 0, "catch_all": false, "description": "",
             "dispatcher": "global", "arg": "dev.sextant.Sextant:price-check"},
            {"locked": false, "mouse": false, "release": false, "repeat": false, "longPress": false,
             "non_consuming": false, "has_description": false, "modmask": 0, "submap": "",
             "key": "F5", "keycode": 0, "catch_all": false, "description": "",
             "dispatcher": "global", "arg": ":hideout"}
        ])
    }

    #[test]
    fn hyprland_snippet_binds_every_shortcut() {
        let snippet = hyprland_snippet(&request(), None);
        for line in [
            "bind = ALT, D, global, dev.sextant.Sextant:price-check\n",
            "bind = , F5, global, dev.sextant.Sextant:hideout\n",
            "bind = CTRL, mouse:275, global, dev.sextant.Sextant:stash-search\n",
            "bind = CTRL, code:87, global, dev.sextant.Sextant:wiki\n",
            "# bind = ALT, D, exec, sextant trigger price-check\n",
        ] {
            assert!(snippet.contains(line), "missing {line:?} in\n{snippet}");
        }
    }

    #[test]
    fn registered_names_make_the_snippet_exact() {
        let registered = vec![":price-check".to_string(), "other.App:hideout".to_string()];
        let snippet = hyprland_snippet(&request(), Some(&registered));
        // Registered without an app id: bind the anonymous name.
        assert!(snippet.contains("bind = ALT, D, global, :price-check\n"));
        // Someone else's shortcut of the same id is not ours.
        assert!(snippet.contains("bind = , F5, global, dev.sextant.Sextant:hideout\n"));
    }

    #[test]
    fn finds_shortcuts_without_a_bind() {
        let binds = parse_hyprland_binds(&binds_reply());
        assert_eq!(binds.len(), 3);
        assert_eq!(
            binds[1],
            HyprlandBind {
                dispatcher: "global".into(),
                arg: "dev.sextant.Sextant:price-check".into(),
                key: "D".into(),
                modmask: 8,
                submap: String::new(),
            }
        );
        let registered = parse_hyprland_global_shortcuts(&json!([
            {"name": "dev.sextant.Sextant:price-check", "description": "Price check"},
            {"name": ":hideout", "description": "Go to hideout"},
            {"name": "dev.sextant.Sextant:wiki", "description": "Open wiki"}
        ]));
        let ids: Vec<String> = ["price-check", "hideout", "wiki"]
            .map(String::from)
            .to_vec();
        assert_eq!(
            missing_hyprland_binds("dev.sextant.Sextant", &ids, &binds, &registered),
            vec!["wiki".to_string()]
        );
        // With no binds at all, everything is missing.
        assert_eq!(
            missing_hyprland_binds("dev.sextant.Sextant", &ids, &[], &registered),
            ids
        );
        // Garbage replies parse to nothing rather than failing.
        assert!(parse_hyprland_binds(&json!({"error": "x"})).is_empty());
        assert!(parse_hyprland_global_shortcuts(&Value::Null).is_empty());
    }

    #[test]
    fn sway_and_niri_snippets() {
        let sway = sway_snippet(&request());
        for line in [
            "bindsym --no-repeat Mod1+d exec sextant trigger price-check\n",
            "bindsym --no-repeat F5 exec sextant trigger hideout\n",
            "bindsym --whole-window --no-repeat Ctrl+button8 exec sextant trigger stash-search\n",
            "bindcode --no-repeat Ctrl+87 exec sextant trigger wiki\n",
        ] {
            assert!(sway.contains(line), "missing {line:?} in\n{sway}");
        }
        let mut request = request();
        request.cli = "flatpak run dev.sextant.Sextant".into();
        let niri = niri_snippet(&request);
        for line in [
            "    Alt+D repeat=false { spawn \"flatpak\" \"run\" \"dev.sextant.Sextant\" \"trigger\" \"price-check\"; }\n",
            "    Ctrl+MouseBack repeat=false {",
            "    Ctrl+KP_End repeat=false {",
        ] {
            assert!(niri.contains(line), "missing {line:?} in\n{niri}");
        }
        assert!(niri.starts_with("// --- Sextant") && niri.ends_with("}\n"));
    }

    #[test]
    fn outside_hyprland_the_query_is_a_typed_error() {
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            return;
        }
        assert!(matches!(
            hyprland_missing_binds("dev.sextant.Sextant", &[]),
            Err(crate::Error::Unsupported { .. })
        ));
    }
}
