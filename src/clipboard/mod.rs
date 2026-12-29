//! The document editor's clipboard: a single-buffer UTF-16 writer, a
//! streaming reader, and the in-app copy shared by every window. The
//! operating system sits behind [`ClipboardOs`], so tests never touch the
//! live clipboard. All `unsafe` lives in [`win32`].

mod text;
mod win32;

#[cfg(test)]
pub mod mock;
#[cfg(test)]
mod tests;

use std::any::Any;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ropey::{Rope, RopeBuilder};

use crate::cancel::{CancelFlag, CancelOnDrop};

pub use win32::{SystemClipboard, UnitWriter};

use text::{COPY_COUNT, COPY_FILL, Meter, PASTE_COUNT, PASTE_DECODE};

/// Percentage of a background transfer, written by the worker thread and
/// read by the window that draws it.
#[derive(Clone, Default)]
pub struct Progress(Arc<AtomicU8>);

impl Progress {
    pub fn percent(&self) -> u8 {
        self.0.load(Ordering::Relaxed)
    }

    fn set(&self, percent: u8) {
        self.0.store(percent.min(100), Ordering::Relaxed);
    }
}

/// How long the UI thread waits for another program to let the clipboard
/// go. A deadline, not a retry count: a short sleep on Windows can last a
/// whole 15.6 ms timer tick.
pub const UI_OPEN_BUDGET: Duration = Duration::from_millis(90);
/// The same wait on a background thread.
pub const WORKER_OPEN_BUDGET: Duration = Duration::from_secs(1);
const OPEN_RETRY_PAUSE: Duration = Duration::from_millis(2);

#[derive(Debug)]
pub enum ClipboardError {
    /// Another program held the clipboard past the deadline.
    Busy(io::Error),
    NotEnoughMemory(io::Error),
    Cancelled,
    /// The clipboard changed after the copy began, so nothing was written.
    Superseded,
    /// Writing failed after the old contents had been emptied.
    Emptied(io::Error),
    Os {
        op: &'static str,
        source: io::Error,
    },
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy(e) => write!(f, "another program is using the clipboard ({e})"),
            Self::NotEnoughMemory(e) => e.fmt(f),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Superseded => f.write_str("another program changed the clipboard first"),
            Self::Emptied(e) => write!(f, "the clipboard was emptied but not filled ({e})"),
            Self::Os { op, source } => write!(f, "could not {op} ({source})"),
        }
    }
}

impl std::error::Error for ClipboardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Busy(e) | Self::NotEnoughMemory(e) | Self::Emptied(e) => Some(e),
            Self::Os { source, .. } => Some(source),
            Self::Cancelled | Self::Superseded => None,
        }
    }
}

/// A filled text block waiting to be handed to the system.
pub type TextBlock = Box<dyn Any>;

/// The operating system's side of the clipboard.
pub trait ClipboardOs: Send + Sync {
    /// Changes whenever anyone writes the clipboard.
    fn sequence(&self) -> u32;
    /// Whether text or files are there, without reading either.
    fn has_pasteable(&self) -> bool;
    /// Refuse an allocation of exactly `bytes` that would not fit.
    fn ensure_exact(&self, bytes: u64) -> io::Result<()> {
        crate::memory::ensure_alloc_fits(bytes)
    }
    /// Refuse a rope of `text_bytes` that would not fit.
    fn ensure_rope(&self, text_bytes: u64) -> io::Result<()> {
        crate::memory::ensure_fits(text_bytes)
    }
    /// Allocate `units` UTF-16 units and let `fill` write them. A block
    /// with any unit left unwritten is an error, never a result.
    fn prepare_text(
        &self,
        units: usize,
        fill: &mut dyn FnMut(&mut UnitWriter<'_>) -> Result<(), ClipboardError>,
    ) -> Result<TextBlock, ClipboardError>;
    /// One attempt to take the clipboard; dropping the result releases it.
    fn try_open(&self) -> io::Result<Box<dyn OpenClipboardSession + '_>>;
}

/// The clipboard while this process holds it.
pub trait OpenClipboardSession {
    /// Empty the clipboard and give it `block`.
    fn replace_text(&mut self, block: TextBlock) -> Result<(), ClipboardError>;
    /// Show `visit` the Unicode text. `false` when there is none.
    fn visit_text(&mut self, visit: &mut dyn FnMut(&[u16])) -> Result<bool, ClipboardError>;
    /// The copied files, empty when there are none.
    fn file_paths(&mut self) -> Result<Vec<PathBuf>, ClipboardError>;
}

/// What this process last copied from a document. The rope shares the
/// document's memory, so holding and pasting it costs no copy.
pub enum InternalClipboard {
    /// The system clipboard write is still running. Replacing this value
    /// drops `cancel`, which stops that write.
    InFlight {
        generation: u64,
        seq_at_start: u32,
        rope: Rope,
        cancel: CancelOnDrop,
        progress: Progress,
    },
    /// The system clipboard holds the same text.
    Committed { seq: u32, rope: Rope },
    /// Only this application has it.
    InAppOnly { seq: u32, rope: Rope },
}

impl InternalClipboard {
    /// The copy, if nothing has written the clipboard since.
    fn rope_if_current(&self, now: u32) -> Option<&Rope> {
        let (seq, rope) = match self {
            Self::InFlight {
                seq_at_start, rope, ..
            } => (*seq_at_start, rope),
            Self::Committed { seq, rope } | Self::InAppOnly { seq, rope } => (*seq, rope),
        };
        // Windows reports 0 when the number cannot be read.
        (seq == now && now != 0).then_some(rope)
    }
}

/// A background write that [`ClipboardHub::begin_write`] has registered.
pub struct PendingWrite {
    generation: u64,
    seq_at_start: u32,
    cancel: CancelFlag,
    rope: Rope,
    progress: Progress,
}

/// Result of reading the system clipboard.
#[derive(Debug)]
pub enum Pasted {
    Text(Rope),
    Nothing,
    /// More than the caller's limit; read it on a background thread.
    TooLarge,
}

/// What the text on the clipboard turned out to be.
enum Taken {
    /// Decoded into the builder.
    Text,
    Empty,
    TooLarge,
}

#[derive(Default)]
struct Slot {
    entry: Option<InternalClipboard>,
    generations: u64,
}

/// One per process, shared by every window.
pub struct ClipboardHub {
    os: Arc<dyn ClipboardOs>,
    slot: Mutex<Slot>,
}

impl ClipboardHub {
    pub fn new(os: Arc<dyn ClipboardOs>) -> Arc<Self> {
        Arc::new(Self {
            os,
            slot: Mutex::default(),
        })
    }

