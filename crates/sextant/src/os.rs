//! What differs between Linux and Windows below the features: the home directory, where files
//! live, owner-only files, and local time. The decisions are plain functions over the values the
//! system gave (environment variables, a SID string), so they are tested on every system; the
//! Win32 calls that fetch those values live in the `win` module (built on Windows only).

use std::ffi::OsString;
use std::path::PathBuf;

/// The user's home directory: `HOME`, and on Windows `USERPROFILE` when `HOME` is unset.
pub fn home_dir() -> Option<PathBuf> {
    home_from(std::env::var_os("HOME"), if cfg!(windows) { std::env::var_os("USERPROFILE") } else { None })
}

/// The user's document folder on Windows, wherever it was moved to (OneDrive, another drive).
/// `None` elsewhere: there the game's documents are inside its Wine or Proton prefix.
pub fn documents_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        win::known_folder("Documents").map(PathBuf::from).or_else(|| home_dir().map(|h| h.join("Documents")))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// This program's file. Once an upgrade has replaced it, Linux names the running one
/// `… (deleted)`; the new one is then at the path without that.
pub fn current_exe() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(without_deleted)
}

fn without_deleted(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(path) if cfg!(target_os = "linux") && !exe.exists() => path.into(),
        _ => exe,
    }
}

/// A path typed in settings, with a leading `~/` taken as the home folder as a shell would.
pub fn expand_home(path: &str) -> PathBuf {
    match path.trim().strip_prefix("~/") {
        Some(rest) => home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(path.trim())),
        None => PathBuf::from(path.trim()),
    }
}

fn home_from(home: Option<OsString>, profile: Option<OsString>) -> Option<PathBuf> {
    [home, profile].into_iter().flatten().filter(|v| !v.is_empty()).map(PathBuf::from).next()
}

/// Sextant's three directories on Windows.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub struct WindowsDirs {
    /// `%APPDATA%\Sextant`: settings, roaming with the profile.
    pub config: PathBuf,
    /// `%LOCALAPPDATA%\Sextant\cache`: downloads that can be fetched again.
    pub cache: PathBuf,
    /// `%LOCALAPPDATA%\Sextant\state`: trade history, progress, tokens. Machine-local.
    pub state: PathBuf,
}

