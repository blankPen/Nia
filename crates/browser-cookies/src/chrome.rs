//! Chromium 系（Chrome / Edge / Arc）在 macOS 上的 Cookie 库。
//!
//! 每个 profile 的库在 `<App Dir>/<Profile>/Network/Cookies`（旧版在
//! `<Profile>/Cookies`），表 `cookies`。`value` 为空时明文在 `encrypted_value`
//! 里，用钥匙串里的 Safe Storage 密码（PBKDF2-HMAC-SHA1）解 AES-128-CBC。

use std::path::{Path, PathBuf};

use crate::crypto::{self, keychain_password};
use crate::{
    classify, read_sqlite, table_columns, Collected, Cookie, Counts, ImportError, ReadError,
    SameSite,
};

pub(crate) struct Config {
    /// 相对 `~/Library/Application Support` 的数据目录。
    pub app_dir: &'static str,
    pub keychain_service: &'static str,
    pub keychain_account: &'static str,
}

pub(crate) const CHROME: Config = Config {
    app_dir: "Google/Chrome",
    keychain_service: "Chrome Safe Storage",
    keychain_account: "Chrome",
};

pub(crate) const EDGE: Config = Config {
    app_dir: "Microsoft Edge",
    keychain_service: "Microsoft Edge Safe Storage",
    keychain_account: "Microsoft Edge",
};

pub(crate) const ARC: Config = Config {
    app_dir: "Arc/User Data",
    keychain_service: "Arc Safe Storage",
    keychain_account: "Arc",
};

/// Windows/Unix 纪元差：1601-01-01 到 1970-01-01 的秒数。
const EPOCH_DELTA_SECS: i64 = 11_644_473_600;

fn app_dir(root: &Path, cfg: &Config) -> PathBuf {
    root.join("Library/Application Support").join(cfg.app_dir)
}

/// 列出所有带 Cookie 库的 profile。
fn sources(root: &Path, cfg: &Config) -> Result<Vec<PathBuf>, ReadError> {
    let dir = app_dir(root, cfg);
    let entries = std::fs::read_dir(&dir).map_err(|e| classify(&e))?;
    let mut profiles: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| classify(&e))?;
        let path = entry.path();
        let is_dir = std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            profiles.push(path);
        }
    }
    profiles.sort();
    let mut out = Vec::new();
    for profile in profiles {
        for candidate in [
            profile.join("Network").join("Cookies"),
            profile.join("Cookies"),
        ] {
            match std::fs::metadata(&candidate) {
                Ok(meta) if meta.is_file() => {
                    out.push(candidate);
                    break;
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Err(ReadError::Permission);
                }
                Err(_) => {}
            }
        }
    }
    if out.is_empty() {
        return Err(ReadError::NotFound);
    }
    Ok(out)
}

fn expiry_threshold(now: i64) -> i64 {
    now.saturating_add(EPOCH_DELTA_SECS).saturating_mul(1_000_000)
}

pub(crate) fn scan(cfg: &Config, root: &Path, now: i64) -> Result<Counts, ReadError> {
    let sources = sources(root, cfg)?;
    let threshold = expiry_threshold(now);
    let mut cookies = 0usize;
    for db in &sources {
        let count: i64 = read_sqlite(db, |conn| {
            let cols = table_columns(conn, "cookies")?;
            let sql = if cols.iter().any(|c| c == "has_expires") {
                "SELECT COUNT(*) FROM cookies WHERE has_expires = 0 OR expires_utc = 0 OR expires_utc > ?1"
            } else {
                "SELECT COUNT(*) FROM cookies WHERE expires_utc = 0 OR expires_utc > ?1"
            };
            conn.query_row(sql, [threshold], |row| row.get(0))
        })?;
        cookies += count.max(0) as usize;
    }
    Ok(Counts {
        profiles: sources.len(),
        cookies,
    })
}

struct Row {
    host: String,
    name: String,
    value: String,
    encrypted: Vec<u8>,
    path: String,
    expires_utc: i64,
    has_expires: Option<i64>,
    secure: bool,
    http_only: bool,
    samesite: i64,
}