    #[cfg(not(test))]
    pub fn system() -> Arc<Self> {
        Self::new(Arc::new(SystemClipboard))
    }

    /// Tests get an in-memory clipboard, never the live one.
    #[cfg(test)]
    pub fn system() -> Arc<Self> {
        Self::new(Arc::new(mock::MockClipboard::default()))
    }

    fn slot(&self) -> MutexGuard<'_, Slot> {
        crate::session::lock_recovering(&self.slot)
    }

    pub fn os_has_pasteable(&self) -> bool {
        self.os.has_pasteable()
    }

    /// Whether Paste has something to insert into a document.
    pub fn paste_available(&self) -> bool {
        self.internal_rope().is_some() || self.os.has_pasteable()
    }

    /// The in-app copy, while it is still the newest thing copied.
    pub fn internal_rope(&self) -> Option<Rope> {
        let slot = self.slot();
        let now = self.os.sequence();
        slot.entry.as_ref()?.rope_if_current(now).cloned()
    }

    pub fn is_writing(&self) -> bool {
        self.write_percent().is_some()
    }

    /// How far the background write has got, while one is running.
    pub fn write_percent(&self) -> Option<u8> {
        match &self.slot().entry {
            Some(InternalClipboard::InFlight { progress, .. }) => Some(progress.percent()),
            _ => None,
        }
    }

    /// Stop a running background write. The text stays usable in the app.
    pub fn cancel_write(&self) {
        let mut slot = self.slot();
        slot.entry = match slot.entry.take() {
            Some(InternalClipboard::InFlight {
                seq_at_start, rope, ..
            }) => Some(InternalClipboard::InAppOnly {
                seq: seq_at_start,
                rope,
            }),
            other => other,
        };
    }

    /// Keep `rope` for pasting inside the app when the system write failed.
    pub fn keep_in_app(&self, rope: Rope) {
        let mut slot = self.slot();
        let seq = self.os.sequence();
        slot.entry = Some(InternalClipboard::InAppOnly { seq, rope });
    }

    /// Write to the system clipboard on the calling thread.
    pub fn write_now(&self, rope: Rope) -> Result<(), ClipboardError> {
        self.cancel_write();
        self.publish(rope, None, &CancelFlag::default(), UI_OPEN_BUDGET, None)
    }

    /// Register a background write: the text is pasteable in the app at
    /// once, and any older write is cancelled.
    pub fn begin_write(&self, rope: Rope) -> PendingWrite {
        let owner = CancelOnDrop::default();
        let cancel = owner.flag();
        let mut slot = self.slot();
        slot.generations += 1;
        let generation = slot.generations;
        let seq_at_start = self.os.sequence();
        let progress = Progress::default();
        slot.entry = Some(InternalClipboard::InFlight {
            generation,
            seq_at_start,
            rope: rope.clone(),
            cancel: owner,
            progress: progress.clone(),
        });
        PendingWrite {
            generation,
            seq_at_start,
            cancel,
            rope,
            progress,
        }
    }

    /// Run a registered write. Blocks; call it off the UI thread.
    pub fn run_write(&self, pending: PendingWrite) -> Result<(), ClipboardError> {
        let PendingWrite {
            generation,
            seq_at_start,
            cancel,
            rope,
            progress,
        } = pending;
        let result = self.publish(
            rope,
            Some((generation, seq_at_start)),
            &cancel,
            WORKER_OPEN_BUDGET,
            Some(&progress),
        );
        if let Err(error) = &result {
            let mut slot = self.slot();
            if let Some(InternalClipboard::InFlight {
                generation: current,
                rope,
                ..
            }) = &slot.entry
                && *current == generation
            {
                // Emptying moved the sequence number; nothing else did.
                let seq = if matches!(error, ClipboardError::Emptied(_)) {
                    self.os.sequence()
                } else {
                    seq_at_start
                };
                let rope = rope.clone();
                slot.entry = Some(InternalClipboard::InAppOnly { seq, rope });
            }
        }
        result
    }

