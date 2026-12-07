//! Safe handling of the user's login: a redacting, self-wiping [`Secret`] and a
//! [`SecretStore`] backed by the desktop keyring.
//!
//! Secrets are stored through the freedesktop Secret Service (GNOME Keyring, KWallet,
//! KeePassXC). When no such service is reachable the store keeps secrets in memory for
//! this process only; it never writes a secret to a plain file.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use zeroize::Zeroize;

/// `application` attribute (and label prefix) of every item this crate stores in the keyring.
pub const SECRET_APPLICATION: &str = "dev.sextant.Sextant";

/// Name under which the Path of Exile session cookie is stored.
pub const POESESSID_KEY: &str = "poesessid";

/// A secret string. `Debug` and `Display` print `<redacted>`, the buffer is overwritten
/// when the value is dropped, and it deliberately implements neither `Serialize` nor
/// `PartialEq`, so it cannot end up in a config file or an assertion message by accident.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// The secret itself. Keep the borrow short and never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the secret is the empty string.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Secret(value)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Whether `s` has the shape of a `POESESSID` cookie value: exactly 32 hexadecimal characters.
pub fn valid_poesessid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Where a [`SecretStore`] keeps its secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretBackend {
    /// The desktop keyring (freedesktop Secret Service): secrets survive a restart.
    Keyring,
    /// Memory of this process only: secrets are forgotten on exit.
    Memory {
        /// Why the keyring is not used, for display.
        reason: String,
    },
}

/// Named secrets in the desktop keyring, with an in-memory fallback.
///
/// All methods block (a locked keyring shows its unlock prompt and waits), so call
/// them from a worker thread. The store is `Send + Sync`.
pub struct SecretStore {
    backend: SecretBackend,
    memory: Mutex<HashMap<String, Secret>>,
}

impl fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretStore").field("backend", &self.backend).finish_non_exhaustive()
    }
}

impl SecretStore {
    /// Opens the desktop keyring. Never fails: when no Secret Service is reachable the
    /// store falls back to memory and [`SecretStore::backend`] says why.
    pub fn open() -> SecretStore {
        let backend = match keyring::probe() {
            Ok(()) => SecretBackend::Keyring,
            Err(reason) => SecretBackend::Memory { reason },
        };
        SecretStore { backend, memory: Mutex::new(HashMap::new()) }
    }

    /// A store that only uses memory (tests, or a user who opted out of the keyring).
    pub fn in_memory() -> SecretStore {
        SecretStore {
            backend: SecretBackend::Memory { reason: "the keyring is not in use".into() },
            memory: Mutex::new(HashMap::new()),
        }
    }

    /// Where secrets are kept.
    pub fn backend(&self) -> &SecretBackend {
        &self.backend
    }

    /// Whether secrets survive a restart.
    pub fn is_persistent(&self) -> bool {
        self.backend == SecretBackend::Keyring
    }

    /// Reads a secret. `None` when it is not stored or the keyring cannot be read.
    pub fn get(&self, name: &str) -> Option<Secret> {
        match self.backend {
            SecretBackend::Keyring => keyring::get(name).ok().flatten(),
            SecretBackend::Memory { .. } => self.memory.lock().unwrap().get(name).cloned(),
        }
    }

    /// Stores a secret, replacing an earlier value. The error text never contains the value.
    pub fn set(&self, name: &str, value: &str) -> Result<(), String> {
        if name.is_empty() {
            return Err("the secret needs a name".into());
        }
        match self.backend {
            SecretBackend::Keyring => keyring::set(name, value),
            SecretBackend::Memory { .. } => {
                self.memory.lock().unwrap().insert(name.to_string(), Secret::new(value));
                Ok(())
            }
        }
    }

    /// Removes a secret. Removing one that does not exist is not an error.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        match self.backend {
            SecretBackend::Keyring => keyring::delete(name),
            SecretBackend::Memory { .. } => {
                self.memory.lock().unwrap().remove(name);
                Ok(())
            }
        }
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
mod keyring {
    //! One short-lived D-Bus connection per call: these calls are rare (login, start-up)
    //! and it keeps [`super::SecretStore`] free of connection state.

    use super::{SECRET_APPLICATION, Secret};
    use secret_service::EncryptionType;
    use secret_service::blocking::{Collection, SecretService};
    use std::collections::HashMap;
    use zeroize::Zeroize;