fn read_rows(db: &Path) -> Result<Vec<Row>, ReadError> {
    read_sqlite(db, |conn| {
        let cols = table_columns(conn, "cookies")?;
        let samesite = if cols.iter().any(|c| c == "samesite") {
            "samesite"
        } else {
            "-1"
        };
        let has_expires = cols.iter().any(|c| c == "has_expires");
        let sql = format!(
            "SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, is_httponly, {samesite}{} FROM cookies ORDER BY host_key, name, path",
            if has_expires { ", has_expires" } else { "" }
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            Ok(Row {
                host: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                value: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                encrypted: row.get::<_, Option<Vec<u8>>>(3)?.unwrap_or_default(),
                path: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                expires_utc: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                secure: row.get::<_, Option<i64>>(6)?.unwrap_or(0) != 0,
                http_only: row.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
                samesite: row.get::<_, Option<i64>>(8)?.unwrap_or(-1),
                has_expires: if has_expires {
                    row.get::<_, Option<i64>>(9)?
                } else {
                    None
                },
            })
        })?;
        rows.collect()
    })
}

fn same_site(value: i64) -> SameSite {
    match value {
        0 => SameSite::None,
        1 => SameSite::Lax,
        2 => SameSite::Strict,
        _ => SameSite::Unset,
    }
}

pub(crate) fn import(cfg: &Config, root: &Path, now: i64) -> Result<Collected, ImportError> {
    import_with(cfg, root, now, keychain_password)
}

