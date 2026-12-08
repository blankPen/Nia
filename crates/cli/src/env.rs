//! The relay endpoint `nia` resolves from its environment.
//!
//! The self-hosted relay (`relay/`) replaced the hosted Workers edge: the
//! deployment behind it is gone, so the default is the relay's own local
//! address and every deployment is configured explicitly.
//!
//!   NIA_RELAY_URL   the relay's base URL
//!   NIA_EDGE_URL    the old name for the same thing, still honoured
//!   <data>/relay-url  the same for a launch with no environment (a GUI)

/// The relay's default address: the deployment this build syncs through
/// unless the environment (`NIA_RELAY_URL`) or the data dir's `relay-url`
/// file says otherwise.
///
/// The relay's address belongs to the deployment: it is used as configured,
/// `https` or plain `http` (a self-hosted relay often has no TLS in front of
/// it). A plaintext address is not refused; the client says out loud what it
/// costs — the match code and the bearer JWTs cross the network in the clear
/// — where a person sees it (the engine log, the settings page).
pub const DEFAULT_RELAY_URL: &str = "http://49.235.61.172:27641/";

/// The file a desktop launch (no shell, no environment) points at its relay
/// with: `<data dir>/relay-url`, one URL, whitespace trimmed. The environment
/// wins over it.
pub const RELAY_FILE: &str = "relay-url";

/// The relay's base URL: `NIA_RELAY_URL`, else the legacy `NIA_EDGE_URL`,
/// else `<data dir>/relay-url`, else [`DEFAULT_RELAY_URL`].
pub fn relay_url_from_env() -> String {
    resolve(|key| std::env::var(key).ok(), relay_url_file(&crate::paths::data_dir()))
}

/// [`relay_url_from_env`] from its two sources (tests pass their own).
pub fn resolve(var: impl Fn(&str) -> Option<String>, file: Option<String>) -> String {
    configured(var).or(file).unwrap_or_else(|| DEFAULT_RELAY_URL.into())
}

/// The relay's base URL for a data dir: the environment, else that dir's
/// file, else `fallback`.
///
/// The desktop app's engine keeps the address in its own data dir (a
/// development build's engine has its own), so the file it reads is that
/// one — not the app's.
pub fn relay_url_for(data_dir: &std::path::Path, fallback: &str) -> String {
    configured(|key| std::env::var(key).ok())
        .or_else(|| relay_url_file(data_dir))
        .unwrap_or_else(|| fallback.to_owned())
}

/// The environment alone (the file is [`relay_url_file`]'s).
pub fn relay_url_from(var: impl Fn(&str) -> Option<String>) -> String {
    resolve(var, None)
}

fn configured(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    nia_env::var_from(&var, "RELAY_URL")
        .or_else(|| nia_env::var_from(&var, "ZGX_EDGE"))
        .or_else(|| nia_env::var_from(&var, "EDGE_URL"))
}

/// `<data dir>/relay-url`, when it names one.
pub fn relay_url_file(data_dir: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join(RELAY_FILE)).ok()?;
    let url = raw.trim();
    (!url.is_empty()).then(|| url.trim_end_matches('/').to_owned())
}

/// The engine's IPC port: `NIA_IPC_PORT`, else [`DEFAULT_IPC_PORT`].
pub fn ipc_port_from_env() -> u16 {
    ipc_port_from(nia_env::var("IPC_PORT").as_deref())
}

/// [`ipc_port_from_env`] from the variable's value.
pub fn ipc_port_from(value: Option<&str>) -> u16 {
    value.and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_IPC_PORT)
}

/// The port the engine in `data_dir` serves on: the one it says
/// (`{data_dir}/ipc-port`), else `wanted`.
///
/// The port an engine is *asked* for is a wish: when something else holds
/// it, the engine serves on the next free one after it and says which
/// (crates/launch). Whoever talks to the engine asks this, not the wish.
pub fn served_ipc_port(data_dir: &std::path::Path, wanted: u16) -> u16 {
    nia_launch::served_port(data_dir).unwrap_or(wanted)
}

/// The production engine's IPC port.
///
/// Nia's own port, not the upstream Zeron's (27654): both apps are on this
/// machine at once on a developer Mac, and each engine's data dir has its
/// own lock, so sharing one port means one app's engine answers for the
/// other's and neither can start its own.
pub const DEFAULT_IPC_PORT: u16 = 28654;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> =
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn without_an_override_the_relay_is_local() {
        assert_eq!(relay_url_from(env(&[])), DEFAULT_RELAY_URL);
        assert_eq!(DEFAULT_RELAY_URL, "http://49.235.61.172:27641/");
    }

    #[test]
    fn the_relay_url_wins_over_the_legacy_name() {
        assert_eq!(
            relay_url_from(env(&[
                ("NIA_RELAY_URL", "https://relay.example"),
                ("NIA_EDGE_URL", "https://old.example"),
            ])),
            "https://relay.example"
        );
    }

    #[test]
    fn the_legacy_edge_url_is_still_honoured() {
        assert_eq!(
            relay_url_from(env(&[("NIA_EDGE_URL", "https://old.example")])),
            "https://old.example"
        );
    }

    #[test]
    fn a_blank_override_is_no_override() {
        assert_eq!(
            relay_url_from(env(&[("NIA_RELAY_URL", "  "), ("NIA_EDGE_URL", "https://old.example")])),
            "https://old.example"
        );
        assert_eq!(relay_url_from(env(&[("NIA_RELAY_URL", " "), ("NIA_EDGE_URL", "")])), DEFAULT_RELAY_URL);
    }

    #[test]
    fn a_gui_launch_can_note_its_relay_in_the_data_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(relay_url_file(dir.path()), None, "no file: nothing to read");
        std::fs::write(dir.path().join(RELAY_FILE), "  https://relay.example/ \n").unwrap();
        assert_eq!(relay_url_file(dir.path()).as_deref(), Some("https://relay.example"));
        std::fs::write(dir.path().join(RELAY_FILE), "   \n").unwrap();
        assert_eq!(relay_url_file(dir.path()), None, "blank: no relay named");
    }

    #[test]
    fn the_environment_wins_over_the_file() {
        let file = Some("https://from-file.example".to_owned());
        assert_eq!(
            resolve(env(&[("NIA_RELAY_URL", "https://from-env.example")]), file.clone()),
            "https://from-env.example"
        );
        assert_eq!(resolve(env(&[]), file), "https://from-file.example");
        assert_eq!(resolve(env(&[]), None), DEFAULT_RELAY_URL);
    }
}
