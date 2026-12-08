//! The platform-neutral part of the environment report (`sextant doctor`):
//! the compositor/desktop name, feature verdicts and their text layout.

use std::fmt::Write as _;

/// The compositor / desktop the session runs on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compositor {
    /// Umbriel (first-class support through its IPC socket).
    Umbriel,
    /// Hyprland.
    Hyprland,
    /// niri.
    Niri,
    /// sway.
    Sway,
    /// labwc.
    Labwc,
    /// river.
    River,
    /// COSMIC.
    Cosmic,
    /// KDE Plasma (KWin).
    Kde,
    /// GNOME (Mutter).
    Gnome,
    /// gamescope's own session (Steam Deck game mode, `gamescope-session`):
    /// no layer shell, no portals; the game runs on gamescope's nested
    /// XWayland.
    Gamescope,
    /// Microsoft Windows (the desktop window manager); the only value on Windows.
    Windows,
    /// Something else; carries `XDG_CURRENT_DESKTOP` when set.
    Unknown(String),
}

impl Compositor {
    /// Display name.
    pub fn name(&self) -> &str {
        match self {
            Compositor::Umbriel => "Umbriel",
            Compositor::Hyprland => "Hyprland",
            Compositor::Niri => "niri",
            Compositor::Sway => "sway",
            Compositor::Labwc => "labwc",
            Compositor::River => "river",
            Compositor::Cosmic => "COSMIC",
            Compositor::Kde => "KDE Plasma",
            Compositor::Gnome => "GNOME",
            Compositor::Gamescope => "gamescope",
            Compositor::Windows => "Windows",
            Compositor::Unknown(name) if name.is_empty() => "unknown",
            Compositor::Unknown(name) => name,
        }
    }
}

/// How well one feature is supported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Fully working.
    Ok,
    /// Working through a fallback, with limitations.
    Degraded,
    /// Not available.
    Missing,
}

/// One line of the doctor report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capability {
    /// Feature name.
    pub name: &'static str,
    /// Support level.
    pub status: Status,
    /// What was found.
    pub detail: String,
    /// What the user can do about it, when something is missing.
    pub hint: Option<String>,
}

/// The doctor report text: a header line, then one line per feature with
/// its remedy underneath.
pub(crate) fn report(compositor: &Compositor, items: &[Capability]) -> String {
    let mut out = format!("Compositor: {}\n", compositor.name());
    for item in items {
        let mark = match item.status {
            Status::Ok => "ok",
            Status::Degraded => "degraded",
            Status::Missing => "MISSING",
        };
        let _ = writeln!(out, "[{mark:>8}] {}: {}", item.name, item.detail);
        if let Some(hint) = &item.hint {
            let _ = writeln!(out, "           -> {hint}");
        }
    }
    out
}
