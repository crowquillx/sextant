//! Environment detection on Windows, for `sextant doctor`.
//!
//! ```no_run
//! let capabilities = sextant_platform::env::Capabilities::detect();
//! print!("{}", capabilities.report());
//! ```
//!
//! The Linux module's Wayland, portal and uinput probes have no Windows
//! counterpart: [`global_shortcuts_portal`] and [`remote_desktop_portal`]
//! exist so that callers compile unchanged and always answer
//! [`Error::Unsupported`].

use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::UI::Shell::SHQueryUserNotificationState;

pub use crate::env_common::{Capability, Compositor, Status};
pub use crate::env_win32_eval::Facts;
use crate::error::{Error, Result};
use crate::win32::{ELEVATION_REMEDY, foreground_uipi_blocks, from_wide, self_is_elevated, wide};

/// The desktop: always [`Compositor::Windows`].
pub fn detect_compositor() -> Compositor {
    Compositor::Windows
}

/// There are no desktop portals on Windows: always [`Error::Unsupported`].
pub fn global_shortcuts_portal() -> Result<u32> {
    Err(Error::unsupported(
        "GlobalShortcuts portal",
        "desktop portals are a Linux facility; on Windows Sextant uses keyboard and mouse hooks",
    ))
}

/// There are no desktop portals on Windows: always [`Error::Unsupported`].
pub fn remote_desktop_portal() -> Result<u32> {
    Err(Error::unsupported(
        "RemoteDesktop portal",
        "desktop portals are a Linux facility; on Windows Sextant sends keys with SendInput",
    ))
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
        let mut state = 0;
        // SAFETY: valid out pointer.
        let notification_state =
            (unsafe { SHQueryUserNotificationState(&mut state) } >= 0).then_some(state);
        Capabilities::from_facts(Facts {
            compositor: Compositor::Windows,
            windows_version: windows_version(),
            elevated: self_is_elevated(),
            notification_state,
            foreground_blocked: foreground_uipi_blocks(),
        })
    }

    /// Derives the per-feature verdicts from facts.
    pub fn from_facts(facts: Facts) -> Capabilities {
        let items = crate::env_win32_eval::evaluate(&facts, ELEVATION_REMEDY);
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

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

fn registry_string(name: &str) -> Option<String> {
    let (key, value) = (wide(CURRENT_VERSION), wide(name));
    let mut buffer = [0u16; 256];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: NUL-terminated names; buffer and its size in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (status == 0).then(|| from_wide(&buffer[..size as usize / 2])).filter(|s| !s.is_empty())
}

fn registry_dword(name: &str) -> Option<u32> {
    let (key, value) = (wide(CURRENT_VERSION), wide(name));
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: as above, for a DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(data)
}

/// "Windows 11 Pro 24H2 (build 26100)". `ProductName` still says
/// "Windows 10" on Windows 11, so builds from 22000 on are renamed.
fn windows_version() -> Option<String> {
    let build: Option<u32> = registry_string("CurrentBuildNumber").and_then(|b| b.parse().ok());
    let mut product = registry_string("ProductName")?;
    if build.is_some_and(|b| b >= 22000) && product.starts_with("Windows 10") {
        product = product.replacen("Windows 10", "Windows 11", 1);
    }
    let display = registry_string("DisplayVersion");
    let revision = registry_dword("UBR");
    let mut text = product;
    if let Some(display) = display {
        text.push(' ');
        text.push_str(&display);
    }
    if let Some(build) = build {
        text.push_str(&format!(" (build {build}"));
        if let Some(revision) = revision {
            text.push_str(&format!(".{revision}"));
        }
        text.push(')');
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs Windows: the probes answer and the report names the system.
    #[test]
    fn detects_the_running_system() {
        let capabilities = Capabilities::detect();
        assert_eq!(capabilities.facts.compositor, Compositor::Windows);
        assert!(capabilities.facts.windows_version.as_deref().is_some_and(|v| v.contains("Windows")));
        let report = capabilities.report();
        assert!(report.starts_with("Compositor: Windows\n"), "{report}");
        assert!(capabilities.get("synthetic input").is_some());
        assert!(global_shortcuts_portal().is_err());
        assert!(matches!(remote_desktop_portal(), Err(Error::Unsupported { .. })));
    }
}