/// Where Sextant keeps its files on Windows, from `APPDATA`, `LOCALAPPDATA` and `USERPROFILE`.
/// `known` answers for a variable that is missing or not an absolute path (the shell's known
/// folders). Paths are joined with `\` whatever system runs this, so the result is the same in a
/// test on Linux.
#[cfg(any(windows, test))]
pub fn windows_dirs(env: impl Fn(&str) -> Option<OsString>, known: impl Fn(&str) -> Option<String>) -> WindowsDirs {
    let absolute = |v: &str| {
        let b = v.as_bytes();
        (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')) || v.starts_with("\\\\")
    };
    let var = |name: &str| env(name).and_then(|v| v.into_string().ok()).filter(|v| absolute(v)).or_else(|| known(name).filter(|v| absolute(v)));
    let join = |base: &str, rest: &str| PathBuf::from(format!("{}\\{rest}", base.trim_end_matches(['\\', '/'])));
    let profile = var("USERPROFILE");
    let roaming = var("APPDATA").or_else(|| profile.as_ref().map(|p| format!("{}\\AppData\\Roaming", p.trim_end_matches(['\\', '/']))));
    let local = var("LOCALAPPDATA").or_else(|| profile.as_ref().map(|p| format!("{}\\AppData\\Local", p.trim_end_matches(['\\', '/']))));
    // Nothing at all (a service account with a stripped environment): next to the program's
    // working directory is still better than refusing to start.
    let roaming = roaming.unwrap_or_else(|| ".".into());
    let local = local.unwrap_or_else(|| roaming.clone());
    WindowsDirs { config: join(&roaming, "Sextant"), cache: join(&local, "Sextant\\cache"), state: join(&local, "Sextant\\state") }
}

/// The current user's [`WindowsDirs`].
#[cfg(windows)]
pub fn windows_user_dirs() -> WindowsDirs {
    windows_dirs(|name| std::env::var_os(name), win::known_folder)
}

/// The SDDL for a file only its owner (and the system) can open. `P` protects the DACL, so the
/// folder's inherited entries (Administrators, for example) no longer apply.
#[cfg(any(windows, test))]
pub fn private_file_sddl(user_sid: &str) -> String {
    format!("D:P(A;;FA;;;SY)(A;;FA;;;{user_sid})")
}

/// Whether `sid` looks like a string SID (`S-1-5-21-…`), so it can go into SDDL and a pipe name
/// without changing their meaning.
#[cfg(any(windows, test))]
pub fn is_string_sid(sid: &str) -> bool {
    let mut parts = sid.split('-');
    parts.next() == Some("S") && {
        let rest: Vec<&str> = parts.collect();
        rest.len() >= 2 && rest.iter().all(|p| !p.is_empty() && p.len() <= 20 && p.bytes().all(|b| b.is_ascii_digit()))
    }
}

/// This computer's offset from UTC at `secs` (Unix time), in seconds, as the local clock had it
/// then (daylight saving included). `None` when the system cannot say.
pub fn local_utc_offset_at(secs: i64) -> Option<i64> {
    #[cfg(unix)]
    {
        // SAFETY: an all-zero `tm` is a valid value for localtime_r to overwrite.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let t = secs as libc::time_t;
        // SAFETY: both pointers are valid for the call; `localtime_r` writes only into `tm`.
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() { None } else { Some(tm.tm_gmtoff as i64) }
    }
    #[cfg(windows)]
    {
        win::local_utc_offset_at(secs)
    }
}

#[cfg(windows)]
pub mod win {
    //! Win32 calls: the current user's SID, owner-only ACLs, known folders, local time.

    use std::io;
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HLOCAL, LocalFree, SYSTEMTIME};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, EqualSid, GetLengthSid, GetSecurityDescriptorDacl, GetTokenInformation, IsValidSid, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
    use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_Programs, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    /// A NUL-terminated UTF-16 copy of `s`.
    pub fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(Some(0)).collect()
    }

    /// A handle closed on drop.
    pub struct Owned(pub HANDLE);

    // SAFETY: a kernel handle may be used and closed from any thread.
    unsafe impl Send for Owned {}

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle is owned by this value and closed exactly once.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    /// A binary SID, copied out of the token that held it.
    #[derive(Clone)]
    pub struct Sid(Vec<u8>);

    impl Sid {
        pub fn as_psid(&self) -> PSID {
            self.0.as_ptr() as PSID
        }

        /// The `S-1-5-21-…` spelling.
        pub fn to_string_sid(&self) -> io::Result<String> {
            let mut out: windows_sys::core::PWSTR = std::ptr::null_mut();
            // SAFETY: the SID is a valid binary SID; on success `out` is a LocalAlloc'd string.
            if unsafe { ConvertSidToStringSidW(self.as_psid(), &mut out) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `out` is NUL-terminated UTF-16 owned by us until LocalFree.
            let text = unsafe {
                let len = (0..).take_while(|&i| *out.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(out, len))
            };
            // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc.
            unsafe { LocalFree(out as HLOCAL) };
            Ok(text)
        }
    }

    impl PartialEq for Sid {
        fn eq(&self, other: &Sid) -> bool {
            // SAFETY: both are valid binary SIDs owned by their values.
            unsafe { EqualSid(self.as_psid(), other.as_psid()) != 0 }
        }
    }

    /// The user SID of an access token.
    pub fn token_user(token: HANDLE) -> io::Result<Sid> {
        let mut len = 0u32;
        // SAFETY: a size query with a null buffer; fails with ERROR_INSUFFICIENT_BUFFER.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        // u64 elements keep TOKEN_USER suitably aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buf` holds at least `len` bytes.
        if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call filled `buf` with a TOKEN_USER whose SID points inside `buf`.
        let sid = unsafe { (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid };
        // SAFETY: `sid` points into `buf`, which is alive; validity is checked before the length.
        unsafe {
            if IsValidSid(sid) == 0 {
                return Err(io::Error::other("the token holds no valid user SID"));
            }
            let n = GetLengthSid(sid) as usize;
            Ok(Sid(std::slice::from_raw_parts(sid as *const u8, n).to_vec()))
        }
    }

    /// The user this process runs as.
    pub fn current_user() -> io::Result<Sid> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handle needs no closing; `token` receives a handle we own.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Owned(token);
        token_user(token.0)
    }

    /// The user another process runs as.
    pub fn process_user(pid: u32) -> io::Result<Sid> {
        // SAFETY: plain call; a null result is checked.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = Owned(process);
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is open with query access; `token` receives a handle we own.
        if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = Owned(token);
        token_user(token.0)
    }

    /// The owner of a kernel object (a pipe end), read through a handle with `READ_CONTROL`.
    pub fn handle_owner(h: HANDLE) -> io::Result<Sid> {
        let mut owner: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `owner` points into `sd`, which we free after copying the SID out.
        let rc = unsafe { GetSecurityInfo(h, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let sd = SecurityDescriptor(sd);
        // SAFETY: `owner` points into `sd`, alive here; validity is checked before the length.
        let sid = unsafe {
            if owner.is_null() || IsValidSid(owner) == 0 {
                return Err(io::Error::other("the object has no owner"));
            }
            Sid(std::slice::from_raw_parts(owner as *const u8, GetLengthSid(owner) as usize).to_vec())
        };
        drop(sd);
        Ok(sid)
    }

    /// A self-relative security descriptor built from SDDL, freed on drop.
    pub struct SecurityDescriptor(pub PSECURITY_DESCRIPTOR);

    impl SecurityDescriptor {
        pub fn from_sddl(sddl: &str) -> io::Result<SecurityDescriptor> {
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let text = wide(sddl);
            // SAFETY: `text` is NUL-terminated; on success `sd` is LocalAlloc'd and ours.
            if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(SecurityDescriptor(sd))
        }

        /// The DACL inside the descriptor.
        pub fn dacl(&self) -> io::Result<*mut ACL> {
            let (mut present, mut defaulted) = (0, 0);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            // SAFETY: the descriptor is valid while `self` lives; the DACL points into it.
            if unsafe { GetSecurityDescriptorDacl(self.0, &mut present, &mut dacl, &mut defaulted) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if present == 0 || dacl.is_null() {
                return Err(io::Error::other("the security descriptor has no DACL"));
            }
            Ok(dacl)
        }
    }

    impl Drop for SecurityDescriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
    }

    fn private_descriptor() -> io::Result<SecurityDescriptor> {
        let sid = current_user()?.to_string_sid()?;
        SecurityDescriptor::from_sddl(&super::private_file_sddl(&sid))
    }

    fn check(rc: u32) -> io::Result<()> {
        if rc == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(rc as i32)) }
    }

    /// Replaces an open file's DACL with "this user and SYSTEM only", not inherited. The handle
    /// needs `WRITE_DAC`, which a file's owner always has.
    pub fn restrict_file(file: &std::fs::File) -> io::Result<()> {
        let sd = private_descriptor()?;
        let dacl = sd.dacl()?;
        // SAFETY: the handle is open; the DACL lives as long as `sd`.
        check(unsafe {
            SetSecurityInfo(file.as_raw_handle() as HANDLE, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), dacl, std::ptr::null())
        })
    }

    /// The same for a file by path.
    pub fn restrict_path(path: &Path) -> io::Result<()> {
        let sd = private_descriptor()?;
        let dacl = sd.dacl()?;
        let name = wide(path);
        // SAFETY: `name` is NUL-terminated; the DACL lives as long as `sd`.
        check(unsafe { SetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), dacl, std::ptr::null()) })
    }

    /// A shell known folder, for the variable names [`super::windows_dirs`] asks about and
    /// `Documents` and `Programs` (the Start Menu's programs folder).
    pub fn known_folder(name: &str) -> Option<String> {
        let id = match name {
            "APPDATA" => FOLDERID_RoamingAppData,
            "LOCALAPPDATA" => FOLDERID_LocalAppData,
            "USERPROFILE" => FOLDERID_Profile,
            "Documents" => FOLDERID_Documents,
            "Programs" => FOLDERID_Programs,
            _ => return None,
        };
        let mut out: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: `out` receives a CoTaskMemAlloc'd string, freed below even on failure.
        let hr = unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut out) };
        let text = (hr >= 0 && !out.is_null()).then(|| {
            // SAFETY: `out` is a NUL-terminated UTF-16 string.
            unsafe {
                let len = (0..).take_while(|&i| *out.add(i) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(out, len))
            }
        });
        // SAFETY: freeing null is allowed; otherwise the buffer came from the shell's allocator.
        unsafe { CoTaskMemFree(out as *const _) };
        text
    }

    /// Closes the console window Windows opened for this process, when no one else uses it.
    ///
    /// Sextant is a console program so that `sextant doctor` and the other commands print into
    /// the terminal they were typed in. Started from the Start Menu or at sign-in, Windows gives
    /// it a console window of its own, which would sit beside the overlay all day. A console
    /// whose only process is Sextant is that window; a terminal's console also lists the shell,
    /// so it is kept.
    pub fn detach_own_console() {
        use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        let mut ids = [0u32; 2];
        // SAFETY: `ids` holds two entries, as passed.
        let count = unsafe { GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) };
        if count == 1 {
            // SAFETY: plain call; later writes to stdout/stderr are dropped by the system.
            unsafe { FreeConsole() };
        }
    }

    /// 100 ns intervals between 1601-01-01 and 1970-01-01.
    const EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;

    fn to_filetime(secs: i64) -> FILETIME {
        let t = (secs * 10_000_000 + EPOCH_DIFF_100NS) as u64;
        FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }
    }

    fn from_filetime(ft: FILETIME) -> i64 {
        let t = (u64::from(ft.dwHighDateTime) << 32 | u64::from(ft.dwLowDateTime)) as i64;
        (t - EPOCH_DIFF_100NS).div_euclid(10_000_000)
    }

    /// Local minus UTC at `secs`, through the active time zone's rules for that date.
    pub fn local_utc_offset_at(secs: i64) -> Option<i64> {
        if !(0..=32_503_680_000).contains(&secs) {
            return None;
        }
        // SAFETY: all-zero SYSTEMTIME/FILETIME are valid values to be overwritten.
        let (mut utc, mut local, mut back): (SYSTEMTIME, SYSTEMTIME, FILETIME) = unsafe { std::mem::zeroed() };
        let ft = to_filetime(secs);
        // SAFETY: valid pointers to local values; a null zone means "the active time zone".
        let ok = unsafe { FileTimeToSystemTime(&ft, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0 && SystemTimeToFileTime(&local, &mut back) != 0 };
        ok.then(|| from_filetime(back) - secs)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The DACL of an open file, as SDDL.
        fn dacl_sddl(file: &std::fs::File) -> String {
            use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: valid out pointers; `sd` is freed by the guard below.
            let rc = unsafe {
                GetSecurityInfo(file.as_raw_handle() as HANDLE, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd)
            };
            assert_eq!(rc, 0);
            let sd = SecurityDescriptor(sd);
            let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
            // SAFETY: `sd` is a valid descriptor; `text` is LocalAlloc'd on success.
            assert_ne!(unsafe { ConvertSecurityDescriptorToStringSecurityDescriptorW(sd.0, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut text, std::ptr::null_mut()) }, 0);
            // SAFETY: NUL-terminated, freed right after.
            unsafe {
                let len = (0..).take_while(|&i| *text.add(i) != 0).count();
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
                LocalFree(text as HLOCAL);
                s
            }
        }

        #[test]
        fn private_files_name_only_the_user_and_system() {
            let dir = std::env::temp_dir().join(format!("sextant-acl-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("secret.toml");
            crate::config::write_private(&path, b"token = 1").unwrap();
            let sid = current_user().unwrap().to_string_sid().unwrap();
            let sddl = dacl_sddl(&std::fs::File::open(&path).unwrap());
            assert!(sddl.starts_with("D:P"), "{sddl}");
            assert!(sddl.contains(&sid), "{sddl}");
            // Only two entries: the user and SYSTEM.
            assert_eq!(sddl.matches("(A;").count(), 2, "{sddl}");
            // An existing file is narrowed too, and keeps its new content.
            crate::config::write_private(&path, b"token = 2").unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"token = 2");
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn current_user_is_a_string_sid() {
            let sid = current_user().unwrap().to_string_sid().unwrap();
            assert!(super::super::is_string_sid(&sid), "{sid}");
            assert!(current_user().unwrap() == process_user(std::process::id()).unwrap());
        }

        #[test]
        fn known_folders_exist() {
            for name in ["APPDATA", "LOCALAPPDATA", "USERPROFILE", "Documents", "Programs"] {
                let path = known_folder(name).unwrap_or_else(|| panic!("{name}"));
                assert!(std::path::Path::new(&path).is_absolute(), "{name}: {path}");
            }
        }

        #[test]
        fn local_offset_matches_the_zone() {
            let off = local_utc_offset_at(1_700_000_000).unwrap();
            assert!((-14 * 3600..=14 * 3600).contains(&off));
            assert_eq!(off % 900, 0, "time zones are whole quarter hours");
        }

        #[test]
        fn filetime_round_trip() {
            for secs in [0, 1_700_000_000, 4_102_444_800] {
                assert_eq!(super::from_filetime(super::to_filetime(secs)), secs);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_replaced_program_is_found_at_its_path() {
        let dir = std::env::temp_dir().join(format!("sextant-os-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, odd) = (dir.join("sextant"), dir.join("sextant (deleted)"));
        assert_eq!(without_deleted(exe.clone()), exe);
        assert_eq!(without_deleted(odd.clone()), exe);
        std::fs::write(&odd, "").unwrap();
        assert_eq!(without_deleted(odd.clone()), odd, "a file really called that");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn home_prefers_home_then_profile() {
        assert_eq!(home_from(os("/home/a"), os("C:\\Users\\a")), Some(PathBuf::from("/home/a")));
        assert_eq!(home_from(None, os("C:\\Users\\a")), Some(PathBuf::from("C:\\Users\\a")));
        assert_eq!(home_from(os(""), None), None);
    }

    #[test]
    fn windows_dirs_from_environment() {
        let env = |name: &str| match name {
            "APPDATA" => os("C:\\Users\\Player\\AppData\\Roaming"),
            "LOCALAPPDATA" => os("C:\\Users\\Player\\AppData\\Local\\"),
            "USERPROFILE" => os("C:\\Users\\Player"),
            _ => None,
        };
        let d = windows_dirs(env, |_| None);
        assert_eq!(d.config, PathBuf::from("C:\\Users\\Player\\AppData\\Roaming\\Sextant"));
        assert_eq!(d.cache, PathBuf::from("C:\\Users\\Player\\AppData\\Local\\Sextant\\cache"));
        assert_eq!(d.state, PathBuf::from("C:\\Users\\Player\\AppData\\Local\\Sextant\\state"));
    }

    #[test]
    fn windows_dirs_fall_back_to_known_folders_then_profile() {
        // A relative or missing variable is not trusted; the known folder answers instead.
        let env = |name: &str| match name {
            "APPDATA" => os("relative\\dir"),
            "USERPROFILE" => os("D:\\Profiles\\P"),
            _ => None,
        };
        let known = |name: &str| (name == "APPDATA").then(|| "E:\\Roam".to_owned());
        let d = windows_dirs(env, known);
        assert_eq!(d.config, PathBuf::from("E:\\Roam\\Sextant"));
        assert_eq!(d.cache, PathBuf::from("D:\\Profiles\\P\\AppData\\Local\\Sextant\\cache"));
        // A UNC profile (roaming profiles on a server) counts as absolute.
        let d = windows_dirs(|n| (n == "USERPROFILE").then(|| OsString::from("\\\\srv\\home\\p")), |_| None);
        assert_eq!(d.config, PathBuf::from("\\\\srv\\home\\p\\AppData\\Roaming\\Sextant"));
        let d = windows_dirs(|_| None, |_| None);
        assert_eq!(d.config, PathBuf::from(".\\Sextant"));
    }

    #[test]
    fn private_sddl_names_only_the_user_and_system() {
        let sid = "S-1-5-21-1004336348-1177238915-682003330-1001";
        assert!(is_string_sid(sid));
        assert_eq!(private_file_sddl(sid), format!("D:P(A;;FA;;;SY)(A;;FA;;;{sid})"));
        for bad in ["", "S-1", "S-1-5-)(A;;FA;;;WD", "s-1-5-18", "S-1-5-", "S-1-x-2"] {
            assert!(!is_string_sid(bad), "{bad}");
        }
    }

    #[test]
    fn local_offset_is_plausible() {
        let off = local_utc_offset_at(1_700_000_000).expect("offset");
        assert!((-14 * 3600..=14 * 3600).contains(&off));
    }
}
