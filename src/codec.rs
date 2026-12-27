//! Streaming text codec between file bytes and the in-memory rope.
//!
//! Files are decoded and encoded in fixed-size chunks, so opening or
//! saving a document never holds a second full copy of it in memory.
//! In-memory text always uses `\n`; the original line ending is reported
//! on decode and written back on encode.

use std::io::{self, Read, Write};

use ropey::{Rope, RopeBuilder};

use crate::file_io::{Encoding, LineEnding};

const CHUNK_BYTES: usize = 1024 * 1024;

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
const UTF16_LE_BOM: &[u8] = &[0xFF, 0xFE];
const UTF16_BE_BOM: &[u8] = &[0xFE, 0xFF];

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
        Encoding::Utf8 => &[],
        Encoding::Utf8Bom => UTF8_BOM,
        Encoding::Utf16Le => UTF16_LE_BOM,
        Encoding::Utf16Be => UTF16_BE_BOM,
    }
}

/// Decode a whole stream. `declared` skips BOM detection. The encoding
/// is never second-guessed: invalid bytes are an error naming it, not a
/// silent re-decode as something else (D7).
pub fn decode(reader: impl Read, declared: Option<Encoding>) -> io::Result<Decoded> {
    decode_chunked(reader, declared, CHUNK_BYTES)
}

/// `chunk_bytes` must be at least 4, the longest encoded character.
fn decode_chunked(
    mut reader: impl Read,
    declared: Option<Encoding>,
    chunk_bytes: usize,
) -> io::Result<Decoded> {
    let mut buf = vec![0u8; chunk_bytes];
    let mut filled = read_full(&mut reader, &mut buf)?;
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
            Encoding::Utf8 | Encoding::Utf8Bom => push_utf8(body, at_eof, consumed, &mut sink)?,
            Encoding::Utf16Le | Encoding::Utf16Be => {
                push_utf16(body, at_eof, consumed, encoding, &mut scratch, &mut sink)?
            }
        };
        consumed += used;
        if at_eof {
            break;
        }
        // A character split by the chunk edge moves to the front.
        let carry = filled - (start + used);
        buf.copy_within(start + used..filled, 0);
        filled = carry + read_full(&mut reader, &mut buf[carry..])?;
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

fn push_utf8(body: &[u8], at_eof: bool, consumed: usize, sink: &mut LfSink) -> io::Result<usize> {
    let invalid = |index: usize, len: Option<usize>| {
        let at = consumed + index;
        let detail = match len {
            Some(len) => format!("invalid sequence of {len} bytes from index {at}"),
            None => format!("incomplete byte sequence from index {at}"),
        };
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid UTF-8 text: {detail}"),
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

    fn finish(mut self) -> (Rope, LineEnding) {
        if self.pending_cr {
            self.eol.get_or_insert(LineEnding::Lf);
            self.builder.append("\n");
        }
        (self.builder.finish(), self.eol.unwrap_or(LineEnding::Crlf))
    }
}

/// Write `\n`-normalised text in `encoding` with `eol` line endings.
/// Returns the number of bytes written.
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
                encode_piece(&mut scratch, eol.to_str(), encoding);
            }
            encode_piece(&mut scratch, piece, encoding);
        }
        out.write_all(&scratch)?;
        written += scratch.len() as u64;
    }
    Ok(written)
}

fn encode_piece(out: &mut Vec<u8>, piece: &str, encoding: Encoding) {
    match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => out.extend_from_slice(piece.as_bytes()),
        Encoding::Utf16Le => out.extend(piece.encode_utf16().flat_map(u16::to_le_bytes)),
        Encoding::Utf16Be => out.extend(piece.encode_utf16().flat_map(u16::to_be_bytes)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(text: &str, encoding: Encoding, eol: LineEnding) -> Vec<u8> {
        let mut out = Vec::new();
        let written = encode(&mut out, &Rope::from_str(text), encoding, eol).expect("encode");
        assert_eq!(written, out.len() as u64);
        out
    }

    #[test]
    fn decode_errors_name_the_declared_encoding() {
        let err = decode(&[b'a', 0xFF][..], Some(Encoding::Utf8)).expect_err("invalid UTF-8");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("UTF-8"), "message: {err}");
        assert!(err.to_string().contains("index 1"), "message: {err}");

        let err =
            decode(&[0x00, 0xD8][..], Some(Encoding::Utf16Le)).expect_err("unpaired surrogate");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let msg = err.to_string();
        assert!(msg.contains("UTF-16 LE"), "message: {msg}");
        assert!(msg.contains("surrogate"), "message: {msg}");

        let err = decode(&[0x00][..], Some(Encoding::Utf16Be)).expect_err("odd length");
        let msg = err.to_string();
        assert!(msg.contains("UTF-16 BE"), "message: {msg}");
        assert!(msg.contains("odd byte length"), "message: {msg}");

        // The closed policy holds: UTF-16 bytes are not re-decoded as UTF-8.
        let utf16 = encoded("hi", Encoding::Utf16Le, LineEnding::Lf);
        assert!(decode(&utf16[..], Some(Encoding::Utf8)).is_err());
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
            let decoded = decode(raw.as_bytes(), None).expect("decode");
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
        let raw = "a\r\n漢é🙂\r\n\r\nz🙂\rq\n";
        let expected = "a\n漢é🙂\n\nz🙂\nq\n";
        for encoding in Encoding::all() {
            let bytes = encoded(raw, encoding, LineEnding::Lf);
            for chunk in 4..=bytes.len() + 1 {
                let decoded = decode_chunked(&bytes[..], None, chunk).expect("decode");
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
        let err = decode_chunked(&bytes[..], None, 4).expect_err("invalid");
        assert!(err.to_string().contains("index 10"), "message: {err}");
        // A character cut off by the end of the file is an error too.
        let err = decode_chunked(&"ab漢".as_bytes()[..4], None, 4).expect_err("truncated");
        assert!(err.to_string().contains("incomplete"), "message: {err}");
    }
}
