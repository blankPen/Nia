//! 读取本机浏览器里的 Cookie，交给 Nia 桌面端写进内置浏览器的 WebKit 存储。
//!
//! 支持 macOS 上的 Chrome / Safari / Firefox / Edge / Arc：Chromium 系的
//! Cookie 库（SQLite）用系统钥匙串里的 Safe Storage 密码解 AES-128-CBC
//! 密文，Safari 读 `Cookies.binarycookies`（受完全磁盘访问保护），
//! Firefox 读 `cookies.sqlite`（明文）。所有解析都在这里完成，桌面端只
//! 负责把结果写进 `WKWebsiteDataStore`。

mod chrome;
mod crypto;
mod firefox;
mod safari;
#[cfg(test)]
mod test_support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// 设置页里列出的浏览器，顺序固定。
pub const BROWSERS: [(&str, &str); 5] = [
    ("chrome", "Chrome"),
    ("safari", "Safari"),
    ("firefox", "Firefox"),
    ("edge", "Microsoft Edge"),
    ("arc", "Arc"),
];

/// Cookie 的 SameSite 属性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    Unset,
    None,
    Lax,
    Strict,
}

impl SameSite {
    /// 写进 `NSHTTPCookie` 属性字典的取值；未设置时返回 `None`。
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            SameSite::Unset => None,
            SameSite::None => Some("None"),
            SameSite::Lax => Some("Lax"),
            SameSite::Strict => Some("Strict"),
        }
    }
}

/// 一条可以直接写进 WebKit Cookie 存储的 Cookie。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// 域，可能是 `.example.com` 这种域 Cookie 形式。
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix 秒；`None` 表示会话 Cookie（关掉浏览器就失效）。
    pub expires: Option<i64>,
    pub same_site: SameSite,
}

/// 浏览器在本机上的可读状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    Permission,
    NotFound,
    Unsupported,
    Failed,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Status::Ready => "ready",
            Status::Permission => "permission",
            Status::NotFound => "not_found",
            Status::Unsupported => "unsupported",
            Status::Failed => "failed",
        }
    }
}

/// 扫描结果里的一个浏览器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub status: Status,
    /// 找到的 Cookie 库个数（多用户配置、多个 profile 各算一个）。
    pub profiles: usize,
    /// 未过期的 Cookie 条数；权限不足或没找到时为 0。
    pub cookies: usize,
}

/// `scan` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scan {
    /// 当前平台是否支持导入（目前只有 macOS）。
    pub supported: bool,
    pub browsers: Vec<BrowserInfo>,
}

/// 导入成功的汇总。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub cookies: Vec<Cookie>,
    pub profiles: usize,
    /// 已过期而跳过的条数。
    pub expired: usize,
    /// 有记录但解不开或格式不认识的条数（例如新的加密格式）。
    pub failed: usize,
}

/// 导入失败的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    Unsupported,
    NotFound,
    Permission,
    /// 拿不到或解不开浏览器在钥匙串里的加密密钥。
    Keychain,
    Failed,
}

