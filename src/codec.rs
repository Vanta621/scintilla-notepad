//! Streaming text codec between file bytes and the in-memory rope.
//!
//! Files are decoded and encoded in fixed-size chunks, so opening or
//! saving a document never holds a second full copy of it in memory.
//! In-memory text always uses `\n`; the original line ending is reported
//! on decode and written back on encode.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use ropey::{Rope, RopeBuilder};

use crate::file_io::{Encoding, LineEnding};
use crate::memory;

const CHUNK_BYTES: usize = 1024 * 1024;
/// Files at or above this size decode UTF-8 stripes across CPU cores.
const PARALLEL_THRESHOLD_BYTES: u64 = 16 * 1024 * 1024;

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const UTF16_LE_BOM: &[u8] = &[0xFF, 0xFE];
const UTF16_BE_BOM: &[u8] = &[0xFE, 0xFF];

/// Code points of bytes `0x80..=0x9F` in Windows-1252 (WHATWG). The five
/// bytes Microsoft leaves unassigned (81 8D 8F 90 9D) keep their C1
/// control, so every byte survives a round trip.
#[rustfmt::skip]
const WINDOWS_1252_C1: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// Code point of every byte from `0x80` up; from `0xA0` it is Latin-1.
const WINDOWS_1252_HIGH: [char; 128] = {
    let mut table = ['\0'; 128];
    let mut i = 0;
    while i < table.len() {
        table[i] = if i < WINDOWS_1252_C1.len() {
            WINDOWS_1252_C1[i]
        } else {
            (0x80 + i as u8) as char
        };
        i += 1;
    }
    table
};

fn windows_1252_char(byte: u8) -> char {
    match byte.checked_sub(0x80) {
        None => char::from(byte),
        Some(high) => WINDOWS_1252_HIGH[usize::from(high)],
    }
}

fn windows_1252_byte(c: char) -> Option<u8> {
    match u32::from(c) {
        code @ (0..0x80 | 0xA0..=0xFF) => Some(code as u8),
        _ => WINDOWS_1252_C1
            .iter()
            .position(|&mapped| mapped == c)
            .map(|i| 0x80 + i as u8),
    }
}

/// Bytes that are not the UTF-8 they were read as. Typed, so the
/// Windows-1252 fallback never has to read an error message.
#[derive(Debug)]
struct InvalidUtf8 {
    encoding: Encoding,
    at: usize,
    len: Option<usize>,
}

impl fmt::Display for InvalidUtf8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.len {
            Some(len) => write!(
                f,
                "invalid UTF-8 text: invalid sequence of {len} bytes from index {}",
                self.at
            ),
            None => write!(
                f,
                "invalid UTF-8 text: incomplete byte sequence from index {}",
                self.at
            ),
        }
    }
}

impl std::error::Error for InvalidUtf8 {}

/// True when a file with no BOM turned out not to be UTF-8.
fn wants_windows_1252(error: &io::Error) -> bool {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<InvalidUtf8>())
        .is_some_and(|invalid| invalid.encoding == Encoding::Utf8)
}

#[derive(Clone, Debug)]
pub struct Decoded {
    /// Text normalised to `\n`.
    pub text: Rope,
    pub encoding: Encoding,
    /// First line ending in the file; CRLF when it has none.
    pub eol: LineEnding,
}

/// Detect encoding from BOM bytes; default UTF-8.
pub fn detect_encoding(bytes: &[u8]) -> Encoding {
    if bytes.starts_with(UTF8_BOM) {
        Encoding::Utf8Bom
    } else if bytes.starts_with(UTF16_LE_BOM) {
        Encoding::Utf16Le
    } else if bytes.starts_with(UTF16_BE_BOM) {
        Encoding::Utf16Be
    } else {
        Encoding::Utf8
    }
}

fn bom(encoding: Encoding) -> &'static [u8] {
    match encoding {
        Encoding::Utf8 | Encoding::Windows1252 => &[],
        Encoding::Utf8Bom => UTF8_BOM,
        Encoding::Utf16Le => UTF16_LE_BOM,
        Encoding::Utf16Be => UTF16_BE_BOM,
    }
}

