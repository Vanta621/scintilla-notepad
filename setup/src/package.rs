//! The shipped `scintilla-setup.exe` is this program, followed by the
//! application it installs, followed by a footer. The part before the
//! application is also the uninstaller.

use std::fmt;

const MAGIC: &[u8; 16] = b"SCINTILLA-PKG-01";
/// Payload length, payload checksum, magic.
const FOOTER_LEN: usize = 8 + 8 + MAGIC.len();

#[derive(Debug)]
pub struct Package<'a> {
    /// The program itself, without anything appended.
    pub stub: &'a [u8],
    pub payload: Option<&'a [u8]>,
}

/// The footer is there but the bytes it describes are not intact.
#[derive(Debug, PartialEq, Eq)]
pub struct Damaged;

impl fmt::Display for Damaged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this setup file is damaged; download or build it again")
    }
}

impl std::error::Error for Damaged {}

/// FNV-1a: catches a truncated or altered file, nothing adversarial.
fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn word(bytes: &[u8]) -> Result<u64, Damaged> {
    bytes
        .try_into()
        .map(u64::from_le_bytes)
        .map_err(|_| Damaged)
}

pub fn split(image: &[u8]) -> Result<Package<'_>, Damaged> {
    let unpacked = Package {
        stub: image,
        payload: None,
    };
    if !image.ends_with(MAGIC) {
        return Ok(unpacked);
    }
    let footer = image.len().checked_sub(FOOTER_LEN).ok_or(Damaged)?;
    let len = word(&image[footer..footer + 8])?;
    let sum = word(&image[footer + 8..footer + 16])?;
    let start = usize::try_from(len)
        .ok()
        .and_then(|len| footer.checked_sub(len))
        .ok_or(Damaged)?;
    let payload = &image[start..footer];
    if checksum(payload) != sum {
        return Err(Damaged);
    }
    Ok(Package {
        stub: &image[..start],
        payload: Some(payload),
    })
}

pub fn join(stub: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut image = Vec::with_capacity(stub.len() + payload.len() + FOOTER_LEN);
    image.extend_from_slice(stub);
    image.extend_from_slice(payload);
    image.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    image.extend_from_slice(&checksum(payload).to_le_bytes());
    image.extend_from_slice(MAGIC);
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_image_splits_back_into_its_parts() {
        let image = join(b"stub", b"application");
        let package = split(&image).expect("split");
        assert_eq!(package.stub, b"stub");
        assert_eq!(package.payload, Some(&b"application"[..]));
    }

    #[test]
    fn an_unpacked_stub_has_no_payload() {
        let package = split(b"just a program").expect("split");
        assert_eq!(package.stub, b"just a program");
        assert!(package.payload.is_none());
    }

    #[test]
    fn a_changed_or_shortened_payload_is_refused() {
        let mut flipped = join(b"stub", b"application");
        flipped[6] ^= 1;
        assert_eq!(split(&flipped).expect_err("altered"), Damaged);

        let whole = join(b"", b"application");
        assert_eq!(split(&whole[5..]).expect_err("shortened"), Damaged);
        assert_eq!(split(MAGIC).expect_err("footer only"), Damaged);
    }
}
