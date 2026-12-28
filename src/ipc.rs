//! Named-pipe IPC: a single owning process hosts all windows; secondary
//! launches forward their file arguments over
//! `\\.\pipe\scintilla-notepad-v1-<user>` and exit immediately.
//!
//! Framing: `u32` little-endian length prefix + UTF-8 JSON payload.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRequest {
    #[serde(default, with = "path_wire")]
    pub files: Vec<PathBuf>,
    /// `--new-window` was explicitly passed on the secondary command line.
    #[serde(default)]
    pub force_new_window: bool,
    /// No files and no force flag: just bring the app forward.
    #[serde(default)]
    pub activate_only: bool,
}

/// Paths cross the pipe losslessly: Windows paths are UTF-16 code units,
/// so an unpaired surrogate survives the round trip (serde's default
/// `PathBuf` encoding is UTF-8 and rejects those).
mod path_wire {
    use std::path::PathBuf;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[cfg(windows)]
    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        use std::os::windows::ffi::OsStrExt;
        let encoded: Vec<Vec<u16>> = paths
            .iter()
            .map(|path| path.as_os_str().encode_wide().collect())
            .collect();
        encoded.serialize(serializer)
    }

    #[cfg(windows)]
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<PathBuf>, D::Error> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        let encoded = Vec::<Vec<u16>>::deserialize(deserializer)?;
        Ok(encoded
            .into_iter()
            .map(|units| PathBuf::from(OsString::from_wide(&units)))
            .collect())
    }

    #[cfg(not(windows))]
    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        let encoded: Vec<String> = paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        encoded.serialize(serializer)
    }

    #[cfg(not(windows))]
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<String>::deserialize(deserializer)?
            .into_iter()
            .map(PathBuf::from)
            .collect())
    }
}

pub fn encode(req: &IpcRequest) -> Result<Vec<u8>, serde_json::Error> {
    let json = serde_json::to_vec(req)?;
    let mut out = Vec::with_capacity(4 + json.len());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Option<IpcRequest> {
    if bytes.len() < 4 {
        return None;
    }
    let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if len > 1_000_000 || bytes.len() < 4 + len {
        return None;
    }
    serde_json::from_slice(&bytes[4..4 + len]).ok()
}

pub fn sanitize_user(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "user".to_owned()
    } else {
        cleaned
    }
}

pub fn pipe_name_for_user(user: &str) -> String {
    format!(r"\\.\pipe\scintilla-notepad-v1-{}", sanitize_user(user))
}

fn current_user() -> String {
    std::env::var("USERNAME").unwrap_or_else(|_| "user".to_owned())
}

pub fn current_pipe_name() -> String {
    pipe_name_for_user(&current_user())
}

pub fn mutex_name_for_user(user: &str) -> String {
    format!(r"Local\scintilla-notepad-v1-{}-mutex", sanitize_user(user))
}

/// Ownership token for the single-instance named mutex. Dropping it
/// releases ownership (the primary holds one for its whole lifetime).
#[cfg(windows)]
pub use win::InstanceOwnership;

#[cfg(not(windows))]
pub struct InstanceOwnership;

pub enum Ownership {
    Owned(InstanceOwnership),
    AlreadyOwned,
    Unavailable(std::io::Error),
}

#[cfg(windows)]
pub use win::acquire_ownership_for_user;

#[cfg(not(windows))]
pub fn acquire_ownership_for_user(_user: &str) -> Ownership {
    Ownership::Owned(InstanceOwnership)
}

pub fn acquire_ownership() -> Ownership {
    acquire_ownership_for_user(&current_user())
}

// ── Windows transport ────────────────────────────────────────────────────────

#[cfg(windows)]
mod win {
    use super::*;
    use std::io;
    use std::time::Duration;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_PIPE_BUSY, GetLastError, HANDLE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
        ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::PCWSTR;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A Win32 handle this process owns, closed exactly once on drop.
    struct OwnedHandle(HANDLE);

