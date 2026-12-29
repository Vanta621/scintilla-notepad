//! `CF_UNICODETEXT` form of a [`Rope`], both directions, without an
//! intermediate copy of the whole document.

use ropey::{Rope, RopeBuilder};

use super::{ClipboardError, Progress, UnitWriter};
use crate::cancel::CancelFlag;

const NUL: u16 = 0;
const CR: u16 = 0x0D;
const LF: u16 = 0x0A;
const SPACE: u16 = 0x20;

/// Decoded text is handed to the rope in pieces of about this size; the
/// cancel flag is polled once per piece.
const DECODE_FLUSH_BYTES: usize = 64 * 1024;
/// Units measured between two polls of the cancel flag.
const COUNT_PIECE_UNITS: usize = 32 * 1024;

/// The share of each transfer's progress bar a pass takes. The first pass
/// only measures; the second moves the text. The last percent belongs to
/// handing the result over.
pub(super) const COPY_COUNT: Span = Span(0, 45);
pub(super) const COPY_FILL: Span = Span(45, 99);
pub(super) const PASTE_COUNT: Span = Span(0, 10);
pub(super) const PASTE_DECODE: Span = Span(10, 99);

/// A range of percentages.
#[derive(Clone, Copy)]
pub(super) struct Span(u8, u8);

/// Where one pass reports. Nothing is reported for a transfer without a
/// progress value, which is every transfer on the UI thread.
#[derive(Clone, Copy)]
pub(super) struct Meter<'a> {
    pub(super) progress: Option<&'a Progress>,
    pub(super) span: Span,
}

impl Meter<'_> {
    fn at(self, done: usize, total: usize) {
        if let Some(progress) = self.progress {
            let Span(from, to) = self.span;
            let part = (to - from) as usize * done.min(total) / total.max(1);
            progress.set(from + part as u8);
        }
    }
}

/// Receives the clipboard form of a rope, piece by piece.
trait Sink {
    /// Text that is copied unchanged.
    fn plain(&mut self, text: &str);
    /// One replaced unit.
    fn unit(&mut self, unit: u16);
}

/// The one definition of the mapping: `\n`, `\r` and `\r\n` become CRLF
/// and NUL (the format's terminator) becomes a space. Counting and filling
/// both go through here, so they cannot disagree.
fn walk(
    rope: &Rope,
    cancel: &CancelFlag,
    meter: Meter<'_>,
    sink: &mut impl Sink,
) -> Result<(), ClipboardError> {
    let mut after_cr = false;
    let (mut done, total) = (0, rope.len_bytes());
    for chunk in rope.chunks() {
        if cancel.is_cancelled() {
            return Err(ClipboardError::Cancelled);
        }
        let mut rest = chunk;
        while !rest.is_empty() {
            let at = rest
                .bytes()
                .position(|b| matches!(b, 0 | b'\n' | b'\r'))
                .unwrap_or(rest.len());
            // The bytes searched for are ASCII, so `at` is a char boundary.
            let (plain, tail) = rest.split_at(at);
            if !plain.is_empty() {
                sink.plain(plain);
                after_cr = false;
            }
            let Some(&special) = tail.as_bytes().first() else {
                break;
            };
            match special {
                0 => sink.unit(SPACE),
                b'\n' if after_cr => {}
                _ => {
                    sink.unit(CR);
                    sink.unit(LF);
                }
            }
            after_cr = special == b'\r';
            rest = &tail[1..];
        }
        done += chunk.len();
        meter.at(done, total);
    }
    Ok(())
}

struct Count(usize);

impl Sink for Count {
    fn plain(&mut self, text: &str) {
        // One unit per scalar value, two for those outside the BMP (their
        // UTF-8 lead byte is 0xF0 or above).
        self.0 += text
            .bytes()
            .map(|b| usize::from((b & 0xC0) != 0x80) + usize::from(b >= 0xF0))
            .sum::<usize>();
    }

