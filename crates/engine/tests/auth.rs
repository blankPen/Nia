//! The engine's identity (`docs/plans/2026-12-02-device-pairing.md`): a paired
//! device signs as itself, a dev engine signs as its configured user, and the
//! RPC surface is pairing plus sign-out — no browser, no organizations.

use nia_engine::{Auth, AuthConfig, AuthState, Engine, WorkspaceScope};

fn pairing_config(dir: &std::path::Path) -> AuthConfig {
    let mut config = AuthConfig::new("http://127.0.0.1:1", dir);
    config.pairing = true;
    config
}

/// A relay that answers everything with `204 No Content`: enough for a device
/// that only registers a match code.
async fn stub_relay() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 204 X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
            });
        }
    });
    url
}

fn dev_config(dir: &std::path::Path) -> AuthConfig {
    let mut config = AuthConfig::new("http://127.0.0.1:1", dir);
    config.dev_user_id = "dev-w".into();
    config
}

#[tokio::test]
async fn a_paired_device_is_signed_in_as_itself_from_the_first_run() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Auth::new(pairing_config(dir.path()));
    let state = auth.state();
    let user = state.user().expect("signed in");
    assert_eq!(user.id, auth.pairing().unwrap().device_id());
    assert_eq!(state.org_id(), None, "no group before the first pairing");
    assert_eq!(
        Engine::initial_workspace_scope(&auth),
        WorkspaceScope::Local
    );

    // The bearer is the device's own relay JWT, and it verifies against the
    // key kept on disk — the relay holds nothing secret to check it.
    let token = auth.access_token().await.expect("bearer");
    let device = nia_client::pairing::DeviceIdentity::load(dir.path())
        .expect("load the identity")
        .expect("identity written");
    let sub = nia_client::pairing::verify_relay_jwt(
        &token,
        &device.sign_pub(),
        nia_client::pairing::RELAY_AUDIENCE,
        chrono::Utc::now().timestamp(),
    )
    .expect("a valid relay JWT");
    assert_eq!(sub, device.device_id());
    assert_eq!(auth.user_id().as_deref(), Some(device.device_id()));
}

#[tokio::test]
async fn leaving_the_group_keeps_the_identity_and_returns_to_local() {
    let dir = tempfile::tempdir().unwrap();
    // An engine's first run writes the device identity.
    Auth::new(pairing_config(dir.path()));
    // The state approval leaves behind: the group and its key.
    std::fs::write(
        dir.path().join("pairing.json"),
        format!(
            r#"{{"groupId":"{}","groupKey":"{}"}}"#,
            "aa".repeat(16),
            "11".repeat(32)
        ),
    )
    .unwrap();
    // A new Auth reads the adopted group (the engine's boot capture).
    let paired = Auth::new(pairing_config(dir.path()));
    assert_eq!(paired.state().org_id(), Some("aa".repeat(16)).as_deref());
    assert_eq!(
        Engine::initial_workspace_scope(&paired),
        WorkspaceScope::Synced
    );

    paired.sign_out();
    assert_eq!(paired.state().org_id(), None, "the group is left");
    let reloaded = Auth::new(pairing_config(dir.path()));
    assert_eq!(reloaded.state().org_id(), None);
    assert!(
        dir.path().join("device.json").is_file(),
        "the identity stays, so re-pairing keeps local data"
    );
}

#[tokio::test]
async fn a_first_code_proposes_the_group_a_legacy_installation_migrated_to() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("orgs/acme/user-1");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("chats.sqlite3"), b"rows").unwrap();

    let relay = stub_relay().await;
    let mut config = pairing_config(dir.path());
    config.edge_url = relay;
    let auth = Auth::new(config);
    let code = auth.pairing_new_code().await.expect("code");
    let group = nia_engine::profile::legacy_group_id("acme");
    assert_eq!(code.group_id, group);
    assert!(
        dir.path()
            .join("groups")
            .join(&group)
            .join(auth.pairing().unwrap().device_id())
            .join("chats.sqlite3")
            .is_file(),
        "the old tree moved under the group the code proposes"
    );
}

