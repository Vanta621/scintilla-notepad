//! Memory check in front of a large load. Rust aborts the process when an
//! allocation fails, which would take every open tab down with it, so a
//! file that cannot fit is refused before it is read.

use std::io;

const MIB: u64 = 1024 * 1024;

/// Kept free for the rest of the app and the system.
const RESERVE_BYTES: u64 = 256 * MIB;

/// Files below this load without asking the system.
const CHECK_FROM_BYTES: u64 = 64 * MIB;

/// Memory a document of `file_len` bytes needs: the text plus the rope's
/// own nodes, rounded up.
fn needed_bytes(file_len: u64) -> u64 {
    file_len
        .saturating_add(file_len / 4)
        .saturating_add(RESERVE_BYTES)
}

fn check(file_len: u64, available: u64) -> io::Result<()> {
    check_needed(needed_bytes(file_len), available)
}

fn check_needed(needed: u64, available: u64) -> io::Result<()> {
    if needed <= available {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::OutOfMemory,
        format!(
            "not enough free memory (needs about {} MiB, {} MiB is free)",
            needed / MIB,
            available / MIB
        ),
    ))
}

/// Refuse a load only when the machine cannot hold it right now. An
/// unanswered query never blocks a load.
pub fn ensure_fits(file_len: u64) -> io::Result<()> {
    if file_len < CHECK_FROM_BYTES {
        return Ok(());
    }
    available_bytes().map_or(Ok(()), |available| check(file_len, available))
}

/// Refuse one allocation of exactly `bytes` that would not leave the
/// reserve free. Unlike [`ensure_fits`], no rope overhead is added.
pub fn ensure_alloc_fits(bytes: u64) -> io::Result<()> {
    if bytes < CHECK_FROM_BYTES {
        return Ok(());
    }
    available_bytes().map_or(Ok(()), |available| {
        check_needed(bytes.saturating_add(RESERVE_BYTES), available)
    })
}

/// Memory this process can still commit (free RAM plus page file).
#[cfg(windows)]
fn available_bytes() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a live, writable MEMORYSTATUSEX with `dwLength`
    // set as the API requires; the call only writes into it.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.ullAvailPageFile)
}

#[cfg(not(windows))]
fn available_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_beyond_free_memory_are_refused() {
        let gib = 1024 * MIB;
        assert!(check(4 * gib, 16 * gib).is_ok(), "size alone never refuses");
        let err = check(4 * gib, 4 * gib).expect_err("cannot fit");
        assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
        assert!(err.to_string().contains("4096 MiB is free"), "{err}");
        assert!(check(u64::MAX, 16 * gib).is_err(), "no overflow");
    }
}