/// Decode a whole stream. A `declared` encoding skips detection and is
/// never second-guessed: invalid bytes are an error naming it. With none
/// declared and no BOM, bytes that are not UTF-8 are read again as
/// Windows-1252, and the result says so; unless they hold a NUL, which marks
/// a binary file and is an error (D7).
pub fn decode(reader: impl Read + Seek, declared: Option<Encoding>) -> io::Result<Decoded> {
    decode_chunked(reader, declared, CHUNK_BYTES)
}

/// Decode a seekable file, automatically parallelising large UTF-8 / UTF-8-BOM
/// files (>= 16 MiB) across CPU cores using positioned chunked reads so peak
/// scratch RAM stays bounded (`workers * 1 MiB`) while saturating RAM/SSD bandwidth.
pub fn decode_file(mut file: File, len: u64, declared: Option<Encoding>) -> io::Result<Decoded> {
    if len < PARALLEL_THRESHOLD_BYTES {
        return decode(file, declared);
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(8);
    if workers <= 1 {
        return decode(file, declared);
    }
    let mut head = [0u8; 4];
    let head_n = read_at_buf(&file, 0, &mut head)?;
    let encoding = declared.unwrap_or_else(|| detect_encoding(&head[..head_n]));
    if !matches!(encoding, Encoding::Utf8 | Encoding::Utf8Bom) {
        file.seek(SeekFrom::Start(0))?;
        return decode(file, declared);
    }
    let bom_bytes = bom(encoding);
    let body_start = if head[..head_n].starts_with(bom_bytes) {
        bom_bytes.len() as u64
    } else {
        0
    };
    match decode_utf8_file_parallel(&file, body_start, len, encoding, workers, CHUNK_BYTES) {
        Err(e) if declared.is_none() && wants_windows_1252(&e) => {
            // The positioned reads above moved the cursor.
            decode_fallback(file, 0, CHUNK_BYTES)
        }
        result => result,
    }
}

#[cfg(windows)]
fn read_at_buf(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    let mut total = 0usize;
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                offset += n as u64;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

#[cfg(unix)]
fn read_at_buf(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    let mut total = 0usize;
    while !buf.is_empty() {
        match file.read_at(buf, offset) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                offset += n as u64;
                buf = &mut buf[n..];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(total)
}

/// Align a candidate cut offset forward past any UTF-8 continuation bytes
/// (`10xxxxxx`) and past the `\n` of a `\r\n` pair so no worker stripe ever
/// splits a UTF-8 codepoint or a CRLF sequence.
fn align_utf8_cut(file: &File, mut pos: u64, end: u64) -> io::Result<u64> {
    if pos >= end {
        return Ok(end);
    }
    let mut probe = [0u8; 4];
    let n = read_at_buf(file, pos, &mut probe)?;
    let mut advance = 0usize;
    while advance < n && advance < 3 && (probe[advance] & 0xC0) == 0x80 {
        advance += 1;
    }
    pos = (pos + advance as u64).min(end);
    if pos > 0 && pos < end {
        let mut pair = [0u8; 2];
        if read_at_buf(file, pos - 1, &mut pair)? == 2 && pair == *b"\r\n" {
            pos += 1;
        }
    }
    Ok(pos.min(end))
}

fn decode_utf8_file_parallel(
    file: &File,
    body_start: u64,
    len: u64,
    encoding: Encoding,
    workers: usize,
    chunk_bytes: usize,
) -> io::Result<Decoded> {
    let body_len = len.saturating_sub(body_start);
    let stripe = (body_len / workers as u64).max(1);
    let mut cuts = Vec::with_capacity(workers + 1);
    cuts.push(body_start);
    for i in 1..workers {
        let raw = body_start + stripe * i as u64;
        let aligned = align_utf8_cut(file, raw, len)?;
        if aligned > *cuts.last().unwrap_or(&body_start) && aligned < len {
            cuts.push(aligned);
        }
    }
    cuts.push(len);

    let ranges: Vec<(u64, u64)> = cuts.windows(2).map(|w| (w[0], w[1])).collect();
    let results: Vec<io::Result<(Rope, Option<LineEnding>)>> = std::thread::scope(|s| {
        let handles: Vec<_> = ranges
            .into_iter()
            .map(|(start, end)| {
                s.spawn(move || -> io::Result<(Rope, Option<LineEnding>)> {
                    let mut buf = vec![0u8; chunk_bytes];
                    let mut offset = start;
                    let mut carry = 0usize;
                    let mut sink = LfSink::default();
                    let mut consumed = (start - body_start) as usize;
                    while offset < end || carry > 0 {
                        let remaining = (end - offset) as usize;
                        let to_read = remaining.min(buf.len() - carry);
                        let got = if to_read > 0 {
                            read_at_buf(file, offset, &mut buf[carry..carry + to_read])?
                        } else {
                            0
                        };
                        offset += got as u64;
                        let filled = carry + got;
                        let at_eof = offset >= end || got == 0;
                        let used =
                            push_utf8(&buf[..filled], at_eof, consumed, encoding, &mut sink)?;
                        consumed += used;
                        carry = filled - used;
                        if carry > 0 {
                            buf.copy_within(used..filled, 0);
                        }
                        if at_eof && carry == 0 {
                            break;
                        }
                    }
                    Ok(sink.finish_opt())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(io::Error::other("parallel decode worker panicked")))
            })
            .collect()
    });

    let mut total = Rope::new();
    let mut detected_eol: Option<LineEnding> = None;
    for res in results {
        let (sub, eol) = res?;
        if detected_eol.is_none() {
            detected_eol = eol;
        }
        total.append(sub);
    }
    Ok(Decoded {
        text: total,
        encoding,
        eol: detected_eol.unwrap_or(LineEnding::Crlf),
    })
}

/// `chunk_bytes` must be at least 4, the longest encoded character.
fn decode_chunked(
    mut reader: impl Read + Seek,
    declared: Option<Encoding>,
    chunk_bytes: usize,
) -> io::Result<Decoded> {
    let origin = reader.stream_position()?;
    match decode_pass(&mut reader, declared, chunk_bytes) {
        Err(e) if declared.is_none() && wants_windows_1252(&e) => {
            decode_fallback(reader, origin, chunk_bytes)
        }
        result => result,
    }
}

/// Read the stream again from `origin` as Windows-1252. Every byte is valid
/// there, so a NUL is what tells a binary file from text; and a byte can
/// become three in memory, so the text is measured before it is loaded.
fn decode_fallback(
    mut reader: impl Read + Seek,
    origin: u64,
    chunk_bytes: usize,
) -> io::Result<Decoded> {
    reader.seek(SeekFrom::Start(origin))?;
    memory::ensure_fits(windows_1252_text_len(&mut reader, chunk_bytes)?)?;
    reader.seek(SeekFrom::Start(origin))?;
    decode_pass(&mut reader, Some(Encoding::Windows1252), chunk_bytes)
}

/// UTF-8 bytes the rest of the stream takes when read as Windows-1252.
/// Fails on a NUL byte.
fn windows_1252_text_len(reader: &mut impl Read, chunk_bytes: usize) -> io::Result<u64> {
    let mut buf = vec![0u8; chunk_bytes];
    let (mut offset, mut total) = (0u64, 0u64);
    loop {
        let filled = read_full(reader, &mut buf)?;
        for (i, &byte) in buf[..filled].iter().enumerate() {
            if byte == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "not a text file: it is not UTF-8 and has a zero byte at offset {}",
                        offset + i as u64
                    ),
                ));
            }
            total += windows_1252_char(byte).len_utf8() as u64;
        }
        offset += filled as u64;
        if filled < buf.len() {
            return Ok(total);
        }
    }
}

