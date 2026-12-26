fn main() {
    let commands = tauri_build::AppManifest::new().commands(&[
        "engine_status",
        "retry_engine",
        "bot_snapshot",
        "sessions_snapshot",
        "watch_transcript",
        "request_transcript_rows",
        "read_transcript_tool_detail",
        "respond_transcript_input",
        "load_draft",
        "save_draft",
        "send_session_message",
        "start_attachment_upload",
        "append_attachment_upload",
        "finish_attachment_upload",
        "cancel_attachment_upload",
        "begin_queue_edit",
        "renew_queue_edit",
        "finish_queue_edit",
        "queue_operation",
        "local_agents",
        "create_local_session",
        "unwatch_transcript",
        "archive_ticket",
        "delete_ticket",
    ]);
    let attributes = tauri_build::Attributes::new().app_manifest(commands);
    tauri_build::try_build(attributes).expect("configure desktop permissions")
}
