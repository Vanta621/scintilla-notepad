//! In-memory clipboard for tests, with switches for each failure.

use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use super::{ClipboardError, ClipboardOs, OpenClipboardSession, TextBlock, UnitWriter};

#[derive(Default)]
pub struct MockState {
    /// Bumped by every write; starts at 1 because 0 means "unreadable".
    pub sequence: u32,
    pub text: Option<Vec<u16>>,
    pub files: Vec<PathBuf>,
    /// This many `try_open` calls fail before one succeeds.
    pub busy_opens: u32,
    pub refuse_alloc: bool,
    pub refuse_rope: bool,
    pub fail_set: bool,
    pub opens: usize,
    pub availability_checks: usize,
    pub writes: usize,
    /// What the last paste asked the memory guard for.
    pub rope_bytes_asked: Option<u64>,
}

pub struct MockClipboard(Mutex<MockState>);

impl Default for MockClipboard {
    fn default() -> Self {
        Self(Mutex::new(MockState {
            sequence: 1,
            ..MockState::default()
        }))
    }
}

impl MockClipboard {
    pub fn state(&self) -> MutexGuard<'_, MockState> {
        crate::session::lock_recovering(&self.0)
    }

    /// What another program copying `text` does.
    pub fn copied_elsewhere(&self, text: &str) {
        let mut state = self.state();
        state.sequence += 1;
        state.text = Some(text.encode_utf16().chain(Some(0)).collect());
        state.files.clear();
    }

    pub fn text(&self) -> Option<String> {
        let state = self.state();
        let units = state.text.as_deref()?;
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }
}

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::OutOfMemory, "not enough free memory")
}

impl ClipboardOs for MockClipboard {
    fn sequence(&self) -> u32 {
        self.state().sequence
    }

    fn has_pasteable(&self) -> bool {
        let mut state = self.state();
        state.availability_checks += 1;
        state.text.is_some() || !state.files.is_empty()
    }

    fn ensure_exact(&self, _bytes: u64) -> io::Result<()> {
        if self.state().refuse_alloc {
            return Err(refused());
        }
        Ok(())
    }

    fn ensure_rope(&self, text_bytes: u64) -> io::Result<()> {
        self.state().rope_bytes_asked = Some(text_bytes);
        if self.state().refuse_rope {
            return Err(refused());
        }
        Ok(())
    }

    fn prepare_text(
        &self,
        units: usize,
        fill: &mut dyn FnMut(&mut UnitWriter<'_>) -> Result<(), ClipboardError>,
    ) -> Result<TextBlock, ClipboardError> {
        let mut slots = Box::<[u16]>::new_uninit_slice(units);
        let mut writer = UnitWriter::new(&mut slots);
        fill(&mut writer)?;
        let block = writer
            .finish()
            .ok_or_else(|| ClipboardError::Os {
                op: "fill the clipboard memory",
                source: io::Error::other("part of the block was never written"),
            })?
            .to_vec();
        Ok(Box::new(block))
    }

    fn try_open(&self) -> io::Result<Box<dyn OpenClipboardSession + '_>> {
        let mut state = self.state();
        if state.busy_opens > 0 {
            state.busy_opens -= 1;
            return Err(io::Error::other("held by another program"));
        }
        state.opens += 1;
        Ok(Box::new(MockSession(self)))
    }
}

struct MockSession<'a>(&'a MockClipboard);

impl OpenClipboardSession for MockSession<'_> {
    fn replace_text(&mut self, block: TextBlock) -> Result<(), ClipboardError> {
        let block = block
            .downcast::<Vec<u16>>()
            .map_err(|_| ClipboardError::Os {
                op: "hand over the clipboard text",
                source: io::Error::other("the block came from another clipboard"),
            })?;
        let mut state = self.0.state();
        state.sequence += 1;
        state.files.clear();
        if state.fail_set {
            state.text = None;
            return Err(ClipboardError::Emptied(io::Error::other("set failed")));
        }
        state.text = Some(*block);
        state.writes += 1;
        Ok(())
    }

    fn visit_text(&mut self, visit: &mut dyn FnMut(&[u16])) -> Result<bool, ClipboardError> {
        let text = self.0.state().text.clone();
        Ok(text.map(|units| visit(&units)).is_some())
    }

    fn file_paths(&mut self) -> Result<Vec<PathBuf>, ClipboardError> {
        Ok(self.0.state().files.clone())
    }
}
