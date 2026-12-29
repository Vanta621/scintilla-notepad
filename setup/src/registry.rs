//! The registry calls the installer makes, all under `HKCU`. A sandboxed
//! hive confines the same calls beneath `Software\ScintillaTest`.

use std::io;

use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RRF_NOEXPAND,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegDeleteKeyW,
    RegDeleteTreeW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegSetKeyValueW,
};
use windows::core::{PCWSTR, PWSTR};

const SANDBOX_ROOT: &str = r"Software\ScintillaTest";
/// The longest value name the registry accepts, with its terminator.
const MAX_VALUE_NAME: usize = 16_384;

pub struct Hive {
    /// Empty for the real hive, otherwise the sandbox key and a backslash.
    prefix: String,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful RegOpenKeyExW and is
        // closed exactly once.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn check(status: WIN32_ERROR) -> io::Result<()> {
    match status.ok() {
        Ok(()) => Ok(()),
        Err(_) => Err(io::Error::from_raw_os_error(status.0 as i32)),
    }
}

/// A missing key or value counts as `Ok(None)`.
fn found(status: WIN32_ERROR) -> io::Result<Option<()>> {
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(status).map(Some)
}

/// Whole-tree deletion is allowed only for keys that name this program, or
/// the `<ext>_auto_file` handlers Windows generated for it.
fn may_delete_tree(key: &str) -> bool {
    let parts: Vec<&str> = key.split('\\').collect();
    parts.len() >= 3
        && parts.iter().all(|part| !part.is_empty())
        && (parts
            .iter()
            .any(|part| part.to_ascii_lowercase().contains("scintilla"))
            || parts
                .last()
                .is_some_and(|leaf| leaf.ends_with("_auto_file")))
}

impl Hive {
    pub fn current_user() -> Self {
        Self {
            prefix: String::new(),
        }
    }