fn decode_pass(
    reader: &mut impl Read,
    declared: Option<Encoding>,
    chunk_bytes: usize,
) -> io::Result<Decoded> {
    let mut buf = vec![0u8; chunk_bytes];
    let mut filled = read_full(reader, &mut buf)?;
    let encoding = declared.unwrap_or_else(|| detect_encoding(&buf[..filled]));
    let bom = bom(encoding);
    let mut start = if buf[..filled].starts_with(bom) {
        bom.len()
    } else {
        0
    };
    let mut sink = LfSink::default();
    let mut scratch = String::new();
    // Body bytes already decoded, for absolute positions in errors.
    let mut consumed = 0usize;
    loop {
        let at_eof = filled < buf.len();
        let body = &buf[start..filled];
        let used = match encoding {
            Encoding::Utf8 | Encoding::Utf8Bom => {
                push_utf8(body, at_eof, consumed, encoding, &mut sink)?
            }
            Encoding::Utf16Le | Encoding::Utf16Be => {
                push_utf16(body, at_eof, consumed, encoding, &mut scratch, &mut sink)?
            }
            Encoding::Windows1252 => push_windows_1252(body, &mut scratch, &mut sink),
        };
        consumed += used;
        if at_eof {
            break;
        }
        // A character split by the chunk edge moves to the front.
        let carry = filled - (start + used);
        buf.copy_within(start + used..filled, 0);
        filled = carry + read_full(reader, &mut buf[carry..])?;
        start = 0;
    }
    let (text, eol) = sink.finish();
    Ok(Decoded {
        text,
        encoding,
        eol,
    })
}