#[tokio::test]
async fn a_paired_engine_carries_the_group_key_to_its_payloads() {
    use nia_engine::{EngineConfig, HarnessId};

    let dir = tempfile::tempdir().unwrap();
    // The state an approved pairing leaves behind: the group and its key.
    std::fs::write(
        dir.path().join("pairing.json"),
        format!(
            r#"{{"groupId":"{}","groupKey":"{}"}}"#,
            "aa".repeat(16),
            "11".repeat(32)
        ),
    )
    .unwrap();
    let config = EngineConfig {
        data_dir: dir.path().to_path_buf(),
        edge_url: "http://127.0.0.1:1".into(),
        edge_token: None,
        ipc_port: 0,
        default_harness: HarnessId::Mock,
        org_id: None,
    };

    let auth = Engine::build_auth(&config).await;
    let profile = Engine::resolve_profile(&config, &auth, WorkspaceScope::Synced)
        .expect("resolve the paired profile")
        .expect("a paired device has a profile");
    let runtime = Engine::assemble_runtime(&config, auth.clone(), profile)
        .await
        .expect("assemble the runtime");

    // The key the payloads are sealed with is the group's key, read from the
    // pairing state — not from a snapshot taken at boot.
    let edge = runtime
        .core()
        .doc_host
        .edge()
        .expect("the paired runtime has an edge");
    let source = edge.group_key_source().expect("the edge carries the key");
    assert_eq!(source.group_key(), Some([0x11u8; 32]));
    assert!(source.in_group(), "the device is in a group");

    runtime.shutdown().await;
}

#[tokio::test]
async fn a_dev_engine_signs_in_as_its_configured_user() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Auth::new(dev_config(dir.path()));
    assert!(matches!(auth.state(), AuthState::SignedIn { ref user, .. } if user.id == "dev-w"));
    assert_eq!(auth.access_token().await.as_deref(), Ok("dev-w"));
    assert_eq!(
        Engine::initial_workspace_scope(&auth),
        WorkspaceScope::Development
    );
    assert!(auth.pairing().is_none());
    assert_eq!(auth.user_id().as_deref(), Some("dev-w"));
}

#[tokio::test]
async fn a_pairing_engine_without_its_identity_signs_nobody_in() {
    let dir = tempfile::tempdir().unwrap();
    // A directory that cannot hold the key (a file where one must be created).
    let not_a_dir = dir.path().join("blocked");
    std::fs::write(&not_a_dir, b"file").unwrap();
    let auth = Auth::new(pairing_config(&not_a_dir));
    assert!(matches!(auth.state(), AuthState::SignedOut));
    assert!(auth.access_token().await.is_err());
    assert!(
        auth.pairing_status().await.is_err(),
        "the surface says the identity could not be loaded"
    );
}

/// The RPC surface a pairing build serves: status, sign-out, the local token,
/// and every `/pair/*` call.
#[tokio::test]
async fn the_rpc_surface_is_pairing_not_accounts() {
    use nia_rpc::RpcService;

    for method in [
        nia_rpc::methods::AUTH_STATUS,
        nia_rpc::methods::SIGN_OUT,
        nia_rpc::methods::ACCESS_TOKEN,
        nia_rpc::methods::PAIRING_STATUS,
        nia_rpc::methods::PAIRING_CODE,
        nia_rpc::methods::PAIRING_JOIN,
        nia_rpc::methods::PAIRING_PEERS,
        nia_rpc::methods::PAIRING_REVOKE,
        nia_rpc::methods::PAIRING_UNPAIR,
    ] {
        assert!(
            nia_engine::rpc::AuthRpc::handles(method),
            "{method} is served"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let auth = Auth::new(pairing_config(dir.path()));
    let rpc = nia_engine::rpc::AuthRpc::new(auth.clone());
    let reply = rpc
        .handle(nia_rpc::methods::ACCESS_TOKEN, serde_json::json!({}))
        .await
        .expect("access token");
    let nia_rpc::RpcReply::Value(json) = reply else {
        panic!("a unary reply");
    };
    assert!(
        json.get("token").and_then(|t| t.as_str()).is_some(),
        "a bearer is handed out: {json}"
    );
    assert_eq!(json.get("expiresAt"), Some(&serde_json::Value::Null));
}

#[test]
fn auth_status_serializes_as_the_proto_shape() {
    let dir = tempfile::tempdir().unwrap();
    let auth = Auth::new(pairing_config(dir.path()));
    let json = serde_json::to_value(auth.state()).expect("serialize");
    assert_eq!(json["state"], "signedIn");
    assert_eq!(json["user"]["id"], auth.pairing().unwrap().device_id());
}
