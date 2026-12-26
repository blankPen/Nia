use std::sync::Arc;
use tauri::Manager;

mod desktop_attachments;
mod desktop_bots;
mod desktop_composer;
mod desktop_engine;
mod desktop_input;
mod desktop_markdown;
mod desktop_queue;
mod desktop_sessions;
mod desktop_tools;
mod desktop_transcript;
pub mod drafts;
pub mod engine;

pub fn builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(desktop_attachments::Uploads::default())
        .manage(desktop_queue::EditorInstance::default())
        .manage(Arc::new(desktop_transcript::TranscriptWatches::default()))
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                window
                    .state::<Arc<desktop_transcript::TranscriptWatches>>()
                    .close(window.label(), None);
            }
        })
        .setup(|app| {
            desktop_engine::setup(app);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            desktop_engine::engine_status,
            desktop_engine::retry_engine,
            desktop_engine::bot_snapshot,
            desktop_engine::sessions_snapshot,
            desktop_transcript::watch_transcript,
            desktop_transcript::request_transcript_rows,
            desktop_transcript::read_transcript_tool_detail,
            desktop_transcript::respond_transcript_input,
            desktop_composer::load_draft,
            desktop_composer::save_draft,
            desktop_composer::send_session_message,
            desktop_attachments::start_attachment_upload,
            desktop_attachments::append_attachment_upload,
            desktop_attachments::finish_attachment_upload,
            desktop_attachments::cancel_attachment_upload,
            desktop_composer::local_agents,
            desktop_composer::create_local_session,
            desktop_transcript::unwatch_transcript,
            desktop_engine::archive_ticket,
            desktop_engine::delete_ticket,
            desktop_queue::begin_queue_edit,
            desktop_queue::renew_queue_edit,
            desktop_queue::finish_queue_edit,
            desktop_queue::queue_operation,
        ])
}
