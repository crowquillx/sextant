//! Environment detection: which compositor, which protocols, which fallbacks.
//!
//! This powers `sextant doctor`:
//!
//! ```no_run
//! let capabilities = sextant_platform::env::Capabilities::detect();
//! print!("{}", capabilities.report());
//! ```

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

pub use crate::env_common::{Capability, Compositor, Status};
use crate::error::{Error, Result};
use crate::hotkeys::{INPUT_GROUP_HINT, InputAccess, input_access};
use crate::input::UINPUT_HINT;
use crate::status::BackendState;
use crate::windows::FocusBackend;
use crate::wl;

/// Classifies the compositor from environment lookups. `umbriel_socket`
/// says whether Umbriel answers on its IPC socket; a compositor that names
/// itself in its own variable comes first, since a socket can be left over
/// from an earlier session on the same display.
pub fn classify_compositor(
    env: impl Fn(&str) -> Option<String>,
    umbriel_socket: bool,
) -> Compositor {
    let set = |key: &str| env(key).is_some_and(|v| !v.is_empty());
    if set("UMBRIEL_SOCKET") {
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
    if umbriel_socket {
        return Compositor::Umbriel;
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
        ("gamescope", Compositor::Gamescope),
    ] {
        if has(needle) {
            return compositor;
        }
    }
    Compositor::Unknown(desktop)
}

/// Detects the running compositor.
pub fn detect_compositor() -> Compositor {
    // A socket file nobody listens on is left from a crashed Umbriel.
    let socket = crate::umbriel::socket_path().is_some_and(|path| std::os::unix::net::UnixStream::connect(path).is_ok());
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
    portal_version("GlobalShortcuts")
}

/// Asks the desktop portal whether it implements RemoteDesktop, the way to
/// an emulated keyboard (libei) on GNOME and KDE.
///
/// Returns the interface version (2 or newer is needed, see
/// [`LibeiSender`](crate::input::LibeiSender)), or an error explaining why
/// it is missing. Asking does not show any dialog.
pub fn remote_desktop_portal() -> Result<u32> {
    portal_version("RemoteDesktop")
}

fn portal_version(name: &'static str) -> Result<u32> {
    let (tx, rx) = channel();
    // D-Bus activation of the portal can hang on a broken session; bound it.
    std::thread::Builder::new()
        .name("sextant-portal-probe".into())
        .spawn(move || {
            let _ = tx.send(query_portal_version(name));
        })?;
    rx.recv_timeout(Duration::from_secs(4))
        .map_err(|_| Error::Timeout("the desktop portal did not answer".into()))?
}

fn query_portal_version(name: &str) -> Result<u32> {
    let label = format!("{name} portal");
    let interface = format!("org.freedesktop.portal.{name}");
    let interface = interface.as_str();
    let portal_error = |err: zbus::Error| Error::unsupported(label.clone(), err.to_string());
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
        Error::unsupported(label.clone(), format!("unexpected version value: {err}"))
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
    /// The evdev permission state in detail (with the fitting remedy).
    pub input_access: InputAccess,
    /// `Ok` when an X11 display (XWayland) is reachable, else the reason.
    pub xwayland: std::result::Result<(), String>,
    /// RemoteDesktop portal version (libei input), or why it is unavailable.
    pub portal_remote_desktop: std::result::Result<u32, String>,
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
        let access = input_access();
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
            evdev_readable: access.is_granted(),
            input_access: access,
            xwayland: crate::x11::display_available().map_err(|err| match err {
                Error::Unsupported { hint, .. } => hint,
                other => other.to_string(),
            }),
            portal_remote_desktop: remote_desktop_portal().map_err(|err| err.to_string()),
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
        crate::env_common::report(&self.facts.compositor, &self.items)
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
            hint: Some(match facts.input_access.remedy() {
                None if facts.input_access.is_granted() => "uinput cannot release modifiers you are \
                     physically holding, so Sextant waits (up to 0.75 s) until you let go of the hotkey's \
                     modifiers before it sends keys"
                    .to_string(),
                None if facts.xwayland.is_ok() => "uinput cannot release modifiers you are physically \
                     holding; Sextant waits until XWayland reports them released"
                    .to_string(),
                None => "uinput cannot release modifiers you are physically holding and nothing here \
                     shows when you let go: actions on hotkeys with modifiers are refused"
                    .to_string(),
                Some(remedy) => format!(
                    "uinput cannot release modifiers you are physically holding, and Sextant cannot \
                     see when you let go ({remedy}){}",
                    if facts.xwayland.is_ok() {
                        "; until then it relies on XWayland's view of the keyboard"
                    } else {
                        "; until then actions on hotkeys with modifiers are refused"
                    }
                ),
            }),
        }
    } else if let Ok(version @ 2..) = facts.portal_remote_desktop {
        Capability {
            name: "synthetic input",
            status: Status::Degraded,
            detail: format!(
                "{}; libei through org.freedesktop.portal.RemoteDesktop v{version}",
                desktop_lacks("virtual-keyboard")
            ),
            hint: Some(
                "the desktop asks once whether Sextant may control the keyboard; like uinput it cannot \
                 release modifiers you are holding, so Sextant waits for you to let go of the hotkey"
                    .into(),
            ),
        }
    } else {
        Capability {
            name: "synthetic input",
            status: Status::Missing,
            detail: format!(
                "{}; /dev/uinput: {}; RemoteDesktop portal: {}",
                desktop_lacks("virtual-keyboard"),
                facts.uinput.as_ref().err().cloned().unwrap_or_default(),
                match &facts.portal_remote_desktop {
                    Ok(version) => format!("version {version} is too old for libei (needs 2)"),
                    Err(err) => err.clone(),
                }
            ),
            hint: Some(format!(
                "{UINPUT_HINT}; or install {}",
                "xdg-desktop-portal 1.17+ with your desktop's backend for libei input"
            )),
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
    } else if facts.xwayland.is_ok() {
        Capability {
            name: "clipboard",
            status: Status::Degraded,
            detail: format!(
                "{}; using the X11 clipboard through XWayland",
                desktop_lacks("a data-control protocol")
            ),
            hint: Some(
                "exact for the game, which is an X11 client; text copied in native Wayland applications \
                 is seen only while the compositor mirrors it to X11"
                    .into(),
            ),
        }
    } else {
        Capability {
            name: "clipboard",
            status: Status::Missing,
            detail: format!(
                "{}; XWayland: {}",
                desktop_lacks("a data-control protocol"),
                facts.xwayland.as_ref().err().cloned().unwrap_or_default()
            ),
            hint: Some(
                "item text cannot be read while the game has focus; enable XWayland, or use a compositor \
                 with ext-data-control-v1 (KDE Plasma 6.2+, wlroots-style compositors)"
                    .into(),
            ),
        }
    });

    // The same order FocusWatcher::spawn tries the backends in.
    let focus_backend = match facts.compositor {
        Compositor::Umbriel if facts.umbriel_socket.is_some() => FocusBackend::Umbriel,
        Compositor::Hyprland => FocusBackend::Hyprland,
        Compositor::Niri => FocusBackend::Niri,
        Compositor::Sway => FocusBackend::Sway,
        _ if globals.foreign_toplevel => FocusBackend::WlrForeignToplevel,
        _ if facts.xwayland.is_ok() => FocusBackend::XWayland,
        _ => FocusBackend::Assumed,
    };
    let focus_via = match focus_backend {
        FocusBackend::Umbriel => "Umbriel IPC (exact geometry)".to_string(),
        FocusBackend::Hyprland => "Hyprland IPC (exact geometry)".to_string(),
        FocusBackend::Sway => "sway IPC (exact geometry)".to_string(),
        FocusBackend::Niri => "niri IPC".to_string(),
        FocusBackend::WlrForeignToplevel if facts.xwayland.is_ok() => {
            "zwlr_foreign_toplevel_manager_v1, with X11 window geometry from XWayland".to_string()
        }
        FocusBackend::WlrForeignToplevel => "zwlr_foreign_toplevel_manager_v1".to_string(),
        FocusBackend::XWayland => format!(
            "{}; watching the X11 active window through XWayland",
            desktop_lacks("a focus-tracking protocol")
        ),
        // Not chosen above; Windows reports its own focus line.
        FocusBackend::Win32 => "Win32 WinEvents".to_string(),
        FocusBackend::Assumed => format!(
            "{}; XWayland: {}",
            desktop_lacks("a focus-tracking protocol"),
            facts.xwayland.as_ref().err().cloned().unwrap_or_default()
        ),
    };
    items.push(match focus_backend.inherent_state() {
        // With XWayland the wlr backend measures X11 windows (the game);
        // only native Wayland windows are left without geometry.
        BackendState::Degraded { .. }
            if focus_backend == FocusBackend::WlrForeignToplevel && facts.xwayland.is_ok() =>
        {
            Capability {
                name: "focus tracking",
                status: Status::Degraded,
                detail: focus_via,
                hint: Some(
                    "X11 windows such as the game are measured exactly; native Wayland windows have a \
                     known size only when fullscreen"
                        .into(),
                ),
            }
        }
        BackendState::Working => Capability {
            name: "focus tracking",
            status: Status::Ok,
            detail: focus_via,
            hint: None,
        },
        BackendState::Degraded { reason, remedy } => Capability {
            name: "focus tracking",
            status: Status::Degraded,
            detail: focus_via,
            hint: Some(match remedy {
                Some(remedy) => format!("{reason}; {remedy}"),
                None => reason,
            }),
        },
        BackendState::Unavailable { reason, remedy } => Capability {
            name: "focus tracking",
            status: Status::Missing,
            detail: focus_via,
            hint: Some(format!("{reason}; {remedy}")),
        },
    });

    items.push(match (&facts.portal_global_shortcuts, facts.evdev_readable) {
        (Ok(version), _) => Capability {
            name: "global hotkeys",
            status: Status::Ok,
            detail: format!("org.freedesktop.portal.GlobalShortcuts v{version}"),
            hint: match facts.compositor {
                Compositor::Umbriel => Some(
                    "Umbriel asks for approval on a physical keyboard the first time shortcuts are registered"
                        .into(),
                ),
                Compositor::Hyprland => Some(
                    "Hyprland's portal only names the shortcuts: each needs a `bind = MODS, key, global, \
                     <app id>:<shortcut>` line in hyprland.conf (Sextant generates them), otherwise it \
                     never fires"
                        .into(),
                ),
                _ => None,
            },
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
                 `sextant trigger <action>`, or: {}",
                facts.input_access.remedy().unwrap_or(INPUT_GROUP_HINT)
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
        // Hyprland says so itself; an Umbriel socket beside it is stale.
        assert_eq!(
            classify(&[("HYPRLAND_INSTANCE_SIGNATURE", "abc")], true),
            Compositor::Hyprland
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
            input_access: InputAccess::Denied {
                remedy: INPUT_GROUP_HINT.into(),
            },
            xwayland: Err("DISPLAY is not set".into()),
            portal_remote_desktop: Err("no backend".into()),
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
    fn gnome_with_xwayland_and_portals_is_usable_through_fallbacks() {
        let mut facts = facts(Compositor::Gnome, &["wl_compositor", "wl_seat"]);
        facts.xwayland = Ok(());
        facts.portal_remote_desktop = Ok(2);
        facts.portal_global_shortcuts = Ok(1);
        let capabilities = Capabilities::from_facts(facts.clone());
        for (name, needle) in [
            ("clipboard", "X11 clipboard through XWayland"),
            ("focus tracking", "X11 active window"),
            ("synthetic input", "libei through org.freedesktop.portal.RemoteDesktop v2"),
        ] {
            let item = capabilities.get(name).unwrap();
            assert_eq!(item.status, Status::Degraded, "{name}");
            assert!(item.detail.contains(needle), "{name}: {}", item.detail);
            assert!(item.hint.is_some(), "{name}");
        }
        assert_eq!(capabilities.get("global hotkeys").unwrap().status, Status::Ok);
        // An old portal (no ConnectToEIS) is not a usable input path.
        facts.portal_remote_desktop = Ok(1);
        let capabilities = Capabilities::from_facts(facts);
        let input = capabilities.get("synthetic input").unwrap();
        assert_eq!(input.status, Status::Missing);
        assert!(input.detail.contains("too old"), "{}", input.detail);
    }

    #[test]
    fn hyprland_and_niri_and_gamescope_details() {
        let all = [
            "zwlr_layer_shell_v1",
            "zwp_virtual_keyboard_manager_v1",
            "ext_data_control_manager_v1",
            "zwlr_foreign_toplevel_manager_v1",
        ];
        let mut hyprland = facts(Compositor::Hyprland, &all);
        hyprland.portal_global_shortcuts = Ok(1);
        let capabilities = Capabilities::from_facts(hyprland);
        let hotkeys = capabilities.get("global hotkeys").unwrap();
        assert!(hotkeys.hint.as_ref().unwrap().contains("global"), "{hotkeys:?}");
        assert_eq!(capabilities.get("focus tracking").unwrap().status, Status::Ok);

        let capabilities = Capabilities::from_facts(facts(Compositor::Niri, &all));
        let focus = capabilities.get("focus tracking").unwrap();
        assert_eq!(focus.status, Status::Degraded);
        assert_eq!(focus.detail, "niri IPC");
        assert!(focus.hint.as_ref().unwrap().contains("fullscreen flag"));

        assert_eq!(
            classify(&[("XDG_CURRENT_DESKTOP", "gamescope")], false),
            Compositor::Gamescope
        );
        // wlr-foreign-toplevel with XWayland measures X11 windows.
        let mut labwc = facts(Compositor::Labwc, &all);
        labwc.xwayland = Ok(());
        let capabilities = Capabilities::from_facts(labwc);
        let focus = capabilities.get("focus tracking").unwrap();
        assert!(focus.detail.contains("X11 window geometry"), "{}", focus.detail);
    }

    #[test]
    fn uinput_hint_follows_what_can_be_seen_of_the_keyboard() {
        let mut facts = facts(Compositor::Gnome, &[]);
        facts.uinput = Ok(());
        let hint = |facts: &Facts| {
            Capabilities::from_facts(facts.clone())
                .get("synthetic input")
                .unwrap()
                .hint
                .clone()
                .unwrap()
        };
        assert!(hint(&facts).contains("refused"));
        facts.xwayland = Ok(());
        assert!(hint(&facts).contains("XWayland"));
        facts.input_access = InputAccess::Granted { readable: 3, denied: 0 };
        assert!(hint(&facts).contains("waits (up to 0.75 s)"));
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
