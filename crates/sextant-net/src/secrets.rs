//! Safe handling of the user's login: a redacting, self-wiping [`Secret`] and a
//! [`SecretStore`] backed by the platform's credential store.
//!
//! - Linux: the freedesktop Secret Service (GNOME Keyring, KWallet, KeePassXC).
//! - Windows: Windows Credential Manager, as per-user generic credentials (encrypted with
//!   the user's DPAPI key and readable only by processes running as that user).
//! - Elsewhere, or when the platform store is unreachable: memory of this process only.
//!
//! The store never writes a secret to a plain file, and no error text it produces contains
//! the secret.

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use zeroize::Zeroize;

/// `application` attribute (and label prefix) of every item this crate stores in the keyring.
/// On Windows it is the prefix of the credential's target name (`dev.sextant.Sextant/<name>`).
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

/// Finds the `POESESSID` value in whatever the user copied from a browser: the bare value,
/// `POESESSID=…`, a whole `Cookie:` header, a row of the developer tools' cookie table, or
/// a "Copy as cURL" command.
///
/// A value named `POESESSID` wins. Without the name, the text must hold exactly one
/// stand-alone run of 32 hexadecimal characters, so that a stray hash is not mistaken for
/// the session. `None` when nothing fits; the input is never echoed anywhere.
pub fn extract_poesessid(text: &str) -> Option<String> {
    const NAME: &[u8] = b"poesessid";
    let bytes = text.as_bytes();
    // A run of exactly 32 hex characters starting at `at`, not glued to more word characters.
    let token_at = |at: usize| -> Option<&str> {
        let end = at.checked_add(32)?;
        let run = bytes.get(at..end)?;
        let glued = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        (run.iter().all(u8::is_ascii_hexdigit) && !glued(bytes.get(end)) && !(at > 0 && glued(bytes.get(at - 1)))).then(|| &text[at..end])
    };
    let mut i = 0;
    while let Some(off) = bytes[i..].windows(NAME.len()).position(|w| w.eq_ignore_ascii_case(NAME)) {
        let mut at = i + off + NAME.len();
        // `=`, `:`, tabs, spaces and quotes separate the name from the value in every format above.
        while bytes.get(at).is_some_and(|b| matches!(b, b'=' | b':' | b' ' | b'\t' | b'"' | b'\'')) {
            at += 1;
        }
        if let Some(value) = token_at(at) {
            return Some(value.to_owned());
        }
        i += off + NAME.len();
    }
    let mut found = (0..bytes.len()).filter_map(token_at);
    match (found.next(), found.next()) {
        (Some(value), None) => Some(value.to_owned()),
        _ => None,
    }
}

/// Where a [`SecretStore`] keeps its secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretBackend {
    /// The platform credential store (freedesktop Secret Service on Linux, Credential
    /// Manager on Windows): secrets survive a restart.
    Keyring,
    /// Memory of this process only: secrets are forgotten on exit.
    Memory {
        /// Why the keyring is not used, for display.
        reason: String,
    },
}

/// Named secrets in the platform credential store, with an in-memory fallback.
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
    /// Opens the platform credential store. Never fails: when it is not reachable (no
    /// Secret Service on Linux, no logon session on Windows, other platforms) the store
    /// falls back to memory and [`SecretStore::backend`] says why.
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

#[cfg(target_os = "linux")]
mod keyring {
    //! One short-lived D-Bus connection per call: these calls are rare (login, start-up)
    //! and it keeps [`super::SecretStore`] free of connection state.

    use super::{SECRET_APPLICATION, Secret};
    use secret_service::EncryptionType;
    use secret_service::blocking::{Collection, SecretService};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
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

    /// Set once the player turned down the keyring's unlock prompt, so reading the other
    /// secrets at start-up does not ask again; storing one (an explicit sign-in) still asks.
    static DECLINED: AtomicBool = AtomicBool::new(false);