/// `keychain` 可注入，便于测试时绕开系统钥匙串。
pub(crate) fn import_with<F>(
    cfg: &Config,
    root: &Path,
    now: i64,
    keychain: F,
) -> Result<Collected, ImportError>
where
    F: Fn(&str, &str) -> Result<String, ReadError>,
{
    let sources = sources(root, cfg)?;
    let mut out = Collected {
        profiles: sources.len(),
        ..Default::default()
    };
    let mut key: Option<[u8; 16]> = None;
    for db in &sources {
        let rows = read_rows(db)?;
        for row in rows {
            if row.name.is_empty() || row.host.is_empty() {
                continue;
            }
            let expires = if row.has_expires == Some(0) || row.expires_utc == 0 {
                None
            } else {
                Some(row.expires_utc / 1_000_000 - EPOCH_DELTA_SECS)
            };
            if let Some(exp) = expires {
                if exp <= now {
                    out.expired += 1;
                    continue;
                }
            }
            let value = if row.encrypted.is_empty() {
                row.value
            } else {
                let v10 = row.encrypted.starts_with(b"v10") || row.encrypted.starts_with(b"v11");
                if !v10 {
                    // 不认识的加密格式（比如 Windows 的 app-bound v20），计入失败但继续。
                    out.failed += 1;
                    continue;
                }
                if key.is_none() {
                    let password = keychain(cfg.keychain_service, cfg.keychain_account)?;
                    key = Some(crypto::chrome_key(&password));
                }
                match crypto::chrome_decrypt(key.as_ref().expect("刚取到密钥"), &row.encrypted, &row.host)
                {
                    Some(value) => value,
                    None => {
                        out.failed += 1;
                        continue;
                    }
                }
            };
            out.cookies.push(Cookie {
                name: row.name,
                value,
                domain: row.host,
                path: if row.path.is_empty() {
                    "/".to_string()
                } else {
                    row.path
                },
                secure: row.secure,
                http_only: row.http_only,
                expires,
                same_site: same_site(row.samesite),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{chrome_db, encrypt_chrome};

    #[test]
    fn scan_counts_unexpired_cookies_across_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = 1_800_000_000i64;
        let future = (now + 86_400 + EPOCH_DELTA_SECS) * 1_000_000;
        let past = (now - 86_400 + EPOCH_DELTA_SECS) * 1_000_000;
        chrome_db(
            root,
            "Google/Chrome",
            "Default",
            &[
                ("example.com", "a", "1", b"", "/", 0, 1, 1, -1),
                ("example.com", "b", "2", b"", "/", future, 1, 0, 1),
                ("example.com", "c", "3", b"", "/", past, 0, 0, -1),
            ],
        );
        chrome_db(
            root,
            "Google/Chrome",
            "Profile 1",
            &[("example.org", "d", "4", b"", "/", 0, 0, 1, 0)],
        );
        let counts = scan(&CHROME, root, now).unwrap();
        assert_eq!(counts.profiles, 2);
        assert_eq!(counts.cookies, 3);
    }

    #[test]
    fn import_decrypts_encrypted_cookies_and_skips_expired() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = 1_800_000_000i64;
        let password = "test-safe-storage";
        let key = crypto::chrome_key(password);
        let future = (now + 86_400 + EPOCH_DELTA_SECS) * 1_000_000;
        let past = (now - 86_400 + EPOCH_DELTA_SECS) * 1_000_000;
        let encrypted = encrypt_chrome(&key, ".example.com", "sid-encrypted");
        chrome_db(
            root,
            "Google/Chrome",
            "Default",
            &[
                ("example.com", "plain", "p", b"", "/", future, 1, 0, 1),
                (".example.com", "sid", "", &encrypted, "/", 0, 1, 1, 2),
                ("example.com", "old", "x", b"", "/", past, 0, 0, -1),
            ],
        );
        let out = import_with(&CHROME, root, now, |service, account| {
            assert_eq!(service, "Chrome Safe Storage");
            assert_eq!(account, "Chrome");
            Ok(password.to_string())
        })
        .unwrap();
        assert_eq!(out.profiles, 1);
        assert_eq!(out.expired, 1);
        assert_eq!(out.failed, 0);
        assert_eq!(out.cookies.len(), 2);
        let sid = out.cookies.iter().find(|c| c.name == "sid").unwrap();
        assert_eq!(sid.value, "sid-encrypted");
        assert_eq!(sid.domain, ".example.com");
        assert!(sid.secure);
        assert!(sid.http_only);
        assert_eq!(sid.expires, None);
        assert_eq!(sid.same_site, SameSite::Strict);
        let plain = out.cookies.iter().find(|c| c.name == "plain").unwrap();
        assert_eq!(plain.value, "p");
        assert_eq!(plain.expires, Some(now + 86_400));
        assert_eq!(plain.same_site, SameSite::Lax);
    }

    #[test]
    fn keychain_failure_surfaces_as_keychain_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = crypto::chrome_key("pw");
        let encrypted = encrypt_chrome(&key, "example.com", "v");
        chrome_db(
            root,
            "Google/Chrome",
            "Default",
            &[("example.com", "sid", "", &encrypted, "/", 0, 1, 1, -1)],
        );
        let err = import_with(&CHROME, root, 1_800_000_000, |_, _| Err(ReadError::Keychain))
            .unwrap_err();
        assert_eq!(err, ImportError::Keychain);
        assert_eq!(err.code(), "keychain");
    }

    #[test]
    fn plaintext_only_import_never_touches_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        chrome_db(
            root,
            "Google/Chrome",
            "Default",
            &[("example.com", "a", "1", b"", "/", 0, 1, 1, -1)],
        );
        let out = import_with(&CHROME, root, 1_800_000_000, |_, _| panic!("不该查钥匙串")).unwrap();
        assert_eq!(out.cookies.len(), 1);
    }

    #[test]
    fn unknown_encryption_counts_as_failed_without_aborting() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        chrome_db(
            root,
            "Google/Chrome",
            "Default",
            &[
                ("example.com", "a", "1", b"", "/", 0, 1, 1, -1),
                ("example.com", "b", "", b"v20appbound", "/", 0, 1, 1, -1),
            ],
        );
        let out = import_with(&CHROME, root, 1_800_000_000, |_, _| panic!("不该查钥匙串")).unwrap();
        assert_eq!(out.cookies.len(), 1);
        assert_eq!(out.failed, 1);
    }

    #[test]
    fn tolerates_schema_without_samesite_or_has_expires() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = app_dir(root, &CHROME)
            .join("Default")
            .join("Network")
            .join("Cookies");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER);
             INSERT INTO cookies VALUES ('example.com', 'a', '1', X'', '/', 0, 1, 1);",
        )
        .unwrap();
        drop(conn);
        let out = import_with(&CHROME, root, 1_800_000_000, |_, _| panic!("不该查钥匙串")).unwrap();
        assert_eq!(out.cookies.len(), 1);
        assert_eq!(out.cookies[0].same_site, SameSite::Unset);
        let counts = scan(&CHROME, root, 1_800_000_000).unwrap();
        assert_eq!(counts.cookies, 1);
    }

    #[test]
    fn legacy_profile_cookies_path_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = app_dir(root, &CHROME).join("Default").join("Cookies");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE cookies (host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB, path TEXT, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER, samesite INTEGER);
             INSERT INTO cookies VALUES ('example.com', 'a', '1', X'', '/', 0, 1, 1, -1);",
        )
        .unwrap();
        drop(conn);
        let counts = scan(&CHROME, root, 1_800_000_000).unwrap();
        assert_eq!(counts.cookies, 1);
    }
}
