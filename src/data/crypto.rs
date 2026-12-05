//! data.db encryption, byte-compatible with the C# EasyKeys `EncryptionHelper`:
//! PBKDF2-HMAC-SHA1 (1000 rounds) → AES-256-CBC/PKCS7 over UTF-16LE text, Base64.

use aes::Aes256;
use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use base64::{Engine, engine::general_purpose::STANDARD as B64};

const PASSWORD: &[u8] = b"SJAH$pT5FPZvGDU4rkIf@!3Mhym&EqR+jKXzw9NCe^Lg(Y*W28u#QBbxndt)%c6V";
const SALT: [u8; 13] = [0x49, 0x76, 0x61, 0x6e, 0x20, 0x4d, 0x65, 0x64, 0x76, 0x65, 0x64, 0x65, 0x76];
const ROUNDS: u32 = 1000; // Rfc2898DeriveBytes default

fn key_iv() -> ([u8; 32], [u8; 16]) {
    // .NET's GetBytes(32) then GetBytes(16) reads one continuous PBKDF2 stream.
    let mut out = [0u8; 48];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(PASSWORD, &SALT, ROUNDS, &mut out);
    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&out[..32]);
    iv.copy_from_slice(&out[32..]);
    (key, iv)
}

/// The text of a data.db: plain JSON now; encrypted as the older versions
/// (and the C# one) wrote it.
pub fn open_text(text: &str) -> Result<String, String> {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') || t.starts_with('[') { Ok(t.to_string()) } else { decrypt(text) }
}

/// Only the tests still write it: data.db and the clipboard are plain now.
#[cfg(test)]
pub fn encrypt(text: &str) -> String {
    use aes::cipher::BlockEncryptMut;
    let (key, iv) = key_iv();
    let plain: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let len = plain.len();
    let mut buf = plain;
    buf.resize(len + 16, 0);
    let ct = cbc::Encryptor::<Aes256>::new(&key.into(), &iv.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, len)
        .expect("buffer has room for padding");
    B64.encode(ct)
}

pub fn decrypt(cipher_text: &str) -> Result<String, String> {
    let (key, iv) = key_iv();
    let cleaned: String = cipher_text.trim().replace(' ', "+");
    let mut buf = B64.decode(cleaned).map_err(|e| format!("not base64: {e}"))?;
    let plain = cbc::Decryptor::<Aes256>::new(&key.into(), &iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| "wrong key or damaged file".to_string())?;
    if plain.len() % 2 != 0 {
        return Err("text is not UTF-16".into());
    }
    let units: Vec<u16> = plain.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let text = "{\"Name\": \"عربي – test\"}";
        assert_eq!(decrypt(&encrypt(text)).unwrap(), text);
    }

    #[test]
    fn wrong_input_is_an_error() {
        assert!(decrypt("not base64!!").is_err());
        assert!(decrypt(&B64.encode([0u8; 32])).is_err());
    }
}
