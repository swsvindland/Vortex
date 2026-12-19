//! "Share" (upstream `mod-report/src/binupload.ts`): the report, in
//! Markdown, encrypted and uploaded to Nexus Mods' PrivateBin. The key
//! only travels in the link's `#` part, which browsers never send.
//!
//! PrivateBin's v2 format: the text as JSON (`{"paste": …}`), raw deflate,
//! AES-256-GCM with a key derived by PBKDF2-SHA256 (100000 rounds) from a
//! random 32 byte password, with the parameters as associated data. The
//! IV is 16 bytes like upstream's, which the usual 12 byte GCM libraries
//! refuse, so GCM is done here on top of the `aes` block cipher.

use std::io::Write;

use aes::Aes256;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use rand::RngCore;
use serde_json::{Value, json};

/// Upstream `PRIVATEBIN_HOST`.
pub const HOST: &str = "privatebin.nexusmods.com";
const ITERATIONS: u32 = 100_000;
const KEY_SIZE: u32 = 256;

/// The request body, and the password for the link.
pub(crate) struct Sealed {
    pub request: Value,
    pub password: [u8; 32],
}

/// Encrypt `markdown` for PrivateBin with fresh random IV, salt and password.
pub(crate) fn seal(markdown: &str) -> Result<Sealed> {
    let mut rng = rand::rng();
    let (mut iv, mut salt, mut password) = ([0u8; 16], [0u8; 8], [0u8; 32]);
    rng.fill_bytes(&mut iv);
    rng.fill_bytes(&mut salt);
    rng.fill_bytes(&mut password);
    seal_with(markdown, &iv, &salt, &password, ITERATIONS)
}

fn adata(iv: &[u8], salt: &[u8], iterations: u32) -> Value {
    json!([[B64.encode(iv), B64.encode(salt), iterations, KEY_SIZE, 128, "aes", "gcm", "zlib"], "markdown", 1, 0])
}

fn seal_with(markdown: &str, iv: &[u8], salt: &[u8], password: &[u8; 32], iterations: u32) -> Result<Sealed> {
    // PrivateBin's pages have a footer with no visual separation from the
    // content: a horizontal line after the report.
    let paste = serde_json::to_string(&json!({ "paste": format!("{markdown}\n---\n") }))?;
    let mut deflate = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    deflate.write_all(paste.as_bytes())?;
    let compressed = deflate.finish()?;
    let key = derive_key(password, salt, iterations);
    let adata = adata(iv, salt, iterations);
    let ct = gcm_seal(&key, iv, serde_json::to_string(&adata)?.as_bytes(), &compressed)?;
    let request = json!({ "v": 2, "adata": adata, "ct": B64.encode(ct), "meta": { "expire": "1week" } });
    Ok(Sealed { request, password: *password })
}

fn derive_key(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password, salt, iterations, &mut key);
    key
}

/// Upload the report; the link to share.
pub(crate) async fn upload(markdown: &str) -> Result<String> {
    let sealed = seal(markdown)?;
    let body = serde_json::to_string(&sealed.request)?;
    let response = reqwest::Client::new()
        .post(format!("https://{HOST}/"))
        .header("X-Requested-With", "JSONHttpRequest")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .context("Failed to upload report")?
        .text()
        .await?;
    link_from_response(&response, &sealed.password)
}

fn link_from_response(response: &str, password: &[u8]) -> Result<String> {
    let Ok(parsed) = serde_json::from_str::<Value>(response) else {
        tracing::warn!(response, "upload to privatebin failed");
        bail!("report upload server temporarily unavailable");
    };
    if parsed["status"].as_i64() != Some(0) {
        tracing::warn!(response, "upload to privatebin failed");
        let message = parsed["message"].as_str().unwrap_or("unknown error");
        bail!("report upload failed: {message}");
    }
    let url = parsed["url"].as_str().ok_or_else(|| anyhow!("report upload server temporarily unavailable"))?;
    Ok(format!("https://{HOST}{url}#{}", base58(password)))
}

