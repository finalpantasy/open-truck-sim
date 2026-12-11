//! The outer layer of a save file: plain text, `ScsC` (encrypted and deflated) or `BSII` (binary).

use std::io::Read;

use aes::cipher::{block_padding::NoPadding, BlockDecryptMut, KeyIvInit};

/// The save-file key as published by SII_Decrypt.
const KEY: [u8; 32] = [
    0x2a, 0x5f, 0xcb, 0x17, 0x91, 0xd2, 0x2f, 0xb6, 0x02, 0x45, 0xb3, 0xd8, 0x36, 0x9e, 0xd0, 0xb2,
    0xc2, 0x73, 0x71, 0x56, 0x3f, 0xbf, 0x1f, 0x3c, 0x9e, 0xdf, 0x6b, 0x11, 0x82, 0x5a, 0x5d, 0x0a,
];
/// `ScsC` magic, 32-byte HMAC, 16-byte IV, u32 inflated size, then the cipher text.
const HMAC_AT: usize = 4;
const IV_AT: usize = HMAC_AT + 32;
const SIZE_AT: usize = IV_AT + 16;
const DATA_AT: usize = SIZE_AT + 4;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unknown save encoding (first bytes {0:02x?})")]
    Unknown(Vec<u8>),
    #[error("ScsC header truncated")]
    Truncated,
    #[error("ScsC cipher text is not a whole number of AES blocks")]
    Blocks,
    #[error("inflating ScsC payload: {0}")]
    Inflate(std::io::Error),
    #[error("ScsC payload inflates to {got} bytes, header says {want}")]
    Size { got: usize, want: usize },
}

/// How a file was stored on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// `SiiNunit` text.
    Text,
    /// `BSII` binary.
    Binary,
    /// `ScsC` wrapping the inner encoding.
    Encrypted(Inner),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inner {
    Text,
    Binary,
}

/// What a file decodes to: the innermost bytes and how they were wrapped.
#[derive(Debug, Clone)]
pub struct Decoded {
    pub encoding: Encoding,
    /// Inner bytes: `SiiNunit` text or `BSII` binary.
    pub bytes: Vec<u8>,
    /// For `ScsC`: the original header (magic, HMAC, IV) so a rewrite can keep it.
    pub scsc_header: Option<[u8; DATA_AT]>,
}

fn inner_of(b: &[u8]) -> Option<Inner> {
    if b.starts_with(b"SiiNunit") || b.starts_with(&[0xef, 0xbb, 0xbf, b'S', b'i', b'i']) {
        Some(Inner::Text)
    } else if b.starts_with(b"BSII") {
        Some(Inner::Binary)
    } else {
        None
    }
}

/// Peels the container: returns text or binary inner bytes.
/// save-format-complete L3: ScsC decode and inflate (no HMAC check: we only read ScsC, never write a checked one).
pub fn decode(bytes: &[u8]) -> Result<Decoded, Error> {
    if let Some(inner) = inner_of(bytes) {
        let encoding = match inner {
            Inner::Text => Encoding::Text,
            Inner::Binary => Encoding::Binary,
        };
        return Ok(Decoded { encoding, bytes: bytes.to_vec(), scsc_header: None });
    }
    if !bytes.starts_with(b"ScsC") {
        return Err(Error::Unknown(bytes.iter().take(8).copied().collect()));
    }
    if bytes.len() < DATA_AT {
        return Err(Error::Truncated);
    }
    let iv: [u8; 16] = bytes[IV_AT..SIZE_AT].try_into().unwrap();
    let want = u32::from_le_bytes(bytes[SIZE_AT..DATA_AT].try_into().unwrap()) as usize;
    let mut data = bytes[DATA_AT..].to_vec();
    let plain = cbc::Decryptor::<aes::Aes256>::new(&KEY.into(), &iv.into())
        .decrypt_padded_mut::<NoPadding>(&mut data)
        .map_err(|_| Error::Blocks)?;
    // `want` comes from the file: reserve no more than a deflate stream of this size can give
    // (1032:1 is zlib's best ratio) and stop one byte past it, so a bad header or a bomb
    // cannot ask for gigabytes.
    let mut out = Vec::with_capacity(want.min(plain.len().saturating_mul(1032)));
    flate2::read::ZlibDecoder::new(plain)
        .take(want as u64 + 1)
        .read_to_end(&mut out)
        .map_err(Error::Inflate)?;
    if out.len() != want {
        return Err(Error::Size { got: out.len(), want });
    }
    let inner = inner_of(&out).ok_or_else(|| Error::Unknown(out.iter().take(8).copied().collect()))?;
    Ok(Decoded {
        encoding: Encoding::Encrypted(inner),
        bytes: out,
        scsc_header: Some(bytes[..DATA_AT].try_into().unwrap()),
    })
}

/// Wraps inner bytes in `ScsC`. `header` supplies magic, HMAC and IV (from [`Decoded`]); the
/// HMAC is copied, not recomputed, because its key is not public. Pads the deflate stream
/// to whole AES blocks with PKCS#7 (matches game-written files).
pub fn encode_scsc(inner: &[u8], header: &[u8; DATA_AT], level: u32) -> Vec<u8> {
    use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut};
    use std::io::Write;
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(level));
    z.write_all(inner).unwrap();
    let packed = z.finish().unwrap();
    let iv: [u8; 16] = header[IV_AT..SIZE_AT].try_into().unwrap();
    let mut buf = packed.clone();
    let n = packed.len();
    buf.resize(n + 16 - n % 16, 0);
    let ct = cbc::Encryptor::<aes::Aes256>::new(&KEY.into(), &iv.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, n)
        .unwrap()
        .to_vec();
    let mut out = Vec::with_capacity(DATA_AT + ct.len());
    out.extend_from_slice(&header[..SIZE_AT]);
    out.extend_from_slice(&(inner.len() as u32).to_le_bytes());
    out.extend_from_slice(&ct);
    out
}
