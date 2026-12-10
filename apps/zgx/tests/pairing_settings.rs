//! Settings → Devices loads its pairing section (docs/plans/2026-12-02-device-pairing.md).
//!
//! The section is built even when hidden (an engine without pairing hides it,
//! and a pairing one opens it), so mounting the page exercises every node it
//! makes: the status row, the match code, the join field and the peer rows.

use std::path::PathBuf;

use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("NIA_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn json(text: &str) -> Value {
    Value::from_json(text).unwrap()
}

/// Settings → Devices on its own (the shell fixture loads only Archived), with
/// a stub engine that answers nothing unless the test installs one.
fn devices() -> TestApp {
    let app = TestApp::new(|runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("devices_fixture.luau"));
        // The engine's own answers (src/settings.rs), absent in a test host:
        // the page asks for the relay's address and for the pairing status as
        // it opens. An engine that doesn't pair refuses the pairing as
        // "outdated", so the page shows no pairing section until the test
        // sets one.
        host.async_action("settings.engine", |_| async { Err("outdated".to_string()) });
        host.async_action("settings.relay.get", |_| async {
            Ok(json(
                r#"{"url":"http://127.0.0.1:27641","source":"default","reach":"relay"}"#,
            ))
        });
        host.window_size(runtime.signal((1200., 900.)));
        host
    });
    app.ui.scene.borrow_mut().resize(1200., 900.);
    app.frames(30);
    assert_eq!(app.error(), None, "Devices failed to build");
    app
}

fn set(app: &mut TestApp, name: &str, text: &str) {
    app.host.set_state(name, json(text)).unwrap();
    app.frames(10);
}

/// Without a pairing answer (an engine that runs accounts) the page looks as
/// it did: no Pairing heading and no error surface.
#[test]
fn a_non_pairing_engine_shows_no_pairing_section() {
    let mut app = devices();
    let tree = app.tree();
    assert!(
        !tree.contains("Pairing\n") && !tree.contains("\"Pairing\""),
        "a non-pairing engine shows no pairing section:\n{tree}"
    );
    assert!(tree.contains("Devices"), "the page itself rendered");
}

/// A pairing status opens the section: this device's name, the code action and
/// the way to link another device.
#[test]
fn a_pairing_status_opens_the_section() {
    let mut app = devices();
    set(
        &mut app,
        "settings_pairing",
        r#"{"deviceId":"ab12ab12ab12ab12ab12ab12ab12ab12","groupId":null,"paired":false,
            "name":"Test Mac","relayUrl":"http://127.0.0.1:28641"}"#,
    );
    set(&mut app, "settings_pairing_enabled", r#"true"#);
    assert_eq!(app.error(), None, "the pairing section failed to build");
    let tree = app.tree();
    assert!(tree.contains("This device"), "the status row rendered:\n{tree}");
    assert!(tree.contains("View match code"), "the code action rendered");
    assert!(tree.contains("Link a device"), "the link action rendered");
}

/// A match code being shown carries its countdown, and a peer of the group
/// stands in the same list as the devices.
#[test]
fn a_match_code_and_a_peer_render() {
    let mut app = devices();
    set(
        &mut app,
        "settings_pairing",
        r#"{"deviceId":"ab12","groupId":"cd34","paired":true,"awaitingKey":false,
            "name":"Test Mac","relayUrl":"http://x"}"#,
    );
    set(&mut app, "settings_pairing_enabled", r#"true"#);
    set(
        &mut app,
        "settings_pairing_code",
        &format!(
            r#"{{"code":"472913","groupId":"cd34","expiresAt":{}}}"#,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 600
        ),
    );
    // The code is read out in a dialog of six boxes.
    set(&mut app, "settings_pairing_code_open", r#"true"#);
    let tree = app.tree();
    assert!(tree.contains("Copy the code"), "the code dialog rendered:\n{tree}");
    assert!(tree.contains("left"), "the code's countdown rendered:\n{tree}");
    // A peer of the group, in the one list of devices.
    set(
        &mut app,
        "settings_pairing_peers",
        r#"[{"deviceId":"ef56ef56","name":"Test Peer","lastSeen":1}]"#,
    );
    let tree = app.tree();
    assert!(tree.contains("Test Peer"), "the peer row rendered:\n{tree}");
    assert!(
        tree.contains("More for Test Peer"),
        "the peer row's own menu rendered:\n{tree}"
    );
}

/// The wait for a group key is the engine's to say, not the page's: a device
/// whose key is still missing is told so, and one whose key arrived is not.
#[test]
fn the_wait_for_the_group_key_follows_the_engine() {
    let mut app = devices();
    set(&mut app, "settings_pairing_enabled", r#"true"#);
    set(
        &mut app,
        "settings_pairing",
        r#"{"deviceId":"ab12","groupId":"cd34","paired":false,"awaitingKey":true,
            "name":"Test Mac","relayUrl":"http://x"}"#,
    );
    let tree = app.tree();
    assert!(
        tree.contains("Waiting for the group key"),
        "a device waiting for the key is told so:\n{tree}"
    );
    // The key arrived: the wait is over, and the page says nothing.
    set(
        &mut app,
        "settings_pairing",
        r#"{"deviceId":"ab12","groupId":"cd34","paired":true,"awaitingKey":false,
            "name":"Test Mac","relayUrl":"http://x"}"#,
    );
    let tree = app.tree();
    assert!(
        !tree.contains("Waiting for the group key"),
        "a device that holds the key is not told to wait:\n{tree}"
    );
}
