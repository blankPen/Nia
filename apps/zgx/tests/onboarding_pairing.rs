//! Setup's first screen: pairing with another device
//! (`docs/plans/2026-12-02-device-pairing.md`). There is no account and no
//! browser sign-in any more.
//!
//! The host's `account` says which identity the engine keeps (`pairing`),
//! and the engine answers `account.pairing_*`; the screen is read off the
//! scene, where the words are drawn.

use std::path::PathBuf;

use zgx_script::{ScriptHost, Value, testing::TestApp};

mod common;

fn ui_dir() -> PathBuf {
    std::env::var_os("NIA_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn json(text: &str) -> Value {
    Value::from_json(text).unwrap()
}

/// Setup opened on sign-in with the engine's `account` as given, and the
/// engine answering pairing as this installation would.
fn setup_account(account: &'static str) -> TestApp {
    // The words this test reads are English, whatever the Mac's language.
    common::english();
    let mut app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("app.luau"));
        host.shared("onboarding.start", "signin");
        host.shared("onboarding.arrived", true);
        host.shared("account", json(account));
        host.action("appearance", |_| {});
        host.async_action("account.pairing_status", |_| async {
            Ok(json(
                r#"{"deviceId":"ab12ab12ab12ab12ab12ab12ab12ab12","groupId":null,
                    "paired":false,"name":"Test Mac","relayUrl":"http://127.0.0.1:28641"}"#,
            ))
        });
        host.async_action("account.pairing_code", |_| async {
            Ok(json(
                r#"{"code":"472913","groupId":"cd34cd34cd34cd34","expiresAt":9999999999}"#,
            ))
        });
        host.async_action("account.pairing_join", |_| async { Ok(Value::Nil) });
        host
    });
    app.ui.scene.borrow_mut().resize(1205., 705.);
    app.frames(30);
    app
}

/// A pairing installation: signed in as itself, not yet in a group.
const PAIRING: &str = r#"{"state":"signed_in","user":{"id":"ab12ab12ab12ab12ab12ab12ab12ab12","name":"Test Mac"},"env":"none","pairing":true,"paired":false}"#;
/// A pairing installation that is in a group.
const PAIRED: &str = r#"{"state":"signed_in","user":{"id":"ab12ab12ab12ab12ab12ab12ab12ab12","name":"Test Mac"},"env":"none","pairing":true,"paired":true}"#;

fn setup() -> TestApp {
    setup_account(PAIRING)
}

/// A pairing installation opens on pairing: this device's code, or another
/// device's.
#[test]
fn a_pairing_engine_opens_on_pairing() {
    let mut app = setup();
    assert_eq!(app.error(), None, "setup failed to load");
    let tree = app.tree();
    assert!(
        tree.contains("Pair this device"),
        "the pairing screen rendered:\n{tree}"
    );
    assert!(tree.contains("Show a match code"), "the code action rendered");
    assert!(
        tree.contains("The other device's match code"),
        "the join field rendered:\n{tree}"
    );
}

/// In a group, setup moves past Sign in by itself (the device is signed in
/// as itself; the group is what the step waits for).
#[test]
fn a_paired_engine_moves_past_signin() {
    let mut app = setup_account(PAIRED);
    app.frames(60);
    assert_eq!(app.error(), None, "setup failed to load");
    let tree = app.tree();
    assert!(!tree.contains("Pair this device"), "pairing is done:\n{tree}");
}

/// Showing a code shows the six digits: there is nobody to approve, so the
/// code is the whole of it.
#[test]
fn a_code_shows_six_digits() {
    let mut app = setup();
    app.click(r#"role:button "Show a match code""#);
    app.frames(30);
    assert_eq!(app.error(), None, "showing a code failed");
    let tree = app.tree();
    assert!(tree.contains("472913"), "the code rendered:\n{tree}");
    assert!(
        !tree.contains("Approve") && !tree.contains("Reject"),
        "there is nothing to approve:\n{tree}"
    );
}