/// Base58 with Bitcoin's alphabet (upstream uses the `bs58` package).
pub(crate) fn base58(input: &[u8]) -> String {
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let zeros = input.iter().take_while(|&&b| b == 0).count();
    // Base 58 digits, least significant first.
    let mut digits: Vec<u8> = Vec::new();
    for &byte in &input[zeros..] {
        let mut carry = byte as u32;
        for d in digits.iter_mut() {
            carry += (*d as u32) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let mut out = String::with_capacity(zeros + digits.len());
    out.extend(std::iter::repeat_n('1', zeros));
    out.extend(digits.iter().rev().map(|&d| ALPHABET[d as usize] as char));
    out
}

// ----- AES-GCM (NIST SP 800-38D) ---------------------------------------------

/// Multiplication in GF(2^128) with GCM's bit order (blocks as big endian).
fn gf_mul(x: u128, y: u128) -> u128 {
    const R: u128 = 0xE1 << 120;
    let (mut z, mut v) = (0u128, y);
    for i in 0..128 {
        if (x >> (127 - i)) & 1 == 1 {
            z ^= v;
        }
        v = if v & 1 == 1 { (v >> 1) ^ R } else { v >> 1 };
    }
    z
}

/// GHASH over `a` and `c`, each zero padded, then their lengths in bits.
fn ghash(h: u128, a: &[u8], c: &[u8]) -> u128 {
    let mut y = 0u128;
    for data in [a, c] {
        for chunk in data.chunks(16) {
            let mut block = [0u8; 16];
            block[..chunk.len()].copy_from_slice(chunk);
            y = gf_mul(y ^ u128::from_be_bytes(block), h);
        }
    }
    let lengths = ((a.len() as u128 * 8) << 64) | (c.len() as u128 * 8);
    gf_mul(y ^ lengths, h)
}

fn encrypt_block(cipher: &Aes256, block: u128) -> u128 {
    let mut b = aes::Block::from(block.to_be_bytes());
    cipher.encrypt_block(&mut b);
    u128::from_be_bytes(b.into())
}

/// The keystream applied to `data`, counting up from `inc32(j0)`.
fn ctr(cipher: &Aes256, j0: u128, data: &mut [u8]) {
    let mut counter = j0;
    for chunk in data.chunks_mut(16) {
        // inc32: the low 32 bits count, wrapping.
        counter = (counter & !0xFFFF_FFFF) | ((counter as u32).wrapping_add(1) as u128);
        let ks = encrypt_block(cipher, counter).to_be_bytes();
        for (b, k) in chunk.iter_mut().zip(ks) {
            *b ^= k;
        }
    }
}

fn gcm_setup(key: &[u8; 32], iv: &[u8]) -> Result<(Aes256, u128, u128)> {
    if iv.is_empty() {
        bail!("empty IV");
    }
    let cipher = Aes256::new_from_slice(key).map_err(|_| anyhow!("bad key length"))?;
    let h = encrypt_block(&cipher, 0);
    let j0 = if iv.len() == 12 {
        let mut block = [0u8; 16];
        block[..12].copy_from_slice(iv);
        block[15] = 1;
        u128::from_be_bytes(block)
    } else {
        ghash(h, &[], iv)
    };
    Ok((cipher, h, j0))
}

/// AES-256-GCM: the cipher text with the 16 byte tag appended.
pub(crate) fn gcm_seal(key: &[u8; 32], iv: &[u8], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
    let (cipher, h, j0) = gcm_setup(key, iv)?;
    let mut out = plain.to_vec();
    ctr(&cipher, j0, &mut out);
    let tag = encrypt_block(&cipher, j0) ^ ghash(h, aad, &out);
    out.extend_from_slice(&tag.to_be_bytes());
    Ok(out)
}

/// The reverse of [`gcm_seal`] (for tests; PrivateBin's page decrypts).
#[cfg(test)]
pub(crate) fn gcm_open(key: &[u8; 32], iv: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
    let (cipher, h, j0) = gcm_setup(key, iv)?;
    let (ct, tag) = sealed.split_at(sealed.len().checked_sub(16).ok_or_else(|| anyhow!("too short"))?);
    let expected = encrypt_block(&cipher, j0) ^ ghash(h, aad, ct);
    if expected.to_be_bytes() != tag {
        bail!("authentication failed");
    }
    let mut out = ct.to_vec();
    ctr(&cipher, j0, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base58_matches_bitcoins() {
        assert_eq!(base58(b"hello world"), "StV1DL6CwTryKyV");
        assert_eq!(base58(b"Hello World!"), "2NEpo7TZRRrLZSi2U");
        assert_eq!(base58(&[0, 0, 1]), "112");
        assert_eq!(base58(&[]), "");
    }

    /// The same results as AWS-LC's AES-256-GCM (12 byte IVs, which it takes).
    #[test]
    fn gcm_matches_aws_lc() {
        use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
        let key = [0x42u8; 32];
        let iv = [7u8; 12];
        for len in [0usize, 1, 15, 16, 17, 100] {
            let plain: Vec<u8> = (0..len as u8).collect();
            let aad = b"[\"adata\",1]";
            let ours = gcm_seal(&key, &iv, aad, &plain).unwrap();
            let theirs = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &key).unwrap());
            let mut buf = plain.clone();
            theirs.seal_in_place_append_tag(Nonce::assume_unique_for_key(iv), Aad::from(aad), &mut buf).unwrap();
            assert_eq!(ours, buf, "length {len}");
        }
    }

    /// PBKDF2-HMAC-SHA256 as AWS-LC derives it.
    #[test]
    fn key_derivation_matches_aws_lc() {
        let mut theirs = [0u8; 32];
        aws_lc_rs::pbkdf2::derive(aws_lc_rs::pbkdf2::PBKDF2_HMAC_SHA256, std::num::NonZeroU32::new(1000).unwrap(), b"saltsalt", b"password", &mut theirs);
        assert_eq!(derive_key(b"password", b"saltsalt", 1000), theirs);
    }

    /// A 16 byte IV (upstream's) round-trips, and the request has
    /// PrivateBin's v2 shape.
    #[test]
    fn sealed_report_opens_again() {
        let (iv, salt, password) = ([3u8; 16], [5u8; 8], [9u8; 32]);
        let sealed = seal_with("# Report\n* one", &iv, &salt, &password, 1000).unwrap();
        let r = &sealed.request;
        assert_eq!(r["v"], 2);
        assert_eq!(r["meta"]["expire"], "1week");
        assert_eq!(r["adata"][1], "markdown");
        assert_eq!(r["adata"][0][0], B64.encode(iv));
        assert_eq!(r["adata"][0][2], 1000);
        let key = derive_key(&password, &salt, 1000);
        let aad = serde_json::to_string(&r["adata"]).unwrap();
        let ct = B64.decode(r["ct"].as_str().unwrap()).unwrap();
        let compressed = gcm_open(&key, &iv, aad.as_bytes(), &ct).unwrap();
        let mut json = String::new();
        std::io::Read::read_to_string(&mut flate2::read::DeflateDecoder::new(&compressed[..]), &mut json).unwrap();
        let paste: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(paste["paste"], "# Report\n* one\n---\n");
        // Tampering is noticed.
        let mut bad = ct.clone();
        bad[0] ^= 1;
        assert!(gcm_open(&key, &iv, aad.as_bytes(), &bad).is_err());
        // A fresh seal uses fresh randomness.
        assert_ne!(seal("x").unwrap().password, seal("x").unwrap().password);
    }

    #[test]
    fn links_carry_the_password_after_the_hash() {
        let link = link_from_response(r#"{"status":0,"id":"abc","url":"/?abc","deletetoken":"d"}"#, b"hello world").unwrap();
        assert_eq!(link, "https://privatebin.nexusmods.com/?abc#StV1DL6CwTryKyV");
        let err = link_from_response("<html>502</html>", b"x").unwrap_err();
        assert_eq!(err.to_string(), "report upload server temporarily unavailable");
        assert!(link_from_response(r#"{"status":1,"message":"Invalid data."}"#, b"x").unwrap_err().to_string().contains("Invalid data."));
    }
}