    fn connect() -> Result<SecretService<'static>, String> {
        // Dh: the secret is encrypted on its way over the session bus.
        SecretService::connect(EncryptionType::Dh).map_err(|e| format!("no desktop keyring (Secret Service) is available: {e}"))
    }

    fn collection<'a>(ss: &'a SecretService<'a>) -> Result<Collection<'a>, String> {
        ss.get_default_collection().map_err(|e| format!("the desktop keyring has no default collection: {e}"))
    }

    fn attributes(name: &str) -> HashMap<&str, &str> {
        HashMap::from([("application", SECRET_APPLICATION), ("name", name)])
    }

    pub fn probe() -> Result<(), String> {
        let ss = connect()?;
        collection(&ss).map(|_| ())
    }

    pub fn get(name: &str) -> Result<Option<Secret>, String> {
        let ss = connect()?;
        let col = collection(&ss)?;
        col.ensure_unlocked().map_err(|e| format!("the desktop keyring is locked: {e}"))?;
        let items = col.search_items(attributes(name)).map_err(|e| format!("keyring search failed: {e}"))?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        let bytes = item.get_secret().map_err(|e| format!("keyring read failed: {e}"))?;
        match String::from_utf8(bytes) {
            Ok(s) => Ok(Some(Secret::from(s))),
            Err(e) => {
                e.into_bytes().zeroize();
                Err("the stored secret is not text".into())
            }
        }
    }

    pub fn set(name: &str, value: &str) -> Result<(), String> {
        let ss = connect()?;
        let col = collection(&ss)?;
        col.ensure_unlocked().map_err(|e| format!("the desktop keyring is locked: {e}"))?;
        let label = format!("Sextant: {name}");
        col.create_item(&label, attributes(name), value.as_bytes(), true, "text/plain")
            .map(|_| ())
            .map_err(|e| format!("keyring write failed: {e}"))
    }

    pub fn delete(name: &str) -> Result<(), String> {
        let ss = connect()?;
        let col = collection(&ss)?;
        col.ensure_unlocked().map_err(|e| format!("the desktop keyring is locked: {e}"))?;
        let items = col.search_items(attributes(name)).map_err(|e| format!("keyring search failed: {e}"))?;
        for item in &items {
            item.delete().map_err(|e| format!("keyring delete failed: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(not(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android")))))]
mod keyring {
    use super::Secret;

    const UNSUPPORTED: &str = "the desktop keyring is only supported on Linux";

    pub fn probe() -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn get(_: &str) -> Result<Option<Secret>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn set(_: &str, _: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn delete(_: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Not a real session id.
    const FAKE: &str = "0123456789abcdef0123456789ABCDEF";

    #[test]
    fn secret_is_redacted_everywhere() {
        let s = Secret::new(FAKE);
        assert_eq!(format!("{s:?}"), "<redacted>");
        assert_eq!(format!("{s}"), "<redacted>");
        assert_eq!(format!("{:?}", Some(&s)), "Some(<redacted>)");
        assert_eq!(s.expose(), FAKE);
        assert!(!s.is_empty());
        let copy = s.clone();
        drop(s);
        assert_eq!(copy.expose(), FAKE);
    }

    #[test]
    fn validates_session_ids() {
        assert!(valid_poesessid(FAKE));
        assert!(!valid_poesessid(""));
        assert!(!valid_poesessid(&FAKE[1..]));
        assert!(!valid_poesessid(&format!("{FAKE}0")));
        assert!(!valid_poesessid("0123456789abcdef0123456789abcdeg"));
        assert!(!valid_poesessid("0123456789abcdef0123456789abcde\n"));
        assert!(!valid_poesessid(" 123456789abcdef0123456789abcdef"));
        assert!(!valid_poesessid("０123456789abcdef0123456789abc"));
    }

    #[test]
    fn memory_backend_stores_replaces_and_deletes() {
        let store = SecretStore::in_memory();
        assert!(matches!(store.backend(), SecretBackend::Memory { .. }));
        assert!(!store.is_persistent());
        assert!(store.get(POESESSID_KEY).is_none());
        store.set(POESESSID_KEY, FAKE).unwrap();
        assert_eq!(store.get(POESESSID_KEY).unwrap().expose(), FAKE);
        store.set(POESESSID_KEY, "second").unwrap();
        assert_eq!(store.get(POESESSID_KEY).unwrap().expose(), "second");
        assert!(store.get("other").is_none());
        store.delete(POESESSID_KEY).unwrap();
        assert!(store.get(POESESSID_KEY).is_none());
        store.delete(POESESSID_KEY).unwrap();
        assert!(store.set("", "x").is_err());
        assert!(!format!("{store:?}").contains("second"));
    }

    #[test]
    fn store_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<SecretStore>();
        check::<Secret>();
    }

    /// Only connects to the session keyring and reports the backend; reads and writes nothing.
    #[test]
    #[ignore = "talks to the desktop keyring"]
    fn live_open_reports_a_backend() {
        let store = SecretStore::open();
        println!("backend: {:?}", store.backend());
    }
}
