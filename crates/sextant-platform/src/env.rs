//! Environment detection: which compositor, which protocols, which fallbacks.
//!
//! This powers `sextant doctor`:
//!
//! ```no_run
//! let capabilities = sextant_platform::env::Capabilities::detect();
//! print!("{}", capabilities.report());
//! ```

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::error::{Error, Result};
use crate::hotkeys::{INPUT_GROUP_HINT, can_read_input_devices};
use crate::input::UINPUT_HINT;
use crate::wl;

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
            Compositor::Unknown(name) if name.is_empty() => "unknown",
            Compositor::Unknown(name) => name,
        }
    }
}

/// Classifies the compositor from environment lookups. `umbriel_socket`
/// says whether Umbriel's IPC socket exists.
pub fn classify_compositor(
    env: impl Fn(&str) -> Option<String>,
    umbriel_socket: bool,
) -> Compositor {
    let set = |key: &str| env(key).is_some_and(|v| !v.is_empty());
    if set("UMBRIEL_SOCKET") || umbriel_socket {
        return Compositor::Umbriel;
    }
    if set("HYPRLAND_INSTANCE_SIGNATURE") {
        return Compositor::Hyprland;
    }
    if set("NIRI_SOCKET") {
        return Compositor::Niri;
    }
    if set("SWAYSOCK") {
        return Compositor::Sway;
    }
    if set("LABWC_PID") {
        return Compositor::Labwc;
    }
    let desktop = env("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session = env("XDG_SESSION_DESKTOP").unwrap_or_default();
    let tokens: Vec<String> = desktop
        .split(':')
        .chain(std::iter::once(session.as_str()))
        .map(|t| t.trim().to_lowercase())
        .collect();
    let has = |needle: &str| {
        tokens
            .iter()
            .any(|t| t == needle || t.starts_with(&format!("{needle}-")))
    };
    for (needle, compositor) in [
        ("umbriel", Compositor::Umbriel),
        ("hyprland", Compositor::Hyprland),
        ("niri", Compositor::Niri),
        ("sway", Compositor::Sway),
        ("labwc", Compositor::Labwc),
        ("river", Compositor::River),
        ("cosmic", Compositor::Cosmic),
        ("kde", Compositor::Kde),
        ("plasma", Compositor::Kde),
        ("gnome", Compositor::Gnome),
    ] {
        if has(needle) {
            return compositor;
        }
    }
    Compositor::Unknown(desktop)
}

/// Detects the running compositor.
pub fn detect_compositor() -> Compositor {
    let socket = crate::umbriel::socket_path().is_some_and(|path| path.exists());
    classify_compositor(|key| std::env::var(key).ok(), socket)
}

/// The Wayland globals relevant to Sextant.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WaylandGlobals {
    /// `zwlr_layer_shell_v1`: overlay surfaces.
    pub layer_shell: bool,
    /// `zwp_virtual_keyboard_manager_v1`: synthetic keys.
    pub virtual_keyboard: bool,
    /// `ext_data_control_manager_v1`: clipboard without focus.
    pub data_control_ext: bool,
    /// `zwlr_data_control_manager_v1`: clipboard without focus (older).
    pub data_control_wlr: bool,
    /// `zwlr_foreign_toplevel_manager_v1`: focus tracking.
    pub foreign_toplevel: bool,
    /// `wp_pointer_warp_v1`: moving the pointer.
    pub pointer_warp: bool,
    /// Every advertised interface name, sorted.
    pub interfaces: Vec<String>,
}

impl WaylandGlobals {
    /// Builds the summary from a list of interface names.
    pub fn from_interfaces(mut interfaces: Vec<String>) -> WaylandGlobals {
        interfaces.sort();
        interfaces.dedup();
        let has = |name: &str| interfaces.iter().any(|i| i == name);
        WaylandGlobals {
            layer_shell: has("zwlr_layer_shell_v1"),
            virtual_keyboard: has("zwp_virtual_keyboard_manager_v1"),
            data_control_ext: has("ext_data_control_manager_v1"),
            data_control_wlr: has("zwlr_data_control_manager_v1"),
            foreign_toplevel: has("zwlr_foreign_toplevel_manager_v1"),
            pointer_warp: has("wp_pointer_warp_v1"),
            interfaces,
        }
    }
}

