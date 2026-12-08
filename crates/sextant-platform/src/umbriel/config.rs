//! Generates the Umbriel configuration snippet Sextant recommends.
//!
//! Nothing here touches the user's configuration file: the result is a
//! string for the user to review and paste.
//!
//! Findings from Umbriel's documentation and source that shape the snippet:
//!
//! * Chords are `Modifier+...+Key` with modifiers `Mod`, `Shift`, `Ctrl`
//!   (`Control`), `Alt`, `Super` (`Logo`, `Win`) and the key an XKB keysym
//!   name matched case-insensitively (`Return`, `F5`, `comma`).
//! * `[global_shortcuts."<application id>"]` overrides shortcuts registered
//!   through the GlobalShortcuts portal; an empty string disables one. New
//!   shortcut ids still need the user's physical approval once.
//! * `[keybinds]` entries in the default submap win over application
//!   shortcuts, so a chord should be bound in only one of the two places.
//! * The scene order is `... ShellTop < Fullscreen < Pinned < ShellOverlay`:
//!   overlay-layer surfaces render above real fullscreen windows (and may
//!   take keyboard focus there), top-layer surfaces do not. Sextant's
//!   overlays therefore use the overlay layer and the game can stay in real
//!   fullscreen; no windowed-fullscreen rule is required. A visible overlay
//!   does disable direct scanout for that output while it is shown.
//! * Layer rules only control blur, dimming and capture; layer animations
//!   are global (`[animation.layers]`), and layer surfaces have no shadows.

use crate::keys::Chord;

/// An override for one portal shortcut id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutOverride {
    /// The shortcut id the application registers with the portal.
    pub id: String,
    /// The chord to assign; `None` disables the shortcut.
    pub chord: Option<Chord>,
}

impl ShortcutOverride {
    /// Assigns `chord` to shortcut `id`.
    pub fn new(id: impl Into<String>, chord: Chord) -> ShortcutOverride {
        ShortcutOverride {
            id: id.into(),
            chord: Some(chord),
        }
    }
}

/// A compositor keybind that runs `<cli> trigger <action>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackKeybind {
    /// The chord to bind.
    pub chord: Chord,
    /// The action name passed to the CLI.
    pub action: String,
}

impl FallbackKeybind {
    /// Binds `chord` to `action`.
    pub fn new(chord: Chord, action: impl Into<String>) -> FallbackKeybind {
        FallbackKeybind {
            chord,
            action: action.into(),
        }
    }
}

/// Everything the generator needs to know about the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigRequest {
    /// The application id used with the GlobalShortcuts portal.
    pub app_id: String,
    /// Portal shortcut overrides.
    pub shortcuts: Vec<ShortcutOverride>,
    /// Keybinds for use when the portal is unavailable.
    pub fallback_keybinds: Vec<FallbackKeybind>,
    /// Emit the fallback keybinds active instead of commented out. Active
    /// keybinds take priority over the portal shortcuts on the same chords.
    pub fallback_keybinds_active: bool,
    /// The command that runs the application's CLI.
    pub cli: String,
    /// Regex matching the application's layer-shell namespaces.
    pub layer_namespace: String,
    /// Include the window rule for the game windows.
    pub game_window_rule: bool,
}

impl Default for ConfigRequest {
    fn default() -> Self {
        ConfigRequest {
            app_id: "dev.sextant.Sextant".into(),
            shortcuts: Vec::new(),
            fallback_keybinds: Vec::new(),
            fallback_keybinds_active: false,
            cli: "sextant".into(),
            layer_namespace: "^sextant-".into(),
            game_window_rule: true,
        }
    }
}