impl ImportError {
    pub fn code(self) -> &'static str {
        match self {
            ImportError::Unsupported => "unsupported",
            ImportError::NotFound => "not_found",
            ImportError::Permission => "permission",
            ImportError::Keychain => "keychain",
            ImportError::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadError {
    NotFound,
    Permission,
    Keychain,
    Failed(String),
}

impl From<ReadError> for ImportError {
    fn from(err: ReadError) -> Self {
        match err {
            ReadError::NotFound => ImportError::NotFound,
            ReadError::Permission => ImportError::Permission,
            ReadError::Keychain => ImportError::Keychain,
            ReadError::Failed(_) => ImportError::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counts {
    pub profiles: usize,
    pub cookies: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Collected {
    pub profiles: usize,
    pub cookies: Vec<Cookie>,
    pub expired: usize,
    pub failed: usize,
}

/// 扫描本机浏览器，不访问钥匙串、不解密。
pub fn scan() -> Scan {
    if !supported() {
        return Scan::unsupported();
    }
    scan_in(&home_dir())
}

/// 导入某个浏览器的全部未过期 Cookie。
pub fn import(browser: &str) -> Result<ImportReport, ImportError> {
    if !supported() {
        return Err(ImportError::Unsupported);
    }
    import_in(&home_dir(), browser)
}

fn supported() -> bool {
    cfg!(target_os = "macos")
}

impl Scan {
    fn unsupported() -> Scan {
        Scan {
            supported: false,
            browsers: BROWSERS
                .iter()
                .map(|(id, name)| BrowserInfo {
                    id,
                    name,
                    status: Status::Unsupported,
                    profiles: 0,
                    cookies: 0,
                })
                .collect(),
        }
    }
}

pub(crate) fn scan_in(root: &Path) -> Scan {
    let now = now_unix();
    let browsers = BROWSERS
        .iter()
        .map(|(id, name)| {
            let result = match *id {
                "chrome" => chrome::scan(&chrome::CHROME, root, now),
                "edge" => chrome::scan(&chrome::EDGE, root, now),
                "arc" => chrome::scan(&chrome::ARC, root, now),
                "safari" => safari::scan(root, now),
                "firefox" => firefox::scan(root, now),
                _ => Err(ReadError::NotFound),
            };
            let (status, counts) = match result {
                Ok(counts) => (Status::Ready, counts),
                Err(ReadError::NotFound) => (Status::NotFound, Counts::default()),
                Err(ReadError::Permission) => (Status::Permission, Counts::default()),
                Err(_) => (Status::Failed, Counts::default()),
            };
            BrowserInfo {
                id,
                name,
                status,
                profiles: counts.profiles,
                cookies: counts.cookies,
            }
        })
        .collect();
    Scan { supported: true, browsers }
}

pub(crate) fn import_in(root: &Path, browser: &str) -> Result<ImportReport, ImportError> {
    if !BROWSERS.iter().any(|(id, _)| *id == browser) {
        return Err(ImportError::Unsupported);
    }
    let now = now_unix();
    let collected = match browser {
        "chrome" => chrome::import(&chrome::CHROME, root, now)?,
        "edge" => chrome::import(&chrome::EDGE, root, now)?,
        "arc" => chrome::import(&chrome::ARC, root, now)?,
        "safari" => safari::import(root, now)?,
        "firefox" => firefox::import(root, now)?,
        _ => return Err(ImportError::Unsupported),
    };
    // 多个 profile 里同一条 (域, 名, 路径) 只留一条：按发现顺序后写入的覆盖先写入的。
    let mut merged: BTreeMap<(String, String, String), Cookie> = BTreeMap::new();
    for cookie in collected.cookies {
        merged.insert(
            (
                cookie.domain.to_ascii_lowercase(),
                cookie.name.clone(),
                cookie.path.clone(),
            ),
            cookie,
        );
    }
    Ok(ImportReport {
        cookies: merged.into_values().collect(),
        profiles: collected.profiles,
        expired: collected.expired,
        failed: collected.failed,
    })
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 把 I/O 错误归到「没找到 / 权限不足 / 其它」。macOS 的 TCC 拒绝返回 EPERM，
/// Rust 同样归为 `PermissionDenied`。
pub(crate) fn classify(err: &std::io::Error) -> ReadError {
    match err.kind() {
        std::io::ErrorKind::NotFound => ReadError::NotFound,
        std::io::ErrorKind::PermissionDenied => ReadError::Permission,
        _ => ReadError::Failed(err.to_string()),
    }
}

static SCRATCH: AtomicU64 = AtomicU64::new(0);

struct ScratchDb {
    dir: PathBuf,
    path: PathBuf,
}

impl Drop for ScratchDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 把浏览器正在用的 SQLite 库（连同 `-wal` / `-shm`）复制到临时目录再读：
/// 浏览器运行时持有锁、WAL 也不一定能只读打开，复制一份最稳，也不会动到原库。
fn copy_sqlite(source: &Path) -> Result<ScratchDb, ReadError> {
    let meta = std::fs::metadata(source).map_err(|e| classify(&e))?;
    if !meta.is_file() {
        return Err(ReadError::NotFound);
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let seq = SCRATCH.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "nia-browser-cookies-{}-{}-{}",
        std::process::id(),
        seq,
        nanos
    ));
    std::fs::create_dir_all(&dir).map_err(|e| ReadError::Failed(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let name = source
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "cookies.sqlite".into());
    let dst = dir.join(name);
    if let Err(e) = std::fs::copy(source, &dst) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(classify(&e));
    }
    for suffix in ["-wal", "-shm"] {
        let mut src_os = source.as_os_str().to_os_string();
        src_os.push(suffix);
        let src_side = PathBuf::from(src_os);
        match std::fs::metadata(&src_side) {
            Ok(m) if m.is_file() => {
                let mut dst_os = dst.as_os_str().to_os_string();
                dst_os.push(suffix);
                if let Err(e) = std::fs::copy(&src_side, PathBuf::from(dst_os)) {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(classify(&e));
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(ReadError::Permission);
            }
            Err(_) => {}
        }
    }
    Ok(ScratchDb { dir, path: dst })
}

pub(crate) fn read_sqlite<T>(
    source: &Path,
    f: impl FnOnce(&rusqlite::Connection) -> Result<T, rusqlite::Error>,
) -> Result<T, ReadError> {
    let scratch = copy_sqlite(source)?;
    let conn = rusqlite::Connection::open_with_flags(
        &scratch.path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| ReadError::Failed(e.to_string()))?;
    f(&conn).map_err(|e| ReadError::Failed(e.to_string()))
}

/// 查表的列名，用来兼容旧版本浏览器缺列（比如 Chrome 没有 `samesite`）。
pub(crate) fn table_columns(
    conn: &rusqlite::Connection,
    table: &str,
) -> Result<Vec<String>, rusqlite::Error> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_lists_every_browser_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let scan = scan_in(dir.path());
        assert!(scan.supported);
        let ids: Vec<&str> = scan.browsers.iter().map(|b| b.id).collect();
        assert_eq!(ids, ["chrome", "safari", "firefox", "edge", "arc"]);
        assert!(scan.browsers.iter().all(|b| b.status == Status::NotFound));
    }

    #[test]
    fn import_rejects_unknown_browser() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(import_in(dir.path(), "netscape"), Err(ImportError::Unsupported));
    }

    #[test]
    fn import_reports_missing_browser() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(import_in(dir.path(), "chrome"), Err(ImportError::NotFound));
        assert_eq!(import_in(dir.path(), "safari"), Err(ImportError::NotFound));
        assert_eq!(import_in(dir.path(), "firefox"), Err(ImportError::NotFound));
    }

    #[test]
    fn unsupported_platform_lists_every_browser_as_unsupported() {
        let scan = Scan::unsupported();
        assert!(!scan.supported);
        assert!(scan.browsers.iter().all(|b| b.status == Status::Unsupported));
    }

    #[test]
    fn later_profile_wins_for_same_cookie_and_result_is_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::test_support::chrome_db(
            root,
            "Google/Chrome",
            "Default",
            &[
                ("b.example.com", "sid", "old", b"", "/", 0, 1, 1, -1),
                ("a.example.com", "z", "1", b"", "/", 0, 1, 1, -1),
            ],
        );
        crate::test_support::chrome_db(
            root,
            "Google/Chrome",
            "Profile 1",
            &[("b.example.com", "sid", "new", b"", "/", 0, 1, 1, -1)],
        );
        let report = import_in(root, "chrome").unwrap();
        assert_eq!(report.profiles, 2);
        assert_eq!(report.cookies.len(), 2);
        assert_eq!(report.cookies[0].domain, "a.example.com");
        assert_eq!(report.cookies[1].domain, "b.example.com");
        assert_eq!(report.cookies[1].value, "new");
    }

    #[test]
    fn scan_reports_status_per_browser() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::test_support::firefox_db(
            root,
            "p1",
            &[("sid", "v", ".example.com", "/", 0, 1, 1, 1)],
        );
        let scan = scan_in(root);
        let firefox = scan.browsers.iter().find(|b| b.id == "firefox").unwrap();
        assert_eq!(firefox.status, Status::Ready);
        assert_eq!(firefox.cookies, 1);
        assert_eq!(firefox.profiles, 1);
        let chrome = scan.browsers.iter().find(|b| b.id == "chrome").unwrap();
        assert_eq!(chrome.status, Status::NotFound);
    }
}
