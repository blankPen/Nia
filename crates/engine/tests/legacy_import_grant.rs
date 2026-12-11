//! The read-only grant older builds left behind.
//!
//! A device that ran the local→synced import wrote `local-import.json` into
//! its data dir. The import itself is gone, but the grant it recorded still
//! has to be honored: transcripts imported back then embed absolute paths
//! under the local profile's uploads root, and an account-scoped profile that
//! opens them needs that root readable.

use std::path::Path;

use nia_engine::legacy_import_grant::marker_grants_read_root;

fn write_marker(data_dir: &Path, body: &str) {
    std::fs::write(data_dir.join("local-import.json"), body).expect("write marker");
}

#[test]
fn a_marker_for_this_account_grants_the_uploads_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let uploads = dir.path().join("workspace").join("uploads");
    std::fs::create_dir_all(&uploads).expect("uploads dir");
    write_marker(
        dir.path(),
        r#"{"imports":[{"orgId":"org1","userId":"user1","importedAtMs":1,"importedChats":2,"importedSpaces":0}]}"#,
    );

    assert_eq!(
        marker_grants_read_root(dir.path(), "org1", "user1"),
        Some(uploads),
        "the recorded account gets the uploads root"
    );
}

#[test]
fn grants_are_per_account_and_per_user() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("workspace").join("uploads")).expect("uploads dir");
    write_marker(
        dir.path(),
        r#"{"imports":[{"orgId":"org1","userId":"user1"}]}"#,
    );

    assert!(
        marker_grants_read_root(dir.path(), "org1", "other-user").is_none(),
        "another user of the same org gets nothing"
    );
    assert!(
        marker_grants_read_root(dir.path(), "other-org", "user1").is_none(),
        "another org gets nothing"
    );
}

#[test]
fn no_marker_grants_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("workspace").join("uploads")).expect("uploads dir");

    assert!(
        marker_grants_read_root(dir.path(), "org1", "user1").is_none(),
        "a machine that never imported gets no grant"
    );

    write_marker(dir.path(), "{ not json");
    assert!(
        marker_grants_read_root(dir.path(), "org1", "user1").is_none(),
        "an unreadable marker grants nothing"
    );
}

#[test]
fn a_grant_without_an_uploads_root_grants_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_marker(
        dir.path(),
        r#"{"imports":[{"orgId":"org1","userId":"user1"}]}"#,
    );

    assert!(
        marker_grants_read_root(dir.path(), "org1", "user1").is_none(),
        "there is no uploads root to grant"
    );
}