/// Quotes a TOML basic string.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The `[global_shortcuts."<app id>"]` table.
pub fn global_shortcuts_section(app_id: &str, shortcuts: &[ShortcutOverride]) -> String {
    let mut out = String::from(
        "# Chords for the shortcuts Sextant registers through the GlobalShortcuts portal.\n\
         # These override the stored and preferred triggers; \"\" disables a shortcut.\n\
         # The first registration still asks for approval on a physical keyboard.\n",
    );
    out.push_str(&format!("[global_shortcuts.{}]\n", toml_string(app_id)));
    for shortcut in shortcuts {
        if let Some(chord) = shortcut.chord.filter(|c| c.key.is_mouse()) {
            // Umbriel rejects mouse buttons here, and one invalid entry
            // rejects the whole configuration load.
            out.push_str(&format!(
                "# {}: `{chord}` is a mouse button, which Umbriel does not accept as a portal \
                 shortcut; bind it under [keybinds] instead.\n",
                shortcut.id
            ));
            continue;
        }
        let chord = shortcut.chord.map(|c| c.to_umbriel()).unwrap_or_default();
        out.push_str(&format!(
            "{} = {}\n",
            toml_string(&shortcut.id),
            toml_string(&chord)
        ));
    }
    out
}

/// `[[layer_rule]]` entries for the application's overlay surfaces.
pub fn layer_rules_section(namespace_regex: &str) -> String {
    format!(
        "# Sextant's overlays are click-through HUD surfaces: keep them crisp and cheap.\n\
         # (Layer animations are global: see [animation.layers].)\n\
         [[layer_rule]]\n\
         match.namespace = {namespace}\n\
         blur = false\n\
         blur_popups = false\n\
         dim_behind = 0.0\n\
         # Uncomment to keep the overlays out of screenshots and recordings.\n\
         # block_capture = true\n",
        namespace = toml_string(namespace_regex),
    )
}

/// `[keybinds]` lines that run the CLI, for use without the portal.
pub fn keybinds_section(cli: &str, keybinds: &[FallbackKeybind], active: bool) -> String {
    let prefix = if active { "" } else { "# " };
    let mut out = String::from(
        "# Fallback without the GlobalShortcuts portal: plain keybinds that run the CLI.\n\
         # Keybinds win over portal shortcuts, so bind each chord in one place only.\n",
    );
    out.push_str(&format!("{prefix}[keybinds]\n"));
    for keybind in keybinds {
        if keybind.chord.key.is_mouse() && keybind.chord.mods.is_empty() {
            out.push_str(&format!(
                "# {}: `{}` needs a modifier; Umbriel refuses bare mouse-button binds.\n",
                keybind.action, keybind.chord
            ));
            continue;
        }
        let action = format!("spawn {cli} trigger {}", keybind.action);
        out.push_str(&format!(
            "{prefix}{} = {{ action = {}, repeat = false }}\n",
            toml_string(&keybind.chord.to_umbriel()),
            toml_string(&action),
        ));
    }
    out
}

/// A `[[window_rule]]` for the Path of Exile windows.
pub fn game_window_rule_section() -> String {
    "# Path of Exile 1 and 2 under Steam/Proton.\n\
     # Overlay-layer surfaces are drawn above fullscreen windows, so the game may stay\n\
     # in real fullscreen. Keeping compositor shortcuts guarantees that Sextant's\n\
     # hotkeys still fire if the game ever asks to inhibit them.\n\
     [[window_rule]]\n\
     match.app_id = [\"^steam_app_238960$\", \"^steam_app_2694490$\"]\n\
     allow_shortcuts_inhibit = false\n\
     # Optional: keep the game's fullscreen inside its tile (borderless-window feel).\n\
     # windowed_fullscreen = true\n"
        .to_string()
}

