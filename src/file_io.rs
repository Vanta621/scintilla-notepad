//! File fidelity: encoding/EOL detection and preservation, atomic saves,
//! external-modification checks.
//!
//! There is no size limit: a file is refused only when it cannot fit in
//! memory. Bytes stream through `codec` in both directions.
//!
//! In-memory text is always normalised to `\n` line endings. On save the
//! buffer's active EOL (`CRLF` default on Windows, or the detected EOL of
//! the loaded file) is written back out, in the file's original encoding.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use ropey::Rope;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{codec, memory};

/// Bounded retry budget when replacing a file that is briefly locked by
/// a filesystem filter (Defender, Search Indexer, OneDrive sync, ...).
const RENAME_ATTEMPTS: u32 = 8;
const RENAME_BACKOFF: Duration = Duration::from_millis(15);

const WRITE_BUFFER_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl Encoding {
    /// Every encoding the editor can read and write, in menu order.
    pub fn all() -> [Self; 5] {
        [
            Self::Utf8,
            Self::Utf8Bom,
            Self::Utf16Le,
            Self::Utf16Be,
            Self::Windows1252,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Windows1252 => "Windows-1252",
        }
    }

    fn from_label(s: &str) -> Option<Self> {
        match s {
            "UTF-8" => Some(Self::Utf8),
            "UTF-8 with BOM" => Some(Self::Utf8Bom),
            "UTF-16 LE" => Some(Self::Utf16Le),
            "UTF-16 BE" => Some(Self::Utf16Be),
            "Windows-1252" => Some(Self::Windows1252),
            _ => None,
        }
    }

    pub fn to_label(self) -> &'static str {
        self.label()
    }

    pub fn from_label_pub(s: &str) -> Option<Self> {
        Self::from_label(s)
    }
}

// Persisted settings name encodings by their human label ("UTF-16 LE"),
// the same strings the session manifest already stores.
impl Serialize for Encoding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.label())
    }
}

impl<'de> Deserialize<'de> for Encoding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let label = String::deserialize(deserializer)?;
        Self::from_label(&label)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown encoding `{label}`")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Crlf,
    Lf,
}

impl LineEnding {
    pub fn all() -> [Self; 2] {
        [Self::Crlf, Self::Lf]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Crlf => "CRLF",
            Self::Lf => "LF",
        }
    }

    pub fn from_label(s: &str) -> Option<Self> {
        match s {
            "CRLF" => Some(Self::Crlf),
            "LF" => Some(Self::Lf),
            _ => None,
        }
    }

    pub fn to_str(self) -> &'static str {
        match self {
            Self::Crlf => "\r\n",
            Self::Lf => "\n",
        }
    }
}

impl Serialize for LineEnding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.label())
    }
}

impl<'de> Deserialize<'de> for LineEnding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let label = String::deserialize(deserializer)?;
        Self::from_label(&label)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown line ending `{label}`")))
    }
}

#[derive(Clone, Debug)]
pub struct LoadedFile {
    /// Text normalised to `\n`.
    pub text: Rope,
    pub encoding: Encoding,
    pub eol: LineEnding,
    pub modified: Option<SystemTime>,
    pub len: u64,
}

impl LoadedFile {
    /// For a re-read of a file already held in `previous`. ASCII text is
    /// the same bytes in UTF-8 and Windows-1252, so detection cannot tell
    /// them apart and the file stays what it was.
    pub fn keeping(mut self, previous: Encoding) -> Self {
        if previous == Encoding::Windows1252
            && self.encoding == Encoding::Utf8
            && self.text.len_bytes() == self.text.len_chars()
        {
            self.encoding = previous;
        }
        self
    }
}

/// Classic Notepad `.LOG` behaviour: when the first line is exactly
/// `.LOG`, append the current local timestamp as a new final line.
fn append_log_timestamp(text: &mut Rope, stamp: &str) {
    let head = text.line(0);
    if head != ".LOG" && head != ".LOG\n" {
        return;
    }
    let len = text.len_chars();
    let gap = if text.char(len - 1) == '\n' { "" } else { "\n" };
    text.insert(len, &format!("{gap}{stamp}\n"));
}

