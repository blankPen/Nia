//! Scratch directories and files for tests, gone when the test's thread ends.
//!
//! A test that gives the app somewhere to write (its storage, a plugin's
//! files, a template's copy of the interface) makes a directory under the
//! system's temporary folder. Those used to stay there: a run of the
//! desktop suite left tens of megabytes behind per case, and nothing ever
//! swept them, so the temporary folder grew by gigabytes over the weeks.
//!
//! The three here hand out a path of the test's own and take it away again
//! when the test is over: `dir` for a directory the test wants made and
//! empty, `spot` for one it makes itself, `kept` for one it fills and
//! fills again.

use std::cell::RefCell;
use std::path::PathBuf;

/// The paths this thread made, removed when the thread ends.
struct Made(Vec<PathBuf>);

impl Drop for Made {
    fn drop(&mut self) {
        for path in &self.0 {
            // A directory (most of them) or a file (a sound, a picture).
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

thread_local! {
    static MADE: RefCell<Made> = const { RefCell::new(Made(Vec::new())) };
}

/// A path of the test's own, remembered to be taken away at the end.
fn keep(path: PathBuf) -> PathBuf {
    MADE.with(|made| made.borrow_mut().0.push(path.clone()));
    path
}

/// A directory of the test's own, empty, made.
///
/// The name should say what the directory is for (`zgx-split-v2`), so a
/// leftover one (from a run that was killed) is still recognizable.
pub fn dir(path: PathBuf) -> PathBuf {
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    keep(path)
}

/// A path of the test's own, emptied of what was there: the test makes
/// what it wants in it (the app's storage, a plugin's database).
pub fn spot(path: PathBuf) -> PathBuf {
    let _ = std::fs::remove_dir_all(&path);
    keep(path)
}

/// A directory of the test's own, made, keeping what was there: the test
/// writes into it, and may write into it again.
pub fn kept(path: PathBuf) -> PathBuf {
    std::fs::create_dir_all(&path).unwrap();
    keep(path)
}