/// Fill `buf` completely unless the stream ends first.
fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Every byte is one character, so nothing is ever carried to the next chunk.
fn push_windows_1252(body: &[u8], scratch: &mut String, sink: &mut LfSink) -> usize {
    scratch.clear();
    scratch.extend(body.iter().map(|&byte| windows_1252_char(byte)));
    sink.push(scratch);
    body.len()
}

fn push_utf8(
    body: &[u8],
    at_eof: bool,
    consumed: usize,
    encoding: Encoding,
    sink: &mut LfSink,
) -> io::Result<usize> {
    let invalid = |index: usize, len: Option<usize>| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            InvalidUtf8 {
                encoding,
                at: consumed + index,
                len,
            },
        )
    };
    match std::str::from_utf8(body) {
        Ok(text) => {
            sink.push(text);
            Ok(body.len())
        }
        Err(e) if e.error_len().is_none() && !at_eof => {
            let valid = e.valid_up_to();
            let text = std::str::from_utf8(&body[..valid])
                .map_err(|e| invalid(e.valid_up_to(), e.error_len()))?;
            sink.push(text);
            Ok(valid)
        }
        Err(e) => Err(invalid(e.valid_up_to(), e.error_len())),
    }
}

fn push_utf16(
    body: &[u8],
    at_eof: bool,
    consumed: usize,
    encoding: Encoding,
    scratch: &mut String,
    sink: &mut LfSink,
) -> io::Result<usize> {
    let name = encoding.label();
    let (pairs, odd) = body.as_chunks::<2>();
    if at_eof && !odd.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "invalid {name} text: odd byte length {} (expected 2-byte code units)",
                consumed + body.len()
            ),
        ));
    }
    let unit = |pair: &[u8; 2]| match encoding {
        Encoding::Utf16Be => u16::from_be_bytes(*pair),
        _ => u16::from_le_bytes(*pair),
    };
    // A high surrogate at the chunk edge waits for its partner.
    let split_pair = !at_eof
        && pairs
            .last()
            .is_some_and(|pair| (0xD800..0xDC00).contains(&unit(pair)));
    let pairs = &pairs[..pairs.len() - usize::from(split_pair)];
    scratch.clear();
    let mut unit_pos = consumed / 2;
    for decoded in char::decode_utf16(pairs.iter().map(unit)) {
        let c = decoded.map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid {name} text: {e} at code unit {unit_pos}"),
            )
        })?;
        unit_pos += c.len_utf16();
        scratch.push(c);
    }
    sink.push(scratch);
    Ok(pairs.len() * 2)
}

/// Builds the rope while turning CRLF and lone CR into `\n`, including a
/// CRLF split across two pushes.
#[derive(Default)]
struct LfSink {
    builder: RopeBuilder,
    pending_cr: bool,
    eol: Option<LineEnding>,
    scratch: String,
}