    // SAFETY: a kernel handle is valid from any thread of its process, and the
    // guard is the only owner, so moving it moves the duty to close it.
    unsafe impl Send for OwnedHandle {}

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: self.0 is a valid handle that only this guard closes.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    fn read_exact(handle: HANDLE, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let mut read = 0u32;
            // SAFETY: the caller keeps handle open; buf and read are live for
            // this synchronous (no OVERLAPPED) call.
            unsafe {
                ReadFile(handle, Some(buf), Some(&mut read), None).map_err(io::Error::from)?;
            }
            if read == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "pipe closed"));
            }
            let (_, rest) = std::mem::take(&mut buf).split_at_mut(read as usize);
            buf = rest;
        }
        Ok(())
    }

    fn write_all(handle: HANDLE, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let mut written = 0u32;
            // SAFETY: the caller keeps handle open; buf and written are live for
            // this synchronous (no OVERLAPPED) call.
            unsafe {
                WriteFile(handle, Some(buf), Some(&mut written), None).map_err(io::Error::from)?;
            }
            if written == 0 {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            buf = &buf[written as usize..];
        }
        Ok(())
    }

    pub struct InstanceOwnership {
        _mutex: OwnedHandle,
    }

    /// Acquire the per-user named mutex that marks the primary instance.
    /// CreateMutexW succeeds even when the mutex already exists; the
    /// ERROR_ALREADY_EXISTS last-error (read immediately, before any
    /// other call can reset it) distinguishes owned from contended.
    pub fn acquire_ownership_for_user(user: &str) -> Ownership {
        let name = mutex_name_for_user(user);
        let wide_name = wide(&name);
        // SAFETY: wide_name is a NUL-terminated UTF-16 buffer that stays
        // alive for the synchronous call; the returned handle goes straight
        // into an OwnedHandle below.
        let result = unsafe { CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) };
        match result {
            Ok(handle) => {
                // SAFETY: no intervening API call since CreateMutexW, so
                // GetLastError still reports that call's status.
                let last = unsafe { GetLastError() };
                let mutex = OwnedHandle(handle);
                if last == ERROR_ALREADY_EXISTS {
                    Ownership::AlreadyOwned
                } else {
                    Ownership::Owned(InstanceOwnership { _mutex: mutex })
                }
            }
            Err(e) if e.code() == ERROR_ALREADY_EXISTS.to_hresult() => Ownership::AlreadyOwned,
            Err(e) => Ownership::Unavailable(io::Error::from(e)),
        }
    }

    fn create_pipe_instance(wide_name: &[u16]) -> io::Result<OwnedHandle> {
        // SAFETY: wide_name is the NUL-terminated buffer built by wide()
        // and outlives this synchronous call. nMaxInstances=1 makes the
        // pipe itself single-instance: a second creator fails outright
        // instead of load-balancing with the first.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide_name.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                64 * 1024,
                64 * 1024,
                0,
                None,
            )
        };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle(handle))
    }

    /// Create the first pipe instance synchronously (single instance),
    /// then serve forever on a background thread, forwarding each decoded
    /// request to `tx`. Returns Err(AlreadyExists) when another instance
    /// already owns the pipe name.
    pub fn serve(
        pipe_name: &str,
        tx: Sender<IpcRequest>,
    ) -> io::Result<std::thread::JoinHandle<()>> {
        let wide_name = wide(pipe_name);
        let first = create_pipe_instance(&wide_name).map_err(|err| match err.raw_os_error() {
            // 183 = ERROR_ALREADY_EXISTS, 231 = ERROR_PIPE_BUSY,
            // 5 = ERROR_ACCESS_DENIED (name taken past max instances).
            Some(183 | 231 | 5) => io::Error::new(io::ErrorKind::AlreadyExists, "pipe owned"),
            _ => err,
        })?;

        let name = pipe_name.to_owned();
        // If the spawn fails, the closure is dropped and closes the instance.
        std::thread::Builder::new()
            .name("scintilla-ipc".to_owned())
            .spawn(move || {
                let mut server = first;
                loop {
                    // SAFETY: server holds an open pipe instance for the whole
                    // call, which blocks because no OVERLAPPED is passed.
                    if unsafe { ConnectNamedPipe(server.0, None) }.is_ok() {
                        // Read one length-prefixed frame.
                        let mut header = [0u8; 4];
                        if read_exact(server.0, &mut header).is_ok() {
                            let len = u32::from_le_bytes(header) as usize;
                            let mut payload = vec![0u8; len.min(1_000_000)];
                            if len <= 1_000_000
                                && read_exact(server.0, &mut payload).is_ok()
                                && let Some(req) =
                                    decode(&[header.as_slice(), payload.as_slice()].concat())
                                && tx.send(req).is_err()
                            {
                                return;
                            }
                        }
                    }
                    // The pipe allows one instance, so the old one must close
                    // before the next is created.
                    drop(server);
                    server = match create_pipe_instance(&wide(&name)) {
                        Ok(next) => next,
                        Err(_closed) => return,
                    };
                }
            })
    }

    /// Try to deliver `req` to the owning instance. Returns false when no
    /// instance owns the pipe (caller should become the primary).
    pub fn try_send(pipe_name: &str, req: &IpcRequest) -> bool {
        let Ok(bytes) = encode(req) else {
            return false;
        };
        for _ in 0..10 {
            let wide_name = wide(pipe_name);
            // SAFETY: wide_name is NUL-terminated and outlives this synchronous
            // call; the returned handle is wrapped in an OwnedHandle below.
            let handle = match unsafe {
                CreateFileW(
                    PCWSTR(wide_name.as_ptr()),
                    0x4000_0000, // GENERIC_WRITE
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } {
                Ok(h) => OwnedHandle(h),
                Err(e) => {
                    if e.code() == ERROR_PIPE_BUSY.to_hresult() {
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    return false;
                }
            };
            return write_all(handle.0, &bytes).is_ok();
        }
        false
    }
}

#[cfg(windows)]
pub use win::{serve, try_send};

#[cfg(not(windows))]
pub fn serve(
    _pipe_name: &str,
    _tx: Sender<IpcRequest>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "named pipes are Windows-only",
    ))
}

