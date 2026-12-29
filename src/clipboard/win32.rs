//! Win32 clipboard calls. This is the only file of the clipboard feature
//! with `unsafe` code; every handle is owned by a guard.

use std::mem::MaybeUninit;

/// The live Windows clipboard.
pub struct SystemClipboard;

/// Writes UTF-16 into memory nobody has initialised. Every write goes to
/// the next unwritten slot and moves past it, and the fields are private,
/// so the slots before `at` are always initialised.
pub struct UnitWriter<'a> {
    slots: &'a mut [MaybeUninit<u16>],
    at: usize,
}

impl<'a> UnitWriter<'a> {
    pub fn new(slots: &'a mut [MaybeUninit<u16>]) -> Self {
        Self { slots, at: 0 }
    }

    /// `false` when the buffer is already full.
    #[inline]
    pub fn push(&mut self, unit: u16) -> bool {
        let Some(slot) = self.slots.get_mut(self.at) else {
            return false;
        };
        slot.write(unit);
        self.at += 1;
        true
    }

    /// Widen ASCII bytes into the next slots, all or none.
    #[inline]
    pub fn push_ascii(&mut self, bytes: &[u8]) -> bool {
        let Some(slots) = self.slots.get_mut(self.at..self.at + bytes.len()) else {
            return false;
        };
        for (slot, &byte) in slots.iter_mut().zip(bytes) {
            slot.write(u16::from(byte));
        }
        self.at += bytes.len();
        true
    }

    /// The buffer as text, only if every slot in it has been written.
    pub fn finish(self) -> Option<&'a mut [u16]> {
        if self.at != self.slots.len() {
            return None;
        }
        // SAFETY: `at` equals the length, and every slot before `at` was
        // written by `push` or `push_ascii`, the only ways to advance it.
        Some(unsafe { self.slots.assume_init_mut() })
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::{OsString, c_void};
    use std::io;
    use std::mem::MaybeUninit;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    use super::super::{ClipboardError, ClipboardOs, OpenClipboardSession, TextBlock};
    use super::{SystemClipboard, UnitWriter};

    const TEXT_FORMAT: u32 = CF_UNICODETEXT.0 as u32;
    const FILES_FORMAT: u32 = CF_HDROP.0 as u32;
    /// `DragQueryFileW` returns the file count for this index.
    const FILE_COUNT: u32 = u32::MAX;

    fn os_error(op: &'static str, error: windows::core::Error) -> ClipboardError {
        ClipboardError::Os {
            op,
            source: io::Error::other(error),
        }
    }

    /// A block we allocated and still own.
    struct OwnedGlobal(Option<HGLOBAL>);

    impl OwnedGlobal {
        /// The system now owns the block: forget it.
        fn disarm(&mut self) {
            self.0 = None;
        }
    }

    impl Drop for OwnedGlobal {
        fn drop(&mut self) {
            if let Some(handle) = self.0.take() {
                // SAFETY: allocated by us, never accepted by the clipboard,
                // and unlocked; freed exactly once here. A failure leaves
                // nothing to recover, so the result is not used.
                unsafe {
                    let _ = GlobalFree(Some(handle));
                }
            }
        }
    }

    /// A locked block. Unlocks on drop and never frees, so it is safe over
    /// handles the clipboard owns.
    struct LockedGlobal {
        handle: HGLOBAL,
        pointer: *mut c_void,
        units: usize,
    }

    impl LockedGlobal {
        fn lock(handle: HGLOBAL) -> Result<Self, ClipboardError> {
            // SAFETY: `handle` is a live global block for the whole call.
            let (bytes, pointer) = unsafe { (GlobalSize(handle), GlobalLock(handle)) };
            if pointer.is_null() {
                return Err(ClipboardError::Os {
                    op: "lock the clipboard memory",
                    source: io::Error::last_os_error(),
                });
            }
            Ok(Self {
                handle,
                pointer,
                // A heap block may be longer than the text, or odd.
                units: bytes / size_of::<u16>(),
            })
        }
    }

    impl Drop for LockedGlobal {
        fn drop(&mut self) {
            // SAFETY: balances the successful GlobalLock in `lock`. The call
            // reports "now unlocked" and "failed" the same way, so there is
            // no result to act on.
            unsafe {
                let _ = GlobalUnlock(self.handle);
            }
        }
    }