struct RegistryOnly;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for RegistryOnly {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// Connects to the compositor and lists its globals.
pub fn wayland_globals() -> Result<WaylandGlobals> {
    let conn = wl::connect()?;
    let (globals, _queue) = registry_queue_init::<RegistryOnly>(&conn).map_err(Error::wl)?;
    let interfaces = globals
        .contents()
        .with_list(|list| list.iter().map(|g| g.interface.clone()).collect());
    Ok(WaylandGlobals::from_interfaces(interfaces))
}

/// Asks the desktop portal whether it implements GlobalShortcuts.
///
/// Returns the interface version, or an error explaining why it is missing
/// (no session bus, no portal, or no backend providing the interface).
pub fn global_shortcuts_portal() -> Result<u32> {
    let (tx, rx) = channel();
    // D-Bus activation of the portal can hang on a broken session; bound it.
    std::thread::Builder::new()
        .name("sextant-portal-probe".into())
        .spawn(move || {
            let _ = tx.send(query_portal_version(
                "org.freedesktop.portal.GlobalShortcuts",
            ));
        })?;
    rx.recv_timeout(Duration::from_secs(4))
        .map_err(|_| Error::Timeout("the desktop portal did not answer".into()))?
}

fn query_portal_version(interface: &str) -> Result<u32> {
    let portal_error =
        |err: zbus::Error| Error::unsupported("GlobalShortcuts portal", err.to_string());
    let conn = zbus::blocking::Connection::session().map_err(portal_error)?;
    let proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.DBus.Properties",
    )
    .map_err(portal_error)?;
    let value: zbus::zvariant::OwnedValue = proxy
        .call("Get", &(interface, "version"))
        .map_err(portal_error)?;
    u32::try_from(value).map_err(|err| {
        Error::unsupported(
            "GlobalShortcuts portal",
            format!("unexpected version value: {err}"),
        )
    })
}

/// Whether `/dev/uinput` can be opened for writing.
pub fn uinput_access() -> Result<()> {
    match std::fs::OpenOptions::new().write(true).open("/dev/uinput") {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            Err(Error::denied("/dev/uinput", UINPUT_HINT))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(Error::unsupported(
            "/dev/uinput",
            "the uinput kernel module is not loaded (`sudo modprobe uinput`)",
        )),
        Err(err) => Err(Error::Io(err)),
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

/// The raw facts a [`Capabilities`] report is derived from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The compositor.
    pub compositor: Compositor,
    /// Advertised globals, or why the Wayland connection failed.
    pub globals: std::result::Result<WaylandGlobals, String>,
    /// GlobalShortcuts portal version, or why it is unavailable.
    pub portal_global_shortcuts: std::result::Result<u32, String>,
    /// `Ok` when `/dev/uinput` is writable, else the reason.
    pub uinput: std::result::Result<(), String>,
    /// Whether `/dev/input/event*` is readable.
    pub evdev_readable: bool,
    /// Umbriel's IPC socket, when it exists.
    pub umbriel_socket: Option<PathBuf>,
}

/// Everything `sextant doctor` reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// The detected facts.
    pub facts: Facts,
    /// Per-feature verdicts derived from them.
    pub items: Vec<Capability>,
}

impl Capabilities {
    /// Probes the running session. Never fails: problems become report lines.
    pub fn detect() -> Capabilities {
        let facts = Facts {
            compositor: detect_compositor(),
            globals: wayland_globals().map_err(|err| err.to_string()),
            portal_global_shortcuts: global_shortcuts_portal().map_err(|err| err.to_string()),
            uinput: uinput_access().map_err(|err| match err {
                // The remediation is attached as the hint; keep the detail short.
                Error::PermissionDenied { .. } => "permission denied".to_string(),
                Error::Unsupported { hint, .. } => hint,
                other => other.to_string(),
            }),
            evdev_readable: can_read_input_devices(),
            umbriel_socket: crate::umbriel::socket_path().filter(|path| path.exists()),
        };
        Capabilities::from_facts(facts)
    }

