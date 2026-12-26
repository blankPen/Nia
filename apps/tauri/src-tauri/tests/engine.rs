use nia_desktop::engine::PreviewProfile;
use std::fs;

#[test]
fn preview_profiles_never_share_engine_data_or_template_edits() {
    let root = tempfile::tempdir().unwrap();
    let templates = root.path().join("source/nia-v2");
    fs::create_dir_all(&templates).unwrap();
    fs::write(templates.join("example.luau"), "return 1").unwrap();
    let old =
        PreviewProfile::prepare(root.path(), "old", 32140, &root.path().join("source")).unwrap();
    let new =
        PreviewProfile::prepare(root.path(), "new", 32141, &root.path().join("source")).unwrap();
    assert_ne!(old.data_dir(), new.data_dir());
    assert_eq!(new.data_dir(), root.path().join("new/data"));
    fs::write(new.templates().join("nia-v2/example.luau"), "return 2").unwrap();
    let reopened =
        PreviewProfile::prepare(root.path(), "new", 32141, &root.path().join("source")).unwrap();
    assert_eq!(
        fs::read_to_string(reopened.templates().join("nia-v2/example.luau")).unwrap(),
        "return 2"
    );
    assert_eq!(
        fs::read_to_string(old.templates().join("nia-v2/example.luau")).unwrap(),
        "return 1"
    );
    assert!(PreviewProfile::prepare(root.path(), "../other", 32141, &templates).is_err());
    assert!(PreviewProfile::prepare(root.path(), "new", 28654, &templates).is_err());
    assert!(PreviewProfile::prepare(root.path(), "new", 28653, &templates).is_err());
    assert!(PreviewProfile::prepare(root.path(), "new", 28870, &templates).is_err());
}

#[tokio::test]
async fn unavailable_preview_does_not_attach_to_the_requested_port_or_start_a_missing_helper() {
    let root = tempfile::tempdir().unwrap();
    let templates = root.path().join("source");
    fs::create_dir(&templates).unwrap();
    let busy = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let profile = PreviewProfile::prepare(
        root.path(),
        "new",
        busy.local_addr().unwrap().port(),
        &templates,
    )
    .unwrap();
    let result = profile
        .connect_or_start(&root.path().join("missing-engine"))
        .await;
    assert!(matches!(
        result,
        Err(nia_desktop::engine::Problem::MissingHelper)
    ));
    busy.set_nonblocking(true).unwrap();
    assert_eq!(
        busy.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
#[ignore = "requires a freshly built nia-engine via NIA_PREVIEW_TEST_ENGINE"]
async fn two_real_engines_keep_their_plugin_channels_independent() {
    use nia_desktop::engine::Connection;
    use nia_rpc::{RpcSubscription, methods};
    use serde_json::json;
    use std::{net::TcpListener, path::PathBuf, time::Duration};
    use tokio::time::{sleep, timeout};

    async fn watch(connection: &Connection) -> RpcSubscription {
        let item = connection
            .rpc
            .call(
                methods::NEW_PLUGIN,
                json!({"id":"preview-check","name":"Preview check","permissions":["devices"]}),
            )
            .await
            .unwrap();
        let consent = connection
            .rpc
            .call(
                methods::REVIEW_PLUGIN,
                json!({"id": item["id"], "hash": item["hash"]}),
            )
            .await
            .unwrap();
        let enabled = connection.rpc.call(methods::DECIDE_PLUGIN, json!({
            "id": item["id"], "hash": item["hash"], "allow": true, "review": consent["review"],
        })).await.unwrap();
        assert_eq!(enabled["status"], "on");
        connection
            .rpc
            .subscribe_scoped(methods::WATCH_PLUGIN_CHANNEL, json!({}))
            .await
            .unwrap()
    }

    async fn check(connection: &Connection, watch: &mut RpcSubscription, message: &str) {
        let device = &connection.info.device_id;
        // A silent watched channel has no initial message. Wait for the receiving
        // broker to acknowledge registration before reading any event.
        timeout(Duration::from_secs(4), async {
            loop {
                let reply = connection
                    .rpc
                    .call(
                        methods::PLUGIN_SEND,
                        json!({"plugin":"preview-check","to": device,"data":{"value":message}}),
                    )
                    .await
                    .unwrap();
                match reply["results"][device].as_str() {
                    Some("delivered") => break,
                    Some("not_open") => sleep(Duration::from_millis(25)).await,
                    other => panic!("plugin delivery status: {other:?}"),
                }
            }
        })
        .await
        .unwrap();
        let event = timeout(Duration::from_secs(2), watch.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event["data"]["value"], message);
        assert_eq!(event["from"]["id"], device.as_str());
    }

    let helper =
        PathBuf::from(std::env::var_os("NIA_PREVIEW_TEST_ENGINE").expect("nia-engine path"))
            .canonicalize()
            .unwrap();
    let root = tempfile::tempdir().unwrap();
    let templates = root.path().join("source");
    fs::create_dir(&templates).unwrap();
    fs::write(templates.join("example.luau"), "return 1").unwrap();
    let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let old = PreviewProfile::prepare(root.path(), "old", port, &templates).unwrap();
    let new = PreviewProfile::prepare(root.path(), "new", port, &templates).unwrap();

    let old_profile = old.clone();
    let new_profile = new.clone();
    let run = tokio::spawn(async move {
        let old = old_profile
            .connect_or_start(&helper)
            .await
            .expect("old preview");
        assert_ne!(old.port, port);
        let mut old_events = watch(&old).await;
        check(&old, &mut old_events, "before new starts").await;

        let new = new_profile
            .connect_or_start(&helper)
            .await
            .expect("new preview");
        assert_ne!(old.port, new.port);
        assert_ne!(old.info.device_id, new.info.device_id);
        let mut new_events = watch(&new).await;
        check(&new, &mut new_events, "new receives").await;
        check(&old, &mut old_events, "old still receives").await;

        let expected_device = new.info.device_id.clone();
        let expected_port = new.port;
        drop(new_events);
        drop(new);
        let reconnected = new_profile
            .connect_or_start(&helper.with_file_name("missing-helper"))
            .await
            .expect("engine survives disconnect");
        assert_eq!(reconnected.info.device_id, expected_device);
        assert_eq!(reconnected.port, expected_port);
    })
    .await;

    for profile in [old, new] {
        if let Ok(connection) = profile.connect().await {
            let _ = timeout(
                Duration::from_secs(3),
                connection.rpc.call(methods::STOP_ENGINE, json!({})),
            )
            .await;
            timeout(Duration::from_secs(8), connection.rpc.closed())
                .await
                .expect("preview engine shut down");
        }
    }
    run.unwrap();
}

#[test]
fn drafts_survive_reopening_without_crossing_profiles_or_losing_other_sessions() {
    use nia_desktop::drafts::DraftFiles;

    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let old_drafts = DraftFiles::new(old.path());
    let new_drafts = DraftFiles::new(new.path());
    std::thread::scope(|tasks| {
        tasks.spawn(|| old_drafts.save("build", "构建\n再试一次").unwrap());
        tasks.spawn(|| old_drafts.save("docs", "docs draft").unwrap());
    });
    let reopened = DraftFiles::new(old.path());
    assert_eq!(reopened.load("build").unwrap(), "构建\n再试一次");
    assert_eq!(reopened.load("docs").unwrap(), "docs draft");
    assert_eq!(new_drafts.load("build").unwrap(), "");
    reopened.save("build", "").unwrap();
    assert_eq!(old_drafts.load("build").unwrap(), "");
    assert_eq!(old_drafts.load("docs").unwrap(), "docs draft");
}
