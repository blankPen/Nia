//! Chromium 系浏览器在 macOS 上的 Cookie 解密与钥匙串读取。

use aes::Aes128;
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::ReadError;

type Aes128CbcDec = cbc::Decryptor<Aes128>;
type HmacSha1 = Hmac<Sha1>;

/// Chrome 的 CBC 方案固定用 16 个空格当 IV。
const IV: [u8; 16] = [0x20; 16];
const KEYCHAIN_SALT: &[u8] = b"saltysalt";
const KEYCHAIN_ITERATIONS: u32 = 1003;

/// PBKDF2-HMAC-SHA1（RFC 8018）。本地没有 pbkdf2 crate，而这里只需要一个
/// 参数固定的版本，手写比多引一个依赖省事。
pub(crate) fn pbkdf2_sha1(password: &[u8], salt: &[u8], iterations: u32, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut block = 1u32;
    while out.len() < len {
        let mut mac = HmacSha1::new_from_slice(password).expect("HMAC 接受任意长度的密钥");
        mac.update(salt);
        mac.update(&block.to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut t = u;
        for _ in 1..iterations.max(1) {
            let mut mac = HmacSha1::new_from_slice(password).expect("HMAC 接受任意长度的密钥");
            mac.update(&u);
            u = mac.finalize().into_bytes();
            for (acc, byte) in t.iter_mut().zip(u.iter()) {
                *acc ^= byte;
            }
        }
        out.extend_from_slice(&t);
        block = block.wrapping_add(1);
    }
    out.truncate(len);
    out
}

/// 钥匙串里的 Safe Storage 密码 → AES-128 密钥。
pub(crate) fn chrome_key(password: &str) -> [u8; 16] {
    let dk = pbkdf2_sha1(password.as_bytes(), KEYCHAIN_SALT, KEYCHAIN_ITERATIONS, 16);
    let mut key = [0u8; 16];
    key.copy_from_slice(&dk);
    key
}

/// 解一条 Chromium 的 `encrypted_value`：`v10`/`v11` 前缀 + AES-128-CBC/PKCS7，
/// 明文前 32 字节可能是 SHA-256(host_key)，是的话剥掉。格式不认识或解不开返回 `None`。
pub(crate) fn chrome_decrypt(key: &[u8; 16], blob: &[u8], host: &str) -> Option<String> {
    let payload = blob
        .strip_prefix(b"v10".as_slice())
        .or_else(|| blob.strip_prefix(b"v11".as_slice()))?;
    if payload.is_empty() || payload.len() % 16 != 0 {
        return None;
    }
    let mut buf = payload.to_vec();
    let plain = Aes128CbcDec::new_from_slices(key, &IV)
        .ok()?
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    let host_hash = Sha256::digest(host.as_bytes());
    let plain = if plain.len() >= 32 && plain[..32] == host_hash[..] {
        &plain[32..]
    } else {
        plain
    };
    String::from_utf8(plain.to_vec()).ok()
}

/// 从登录钥匙串读通用密码。拿不到（用户拒绝、条目不存在）一律算 `Keychain`。
pub(crate) fn keychain_password(service: &str, account: &str) -> Result<String, ReadError> {
    let output = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-w", "-s", service, "-a", account])
        .output()
        .map_err(|_| ReadError::Keychain)?;
    if !output.status.success() {
        return Err(ReadError::Keychain);
    }
    let password = String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\n', '\r'])
        .to_string();
    if password.is_empty() {
        return Err(ReadError::Keychain);
    }
    Ok(password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::{block_padding::Pkcs7 as EncPkcs7, BlockEncryptMut};

    fn encrypt(key: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let enc = cbc::Encryptor::<Aes128>::new_from_slices(key, &IV).unwrap();
        let mut buf = vec![0u8; plain.len() + 16];
        buf[..plain.len()].copy_from_slice(plain);
        let len = enc
            .encrypt_padded_mut::<EncPkcs7>(&mut buf, plain.len())
            .unwrap()
            .len();
        buf.truncate(len);
        let mut blob = b"v10".to_vec();
        blob.append(&mut buf);
        blob
    }

    #[test]
    fn pbkdf2_matches_rfc_6070_vector() {
        // RFC 6070: P="password", S="salt", c=1, dkLen=20
        let dk = pbkdf2_sha1(b"password", b"salt", 1, 20);
        let hex: String = dk.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "0c60c80f961f0e71f3a9b524af6012062fe037a6");
        // c=2
        let dk = pbkdf2_sha1(b"password", b"salt", 2, 20);
        let hex: String = dk.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957");
    }

    #[test]
    fn decrypts_v10_with_host_hash_prefix() {
        let key = chrome_key("peanuts");
        let host = ".example.com";
        let mut plain = Sha256::digest(host.as_bytes()).to_vec();
        plain.extend_from_slice(b"session-token-123");
        let blob = encrypt(&key, &plain);
        assert_eq!(
            chrome_decrypt(&key, &blob, host).as_deref(),
            Some("session-token-123")
        );
    }

    #[test]
    fn decrypts_v11_without_host_hash() {
        let key = chrome_key("peanuts");
        let mut blob = encrypt(&key, b"plain-value");
        blob[2] = b'1';
        assert_eq!(chrome_decrypt(&key, &blob, "example.com").as_deref(), Some("plain-value"));
    }

    #[test]
    fn rejects_wrong_key_and_unknown_format() {
        let key = chrome_key("peanuts");
        let other = chrome_key("something-else");
        let blob = encrypt(&key, b"secret");
        assert_eq!(chrome_decrypt(&other, &blob, "example.com"), None);
        assert_eq!(chrome_decrypt(&key, b"v20-app-bound", "example.com"), None);
        assert_eq!(chrome_decrypt(&key, b"v10", "example.com"), None);
        assert_eq!(chrome_decrypt(&key, b"v10short", "example.com"), None);
    }
}
