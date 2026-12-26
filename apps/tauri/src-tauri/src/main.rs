#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    nia_desktop::builder()
        .run(tauri::generate_context!())
        .expect("failed to run Nia desktop");
}