    /// Derives the per-feature verdicts from facts.
    pub fn from_facts(facts: Facts) -> Capabilities {
        let items = evaluate(&facts);
        Capabilities { facts, items }
    }

    /// The verdict for the feature called `name`.
    pub fn get(&self, name: &str) -> Option<&Capability> {
        self.items.iter().find(|item| item.name == name)
    }

    /// True when no feature is [`Status::Missing`].
    pub fn all_usable(&self) -> bool {
        self.items.iter().all(|item| item.status != Status::Missing)
    }

    /// A human-readable multi-line report.
    pub fn report(&self) -> String {
        let mut out = format!("Compositor: {}\n", self.facts.compositor.name());
        for item in &self.items {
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
}

fn evaluate(facts: &Facts) -> Vec<Capability> {
    let globals = facts.globals.clone().unwrap_or_default();
    let desktop_lacks = |protocol: &str| match facts.compositor {
        Compositor::Gnome => format!("GNOME does not implement {protocol}"),
        Compositor::Kde => format!("KDE Plasma does not offer {protocol} to ordinary clients"),
        _ => format!("the compositor does not advertise {protocol}"),
    };
    let mut items = Vec::new();

    if let Err(err) = &facts.globals {
        items.push(Capability {
            name: "wayland",
            status: Status::Missing,
            detail: err.clone(),
            hint: Some("run Sextant inside a Wayland session (WAYLAND_DISPLAY must be set)".into()),
        });
    }

    items.push(if globals.layer_shell {
        Capability {
            name: "overlay surfaces",
            status: Status::Ok,
            detail: "zwlr_layer_shell_v1".into(),
            hint: None,
        }
    } else {
        Capability {
            name: "overlay surfaces",
            status: Status::Missing,
            detail: desktop_lacks("wlr-layer-shell"),
            hint: Some(
                "overlays fall back to ordinary windows, which cannot stay above a fullscreen game; \
                 run the game in borderless-windowed mode or use a wlroots-style compositor"
                    .into(),
            ),
        }
    });

    items.push(if globals.virtual_keyboard {
        Capability {
            name: "synthetic input",
            status: Status::Ok,
            detail: "zwp_virtual_keyboard_manager_v1".into(),
            hint: None,
        }
    } else if facts.uinput.is_ok() {
        Capability {
            name: "synthetic input",
            status: Status::Degraded,
            detail: format!("{}; using /dev/uinput", desktop_lacks("virtual-keyboard")),
            hint: Some(
                "uinput cannot release modifiers you are physically holding: release hotkey modifiers \
                 quickly or bind hotkeys without modifiers"
                    .into(),
            ),
        }
    } else {
        Capability {
            name: "synthetic input",
            status: Status::Missing,
            detail: format!(
                "{}; /dev/uinput: {}",
                desktop_lacks("virtual-keyboard"),
                facts.uinput.as_ref().err().cloned().unwrap_or_default()
            ),
            hint: Some(UINPUT_HINT.into()),
        }
    });

    items.push(if globals.data_control_ext || globals.data_control_wlr {
        Capability {
            name: "clipboard",
            status: Status::Ok,
            detail: if globals.data_control_ext {
                "ext_data_control_manager_v1"
            } else {
                "zwlr_data_control_manager_v1"
            }
            .into(),
            hint: None,
        }
    } else {
        Capability {
            name: "clipboard",
            status: Status::Missing,
            detail: desktop_lacks("a data-control protocol"),
            hint: Some(
                "item text cannot be read while the game has focus; a compositor with \
                 ext-data-control-v1 is required (KDE Plasma 6.2+, wlroots-style compositors)"
                    .into(),
            ),
        }
    });

    let ipc_focus = match facts.compositor {
        Compositor::Umbriel if facts.umbriel_socket.is_some() => {
            Some("Umbriel IPC (exact geometry)")
        }
        Compositor::Hyprland => Some("Hyprland IPC (exact geometry)"),
        Compositor::Sway => Some("sway IPC (exact geometry)"),
        Compositor::Niri => Some("niri IPC (no geometry)"),
        _ => None,
    };
    items.push(match (ipc_focus, globals.foreign_toplevel) {
        (Some(detail), _) => Capability {
            name: "focus tracking",
            status: Status::Ok,
            detail: detail.into(),
            hint: None,
        },
        (None, true) => Capability {
            name: "focus tracking",
            status: Status::Degraded,
            detail: "zwlr_foreign_toplevel_manager_v1 (no window geometry)".into(),
            hint: Some(
                "overlays are positioned relative to the output; run the game fullscreen".into(),
            ),
        },
        (None, false) => Capability {
            name: "focus tracking",
            status: Status::Missing,
            detail: desktop_lacks("wlr-foreign-toplevel-management"),
            hint: Some("the game is assumed to be focused whenever a hotkey fires".into()),
        },
    });

    items.push(match (&facts.portal_global_shortcuts, facts.evdev_readable) {
        (Ok(version), _) => Capability {
            name: "global hotkeys",
            status: Status::Ok,
            detail: format!("org.freedesktop.portal.GlobalShortcuts v{version}"),
            hint: (facts.compositor == Compositor::Umbriel).then(|| {
                "Umbriel asks for approval on a physical keyboard the first time shortcuts are registered".into()
            }),
        },
        (Err(err), true) => Capability {
            name: "global hotkeys",
            status: Status::Degraded,
            detail: format!("no GlobalShortcuts portal ({err}); reading /dev/input directly"),
            hint: Some(
                "hotkeys are observed, not consumed: the game also sees them. Alternatively bind keys in \
                 the compositor to `sextant trigger <action>`"
                    .into(),
            ),
        },
        (Err(err), false) => Capability {
            name: "global hotkeys",
            status: Status::Missing,
            detail: format!("no GlobalShortcuts portal ({err}) and /dev/input is not readable"),
            hint: Some(format!(
                "install an xdg-desktop-portal backend with GlobalShortcuts, or bind compositor keys to \
                 `sextant trigger <action>`, or: {INPUT_GROUP_HINT}"
            )),
        },
    });

    items.push(if globals.pointer_warp {
        Capability {
            name: "pointer warp",
            status: Status::Ok,
            detail: "wp_pointer_warp_v1".into(),
            hint: None,
        }
    } else {
        Capability {
            name: "pointer warp",
            status: Status::Degraded,
            detail: desktop_lacks("pointer-warp"),
            hint: Some("features that move the pointer back after a click are disabled".into()),
        }
    });

    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn classify(vars: &[(&str, &str)], socket: bool) -> Compositor {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        classify_compositor(|key| map.get(key).cloned(), socket)
    }

    #[test]
    fn classifies_compositors() {
        assert_eq!(
            classify(&[("UMBRIEL_SOCKET", "/run/u.sock")], false),
            Compositor::Umbriel
        );
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "GNOME")], true),
            Compositor::Umbriel
        );
        assert_eq!(
            classify(&[("HYPRLAND_INSTANCE_SIGNATURE", "abc")], false),
            Compositor::Hyprland
        );
        assert_eq!(
            classify(&[("NIRI_SOCKET", "/run/niri.sock")], false),
            Compositor::Niri
        );
        assert_eq!(
            classify(&[("SWAYSOCK", "/run/sway.sock")], false),
            Compositor::Sway
        );
        assert_eq!(classify(&[("LABWC_PID", "42")], false), Compositor::Labwc);
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")], false),
            Compositor::Gnome
        );
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "KDE")], false),
            Compositor::Kde
        );
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "COSMIC")], false),
            Compositor::Cosmic
        );
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "river")], false),
            Compositor::River
        );
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "wlroots:labwc")], false),
            Compositor::Labwc
        );
        assert_eq!(
            classify(&[("XDG_SESSION_DESKTOP", "plasma-wayland")], false),
            Compositor::Kde
        );
        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "Wayfire")], false),
            Compositor::Unknown("Wayfire".into())
        );
        assert_eq!(classify(&[], false).name(), "unknown");
    }

    fn facts(compositor: Compositor, interfaces: &[&str]) -> Facts {
        Facts {
            compositor,
            globals: Ok(WaylandGlobals::from_interfaces(
                interfaces.iter().map(|s| s.to_string()).collect(),
            )),
            portal_global_shortcuts: Err("no backend".into()),
            uinput: Err("permission denied".into()),
            evdev_readable: false,
            umbriel_socket: None,
        }
    }

    #[test]
    fn umbriel_is_fully_supported() {
        let mut facts = facts(
            Compositor::Umbriel,
            &[
                "zwlr_layer_shell_v1",
                "zwp_virtual_keyboard_manager_v1",
                "ext_data_control_manager_v1",
                "zwlr_data_control_manager_v1",
                "zwlr_foreign_toplevel_manager_v1",
                "wp_pointer_warp_v1",
            ],
        );
        facts.umbriel_socket = Some("/run/user/1000/umbriel-wayland-1.sock".into());
        facts.portal_global_shortcuts = Ok(1);
        let capabilities = Capabilities::from_facts(facts);
        assert!(
            capabilities
                .items
                .iter()
                .all(|item| item.status == Status::Ok),
            "{}",
            capabilities.report()
        );
        assert!(
            capabilities
                .get("focus tracking")
                .unwrap()
                .detail
                .contains("Umbriel IPC")
        );
        assert!(
            capabilities
                .get("global hotkeys")
                .unwrap()
                .hint
                .as_ref()
                .unwrap()
                .contains("physical keyboard")
        );
        assert!(capabilities.report().starts_with("Compositor: Umbriel\n"));
    }

    #[test]
    fn gnome_reports_missing_pieces_with_hints() {
        let capabilities =
            Capabilities::from_facts(facts(Compositor::Gnome, &["wl_compositor", "wl_seat"]));
        assert!(!capabilities.all_usable());
        for name in [
            "overlay surfaces",
            "synthetic input",
            "clipboard",
            "focus tracking",
            "global hotkeys",
        ] {
            let item = capabilities.get(name).unwrap();
            assert_eq!(item.status, Status::Missing, "{name}");
            assert!(item.hint.is_some(), "{name}");
        }
        assert!(
            capabilities
                .get("synthetic input")
                .unwrap()
                .hint
                .as_ref()
                .unwrap()
                .contains("udev")
        );
        assert!(
            capabilities
                .get("clipboard")
                .unwrap()
                .detail
                .contains("GNOME")
        );
        assert!(capabilities.report().contains("MISSING"));
    }

    #[test]
    fn fallbacks_are_degraded_not_missing() {
        let mut facts = facts(
            Compositor::Labwc,
            &["zwlr_layer_shell_v1", "zwlr_foreign_toplevel_manager_v1"],
        );
        facts.uinput = Ok(());
        facts.evdev_readable = true;
        let capabilities = Capabilities::from_facts(facts);
        assert_eq!(
            capabilities.get("synthetic input").unwrap().status,
            Status::Degraded
        );
        assert_eq!(
            capabilities.get("focus tracking").unwrap().status,
            Status::Degraded
        );
        assert_eq!(
            capabilities.get("global hotkeys").unwrap().status,
            Status::Degraded
        );
        assert_eq!(
            capabilities.get("clipboard").unwrap().status,
            Status::Missing
        );
    }

    #[test]
    fn no_wayland_connection_is_reported() {
        let mut facts = facts(Compositor::Unknown(String::new()), &[]);
        facts.globals = Err("could not connect".into());
        let capabilities = Capabilities::from_facts(facts);
        assert_eq!(capabilities.get("wayland").unwrap().status, Status::Missing);
    }
}