    /// Unlocks a locked keyring: the desktop shows its password prompt and this waits for it.
    fn unlock(col: &Collection<'_>, ask: bool) -> Result<(), String> {
        if !col.is_locked().map_err(|e| format!("the desktop keyring did not answer: {e}"))? {
            return Ok(());
        }
        if !ask {
            return Err("the desktop keyring is locked".into());
        }
        match col.unlock() {
            Ok(()) => {
                DECLINED.store(false, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                DECLINED.store(true, Ordering::Relaxed);
                Err(format!("the desktop keyring stayed locked: {e}"))
            }
        }
    }

    pub fn get(name: &str) -> Result<Option<Secret>, String> {
        let ss = connect()?;
        let col = collection(&ss)?;
        // A locked keyring is still searched, so nothing is asked for a secret never stored.
        let items = col.search_items(attributes(name)).map_err(|e| format!("keyring search failed: {e}"))?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        unlock(&col, !DECLINED.load(Ordering::Relaxed))?;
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
        unlock(&col, true)?;
        let label = format!("Sextant: {name}");
        col.create_item(&label, attributes(name), value.as_bytes(), true, "text/plain")
            .map(|_| ())
            .map_err(|e| format!("keyring write failed: {e}"))
    }

    pub fn delete(name: &str) -> Result<(), String> {
        let ss = connect()?;
        let col = collection(&ss)?;
        let items = col.search_items(attributes(name)).map_err(|e| format!("keyring search failed: {e}"))?;
        if !items.is_empty() {
            unlock(&col, true)?;
        }
        for item in &items {
            item.delete().map_err(|e| format!("keyring delete failed: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod keyring {
    //! Windows Credential Manager. Each secret is a `CRED_TYPE_GENERIC` credential with the
    //! target name `dev.sextant.Sextant/<name>`, persisted `CRED_PERSIST_LOCAL_MACHINE`:
    //! it belongs to the current user, survives logoff and reboot, and does not roam to
    //! other machines with a roaming profile (`CRED_PERSIST_ENTERPRISE` would). Windows
    //! encrypts the blob with the user's DPAPI key. The blob holds the UTF-8 bytes of
    //! the value (this crate is the only reader).
    //!
    //! Every buffer that held the secret on our side is overwritten before it is freed,
    //! including the copy Windows allocates in `CredReadW`. Error texts carry only the
    //! Windows error code and its system message, never the value.

    use super::{SECRET_APPLICATION, Secret};
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
    use windows_sys::Win32::Security::Credentials::{
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
    };
    use zeroize::{Zeroize, Zeroizing};

    /// Target name of a secret, NUL-terminated UTF-16.
    fn target(name: &str) -> Result<Vec<u16>, String> {
        if name.contains('\0') {
            return Err("the secret name contains a NUL character".into());
        }
        Ok(wide(&format!("{SECRET_APPLICATION}/{name}")))
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Describes a Win32 error code: the code and the system's message for it.
    fn describe(what: &str, code: u32) -> String {
        format!("{what} (Windows error {code}: {})", std::io::Error::from_raw_os_error(code as i32))
    }

    /// Reads the credential; `Ok(None)` when it does not exist.
    fn read(name: &str) -> Result<Option<Secret>, String> {
        let target = target(name)?;
        let mut cred: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated and outlives the call; `cred` receives a
        // buffer allocated by Windows that we release with `CredFree` below.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) };
        if ok == 0 {
            // SAFETY: plain FFI call, no arguments.
            let code = unsafe { GetLastError() };
            return if code == ERROR_NOT_FOUND { Ok(None) } else { Err(describe("Windows Credential Manager read failed", code)) };
        }
        // SAFETY: on success `cred` points to a valid CREDENTIALW whose blob is
        // `CredentialBlobSize` bytes at `CredentialBlob` (or null when the size is 0).
        // The memory is writable (it is ours until `CredFree`), so we wipe it in place.
        let bytes = unsafe {
            let c = &*cred;
            let len = c.CredentialBlobSize as usize;
            let mut copy = Zeroizing::new(Vec::with_capacity(len));
            if len > 0 && !c.CredentialBlob.is_null() {
                let blob = std::slice::from_raw_parts_mut(c.CredentialBlob, len);
                copy.extend_from_slice(blob);
                blob.zeroize();
            }
            CredFree(cred as *const core::ffi::c_void);
            copy
        };
        match std::str::from_utf8(&bytes) {
            Ok(s) => Ok(Some(Secret::new(s))),
            Err(_) => Err("the stored secret is not text".into()),
        }
    }

    pub fn probe() -> Result<(), String> {
        // Reading a name that is normally absent tells whether this logon session has a
        // credential store at all (`ERROR_NO_SUCH_LOGON_SESSION` for some service or
        // network logons) without touching a real secret.
        read("probe").map(drop).map_err(|e| format!("Windows Credential Manager is not available: {e}"))
    }

    pub fn get(name: &str) -> Result<Option<Secret>, String> {
        read(name)
    }

    pub fn set(name: &str, value: &str) -> Result<(), String> {
        let target = target(name)?;
        if value.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(format!("the secret is longer than the {CRED_MAX_CREDENTIAL_BLOB_SIZE} bytes Windows Credential Manager can hold"));
        }
        // `CredWriteW` wants a mutable blob pointer: give it a private copy that is wiped on drop.
        let mut blob = Zeroizing::new(value.as_bytes().to_vec());
        let mut user = wide(name);
        let mut comment = wide("Sextant: Path of Exile session");
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_ptr() as *mut u16,
            Comment: comment.as_mut_ptr(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: if blob.is_empty() { ptr::null_mut() } else { blob.as_mut_ptr() },
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..CREDENTIALW::default()
        };
        // SAFETY: every pointer in `cred` points into a live, NUL-terminated (strings) or
        // correctly sized (blob) buffer owned by this frame; Windows copies them.
        let ok = unsafe { CredWriteW(&cred, 0) };
        // SAFETY: plain FFI call, no arguments.
        let code = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        blob.zeroize();
        if ok == 0 { Err(describe("Windows Credential Manager write failed", code)) } else { Ok(()) }
    }

    pub fn delete(name: &str) -> Result<(), String> {
        let target = target(name)?;
        // SAFETY: `target` is NUL-terminated and outlives the call.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0 {
            return Ok(());
        }
        // SAFETY: plain FFI call, no arguments.
        match unsafe { GetLastError() } {
            ERROR_NOT_FOUND => Ok(()),
            code => Err(describe("Windows Credential Manager delete failed", code)),
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod keyring {
    use super::Secret;

    const UNSUPPORTED: &str = "a system keyring is only supported on Linux and Windows";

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
    fn poesessid_is_found_in_what_browsers_copy() {
        let v = "00112233445566778899aabbccddeeff";
        let found = |s: &str| extract_poesessid(s);
        for pasted in [
            v.to_owned(),
            format!("  {v}\n"),
            format!("POESESSID={v}"),
            format!("poesessid = \"{v}\""),
            // A Cookie header with other cookies around it.
            format!("Cookie: cf_clearance=abc; POESESSID={v}; other=1"),
            // A row of Chrome's cookie table (tab separated).
            format!("POESESSID\t{v}\t.pathofexile.com\t/\t2027-01-01T00:00:00.000Z\t41\t✓\t✓\tLax"),
            // Firefox's storage sidebar.
            format!("POESESSID:\"{v}\""),
            // "Copy as cURL": another 32-hex value comes first, the named one still wins.
            format!("curl 'https://www.pathofexile.com/my-account' -H 'If-None-Match: \"ffeeddccbbaa99887766554433221100\"' -b 'POESESSID={v}; x=y'"),
        ] {
            assert_eq!(found(&pasted).as_deref(), Some(v), "{pasted:?}");
        }
        assert_eq!(found(FAKE).as_deref(), Some(FAKE));
        // Nothing, too short, too long, or two candidates without a name.
        assert_eq!(found(""), None);
        assert_eq!(found(&v[1..]), None);
        assert_eq!(found(&format!("{v}0")), None);
        assert_eq!(found(&format!("POESESSID={}", &v[1..])), None);
        assert_eq!(found(&format!("{v} ffeeddccbbaa99887766554433221100")), None);
        assert_eq!(found(&format!("x{v}")), None);
        // A non-ASCII neighbour does not split a character.
        assert_eq!(found(&format!("é{v}é")).as_deref(), Some(v));
        assert_eq!(found("POESESSID"), None);
        assert_eq!(found("POESESSIDé"), None);
    }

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