impl LfSink {
    fn push(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        if self.pending_cr {
            self.pending_cr = false;
            let rest = text.strip_prefix('\n');
            self.eol.get_or_insert(if rest.is_some() {
                LineEnding::Crlf
            } else {
                LineEnding::Lf
            });
            text = rest.unwrap_or(text);
            self.builder.append("\n");
        }
        if self.eol.is_none()
            && let Some(at) = text.bytes().position(|b| matches!(b, b'\r' | b'\n'))
        {
            self.eol = match &text.as_bytes()[at..] {
                [b'\r', b'\n', ..] => Some(LineEnding::Crlf),
                // Undecided until the next chunk shows what follows.
                [b'\r'] => None,
                _ => Some(LineEnding::Lf),
            };
        }
        if !text.contains('\r') {
            self.builder.append(text);
            return;
        }
        self.scratch.clear();
        while let Some(at) = text.find('\r') {
            self.scratch.push_str(&text[..at]);
            text = &text[at + 1..];
            if text.is_empty() {
                self.pending_cr = true;
                break;
            }
            self.scratch.push('\n');
            text = text.strip_prefix('\n').unwrap_or(text);
        }
        self.scratch.push_str(text);
        self.builder.append(&self.scratch);
    }

    fn finish(self) -> (Rope, LineEnding) {
        let (rope, eol) = self.finish_opt();
        (rope, eol.unwrap_or(LineEnding::Crlf))
    }

    fn finish_opt(mut self) -> (Rope, Option<LineEnding>) {
        if self.pending_cr {
            self.eol.get_or_insert(LineEnding::Lf);
            self.builder.append("\n");
        }
        (self.builder.finish(), self.eol)
    }
}

/// Write `\n`-normalised text in `encoding` with `eol` line endings.
/// Returns the number of bytes written. A character the encoding cannot
/// hold fails the write; nothing is ever substituted for it.
pub fn encode(
    out: &mut impl Write,
    text: &Rope,
    encoding: Encoding,
    eol: LineEnding,
) -> io::Result<u64> {
    let bom = bom(encoding);
    out.write_all(bom)?;
    let mut written = bom.len() as u64;
    let mut scratch: Vec<u8> = Vec::new();
    for chunk in text.chunks() {
        scratch.clear();
        for (i, piece) in chunk.split('\n').enumerate() {
            if i > 0 {
                encode_piece(&mut scratch, eol.to_str(), encoding)
                    .map_err(|c| unrepresentable(text, c))?;
            }
            encode_piece(&mut scratch, piece, encoding).map_err(|c| unrepresentable(text, c))?;
        }
        out.write_all(&scratch)?;
        written += scratch.len() as u64;
    }
    Ok(written)
}

/// `Err` carries the first character `encoding` has no bytes for.
fn encode_piece(out: &mut Vec<u8>, piece: &str, encoding: Encoding) -> Result<(), char> {
    match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => out.extend_from_slice(piece.as_bytes()),
        Encoding::Utf16Le => out.extend(piece.encode_utf16().flat_map(u16::to_le_bytes)),
        Encoding::Utf16Be => out.extend(piece.encode_utf16().flat_map(u16::to_be_bytes)),
        Encoding::Windows1252 => {
            for c in piece.chars() {
                out.push(windows_1252_byte(c).ok_or(c)?);
            }
        }
    }
    Ok(())
}