    /// The clipboard, held until drop.
    struct ClipboardGuard;

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: balances the successful OpenClipboard that built this.
            if let Err(e) = unsafe { CloseClipboard() } {
                eprintln!("scintilla-notepad: could not close the clipboard: {e}");
            }
        }
    }

    impl ClipboardOs for SystemClipboard {
        fn sequence(&self) -> u32 {
            // SAFETY: reads a counter; no arguments, no preconditions.
            unsafe { GetClipboardSequenceNumber() }
        }

        fn has_pasteable(&self) -> bool {
            // SAFETY: asks about a format id; reads no clipboard data and
            // needs no open clipboard.
            unsafe {
                IsClipboardFormatAvailable(TEXT_FORMAT).is_ok()
                    || IsClipboardFormatAvailable(FILES_FORMAT).is_ok()
            }
        }

        fn prepare_text(
            &self,
            units: usize,
            fill: &mut dyn FnMut(&mut UnitWriter<'_>) -> Result<(), ClipboardError>,
        ) -> Result<TextBlock, ClipboardError> {
            let bytes = units.checked_mul(size_of::<u16>()).ok_or_else(|| {
                ClipboardError::NotEnoughMemory(io::ErrorKind::OutOfMemory.into())
            })?;
            // SAFETY: plain allocation; failure comes back as an error.
            let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
                .map_err(|e| ClipboardError::NotEnoughMemory(io::Error::other(e)))?;
            let block = OwnedGlobal(Some(handle));
            {
                let locked = LockedGlobal::lock(handle)?;
                if locked.units < units {
                    return Err(ClipboardError::Os {
                        op: "size the clipboard memory",
                        source: io::Error::other("the block is smaller than requested"),
                    });
                }
                // SAFETY: the block is locked, at least `units` long, 2-byte
                // aligned, and no one else has its handle. The slots are
                // `MaybeUninit`, which the fresh block's contents satisfy.
                let slots = unsafe {
                    std::slice::from_raw_parts_mut(locked.pointer.cast::<MaybeUninit<u16>>(), units)
                };
                let mut writer = UnitWriter::new(slots);
                fill(&mut writer)?;
                if writer.finish().is_none() {
                    return Err(ClipboardError::Os {
                        op: "fill the clipboard memory",
                        source: io::Error::other("part of the block was never written"),
                    });
                }
                // Unlocked here, before the handle can reach SetClipboardData.
            }
            Ok(Box::new(block))
        }

        fn try_open(&self) -> io::Result<Box<dyn OpenClipboardSession + '_>> {
            // SAFETY: no window handle is passed; success is balanced by the
            // guard's CloseClipboard.
            unsafe { OpenClipboard(None) }.map_err(io::Error::other)?;
            Ok(Box::new(ClipboardGuard))
        }
    }

    impl OpenClipboardSession for ClipboardGuard {
        fn replace_text(&mut self, block: TextBlock) -> Result<(), ClipboardError> {
            let mut block = block
                .downcast::<OwnedGlobal>()
                .map_err(|_| ClipboardError::Os {
                    op: "hand over the clipboard text",
                    source: io::Error::other("the block came from another clipboard"),
                })?;
            let Some(handle) = block.0 else {
                return Err(ClipboardError::Os {
                    op: "hand over the clipboard text",
                    source: io::Error::other("the block was already used"),
                });
            };
            // SAFETY: the clipboard is open in this thread.
            unsafe { EmptyClipboard() }.map_err(|e| os_error("empty the clipboard", e))?;
            // SAFETY: the handle is an unlocked, movable global block holding
            // NUL-terminated UTF-16; on success the system owns it.
            unsafe { SetClipboardData(TEXT_FORMAT, Some(HANDLE(handle.0))) }
                .map_err(|e| ClipboardError::Emptied(io::Error::other(e)))?;
            block.disarm();
            Ok(())
        }

        fn visit_text(&mut self, visit: &mut dyn FnMut(&[u16])) -> Result<bool, ClipboardError> {
            // SAFETY: asks about a format id only.
            if unsafe { IsClipboardFormatAvailable(TEXT_FORMAT) }.is_err() {
                return Ok(false);
            }
            // SAFETY: the clipboard is open; the handle stays valid and owned
            // by the system until it is closed.
            let data = unsafe { GetClipboardData(TEXT_FORMAT) }
                .map_err(|e| os_error("read the clipboard text", e))?;
            let locked = LockedGlobal::lock(HGLOBAL(data.0))?;
            // SAFETY: locked, `units` whole UTF-16 units long, and not written
            // by anyone while this process holds the clipboard.
            let units =
                unsafe { std::slice::from_raw_parts(locked.pointer.cast::<u16>(), locked.units) };
            visit(units);
            Ok(true)
        }

        fn file_paths(&mut self) -> Result<Vec<PathBuf>, ClipboardError> {
            // SAFETY: asks about a format id only.
            if unsafe { IsClipboardFormatAvailable(FILES_FORMAT) }.is_err() {
                return Ok(Vec::new());
            }
            // SAFETY: the clipboard is open; the handle is system-owned.
            let data = unsafe { GetClipboardData(FILES_FORMAT) }
                .map_err(|e| os_error("read the copied files", e))?;
            let locked = LockedGlobal::lock(HGLOBAL(data.0))?;
            let drop_list = HDROP(locked.pointer);
            // SAFETY: `drop_list` is the locked CF_HDROP block.
            let count = unsafe { DragQueryFileW(drop_list, FILE_COUNT, None) };
            let mut paths = Vec::with_capacity(count as usize);
            for index in 0..count {
                // SAFETY: as above; no buffer asks for the length only.
                let length = unsafe { DragQueryFileW(drop_list, index, None) } as usize;
                let mut name = vec![0u16; length + 1];
                // SAFETY: the buffer has room for the name and its NUL.
                let copied = unsafe { DragQueryFileW(drop_list, index, Some(&mut name)) } as usize;
                if copied > 0 {
                    paths.push(PathBuf::from(OsString::from_wide(&name[..copied])));
                }
            }
            Ok(paths)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;

    use super::super::{ClipboardError, ClipboardOs, OpenClipboardSession, TextBlock};
    use super::{SystemClipboard, UnitWriter};

    fn unsupported() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "the clipboard is Windows-only")
    }

    impl ClipboardOs for SystemClipboard {
        fn sequence(&self) -> u32 {
            0
        }

        fn has_pasteable(&self) -> bool {
            false
        }

        fn prepare_text(
            &self,
            _units: usize,
            _fill: &mut dyn FnMut(&mut UnitWriter<'_>) -> Result<(), ClipboardError>,
        ) -> Result<TextBlock, ClipboardError> {
            Err(ClipboardError::Os {
                op: "copy",
                source: unsupported(),
            })
        }

        fn try_open(&self) -> io::Result<Box<dyn OpenClipboardSession + '_>> {
            Err(unsupported())
        }
    }
}