    fn unit(&mut self, _unit: u16) {
        self.0 += 1;
    }
}

/// Owns the writer while encoding, so its cursor can stay in a register.
struct Fill<'a> {
    out: UnitWriter<'a>,
    overflowed: bool,
}

impl Sink for Fill<'_> {
    fn plain(&mut self, text: &str) {
        if text.is_ascii() {
            self.overflowed |= !self.out.push_ascii(text.as_bytes());
        } else {
            for unit in text.encode_utf16() {
                self.unit(unit);
            }
        }
    }

    fn unit(&mut self, unit: u16) {
        self.overflowed |= !self.out.push(unit);
    }
}

/// Exact number of UTF-16 units `rope` needs, terminator included.
pub(super) fn encoded_len(
    rope: &Rope,
    cancel: &CancelFlag,
    meter: Meter<'_>,
) -> Result<usize, ClipboardError> {
    let mut count = Count(0);
    walk(rope, cancel, meter, &mut count)?;
    Ok(count.0 + 1)
}

/// Write `rope` into `out`, which holds [`encoded_len`] units. The caller
/// learns from `out` whether every one of them was written.
pub(super) fn encode_into(
    rope: &Rope,
    out: &mut UnitWriter<'_>,
    cancel: &CancelFlag,
    meter: Meter<'_>,
) -> Result<(), ClipboardError> {
    let mut fill = Fill {
        out: std::mem::replace(out, UnitWriter::new(&mut [])),
        overflowed: false,
    };
    let walked = walk(rope, cancel, meter, &mut fill);
    fill.unit(NUL);
    let Fill {
        out: written,
        overflowed,
    } = fill;
    // Handed back whatever happened: the caller checks it is complete.
    *out = written;
    walked?;
    if overflowed {
        return Err(ClipboardError::Os {
            op: "encode the clipboard text",
            source: std::io::Error::other("the text is longer than the buffer"),
        });
    }
    Ok(())
}

/// Exact length in bytes of what [`decode`] will produce, without
/// producing it.
pub(super) fn decoded_len(
    units: &[u16],
    cancel: &CancelFlag,
    meter: Meter<'_>,
) -> Result<usize, ClipboardError> {
    decoded_len_in_pieces(units, cancel, meter, COUNT_PIECE_UNITS)
}

fn decoded_len_in_pieces(
    units: &[u16],
    cancel: &CancelFlag,
    meter: Meter<'_>,
    piece_units: usize,
) -> Result<usize, ClipboardError> {
    let mut len = 0;
    let (mut after_cr, mut after_high) = (false, false);
    let mut done = 0;
    for piece in units.chunks(piece_units) {
        if cancel.is_cancelled() {
            return Err(ClipboardError::Cancelled);
        }
        // ASCII with no terminator, the common case: a byte a unit, less
        // the LF of each CRLF. No early exits, so both passes compile to
        // vector code. CRLF has to be handled here, not avoided: it is how
        // Windows text arrives.
        let ascii = piece
            .iter()
            .fold(true, |ok, &u| ok & (u.wrapping_sub(1) < 0x7F));
        if ascii {
            let pairs = piece
                .iter()
                .skip(1)
                .zip(piece)
                .fold(0usize, |n, (&u, &before)| {
                    n + usize::from((u == LF) & (before == CR))
                });
            let split = usize::from(after_cr && piece.first() == Some(&LF));
            len += piece.len() - pairs - split;
            after_cr = piece.last() == Some(&CR);
            after_high = false;
        } else {
            for &unit in piece {
                len += match unit {
                    NUL => return Ok(len),
                    LF if after_cr => 0,
                    0x01..=0x7F => 1,
                    0x80..=0x7FF => 2,
                    // Completes a pair: four bytes with the three already counted.
                    0xDC00..=0xDFFF if after_high => 1,
                    // The rest of the BMP, and U+FFFD for a lone surrogate.
                    _ => 3,
                };
                after_cr = unit == CR;
                after_high = (0xD800..=0xDBFF).contains(&unit);
            }
        }
        done += piece.len();
        meter.at(done, units.len());
    }
    Ok(len)
}