#[cfg(windows)]
fn log_timestamp_now() -> String {
    // SAFETY: GetLocalTime has no preconditions and returns a plain struct.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    // Classic Notepad .LOG format: M/D/YYYY h:mm:ss AM/PM (locale US).
    let hour12 = match t.wHour {
        0 | 12 => 12,
        h if h > 12 => h - 12,
        h => h,
    };
    let ampm = if t.wHour < 12 { "AM" } else { "PM" };
    format!(
        "{}/{}/{} {}:{:02}:{:02} {}",
        t.wMonth, t.wDay, t.wYear, hour12, t.wMinute, t.wSecond, ampm
    )
}

#[cfg(not(windows))]
fn log_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

pub fn load_file(path: &Path) -> io::Result<LoadedFile> {
    load_file_impl(path, true)
}

/// Session-restore baseline: like [`load_file`], but a classic `.LOG`
/// file is not re-timestamped. The snapshot already carries the stamp
/// appended when the tab was opened, so a fresh one in `saved_text`
/// would make the restored tab read dirty (or drift its content).
pub fn load_file_for_restore(path: &Path) -> io::Result<LoadedFile> {
    load_file_impl(path, false)
}

fn load_file_impl(path: &Path, append_log: bool) -> io::Result<LoadedFile> {
    let meta = fs::metadata(path)?;
    if meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Cannot open a folder: {}", path.display()),
        ));
    }
    let file = fs::File::open(path)?;
    // Stamped before reading: if the file grows while it loads, the
    // external-change check sees the difference and reloads.
    let meta = file.metadata()?;
    memory::ensure_fits(meta.len())?;
    let mut decoded = codec::decode_file(file, meta.len(), None)?;
    if append_log {
        append_log_timestamp(&mut decoded.text, &log_timestamp_now());
    }
    Ok(LoadedFile {
        text: decoded.text,
        encoding: decoded.encoding,
        eol: decoded.eol,
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// Atomic save: write a uniquely named `.tmp` in the same directory,
/// flush/sync, then rename over the target with bounded retries for
/// transient Windows sharing locks. The temp file is removed on failure.
/// Returns the post-save (modified, len) stamp.
pub fn save_file_atomic(
    path: &Path,
    text: &Rope,
    encoding: Encoding,
    eol: LineEnding,
) -> io::Result<(Option<SystemTime>, u64)> {
    let tmp = tmp_path_for(path);
    let result = (|| -> io::Result<u64> {
        let file = fs::File::create(&tmp)?;
        let mut out = io::BufWriter::with_capacity(WRITE_BUFFER_BYTES, file);
        let written = codec::encode(&mut out, text, encoding, eol)?;
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        file.sync_all()?;
        drop(file);
        rename_over(&tmp, path)?;
        Ok(written)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    let written = result?;
    let meta = fs::metadata(path).ok();
    Ok((
        meta.as_ref().and_then(|m| m.modified().ok()),
        meta.map_or(written, |m| m.len()),
    ))
}

/// Unique temp path in the target's directory: PID + monotonic counter
/// matches the session-store pattern, so concurrent writers never
/// truncate or rename each other's staging file on Windows.
pub fn tmp_path_for(path: &Path) -> PathBuf {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::SeqCst);
    temp_path_for(path, std::process::id(), seq)
}

fn temp_path_for(path: &Path, pid: u32, seq: u64) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let tmp_name = format!(".{file_name}.{pid}.{seq}.tmp");
    match path.parent() {
        Some(parent) => parent.join(tmp_name),
        None => PathBuf::from(tmp_name),
    }
}

fn rename_over(tmp: &Path, target: &Path) -> io::Result<()> {
    // std::fs::rename replaces an existing destination file on Windows.
    rename_with_retry(tmp, target, RENAME_ATTEMPTS, RENAME_BACKOFF, |from, to| {
        fs::rename(from, to)
    })
}

/// Windows transient sharing/access/lock violations: Defender, Search
/// Indexer, or cloud sync frequently hold the destination open for a
/// few milliseconds right after the target or temp file is touched.
fn is_retryable_rename_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

fn rename_with_retry<F>(
    tmp: &Path,
    target: &Path,
    attempts: u32,
    backoff: Duration,
    mut rename: F,
) -> io::Result<()>
where
    F: FnMut(&Path, &Path) -> io::Result<()>,
{
    let max_attempts = attempts.max(1);
    let mut attempt = 1;
    loop {
        match rename(tmp, target) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < max_attempts && is_retryable_rename_error(&err) => {
                if !backoff.is_zero() {
                    std::thread::sleep(backoff);
                }
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// True when the file's on-disk stamp differs from what we last saw.
pub fn changed_on_disk(path: &Path, known_modified: Option<SystemTime>, known_len: u64) -> bool {
    match fs::metadata(path) {
        Ok(meta) => {
            let modified = meta.modified().ok();
            modified != known_modified || meta.len() != known_len
        }
        Err(_) => known_modified.is_some() || known_len != 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scintilla-fileio-test-{}-{name}",
            std::process::id()
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn temp_file_entries(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .expect("read temp dir")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n.starts_with('.') && n.ends_with(".tmp")
                })
            })
            .collect()
    }

    #[test]
    fn encoding_eol_roundtrip_all_variants() {
        let dir = temp_dir("roundtrip");
        let text = "alpha\nbeta\n";
        for (enc, eol) in [
            (Encoding::Utf8, LineEnding::Crlf),
            (Encoding::Utf8, LineEnding::Lf),
            (Encoding::Utf8Bom, LineEnding::Crlf),
            (Encoding::Utf16Le, LineEnding::Crlf),
            (Encoding::Utf16Le, LineEnding::Lf),
            (Encoding::Utf16Be, LineEnding::Crlf),
        ] {
            let path = dir.join(format!("case-{}-{:?}.txt", enc.label(), eol));
            let (modified, len) =
                save_file_atomic(&path, &Rope::from_str(text), enc, eol).expect("atomic save");
            assert!(len > 0);
            assert!(modified.is_some());
            // No temp file left behind.
            assert!(
                temp_file_entries(&dir).is_empty(),
                "temp left for {enc:?}/{eol:?}"
            );

            let loaded = load_file(&path).expect("load back");
            assert_eq!(loaded.encoding, enc, "encoding for {:?}", loaded.encoding);
            assert_eq!(loaded.eol, eol);
            assert_eq!(loaded.text, text);

            // Raw bytes carry the expected BOM / EOL shape.
            let raw = fs::read(&path).expect("raw");
            match enc {
                Encoding::Utf8Bom => assert!(raw.starts_with(&[0xEF, 0xBB, 0xBF])),
                Encoding::Utf16Le => assert!(raw.starts_with(&[0xFF, 0xFE])),
                Encoding::Utf16Be => assert!(raw.starts_with(&[0xFE, 0xFF])),
                Encoding::Utf8 => assert!(!raw.starts_with(&[0xEF, 0xBB, 0xBF])),
                Encoding::Windows1252 => unreachable!("not in this table"),
            }
            match eol {
                LineEnding::Crlf => assert!(
                    raw.windows(2).any(|w| w == b"\r\n")
                        || enc == Encoding::Utf16Be
                        || enc == Encoding::Utf16Le
                ),
                LineEnding::Lf => {}
            }
            assert!(!changed_on_disk(&path, loaded.modified, loaded.len));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn encoding_and_eol_persist_as_their_labels() {
        for enc in Encoding::all() {
            let json = serde_json::to_string(&enc).expect("serialize encoding");
            assert_eq!(json, format!("\"{}\"", enc.label()));
            assert_eq!(
                serde_json::from_str::<Encoding>(&json).expect("deserialize encoding"),
                enc
            );
        }
        for eol in LineEnding::all() {
            let json = serde_json::to_string(&eol).expect("serialize eol");
            assert_eq!(json, format!("\"{}\"", eol.label()));
            assert_eq!(
                serde_json::from_str::<LineEnding>(&json).expect("deserialize eol"),
                eol
            );
        }
        // Unknown labels are rejected, not silently mapped.
        assert!(serde_json::from_str::<Encoding>("\"KOI8-R\"").is_err());
        assert!(serde_json::from_str::<LineEnding>("\"CR\"").is_err());
    }

    #[test]
    fn windows_1252_keeps_its_bytes_and_line_ending_through_a_save() {
        let dir = temp_dir("cp1252");
        for (name, raw, eol) in [
            (
                "crlf.txt",
                &b"caf\xE9 \x80\r\nna\xEFve\r\n"[..],
                LineEnding::Crlf,
            ),
            ("lf.txt", &b"caf\xE9 \x80\nna\xEFve\n"[..], LineEnding::Lf),
        ] {
            let path = dir.join(name);
            fs::write(&path, raw).expect("seed");
            let loaded = load_file(&path).expect("load");
            assert_eq!(loaded.encoding, Encoding::Windows1252);
            assert_eq!(loaded.eol, eol);
            assert_eq!(loaded.text, "café €\nnaïve\n");
            save_file_atomic(&path, &loaded.text, loaded.encoding, loaded.eol).expect("save");
            assert_eq!(fs::read(&path).expect("read"), raw);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_that_would_lose_a_character_is_refused_and_writes_nothing() {
        let dir = temp_dir("lossy");
        let path = dir.join("kept.txt");
        fs::write(&path, b"caf\xE9\r\n").expect("seed");
        for (text, code, place) in [
            ("ok\nab漢", "U+6F22", "line 2, column 3"),
            ("\u{80}", "U+0080", "line 1, column 1"),
        ] {
            let err = save_file_atomic(
                &path,
                &Rope::from_str(text),
                Encoding::Windows1252,
                LineEnding::Crlf,
            )
            .expect_err("unrepresentable");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            let message = err.to_string();
            for part in [code, place, "UTF-8"] {
                assert!(message.contains(part), "{part} missing: {message}");
            }
            assert_eq!(fs::read(&path).expect("read"), b"caf\xE9\r\n");
            assert!(temp_file_entries(&dir).is_empty());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reread_keeps_windows_1252_only_while_the_bytes_allow_it() {
        let dir = temp_dir("keeping");
        let path = dir.join("held.txt");
        let reread = |bytes: &[u8], previous| {
            fs::write(&path, bytes).expect("write");
            load_file(&path).expect("load").keeping(previous).encoding
        };
        let held = Encoding::Windows1252;
        assert_eq!(reread(b"plain", held), held, "ASCII could be either");
        assert_eq!(reread("é".as_bytes(), held), Encoding::Utf8, "now UTF-8");
        assert_eq!(reread(b"\xE9", held), held);
        assert_eq!(reread(b"plain", Encoding::Utf8), Encoding::Utf8);
        assert_eq!(reread(b"\xFF\xFEa\0", held), Encoding::Utf16Le);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_timestamp_append_rules() {
        let stamped = |text: &str| {
            let mut rope = Rope::from_str(text);
            append_log_timestamp(&mut rope, "2026-12-12 18:00:00");
            rope.to_string()
        };
        assert_eq!(
            stamped(".LOG\nhello\n"),
            ".LOG\nhello\n2026-12-12 18:00:00\n"
        );
        assert_eq!(stamped(".LOG"), ".LOG\n2026-12-12 18:00:00\n");
        assert_eq!(stamped(".LOG\nhello"), ".LOG\nhello\n2026-12-12 18:00:00\n");
        // Not a `.LOG` first line: untouched.
        for other in [".LOGS\nhello\n", " .LOG\nhello\n", "hello\n", ""] {
            assert_eq!(stamped(other), other);
        }
    }

    #[test]
    fn log_file_load_appends_timestamp() {
        let dir = temp_dir("logfile");
        let path = dir.join("notes.log.txt");
        fs::write(&path, ".LOG\r\nfirst entry\r\n").expect("write log file");
        let loaded = load_file(&path).expect("load log file");
        assert!(loaded.text.to_string().starts_with(".LOG\nfirst entry\n"));
        assert_eq!(loaded.text.to_string().lines().count(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_change_detection() {
        let dir = temp_dir("external");
        let path = dir.join("watched.txt");
        let (_, len) = save_file_atomic(
            &path,
            &Rope::from_str("v1"),
            Encoding::Utf8,
            LineEnding::Crlf,
        )
        .expect("save v1");
        let loaded = load_file(&path).expect("load");
        assert!(!changed_on_disk(&path, loaded.modified, loaded.len));
        std::thread::sleep(std::time::Duration::from_millis(20));
        save_file_atomic(
            &path,
            &Rope::from_str("v2-longer"),
            Encoding::Utf8,
            LineEnding::Crlf,
        )
        .expect("save v2");
        assert!(changed_on_disk(&path, loaded.modified, loaded.len));
        let _ = len;
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_save_replaces_entry_so_hardlink_diverges() {
        let dir = temp_dir("hardlink");
        let target = dir.join("a.txt");
        let link = dir.join("b.txt");
        fs::write(&target, "old").expect("seed target");
        fs::hard_link(&target, &link).expect("create hardlink");
        save_file_atomic(
            &target,
            &Rope::from_str("new"),
            Encoding::Utf8,
            LineEnding::Crlf,
        )
        .expect("save");
        assert_eq!(fs::read_to_string(&target).expect("read target"), "new");
        assert_eq!(
            fs::read_to_string(&link).expect("read link"),
            "old",
            "rename replaces the directory entry; the other hardlink keeps the old file"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn atomic_save_symlink_at_target_is_replaced_not_followed() {
        let dir = temp_dir("symlink");
        let real = dir.join("real.txt");
        let link = dir.join("link.txt");
        fs::write(&real, "old").expect("seed real file");
        // Symlink creation needs a privilege or Developer Mode on Windows;
        // where it is unavailable this fixture is skipped and the README
        // wording rests on rename semantics plus the hardlink test above.
        if std::os::windows::fs::symlink_file(&real, &link).is_err() {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        save_file_atomic(
            &link,
            &Rope::from_str("new"),
            Encoding::Utf8,
            LineEnding::Crlf,
        )
        .expect("save");
        assert_eq!(
            fs::read_to_string(&real).expect("read real"),
            "old",
            "the link target must not be written through"
        );
        assert_eq!(fs::read_to_string(&link).expect("read link path"), "new");
        assert!(
            !fs::symlink_metadata(&link)
                .expect("metadata")
                .file_type()
                .is_symlink(),
            "the symlink itself was replaced by a regular file"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_names_include_pid_and_sequence_in_same_directory() {
        let target = Path::new("work").join("notes.txt");
        let named = temp_path_for(&target, 4242, 7);
        assert_eq!(named.parent(), target.parent());
        assert_eq!(
            named.file_name().and_then(|n| n.to_str()),
            Some(".notes.txt.4242.7.tmp")
        );
        assert_ne!(named, target);

        let unnamed = temp_path_for(Path::new(""), 9, 1);
        assert_eq!(
            unnamed.file_name().and_then(|n| n.to_str()),
            Some(".file.9.1.tmp")
        );

        let dir = temp_dir("unique-tmp");
        let target = dir.join("draft.txt");
        let first = tmp_path_for(&target);
        let second = tmp_path_for(&target);
        assert_ne!(first, second, "each save attempt needs its own temp path");
        let pid_marker = format!(".{}.", std::process::id());
        for path in [&first, &second] {
            assert_eq!(path.parent(), Some(dir.as_path()));
            let name = path.file_name().and_then(|n| n.to_str()).expect("name");
            assert!(name.starts_with(".draft.txt."), "name: {name}");
            assert!(name.contains(&pid_marker), "pid missing: {name}");
            assert!(name.ends_with(".tmp"), "name: {name}");
            assert!(
                !name.contains("scintilla.tmp"),
                "deterministic name: {name}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_retry_recovers_from_transient_windows_sharing_errors() {
        for code in [5, 32, 33] {
            let mut calls = 0usize;
            let result = rename_with_retry(
                Path::new("staging.tmp"),
                Path::new("target.txt"),
                8,
                std::time::Duration::ZERO,
                |_, _| {
                    calls += 1;
                    if calls < 3 {
                        Err(io::Error::from_raw_os_error(code))
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(result.is_ok(), "raw error {code} should retry");
            assert_eq!(calls, 3, "raw error {code} attempt count");
        }
    }

    #[test]
    fn rename_retry_is_bounded_and_non_retryable_stops_immediately() {
        let mut calls = 0usize;
        let err = rename_with_retry(
            Path::new("staging.tmp"),
            Path::new("target.txt"),
            8,
            std::time::Duration::ZERO,
            |_, _| {
                calls += 1;
                Err(io::Error::from_raw_os_error(32))
            },
        )
        .expect_err("persistent sharing violation must fail");
        assert_eq!(calls, 8);
        assert_eq!(err.raw_os_error(), Some(32));

        let mut calls = 0usize;
        let err = rename_with_retry(
            Path::new("staging.tmp"),
            Path::new("target.txt"),
            8,
            std::time::Duration::ZERO,
            |_, _| {
                calls += 1;
                Err(io::Error::from_raw_os_error(2))
            },
        )
        .expect_err("non-retryable error must fail immediately");
        assert_eq!(calls, 1);
        assert_eq!(err.raw_os_error(), Some(2));
    }

    #[test]
    fn load_file_rejects_directories_with_a_clear_error() {
        let dir = temp_dir("dir-open");
        let err = load_file(&dir).expect_err("directory must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let msg = err.to_string();
        assert!(msg.contains("folder"), "message: {msg}");
        assert!(msg.contains("dir-open"), "message names the path: {msg}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_baseline_does_not_retimestamp_log_files() {
        let dir = temp_dir("log-restore");
        let path = dir.join("notes.txt");
        fs::write(&path, ".LOG\r\nfirst entry\r\n").expect("write log");
        let opened = load_file(&path).expect("interactive open");
        assert_eq!(
            opened.text.to_string().lines().count(),
            3,
            "open appends a timestamp"
        );
        let restored = load_file_for_restore(&path).expect("restore baseline");
        assert_eq!(restored.text, ".LOG\nfirst entry\n");
        assert_eq!(restored.encoding, Encoding::Utf8);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The old 64 MiB cap is gone: one byte past it loads, edits nothing
    /// and saves back identically.
    #[test]
    fn files_past_the_old_size_cap_round_trip() {
        let dir = temp_dir("large");
        let path = dir.join("large.txt");
        let line = "0123456789 漢字 plain text line\r\n";
        let count = 64 * 1024 * 1024 / line.len() + 1;
        let raw = line.repeat(count);
        assert!(raw.len() > 64 * 1024 * 1024);
        fs::write(&path, &raw).expect("write large file");
        let loaded = load_file(&path).expect("no size limit");
        assert_eq!(loaded.eol, LineEnding::Crlf);
        assert_eq!(loaded.text.len_lines(), count + 1);
        assert_eq!(loaded.len, raw.len() as u64);
        save_file_atomic(&path, &loaded.text, loaded.encoding, loaded.eol).expect("save");
        assert!(fs::read(&path).expect("read back") == raw.as_bytes());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_removes_its_temp_file() {
        let dir = temp_dir("cleanup");
        let target = dir.join("occupied");
        fs::create_dir(&target).expect("create blocking dir");
        let _ = save_file_atomic(
            &target,
            &Rope::from_str("text"),
            Encoding::Utf8,
            LineEnding::Crlf,
        )
        .expect_err("rename over a directory must fail");
        assert!(
            temp_file_entries(&dir).is_empty(),
            "failed save left temp: {:?}",
            temp_file_entries(&dir)
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