    pub fn sandbox(name: &str) -> io::Result<Self> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if name.is_empty() || !name.chars().all(plain) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("sandbox name `{name}` must be letters, digits, - or _"),
            ));
        }
        Ok(Self {
            prefix: format!(r"{SANDBOX_ROOT}\{name}\"),
        })
    }

    fn path(&self, key: &str) -> Vec<u16> {
        wide(&format!("{}{key}", self.prefix))
    }

    fn set(&self, key: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> io::Result<()> {
        let (key, name) = (self.path(key), wide(name));
        let len = u32::try_from(data.len()).map_err(io::Error::other)?;
        // SAFETY: both strings are NUL-terminated and `data` holds `len`
        // bytes; all outlive the synchronous call.
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                kind.0,
                Some(data.as_ptr().cast()),
                len,
            )
        })
    }

    /// Create `key` as needed. An empty `name` is the key's default value.
    pub fn set_string(&self, key: &str, name: &str, value: &str) -> io::Result<()> {
        let data: Vec<u8> = wide(value).into_iter().flat_map(u16::to_le_bytes).collect();
        self.set(key, name, REG_SZ, &data)
    }

    pub fn set_dword(&self, key: &str, name: &str, value: u32) -> io::Result<()> {
        self.set(key, name, REG_DWORD, &value.to_le_bytes())
    }

    /// The text of a string value; `None` when it is missing or not text.
    pub fn string(&self, key: &str, name: &str) -> io::Result<Option<String>> {
        let (key, name) = (self.path(key), wide(name));
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let mut bytes = 0u32;
        // SAFETY: a size query; `bytes` is the only memory written.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                flags,
                None,
                None,
                Some(&mut bytes),
            )
        };
        if status == ERROR_UNSUPPORTED_TYPE || found(status)?.is_none() {
            return Ok(None);
        }
        let mut units = vec![0u16; (bytes as usize).div_ceil(2)];
        // SAFETY: `units` is writable for `bytes` bytes, the size passed in.
        check(unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
                flags,
                None,
                Some(units.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        })?;
        let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Ok(Some(String::from_utf16_lossy(&units[..len])))
    }

    fn open(&self, key: &str) -> io::Result<Option<Key>> {
        let key = self.path(key);
        let mut handle = HKEY::default();
        // SAFETY: `key` is NUL-terminated and `handle` receives the result.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                None,
                KEY_READ,
                &mut handle,
            )
        };
        Ok(found(status)?.map(|()| Key(handle)))
    }

    pub fn exists(&self, key: &str) -> io::Result<bool> {
        Ok(self.open(key)?.is_some())
    }

    /// Names of the values directly in `key`; empty when it is missing.
    pub fn value_names(&self, key: &str) -> io::Result<Vec<String>> {
        let Some(open) = self.open(key)? else {
            return Ok(Vec::new());
        };
        let mut names = Vec::new();
        let mut buf = vec![0u16; MAX_VALUE_NAME];
        for index in 0.. {
            let mut len = buf.len() as u32;
            // SAFETY: `buf` is writable for `len` units and the handle is open.
            let status = unsafe {
                RegEnumValueW(
                    open.0,
                    index,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            check(status)?;
            names.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        Ok(names)
    }

    pub fn delete_value(&self, key: &str, name: &str) -> io::Result<()> {
        let (key, name) = (self.path(key), wide(name));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        found(unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(key.as_ptr()),
                PCWSTR(name.as_ptr()),
            )
        })
        .map(drop)
    }

    pub fn delete_tree(&self, key: &str) -> io::Result<()> {
        if !may_delete_tree(key) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing to delete the registry tree `{key}`"),
            ));
        }
        self.delete_tree_unchecked(&self.path(key))
    }

    fn delete_tree_unchecked(&self, path: &[u16]) -> io::Result<()> {
        // SAFETY: `path` is NUL-terminated and names a key below HKCU.
        found(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) }).map(drop)
    }

    /// Remove `key` only if it holds no value and no subkey.
    pub fn delete_if_empty(&self, key: &str) -> io::Result<()> {
        let Some(open) = self.open(key)? else {
            return Ok(());
        };
        let (mut subkeys, mut values) = (0u32, 0u32);
        // SAFETY: the handle is open and only the two counters are written.
        check(unsafe {
            RegQueryInfoKeyW(
                open.0,
                None,
                None,
                None,
                Some(&mut subkeys),
                None,
                None,
                Some(&mut values),
                None,
                None,
                None,
                None,
            )
        })?;
        drop(open);
        if subkeys != 0 || values != 0 {
            return Ok(());
        }
        let key = self.path(key);
        // SAFETY: `key` is NUL-terminated; the call fails on a key with subkeys.
        found(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) }).map(drop)
    }

    /// Remove everything a sandboxed hive wrote. Refuses the real hive.
    pub fn delete_sandbox(&self) -> io::Result<()> {
        let Some(root) = self.prefix.strip_suffix('\\') else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "only a sandbox hive can be removed",
            ));
        };
        self.delete_tree_unchecked(&wide(root))?;
        Self::current_user().delete_if_empty(SANDBOX_ROOT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_deletion_stays_on_keys_that_are_ours() {
        for ours in [
            r"Software\Classes\Applications\scintilla-notepad.exe",
            r"Software\Classes\Scintilla.TextFile",
            r"Software\Classes\txt_auto_file",
            r"Software\Scintilla\Capabilities",
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Scintilla",
        ] {
            assert!(may_delete_tree(ours), "{ours}");
        }
        for other in [
            "",
            "Software",
            r"Software\Classes",
            r"Software\Classes\.txt",
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
            r"Software\Scintilla",
            r"Software\Classes\\scintilla",
        ] {
            assert!(!may_delete_tree(other), "{other}");
        }
        let err = Hive::current_user()
            .delete_sandbox()
            .expect_err("real hive");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(Hive::sandbox(r"..\escape").is_err());
    }
}