/// The complete recommended snippet.
///
/// ```
/// use sextant_platform::umbriel::{ConfigRequest, FallbackKeybind, ShortcutOverride, generate_config};
///
/// let snippet = generate_config(&ConfigRequest {
///     shortcuts: vec![ShortcutOverride::new("price-check", "alt+d".parse().unwrap())],
///     fallback_keybinds: vec![FallbackKeybind::new("alt+d".parse().unwrap(), "price-check")],
///     ..ConfigRequest::default()
/// });
/// assert!(snippet.contains("\"price-check\" = \"Alt+D\""));
/// ```
pub fn generate_config(request: &ConfigRequest) -> String {
    let mut sections = vec![
        "# --- Sextant: recommended Umbriel configuration ---\n".to_string(),
        global_shortcuts_section(&request.app_id, &request.shortcuts),
        layer_rules_section(&request.layer_namespace),
    ];
    if !request.fallback_keybinds.is_empty() {
        sections.push(keybinds_section(
            &request.cli,
            &request.fallback_keybinds,
            request.fallback_keybinds_active,
        ));
    }
    if request.game_window_rule {
        sections.push(game_window_rule_section());
    }
    sections.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ConfigRequest {
        ConfigRequest {
            shortcuts: vec![
                ShortcutOverride::new("price-check", "alt+d".parse().unwrap()),
                ShortcutOverride::new("hideout", "f5".parse().unwrap()),
                ShortcutOverride {
                    id: "wiki".into(),
                    chord: None,
                },
            ],
            fallback_keybinds: vec![
                FallbackKeybind::new("alt+d".parse().unwrap(), "price-check"),
                FallbackKeybind::new("ctrl+alt+enter".parse().unwrap(), "advanced-check"),
            ],
            ..ConfigRequest::default()
        }
    }

    #[test]
    fn generates_expected_snippet() {
        let snippet = generate_config(&request());
        assert!(snippet.contains("[global_shortcuts.\"dev.sextant.Sextant\"]\n\"price-check\" = \"Alt+D\"\n\"hideout\" = \"F5\"\n\"wiki\" = \"\"\n"));
        assert!(
            snippet.contains("[[layer_rule]]\nmatch.namespace = \"^sextant-\"\nblur = false\n")
        );
        assert!(snippet.contains("# [keybinds]\n# \"Alt+D\" = { action = \"spawn sextant trigger price-check\", repeat = false }\n"));
        assert!(snippet.contains("# \"Ctrl+Alt+Return\" = { action = \"spawn sextant trigger advanced-check\", repeat = false }"));
        assert!(snippet.contains("[[window_rule]]\nmatch.app_id = [\"^steam_app_238960$\", \"^steam_app_2694490$\"]\nallow_shortcuts_inhibit = false\n"));
    }

    #[test]
    fn active_keybinds_and_optional_sections() {
        let mut request = request();
        request.fallback_keybinds_active = true;
        request.game_window_rule = false;
        let snippet = generate_config(&request);
        assert!(snippet.contains("\n[keybinds]\n\"Alt+D\" = {"));
        assert!(!snippet.contains("[[window_rule]]"));
    }

    #[test]
    fn mouse_chords_never_produce_an_invalid_config() {
        let section = global_shortcuts_section(
            "dev.sextant.Sextant",
            &[ShortcutOverride::new("stash", "mouse4".parse().unwrap())],
        );
        assert!(!section.contains("\"stash\" ="), "{section}");
        assert!(section.contains("# stash: `mouse4` is a mouse button"));
        let binds = keybinds_section(
            "sextant",
            &[
                FallbackKeybind::new("mouse4".parse().unwrap(), "stash"),
                FallbackKeybind::new("alt+mouse4".parse().unwrap(), "wiki"),
            ],
            true,
        );
        assert!(binds.contains("# stash: `mouse4` needs a modifier"));
        assert!(binds.contains("\"Alt+MouseBack\" = { action = \"spawn sextant trigger wiki\""));
    }

    #[test]
    fn escapes_toml_strings() {
        assert_eq!(toml_string(r#"a"b\c"#), r#""a\"b\\c""#);
        let section = global_shortcuts_section("org.example.\"App\"", &[]);
        assert!(section.contains(r#"[global_shortcuts."org.example.\"App\""]"#));
    }
}
