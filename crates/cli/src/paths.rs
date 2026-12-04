//! Application storage paths. Provider credentials keep their own locations.

use std::ffi::OsString;
use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    resolve_data_dir(|name| std::env::var_os(name))
}

/// [`data_dir`] from `env` (`NIA_DATA_DIR`, `HOME`, and on Windows
/// `LOCALAPPDATA`/`USERPROFILE`): for an app resolving it as Nia does.
pub fn resolve_data_dir(mut env: impl FnMut(&str) -> Option<OsString>) -> PathBuf {
    if let Some(dir) = env("NIA_DATA_DIR").or_else(|| env("ZERON_DATA_DIR")) {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    {
        // Explorer does not set HOME. Do not let a shell-specific HOME select
        // a different workspace from a desktop launch, or migrate credentials
        // between Unix-style and native Windows directories implicitly.
        let local = env("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env("USERPROFILE")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData").join("Local"))
            })
            .expect("LOCALAPPDATA and USERPROFILE not set; set NIA_DATA_DIR");
        let dir = local.join("Nia");
        // One-shot rename migration: adopt the pre-rename data dir.
        adopt(&local.join("Zeron"), &dir);
        dir
    }
    #[cfg(not(windows))]
    {
        let home = PathBuf::from(env("HOME").expect("HOME not set"));
        let dir = home.join(".nia");
        // One-shot 0.2.0 migration: adopt the pre-rename data dir.
        adopt(&home.join(".comet-native"), &dir);
        // One-shot rename migration: adopt the pre-rename data dir, which the
        // 0.2.0 migration may have put there.
        adopt(&home.join(".zeron"), &dir);
        dir
    }
}

/// Move `old` to `new` when the new one is not there yet and the old one is.
/// A failure is not an error: the data stays where it is and the app reads
/// the new directory, which the user can move by hand.
fn adopt(old: &std::path::Path, new: &std::path::Path) {
    if !new.exists() && old.exists() && std::fs::rename(old, new).is_ok() {
        eprintln!("migrated data dir {} -> {}", old.display(), new.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vars: &[(&str, &str)]) -> PathBuf {
        resolve_data_dir(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        })
    }

    #[test]
    fn explicit_data_dir_needs_no_home() {
        assert_eq!(
            resolve(&[("NIA_DATA_DIR", "custom data")]),
            PathBuf::from("custom data")
        );
    }

    #[cfg(windows)]
    #[test]
    fn explorer_launch_without_home_uses_local_app_data() {
        assert_eq!(
            resolve(&[("LOCALAPPDATA", r"C:\Users\Test User\AppData\Local")]),
            PathBuf::from(r"C:\Users\Test User\AppData\Local\Nia"),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_profile_fallback_handles_unicode_and_apostrophes() {
        assert_eq!(
            resolve(&[("USERPROFILE", r"C:\Users\O'Brien 日本語")]),
            PathBuf::from(r"C:\Users\O'Brien 日本語\AppData\Local\Nia"),
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_does_not_depend_on_shell_home() {
        assert_eq!(
            resolve(&[("HOME", r"D:\msys-home"), ("LOCALAPPDATA", r"C:\Local")]),
            PathBuf::from(r"C:\Local\Nia"),
        );
    }
}
