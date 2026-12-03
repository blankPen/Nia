//! Nia mobile core — the UniFFI surface shared by the iOS and Android apps.
//!
//! - [`client_ffi`]: account, workspace and session state (wraps `nia-client`).
//! - [`layout`]: analytic transcript layout — markdown → measured display lists
//!   (wraps `nia-markdown` + `nia-text`).
//! - [`orb`]: the desktop's voice orb as paintable frames (wraps `nia-orb`).
//! - [`caption`]: the voice caption's streaming veil (wraps `nia-veil`).

uniffi::setup_scaffolding!("nia_core");

mod client_ffi;
pub mod layout;
pub mod caption;
pub mod orb;
pub mod terminal;
pub mod wallpaper;
pub mod visual;

/// Version handshake: the Swift/Kotlin bindings must match the linked library.
#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}
