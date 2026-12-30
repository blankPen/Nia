//! Firefox 的 `cookies.sqlite`。
//!
//! 每个 profile 一个库：`~/Library/Application Support/Firefox/Profiles/<id>/cookies.sqlite`，
//! 表 `moz_cookies`，值是明文（不做系统钥匙串加密），但文件同样在受 TCC
//! 保护的用户目录下，没有完全磁盘访问时可能读不到。

use std::path::{Path, PathBuf};

use crate::{
    classify, read_sqlite, table_columns, Collected, Cookie, Counts, ImportError, ReadError,
    SameSite,
};

fn profiles_dir(root: &Path) -> PathBuf {
    root.join("Library/Application Support/Firefox/Profiles")
}

fn sources(root: &Path) -> Result<Vec<PathBuf>, ReadError> {
    let entries = std::fs::read_dir(profiles_dir(root)).map_err(|e| classify(&e))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| classify(&e))?;
        let db = entry.path().join("cookies.sqlite");
        match std::fs::metadata(&db) {
            Ok(meta) if meta.is_file() => out.push(db),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(ReadError::Permission);
            }
            Err(_) => {}
        }
    }
    out.sort();
    if out.is_empty() {
        return Err(ReadError::NotFound);
    }
    Ok(out)
}

pub(crate) fn scan(root: &Path, now: i64) -> Result<Counts, ReadError> {
    let sources = sources(root)?;
    let mut cookies = 0usize;
    for db in &sources {
        let count: i64 = read_sqlite(db, |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM moz_cookies WHERE expiry = 0 OR expiry > ?1",
                [now],
                |row| row.get(0),
            )
        })?;
        cookies += count.max(0) as usize;
    }
    Ok(Counts {
        profiles: sources.len(),
        cookies,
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

struct Row {
    name: String,
    value: String,
    host: String,
    path: String,
    expiry: i64,
    secure: bool,
    http_only: bool,
    same_site: i64,
}

pub(crate) fn import(root: &Path, now: i64) -> Result<Collected, ImportError> {
    let sources = sources(root)?;
    let mut out = Collected {
        profiles: sources.len(),
        ..Default::default()
    };
    for db in &sources {
        let rows = read_sqlite(db, |conn| {
            let cols = table_columns(conn, "moz_cookies")?;
            let same = if cols.iter().any(|c| c == "sameSite") {
                "sameSite"
            } else {
                "-1"
            };
            let sql = format!(
                "SELECT name, value, host, path, expiry, isSecure, isHttpOnly, {same} FROM moz_cookies ORDER BY host, name, path"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map([], |row| -> rusqlite::Result<Row> {
                Ok(Row {
                    name: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    value: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    host: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    path: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    expiry: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    secure: row.get::<_, Option<i64>>(5)?.unwrap_or(0) != 0,
                    http_only: row.get::<_, Option<i64>>(6)?.unwrap_or(0) != 0,
                    same_site: row.get::<_, Option<i64>>(7)?.unwrap_or(-1),
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<Row>>>()
        })?;
        for row in rows {
            if row.name.is_empty() || row.host.is_empty() {
                continue;
            }
            let expires = if row.expiry == 0 { None } else { Some(row.expiry) };
            if let Some(exp) = expires {
                if exp <= now {
                    out.expired += 1;
                    continue;
                }
            }
            out.cookies.push(Cookie {
                name: row.name,
                value: row.value,
                domain: row.host,
                path: if row.path.is_empty() {
                    "/".to_string()
                } else {
                    row.path
                },
                secure: row.secure,
                http_only: row.http_only,
                expires,
                same_site: same_site(row.same_site),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::firefox_db;

    #[test]
    fn imports_plaintext_cookies_and_skips_expired() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = 1_800_000_000i64;
        firefox_db(
            root,
            "abc.default-release",
            &[
                ("sid", "v1", ".example.com", "/", 0, 1, 1, 1),
                ("pref", "v2", "example.org", "/app", now + 3600, 0, 0, 0),
                ("old", "v3", "example.net", "/", now - 10, 0, 0, 2),
            ],
        );
        let counts = scan(root, now).unwrap();
        assert_eq!(counts.profiles, 1);
        assert_eq!(counts.cookies, 2);
        let out = import(root, now).unwrap();
        assert_eq!(out.expired, 1);
        assert_eq!(out.failed, 0);
        assert_eq!(out.cookies.len(), 2);
        let sid = out.cookies.iter().find(|c| c.name == "sid").unwrap();
        assert_eq!(sid.domain, ".example.com");
        assert_eq!(sid.expires, None);
        assert!(sid.secure);
        assert!(sid.http_only);
        assert_eq!(sid.same_site, SameSite::Lax);
        let pref = out.cookies.iter().find(|c| c.name == "pref").unwrap();
        assert_eq!(pref.path, "/app");
        assert_eq!(pref.expires, Some(now + 3600));
        assert_eq!(pref.same_site, SameSite::None);
    }

    #[test]
    fn missing_profiles_dir_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(scan(dir.path(), 0).unwrap_err(), ReadError::NotFound);
        assert_eq!(import(dir.path(), 0).unwrap_err(), ImportError::NotFound);
    }
}