/// Append NUL-terminated UTF-16 to `builder` with `\n` line endings.
/// The caller owns the builder, so it can let go of the clipboard before
/// finishing the rope, or before discarding a cancelled one.
pub(super) fn decode(
    units: &[u16],
    cancel: &CancelFlag,
    meter: Meter<'_>,
    builder: &mut RopeBuilder,
) -> Result<(), ClipboardError> {
    decode_in_pieces(units, cancel, meter, DECODE_FLUSH_BYTES, builder)
}

fn decode_in_pieces(
    units: &[u16],
    cancel: &CancelFlag,
    meter: Meter<'_>,
    flush_bytes: usize,
    builder: &mut RopeBuilder,
) -> Result<(), ClipboardError> {
    let mut piece = String::with_capacity(flush_bytes + 4);
    // Carried across pieces, so a CRLF split by a flush stays one break.
    let mut after_cr = false;
    let mut done = 0;
    let text = units.iter().copied().take_while(|&unit| unit != NUL);
    for decoded in char::decode_utf16(text) {
        let c = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        done += c.len_utf16();
        match c {
            '\r' => piece.push('\n'),
            '\n' if after_cr => {}
            other => piece.push(other),
        }
        after_cr = c == '\r';
        if piece.len() >= flush_bytes {
            if cancel.is_cancelled() {
                return Err(ClipboardError::Cancelled);
            }
            builder.append(&piece);
            piece.clear();
            meter.at(done, units.len());
        }
    }
    if cancel.is_cancelled() {
        return Err(ClipboardError::Cancelled);
    }
    builder.append(&piece);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancel::CancelOnDrop;

    const SILENT: Meter<'static> = Meter {
        progress: None,
        span: PASTE_DECODE,
    };

    /// Encode as the real clipboard does, into uninitialised memory.
    fn encode_rope(rope: &Rope) -> Vec<u16> {
        let cancel = CancelFlag::default();
        let units = encoded_len(rope, &cancel, SILENT).expect("count");
        let mut slots = Box::<[u16]>::new_uninit_slice(units);
        let mut writer = UnitWriter::new(&mut slots);
        encode_into(rope, &mut writer, &cancel, SILENT).expect("fill");
        writer.finish().expect("every unit written").to_vec()
    }

    fn decoded(units: &[u16], cancel: &CancelFlag, flush: usize) -> Result<Rope, ClipboardError> {
        let mut builder = RopeBuilder::new();
        decode_in_pieces(units, cancel, SILENT, flush, &mut builder)?;
        Ok(builder.finish())
    }

    fn encode(text: &str) -> Vec<u16> {
        encode_rope(&Rope::from_str(text))
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn line_breaks_and_nul_are_mapped_exactly() {
        let mut expected = wide("a\r\nb\r\nc\r\nd e é 𝄞");
        expected.push(0);
        assert_eq!(encode("a\nb\rc\r\nd\0e é 𝄞"), expected);
        assert_eq!(encode(""), vec![0]);
    }

    #[test]
    fn newline_heavy_text_is_counted_not_estimated() {
        // One byte of text becomes two units: four times the text's size.
        assert_eq!(encode(&"\n".repeat(1000)).len(), 2001);
    }

    #[test]
    fn a_crlf_split_between_rope_chunks_stays_one_break() {
        let mut builder = RopeBuilder::new();
        builder.append(&"x".repeat(4000));
        let mut rope = builder.finish();
        for _ in 0..600 {
            rope.append(Rope::from_str("y\r"));
            rope.append(Rope::from_str("\nz"));
        }
        let out = encode_rope(&rope);
        let back = String::from_utf16(&out[..out.len() - 1]).expect("valid");
        assert_eq!(
            back,
            rope.to_string().replace("\r\n", "\n").replace('\n', "\r\n")
        );
    }

    #[test]
    fn a_short_buffer_or_a_long_one_is_never_passed_off_as_text() {
        let rope = Rope::from_str("abc\n");
        let cancel = CancelFlag::default();
        let exact = encoded_len(&rope, &cancel, SILENT).expect("count");
        for units in [exact - 1, exact + 1] {
            let mut slots = Box::<[u16]>::new_uninit_slice(units);
            let mut writer = UnitWriter::new(&mut slots);
            let filled = encode_into(&rope, &mut writer, &cancel, SILENT);
            assert!(
                filled.is_err() || writer.finish().is_none(),
                "{units} units accepted"
            );
        }
    }

    #[test]
    fn surrogates_crlf_and_nul_survive_every_flush_boundary() {
        let mut units = wide("é𝄞\r\n𝄞\rz\n\r\n終");
        units.push(0);
        units.extend(wide("after the terminator"));
        let cancel = CancelFlag::default();
        for flush in 1..=12 {
            let rope = decoded(&units, &cancel, flush).expect("decode");
            assert_eq!(rope.to_string(), "é𝄞\n𝄞\nz\n\n終", "flush every {flush}");
        }
    }

    #[test]
    fn the_counted_length_is_the_decoded_length() {
        // Every awkward unit, in a fixed pseudo-random order, so pairs and
        // CRLFs form and break at every piece boundary.
        const ALPHABET: [u16; 10] = [
            b'a' as u16,
            CR,
            LF,
            0xE9,
            0x7FF,
            0x800,
            0x7D42,
            0xD834,
            0xDD1E,
            0xFFFF,
        ];
        let cancel = CancelFlag::default();
        let mut seed = 1u32;
        for case in 0..400 {
            let mut units: Vec<u16> = (0..case % 97)
                .map(|_| {
                    seed = seed.wrapping_mul(48_271) % 0x7FFF_FFFF;
                    ALPHABET[seed as usize % ALPHABET.len()]
                })
                .collect();
            if case % 3 == 0 {
                units.extend([NUL, 0x41, 0x42]);
            }
            let real = decoded(&units, &cancel, 8).expect("decode").len_bytes();
            for piece in [1, 2, 3, 7, 4096] {
                let counted = decoded_len_in_pieces(&units, &cancel, SILENT, piece).expect("count");
                assert_eq!(counted, real, "case {case}, pieces of {piece}: {units:?}");
            }
        }
    }

    #[test]
    fn an_unpaired_surrogate_becomes_the_replacement_character() {
        let rope = decoded(&[0x61, 0xD800, 0x62], &CancelFlag::default(), 64).expect("decode");
        assert_eq!(rope.to_string(), "a\u{FFFD}b");
    }

    #[test]
    fn progress_only_climbs_and_stays_inside_its_span() {
        let rope = Rope::from_str(&"line of text\n".repeat(5_000));
        let progress = Progress::default();
        let meter = Meter {
            progress: Some(&progress),
            span: COPY_COUNT,
        };
        encoded_len(&rope, &CancelFlag::default(), meter).expect("count");
        assert_eq!(progress.percent(), 45);
    }

    #[test]
    fn a_cancelled_flag_stops_every_pass() {
        let owner = CancelOnDrop::default();
        let cancel = owner.flag();
        drop(owner);
        let rope = Rope::from_str("text");
        assert!(matches!(
            encoded_len(&rope, &cancel, SILENT),
            Err(ClipboardError::Cancelled)
        ));
        assert!(matches!(
            decoded_len(&[0x61; 8], &cancel, SILENT),
            Err(ClipboardError::Cancelled)
        ));
        assert!(matches!(
            decoded(&[0x61; 8], &cancel, 64),
            Err(ClipboardError::Cancelled)
        ));
    }
}
