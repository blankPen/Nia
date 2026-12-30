//! 单测共用的夹具：在临时目录里造 Chrome 的 SQLite 库和加密值。

use std::path::Path;

use aes::Aes128;
use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use sha2::{Digest, Sha256};

const IV: [u8; 16] = [0x20; 16];

/// 按 Chrome 的格式加密一条 cookie 值：`v10` + AES-128-CBC(SHA256(host) || value)。
pub(crate) fn encrypt_chrome(key: &[u8; 16], host: &str, value: &str) -> Vec<u8> {
    let mut plain = Sha256::digest(host.as_bytes()).to_vec();
    plain.extend_from_slice(value.as_bytes());
    let enc = cbc::Encryptor::<Aes128>::new_from_slices(key, &IV).unwrap();
    let mut buf = vec![0u8; plain.len() + 16];
    buf[..plain.len()].copy_from_slice(&plain);
    let len = enc
        .encrypt_padded_mut::<Pkcs7>(&mut buf, plain.len())
        .unwrap()
        .len();
    buf.truncate(len);
    let mut blob = b"v10".to_vec();
    blob.append(&mut buf);
    blob
}

#[derive(Clone)]
pub(crate) struct SafariRow<'a> {
    pub domain: &'a str,
    pub name: &'a str,
    pub path: &'a str,
    pub value: &'a str,
    pub flags: u32,
    pub expiry: f64,
}

/// 按 Safari 的 binarycookies 格式拼出文件内容，每个 `Vec` 是一页。
pub(crate) fn safari_bytes(pages: &[Vec<SafariRow<'_>>]) -> Vec<u8> {
    let mut encoded_pages = Vec::new();
    for rows in pages {
        let mut records: Vec<Vec<u8>> = Vec::new();
        for row in rows {
            let mut record = vec![0u8; 48];
            let mut strings = Vec::new();
            let mut push = |s: &str| -> u32 {
                let off = (48 + strings.len()) as u32;
                strings.extend_from_slice(s.as_bytes());
                strings.push(0);
                off
            };
            let url_off = push(row.domain);
            let name_off = push(row.name);
            let path_off = push(row.path);
            let value_off = push(row.value);
            let size = (48 + strings.len()) as u32;
            record[0..4].copy_from_slice(&size.to_le_bytes());
            record[8..12].copy_from_slice(&row.flags.to_le_bytes());
            record[16..20].copy_from_slice(&url_off.to_le_bytes());
            record[20..24].copy_from_slice(&name_off.to_le_bytes());
            record[24..28].copy_from_slice(&path_off.to_le_bytes());
            record[28..32].copy_from_slice(&value_off.to_le_bytes());
            record[32..40].copy_from_slice(&row.expiry.to_le_bytes());
            record.extend_from_slice(&strings);
            records.push(record);
        }
        let mut page = Vec::new();
        page.extend_from_slice(&0x0000_0100u32.to_be_bytes());
        page.extend_from_slice(&(records.len() as u32).to_le_bytes());
        let mut offset = (8 + records.len() * 4) as u32;
        for record in &records {
            page.extend_from_slice(&offset.to_le_bytes());
            offset += record.len() as u32;
        }
        for record in &records {
            page.extend_from_slice(record);
        }
        encoded_pages.push(page);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"cook");
    out.extend_from_slice(&(encoded_pages.len() as u32).to_be_bytes());
    for page in &encoded_pages {
        out.extend_from_slice(&(page.len() as u32).to_be_bytes());
    }
    for page in &encoded_pages {
        out.extend_from_slice(page);
    }
    out
}

pub(crate) fn safari_file(root: &Path, rows: &[SafariRow<'_>]) {
    let path = root.join("Library/Cookies/Cookies.binarycookies");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, safari_bytes(&[rows.to_vec()])).unwrap();
}

pub(crate) fn firefox_db(
    root: &Path,
    profile: &str,
    rows: &[(&str, &str, &str, &str, i64, i64, i64, i64)],
) {
    let db = root
        .join("Library/Application Support/Firefox/Profiles")
        .join(profile)
        .join("cookies.sqlite");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE moz_cookies (
            id INTEGER PRIMARY KEY, name TEXT, value TEXT, host TEXT, path TEXT,
            expiry INTEGER, isSecure INTEGER, isHttpOnly INTEGER, sameSite INTEGER
        );",
    )
    .unwrap();
    for (name, value, host, path, expiry, secure, http_only, same_site) in rows {
        conn.execute(
            "INSERT INTO moz_cookies (name, value, host, path, expiry, isSecure, isHttpOnly, sameSite) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![name, value, host, path, expiry, secure, http_only, same_site],
        )
        .unwrap();
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn chrome_db(
    root: &Path,
    app_dir: &str,
    profile: &str,
    rows: &[(
        &str,
        &str,
        &str,
        &[u8],
        &str,
        i64,
        i64,
        i64,
        i64,
    )],
) {
    let db = root
        .join("Library/Application Support")
        .join(app_dir)
        .join(profile)
        .join("Network")
        .join("Cookies");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE cookies (
            host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT,
            expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER,
            has_expires INTEGER
        );",
    )
    .unwrap();
    for (host, name, value, encrypted, path, expires, secure, http_only, samesite) in rows {
        conn.execute(
            "INSERT INTO cookies VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                host,
                name,
                value,
                encrypted,
                path,
                expires,
                secure,
                http_only,
                samesite,
                if *expires == 0 { 0i64 } else { 1i64 }
            ],
        )
        .unwrap();
    }
}