#[cfg(not(windows))]
pub fn try_send(_pipe_name: &str, _req: &IpcRequest) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    #[test]
    fn framing_roundtrip() {
        let req = IpcRequest {
            files: vec![PathBuf::from("a.txt"), PathBuf::from("b.md")],
            force_new_window: true,
            activate_only: false,
        };
        let bytes = encode(&req).expect("encode");
        assert_eq!(decode(&bytes), Some(req));
        assert_eq!(decode(&bytes[..2]), None);
        assert_eq!(decode(&[]), None);
    }

    #[cfg(windows)]
    #[test]
    fn unpaired_surrogate_paths_roundtrip_losslessly() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        // An unpaired surrogate is a valid Windows path unit but not UTF-8;
        // the UTF-16 wire format must keep it intact.
        let weird = PathBuf::from(OsString::from_wide(&[0x61, 0xD800, 0x62, 0x5C, 0x63]));
        let req = IpcRequest {
            files: vec![weird.clone(), PathBuf::from("normal.txt")],
            ..Default::default()
        };
        let bytes = encode(&req).expect("encode");
        let decoded = decode(&bytes).expect("decode");
        assert_eq!(decoded.files, vec![weird, PathBuf::from("normal.txt")]);
    }

    #[test]
    fn pipe_name_sanitizes_user() {
        assert_eq!(
            pipe_name_for_user("621 user!"),
            r"\\.\pipe\scintilla-notepad-v1-621_user_"
        );
        assert!(pipe_name_for_user("").contains("user"));
    }

    #[cfg(windows)]
    #[test]
    fn live_pipe_roundtrip() {
        let name = format!(
            r"\\.\pipe\scintilla-notepad-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let (tx, rx) = channel();
        let _server = serve(&name, tx).expect("bind test pipe");
        // Give the listener a moment to create the pipe.
        std::thread::sleep(Duration::from_millis(150));
        let req = IpcRequest {
            files: vec![PathBuf::from("hello.txt")],
            force_new_window: false,
            activate_only: false,
        };
        assert!(try_send(&name, &req), "client send should succeed");
        let got = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server should receive request");
        assert_eq!(got, req);

        // The server closes its single instance and opens the next one; a
        // second request only arrives if that order holds.
        let delivered = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            try_send(&name, &req)
        });
        assert!(delivered, "server should accept a second client");
        let again = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("server should receive the second request");
        assert_eq!(again, req);
    }

    #[test]
    fn mutex_name_derives_from_sanitized_user() {
        assert_eq!(
            mutex_name_for_user("621 user!"),
            r"Local\scintilla-notepad-v1-621_user_-mutex"
        );
    }

    #[cfg(windows)]
    #[test]
    fn mutex_ownership_is_exclusive_and_reacquirable_after_drop() {
        let user = format!(
            "test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let first = acquire_ownership_for_user(&user);
        assert!(matches!(first, Ownership::Owned(_)), "first acquire owns");
        let second = acquire_ownership_for_user(&user);
        assert!(
            matches!(second, Ownership::AlreadyOwned),
            "second acquire while first held"
        );
        drop(first);
        let third = acquire_ownership_for_user(&user);
        assert!(matches!(third, Ownership::Owned(_)), "reacquire after drop");
    }

    #[cfg(windows)]
    #[test]
    fn second_serve_on_same_pipe_is_already_exists() {
        let name = format!(
            r"\\.\pipe\scintilla-notepad-test2-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let (tx, _rx) = channel();
        let _server = serve(&name, tx).expect("first serve binds");
        let (tx2, _rx2) = channel();
        let err = serve(&name, tx2).expect_err("second serve must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    }
}