    fn publish(
        &self,
        rope: Rope,
        background: Option<(u64, u32)>,
        cancel: &CancelFlag,
        budget: Duration,
        progress: Option<&Progress>,
    ) -> Result<(), ClipboardError> {
        let count = Meter {
            progress,
            span: COPY_COUNT,
        };
        let fill = Meter {
            progress,
            span: COPY_FILL,
        };
        let units = text::encoded_len(&rope, cancel, count)?;
        self.os
            .ensure_exact((units as u64).saturating_mul(size_of::<u16>() as u64))
            .map_err(ClipboardError::NotEnoughMemory)?;
        let block = self.os.prepare_text(units, &mut |out| {
            text::encode_into(&rope, out, cancel, fill)
        })?;

        let mut session = self.open(budget, cancel)?;
        // Taken while the clipboard is held and kept until the new state is
        // recorded, so no paste sees one without the other.
        let mut slot = self.slot();
        if let Some((_, seq_at_start)) = background {
            if cancel.is_cancelled() {
                return Err(ClipboardError::Cancelled);
            }
            if self.os.sequence() != seq_at_start {
                return Err(ClipboardError::Superseded);
            }
        }
        session.replace_text(block)?;
        // Closing is part of the write: the number is final only after it.
        drop(session);
        let seq = self.os.sequence();
        let owns_slot = match (background, &slot.entry) {
            (None, _) => true,
            (Some((mine, _)), Some(InternalClipboard::InFlight { generation, .. })) => {
                *generation == mine
            }
            (Some(_), _) => false,
        };
        if owns_slot {
            slot.entry = Some(InternalClipboard::Committed { seq, rope });
        }
        Ok(())
    }

    fn open(
        &self,
        budget: Duration,
        cancel: &CancelFlag,
    ) -> Result<Box<dyn OpenClipboardSession + '_>, ClipboardError> {
        let deadline = Instant::now() + budget;
        loop {
            if cancel.is_cancelled() {
                return Err(ClipboardError::Cancelled);
            }
            match self.os.try_open() {
                Ok(session) => return Ok(session),
                Err(e) if Instant::now() >= deadline => return Err(ClipboardError::Busy(e)),
                Err(_) => std::thread::sleep(OPEN_RETRY_PAUSE),
            }
        }
    }

    /// Read the system clipboard. `limit` is the largest text block, in
    /// bytes, this call may decode; `progress` is for background reads.
    pub fn read(
        &self,
        limit: Option<usize>,
        budget: Duration,
        cancel: &CancelFlag,
        progress: Option<&Progress>,
    ) -> Result<Pasted, ClipboardError> {
        let mut session = self.open(budget, cancel)?;
        let mut builder = RopeBuilder::new();
        let mut text = None;
        session.visit_text(&mut |units| {
            text = Some(self.take_text(units, limit, cancel, progress, &mut builder));
        })?;
        // Files copied in Explorer paste as their paths.
        let paths = match text {
            None | Some(Ok(Taken::Empty)) => session.file_paths()?,
            _ => Vec::new(),
        };
        // Let go before assembling a large rope, or discarding a cancelled
        // one: both take long enough to keep every other program waiting.
        drop(session);
        match text.transpose()? {
            Some(Taken::Text) => return Ok(Pasted::Text(builder.finish())),
            Some(Taken::TooLarge) => return Ok(Pasted::TooLarge),
            Some(Taken::Empty) | None => {}
        }
        if paths.is_empty() {
            return Ok(Pasted::Nothing);
        }
        let joined: String = paths.iter().map(|p| p.display().to_string()).collect();
        Ok(Pasted::Text(Rope::from_str(&joined)))
    }

    fn take_text(
        &self,
        units: &[u16],
        limit: Option<usize>,
        cancel: &CancelFlag,
        progress: Option<&Progress>,
        builder: &mut RopeBuilder,
    ) -> Result<Taken, ClipboardError> {
        if limit.is_some_and(|limit| size_of_val(units) > limit) {
            return Ok(Taken::TooLarge);
        }
        let count = Meter {
            progress,
            span: PASTE_COUNT,
        };
        let decode = Meter {
            progress,
            span: PASTE_DECODE,
        };
        // Measured first, so the guard asks for what the text really needs.
        let bytes = text::decoded_len(units, cancel, count)?;
        if bytes == 0 {
            return Ok(Taken::Empty);
        }
        self.os
            .ensure_rope(bytes as u64)
            .map_err(ClipboardError::NotEnoughMemory)?;
        text::decode(units, cancel, decode, builder)?;
        Ok(Taken::Text)
    }
}
