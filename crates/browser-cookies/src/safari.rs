//! Safari 的 `Cookies.binarycookies`。
//!
//! Safari 把 Cookie 存成二进制文件，内容本身不加密，但所在目录受 macOS
//! 的完全磁盘访问（TCC）保护，没授权时读会拿到 EPERM。
//!
//! 文件格式：magic `cook`、大端页数、每页大端长度，然后是各页。每页开头是
//! 大端 `0x00000100`、小端 cookie 数、小端偏移表；每条记录（偏移相对页首）
//! 前 48 字节是定长头（小端），字符串偏移相对记录起点，NUL 结尾。

use std::path::{Path, PathBuf};

use crate::{classify, Collected, Cookie, Counts, ImportError, ReadError, SameSite};

/// 2001-01-01 的 Unix 秒。
const MAC_EPOCH: i64 = 978_307_200;

fn candidate_paths(root: &Path) -> [PathBuf; 2] {
    [
        root.join("Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies"),
        root.join("Library/Cookies/Cookies.binarycookies"),
    ]
}

fn read_stores(root: &Path) -> Result<Vec<Vec<u8>>, ReadError> {
    let mut out = Vec::new();
    let mut permission = false;
    let mut other: Option<ReadError> = None;
    for path in candidate_paths(root) {
        match std::fs::read(&path) {
            Ok(bytes) => out.push(bytes),
            Err(e) => match classify(&e) {
                ReadError::NotFound => {}
                ReadError::Permission => permission = true,
                err => {
                    if other.is_none() {
                        other = Some(err);
                    }
                }
            },
        }
    }
    if !out.is_empty() {
        return Ok(out);
    }
    if permission {
        return Err(ReadError::Permission);
    }
    Err(other.unwrap_or(ReadError::NotFound))
}

struct Raw {
    domain: String,
    name: String,
    path: String,
    value: String,
    secure: bool,
    http_only: bool,
    expires: Option<i64>,
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(slice.try_into().ok()?))
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

fn le_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let slice = bytes.get(at..at.checked_add(8)?)?;
    Some(u64::from_le_bytes(slice.try_into().ok()?))
}

fn cstr(record: &[u8], offset: usize) -> String {
    let Some(rest) = record.get(offset..) else {
        return String::new();
    };
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    String::from_utf8_lossy(&rest[..end]).to_string()
}

fn clean_domain(raw: &str) -> String {
    let s = raw.trim();
    if let Some(pos) = s.find("://") {
        let rest = &s[pos + 3..];
        return rest.split(['/', ':']).next().unwrap_or("").to_string();
    }
    s.split('/').next().unwrap_or("").to_string()
}

fn parse(bytes: &[u8]) -> Result<Vec<Raw>, ReadError> {
    let bad = || ReadError::Failed("Safari cookie 文件格式不正确".to_string());
    if bytes.len() < 8 || &bytes[..4] != b"cook" {
        return Err(bad());
    }
    let pages = be_u32(bytes, 4).ok_or_else(bad)? as usize;
    if pages == 0 || pages > 10_000 {
        return Err(bad());
    }
    let mut cursor = 8usize;
    let mut sizes = Vec::with_capacity(pages);
    for _ in 0..pages {
        let size = be_u32(bytes, cursor).ok_or_else(bad)? as usize;
        cursor += 4;
        sizes.push(size);
    }
    let mut out = Vec::new();
    for size in sizes {
        let end = cursor.checked_add(size).ok_or_else(bad)?;
        if end > bytes.len() {
            return Err(bad());
        }
        parse_page(&bytes[cursor..end], &mut out)?;
        cursor = end;
    }
    Ok(out)
}