/// Says where `c` first appears, counted as the status bar counts.
fn unrepresentable(text: &Rope, c: char) -> io::Error {
    let at = text.chars().position(|other| other == c).unwrap_or(0);
    let line = text.char_to_line(at);
    let column = at - text.line_to_char(line) + 1;
    let shown = if c.is_control() {
        String::new()
    } else {
        format!("'{c}' ")
    };
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "Windows-1252 cannot hold {shown}(U+{:04X}) at line {}, column {column}. \
             Nothing was saved. Switch the encoding to UTF-8 in the status bar and save again.",
            u32::from(c),
            line + 1
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn encoded(text: &str, encoding: Encoding, eol: LineEnding) -> Vec<u8> {
        let mut out = Vec::new();
        let written = encode(&mut out, &Rope::from_str(text), encoding, eol).expect("encode");
        assert_eq!(written, out.len() as u64);
        out
    }

    #[test]
    fn decode_errors_name_the_declared_encoding() {
        let err =
            decode(Cursor::new([b'a', 0xFF]), Some(Encoding::Utf8)).expect_err("invalid UTF-8");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("UTF-8"), "message: {err}");
        assert!(err.to_string().contains("index 1"), "message: {err}");

        let err = decode(Cursor::new([0x00, 0xD8]), Some(Encoding::Utf16Le))
            .expect_err("unpaired surrogate");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let msg = err.to_string();
        assert!(msg.contains("UTF-16 LE"), "message: {msg}");
        assert!(msg.contains("surrogate"), "message: {msg}");

        let err = decode(Cursor::new([0x00]), Some(Encoding::Utf16Be)).expect_err("odd length");
        let msg = err.to_string();
        assert!(msg.contains("UTF-16 BE"), "message: {msg}");
        assert!(msg.contains("odd byte length"), "message: {msg}");

        // The closed policy holds: UTF-16 bytes are not re-decoded as UTF-8.
        let utf16 = encoded("hi", Encoding::Utf16Le, LineEnding::Lf);
        assert!(decode(Cursor::new(&utf16), Some(Encoding::Utf8)).is_err());
    }

    #[test]
    fn detect_defaults_and_line_ending_rules() {
        assert_eq!(detect_encoding(b"plain"), Encoding::Utf8);
        assert_eq!(
            detect_encoding(&[0xEF, 0xBB, 0xBF, b'a']),
            Encoding::Utf8Bom
        );
        for (raw, text, eol) in [
            ("no newline", "no newline", LineEnding::Crlf),
            ("a\nb", "a\nb", LineEnding::Lf),
            ("a\r\nb\n", "a\nb\n", LineEnding::Crlf),
            ("a\rb\r\n", "a\nb\n", LineEnding::Lf),
            ("a\r\nb\rc\n", "a\nb\nc\n", LineEnding::Crlf),
            ("a\r", "a\n", LineEnding::Lf),
            ("\r\r\n", "\n\n", LineEnding::Lf),
            ("", "", LineEnding::Crlf),
        ] {
            let decoded = decode(Cursor::new(raw.as_bytes()), None).expect("decode");
            assert_eq!(decoded.text, text, "text of {raw:?}");
            assert_eq!(decoded.eol, eol, "line ending of {raw:?}");
        }
        assert_eq!(
            encoded("a\nb\n", Encoding::Utf8, LineEnding::Crlf),
            b"a\r\nb\r\n"
        );
    }

    /// Every multi-byte character, surrogate pair and CRLF gets split by
    /// some chunk size here; the result must not depend on where.
    #[test]
    fn chunk_edges_never_change_the_result() {
        // Encoding with LF passes the raw CRs through untouched.
        let unicode = ("a\r\n漢é🙂\r\n\r\nz🙂\rq\n", "a\n漢é🙂\n\nz🙂\nq\n");
        let latin = ("a\r\n€é™\r\n\r\nz…\rq\n", "a\n€é™\n\nz…\nq\n");
        for encoding in Encoding::all() {
            let (raw, expected) = match encoding {
                Encoding::Windows1252 => latin,
                _ => unicode,
            };
            let bytes = encoded(raw, encoding, LineEnding::Lf);
            for chunk in 4..=bytes.len() + 1 {
                let decoded = decode_chunked(Cursor::new(&bytes), None, chunk).expect("decode");
                assert_eq!(decoded.text, expected, "{encoding:?} chunk {chunk}");
                assert_eq!(decoded.encoding, encoding);
                assert_eq!(decoded.eol, LineEnding::Crlf);
            }
        }
    }

    #[test]
    fn invalid_bytes_report_their_absolute_position_across_chunks() {
        let mut bytes = b"0123456789".to_vec();
        bytes.push(0xFF);
        let err =
            decode_chunked(Cursor::new(&bytes), Some(Encoding::Utf8), 4).expect_err("invalid");
        assert!(err.to_string().contains("index 10"), "message: {err}");
        // A character cut off by the end of the file is an error too.
        let err = decode_chunked(
            Cursor::new(&"ab漢".as_bytes()[..4]),
            Some(Encoding::Utf8),
            4,
        )
        .expect_err("truncated");
        assert!(err.to_string().contains("incomplete"), "message: {err}");
    }

    #[test]
    fn parallel_utf8_decode_matches_sequential_across_multibyte_and_crlf_cuts() {
        let mut raw = String::new();
        for i in 0..400 {
            raw.push_str(&format!("line-{i}: 漢é🙂 café\r\n"));
        }
        let dir =
            std::env::temp_dir().join(format!("scintilla-parallel-codec-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sample.txt");
        let bytes = encoded(&raw, Encoding::Utf8Bom, LineEnding::Lf);
        std::fs::write(&path, &bytes).expect("write sample");

        let seq = decode(Cursor::new(&bytes), None).expect("sequential decode");
        let file = File::open(&path).expect("open sample");
        for workers in [2usize, 3, 4, 6, 8] {
            let par = decode_utf8_file_parallel(
                &file,
                UTF8_BOM.len() as u64,
                bytes.len() as u64,
                Encoding::Utf8Bom,
                workers,
                64,
            )
            .expect("parallel decode");
            assert_eq!(par.text, seq.text, "mismatch at workers={workers}");
            assert_eq!(par.encoding, seq.encoding);
            assert_eq!(par.eol, seq.eol);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every byte value but CR and LF, then the pair of them: a lone CR or
    /// LF is a line break, normalised in every encoding.
    fn every_byte() -> Vec<u8> {
        let mut bytes: Vec<u8> = (0..=255).filter(|b| !matches!(b, b'\r' | b'\n')).collect();
        bytes.extend_from_slice(b"\r\n");
        bytes
    }

    #[test]
    fn windows_1252_maps_all_256_bytes_both_ways() {
        for byte in 0..=255u8 {
            assert_eq!(windows_1252_byte(windows_1252_char(byte)), Some(byte));
        }
        assert_eq!(windows_1252_char(0x80), '€');
        assert_eq!(windows_1252_char(0x9F), 'Ÿ');
        assert_eq!(windows_1252_char(0xE9), 'é');
        for unassigned in [0x81u8, 0x8D, 0x8F, 0x90, 0x9D] {
            assert_eq!(
                u32::from(windows_1252_char(unassigned)),
                u32::from(unassigned)
            );
        }
        // C1 controls whose byte means something else have none left.
        assert_eq!(windows_1252_byte('\u{80}'), None);
        assert_eq!(windows_1252_byte('漢'), None);
    }

    /// [`every_byte`] as a text file could hold it.
    fn every_byte_but_nul() -> Vec<u8> {
        every_byte().into_iter().filter(|&b| b != 0).collect()
    }

    #[test]
    fn every_byte_survives_decode_and_encode_at_any_chunk_size() {
        for (bytes, declared) in [
            (every_byte(), Some(Encoding::Windows1252)),
            (every_byte_but_nul(), None),
        ] {
            for chunk in 4..=bytes.len() + 1 {
                let decoded = decode_chunked(Cursor::new(&bytes), declared, chunk).expect("decode");
                assert_eq!(decoded.encoding, Encoding::Windows1252, "chunk {chunk}");
                assert_eq!(decoded.eol, LineEnding::Crlf);
                let mut out = Vec::new();
                encode(&mut out, &decoded.text, decoded.encoding, decoded.eol).expect("encode");
                assert_eq!(out, bytes, "chunk {chunk}");
            }
        }
    }

    #[test]
    fn a_nul_byte_stops_the_fallback_but_not_a_stated_encoding() {
        // The NUL before, after and beside the bytes that are not UTF-8.
        for (bytes, offset) in [
            (&b"\0ab\xE9"[..], 0),
            (&b"\xE9ab\0"[..], 3),
            (&b"MZ\x90\0\x03"[..], 3),
        ] {
            for chunk in 4..=bytes.len() + 1 {
                let err = decode_chunked(Cursor::new(bytes), None, chunk).expect_err("binary");
                assert_eq!(err.kind(), io::ErrorKind::InvalidData);
                let message = err.to_string();
                assert!(
                    message.contains(&format!("zero byte at offset {offset}")),
                    "message: {message}"
                );
                let stated = decode_chunked(Cursor::new(bytes), Some(Encoding::Windows1252), chunk)
                    .expect("stated");
                let mut out = Vec::new();
                encode(&mut out, &stated.text, stated.encoding, stated.eol).expect("encode");
                assert_eq!(out, bytes);
            }
        }
        // A NUL in valid UTF-8 opens as it always has.
        let utf8 = decode(Cursor::new(b"a\0b"), None).expect("UTF-8");
        assert_eq!(utf8.encoding, Encoding::Utf8);
    }

    #[test]
    fn non_utf8_without_a_bom_is_read_again_from_the_start() {
        // Valid UTF-8 first: the fallback must not keep what it already read.
        let bytes = b"\xC3\xA9\r\ncaf\xE9\r\n";
        for chunk in 4..=bytes.len() + 1 {
            let decoded = decode_chunked(Cursor::new(bytes), None, chunk).expect("fallback");
            assert_eq!(decoded.encoding, Encoding::Windows1252);
            assert_eq!(decoded.text, "Ã©\ncafé\n", "chunk {chunk}");
        }
        // A character cut off by the end of the file falls back as well.
        let cut = decode(Cursor::new(&"ab漢".as_bytes()[..4]), None).expect("fallback");
        assert_eq!(cut.encoding, Encoding::Windows1252);
        assert_eq!(cut.text.len_chars(), 4);
    }

    #[test]
    fn a_stated_utf8_is_never_reinterpreted() {
        let bytes = b"caf\xE9";
        assert!(decode(Cursor::new(bytes), Some(Encoding::Utf8)).is_err());
        // A BOM states it too.
        let marked = b"\xEF\xBB\xBFcaf\xE9";
        let err = decode(Cursor::new(marked), None).expect_err("BOM says UTF-8");
        assert!(err.to_string().contains("UTF-8"), "message: {err}");
    }

    #[test]
    fn the_measured_length_is_the_decoded_length() {
        let bytes = every_byte_but_nul();
        let decoded = decode(Cursor::new(&bytes), None).expect("decode");
        // The CR of the closing pair is measured and then dropped.
        assert_eq!(
            windows_1252_text_len(&mut Cursor::new(&bytes), 8).expect("measure"),
            decoded.text.len_bytes() as u64 + 1
        );
    }

    #[test]
    fn large_files_fall_back_from_the_parallel_decode() {
        let dir = std::env::temp_dir().join(format!("scintilla-1252-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let line = b"plain ascii line of a large log file\r\n";
        let lines = PARALLEL_THRESHOLD_BYTES as usize / line.len() + 2;
        let mut bytes = line.repeat(lines);
        // One byte that is not UTF-8, in a middle stripe and at the very end.
        for at in [bytes.len() / 2, bytes.len() - 3] {
            let path = dir.join(format!("large-{at}.txt"));
            bytes[at] = 0xE9;
            std::fs::write(&path, &bytes).expect("write");
            let open = || File::open(&path).expect("open");
            let len = bytes.len() as u64;

            let decoded = decode_file(open(), len, None).expect("fallback");
            assert_eq!(decoded.encoding, Encoding::Windows1252);
            assert_eq!(decoded.text.len_chars(), bytes.len() - lines);
            let mut out = Vec::new();
            encode(&mut out, &decoded.text, decoded.encoding, decoded.eol).expect("encode");
            assert!(out == bytes, "round trip differs");

            assert!(decode_file(open(), len, Some(Encoding::Utf8)).is_err());
            let stated = decode_file(open(), len, Some(Encoding::Windows1252)).expect("stated");
            assert_eq!(stated.text, decoded.text);

            let letter = std::mem::replace(&mut bytes[10], 0);
            std::fs::write(&path, &bytes).expect("write");
            let err = decode_file(open(), len, None).expect_err("binary");
            assert!(err.to_string().contains("offset 10"), "message: {err}");
            assert!(decode_file(open(), len, Some(Encoding::Windows1252)).is_ok());
            bytes[10] = letter;
            bytes[at] = b'x';
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