fn parse_page(page: &[u8], out: &mut Vec<Raw>) -> Result<(), ReadError> {
    let bad = || ReadError::Failed("Safari cookie 页格式不正确".to_string());
    if page.len() < 8 {
        return Err(bad());
    }
    let count = le_u32(page, 4).ok_or_else(bad)? as usize;
    if count > 100_000 || 8 + count * 4 > page.len() {
        return Err(bad());
    }
    for i in 0..count {
        let offset = le_u32(page, 8 + i * 4).ok_or_else(bad)? as usize;
        let Some(rest) = page.get(offset..) else {
            continue;
        };
        if rest.len() < 48 {
            continue;
        }
        let size = le_u32(rest, 0).unwrap_or(0) as usize;
        let record = if size >= 48 && size <= rest.len() {
            &rest[..size]
        } else {
            rest
        };
        let flags = le_u32(record, 8).unwrap_or(0);
        let url_off = le_u32(record, 16).unwrap_or(0) as usize;
        let name_off = le_u32(record, 20).unwrap_or(0) as usize;
        let path_off = le_u32(record, 24).unwrap_or(0) as usize;
        let value_off = le_u32(record, 28).unwrap_or(0) as usize;
        let expiry = f64::from_bits(le_u64(record, 32).unwrap_or(0));
        let domain = clean_domain(&cstr(record, url_off));
        let name = cstr(record, name_off);
        if name.is_empty() || domain.is_empty() {
            continue;
        }
        let path = cstr(record, path_off);
        let expires = if expiry.is_finite() && expiry > 0.0 {
            Some(MAC_EPOCH + expiry as i64)
        } else {
            None
        };
        out.push(Raw {
            domain,
            name,
            path: if path.is_empty() {
                "/".to_string()
            } else {
                path
            },
            value: cstr(record, value_off),
            secure: flags & 0x1 != 0,
            http_only: flags & 0x4 != 0,
            expires,
        });
    }
    Ok(())
}

pub(crate) fn scan(root: &Path, now: i64) -> Result<Counts, ReadError> {
    let stores = read_stores(root)?;
    let mut cookies = 0usize;
    for bytes in &stores {
        let raws = parse(bytes)?;
        cookies += raws
            .iter()
            .filter(|r| r.expires.is_none_or(|e| e > now))
            .count();
    }
    Ok(Counts {
        profiles: stores.len(),
        cookies,
    })
}

pub(crate) fn import(root: &Path, now: i64) -> Result<Collected, ImportError> {
    let stores = read_stores(root)?;
    let mut out = Collected {
        profiles: stores.len(),
        ..Default::default()
    };
    for bytes in stores {
        for raw in parse(&bytes)? {
            if let Some(exp) = raw.expires {
                if exp <= now {
                    out.expired += 1;
                    continue;
                }
            }
            out.cookies.push(Cookie {
                name: raw.name,
                value: raw.value,
                domain: raw.domain,
                path: raw.path,
                secure: raw.secure,
                http_only: raw.http_only,
                expires: raw.expires,
                same_site: SameSite::Unset,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::safari_file;

    fn row<'a>(domain: &'a str, name: &'a str, path: &'a str, value: &'a str, flags: u32, expiry: f64) -> crate::test_support::SafariRow<'a> {
        crate::test_support::SafariRow {
            domain,
            name,
            path,
            value,
            flags,
            expiry,
        }
    }

    #[test]
    fn parses_binarycookies_and_imports() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let now = 1_800_000_000i64;
        let future = (now + 86_400 - MAC_EPOCH) as f64;
        let past = (now - 86_400 - MAC_EPOCH) as f64;
        safari_file(
            root,
            &[
                row(".example.com", "sid", "/", "abc", 0x1 | 0x4, future),
                row("example.org", "session", "/", "xyz", 0, 0.0),
                row("example.net", "old", "/", "gone", 0, past),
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
        assert_eq!(sid.value, "abc");
        assert!(sid.secure);
        assert!(sid.http_only);
        assert_eq!(sid.expires, Some(now + 86_400));
        let session = out.cookies.iter().find(|c| c.name == "session").unwrap();
        assert_eq!(session.expires, None);
        assert!(!session.secure);
        assert_eq!(session.same_site, SameSite::Unset);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(b"not a cookie file").is_err());
        assert!(parse(b"cook\x00\x00\x00\x01\x00\x00\x01\x00").is_err());
    }

    #[test]
    fn multiple_pages_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bytes = crate::test_support::safari_bytes(&[
            vec![row("a.example", "one", "/", "1", 0, 0.0)],
            vec![row("b.example", "two", "/", "2", 0, 0.0)],
        ]);
        let path = root.join("Library/Cookies/Cookies.binarycookies");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let out = import(root, 1_800_000_000).unwrap();
        assert_eq!(out.cookies.len(), 2);
    }

    #[test]
    fn container_path_takes_precedence_but_both_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let container = root.join(
            "Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies",
        );
        std::fs::create_dir_all(container.parent().unwrap()).unwrap();
        std::fs::write(&container, crate::test_support::safari_bytes(&[vec![row("a.example", "one", "/", "1", 0, 0.0)]])).unwrap();
        safari_file(root, &[row("a.example", "one", "/", "1", 0, 0.0), row("b.example", "two", "/", "2", 0, 0.0)]);
        let out = import(root, 1_800_000_000).unwrap();
        // 两条都来自容器文件 + 旧路径的两条，去重在 lib 层做；这里只看 profile 数。
        assert_eq!(out.profiles, 2);
    }
}
