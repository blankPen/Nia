//! Room endpoint shapes. The path segment is the **group id** a paired device
//! syncs in (`docs/plans/2026-12-02-device-pairing.md`); legacy account modes
//! still put their organization id there, so the shape is unchanged. WebSocket
//! auth rides the URL query (`?token=`) because sockets can't set headers;
//! HTTP endpoints take a Bearer header.

/// `http(s)://host` → `ws(s)://host` (any non-`http` scheme maps to `wss`).
pub(crate) fn ws_base(edge: &str) -> String {
    let edge = edge.trim_end_matches('/');
    if let Some(rest) = edge.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = edge.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if edge.starts_with("ws://") || edge.starts_with("wss://") {
        edge.to_owned()
    } else {
        format!("wss://{edge}")
    }
}

pub(crate) fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub(crate) fn registry_ws(edge: &str, group_id: &str, token: &str, device_id: &str) -> String {
    format!(
        "{}/registry/{}/ws?token={}&device={}",
        ws_base(edge),
        encode(group_id),
        encode(token),
        encode(device_id)
    )
}

/// `relay`: this client reads the registry over the relay's room. A beat without
/// it gets the registry's stored rows instead.
pub(crate) fn registry_rows(
    edge: &str,
    group_id: &str,
    device_id: &str,
    since: u64,
    relay: bool,
) -> String {
    let mut url = format!(
        "{}/registry/{}/rows?device={}&beat=1",
        edge.trim_end_matches('/'),
        encode(group_id),
        encode(device_id)
    );
    if since > 0 {
        url.push_str(&format!("&since={since}"));
    }
    if relay {
        url.push_str("&relay=1");
    }
    url
}

pub(crate) fn registry_push(edge: &str, group_id: &str, device_id: &str) -> String {
    format!(
        "{}/registry/{}/push?device={}",
        edge.trim_end_matches('/'),
        encode(group_id),
        encode(device_id)
    )
}

/// A phone's APNs registration (POST) / removal (DELETE).
pub(crate) fn registry_push_target(edge: &str, group_id: &str, device_id: &str) -> String {
    format!(
        "{}/registry/{}/push-target?device={}",
        edge.trim_end_matches('/'),
        encode(group_id),
        encode(device_id)
    )
}

pub(crate) fn chat_ws(edge: &str, chat_id: &str, token: &str, device_id: &str) -> String {
    format!(
        "{}/chat2/{}/ws?token={}&device={}",
        ws_base(edge),
        encode(chat_id),
        encode(token),
        encode(device_id)
    )
}

pub(crate) fn chat_checkpoint(edge: &str, chat_id: &str) -> String {
    format!(
        "{}/chat2/{}/checkpoint",
        edge.trim_end_matches('/'),
        encode(chat_id)
    )
}

/// The room's last-N transcript sidecar (a preview, not the doc).
pub(crate) fn chat_tail(edge: &str, chat_id: &str) -> String {
    format!(
        "{}/chat2/{}/tail",
        edge.trim_end_matches('/'),
        encode(chat_id)
    )
}

pub(crate) fn chat_rows(edge: &str, chat_id: &str, after: u64, device_id: &str) -> String {
    format!(
        "{}/chat2/{}/rows?after={after}&device={}",
        edge.trim_end_matches('/'),
        encode(chat_id),
        encode(device_id)
    )
}

pub(crate) fn chat_push(edge: &str, chat_id: &str, batch_id: &str, device_id: &str) -> String {
    format!(
        "{}/chat2/{}/rows?batchId={}&device={}",
        edge.trim_end_matches('/'),
        encode(chat_id),
        encode(batch_id),
        encode(device_id)
    )
}

pub(crate) fn nudge(edge: &str, host_device_id: &str) -> String {
    format!(
        "{}/device/{}/nudge",
        edge.trim_end_matches('/'),
        encode(host_device_id)
    )
}

pub(crate) fn health(edge: &str) -> String {
    format!("{}/health", edge.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_shapes() {
        assert_eq!(ws_base("https://edge.nia.sh/"), "wss://edge.nia.sh");
        assert_eq!(ws_base("http://127.0.0.1:8787"), "ws://127.0.0.1:8787");
        assert_eq!(
            registry_ws("https://e.sh", "org_1", "a.b", "ios-1"),
            "wss://e.sh/registry/org_1/ws?token=a.b&device=ios-1"
        );
        assert_eq!(
            chat_ws("https://e.sh", "c1", "t@o", "ios-1"),
            "wss://e.sh/chat2/c1/ws?token=t%40o&device=ios-1"
        );
        assert_eq!(
            registry_rows("https://e.sh", "o", "d", 0, false),
            "https://e.sh/registry/o/rows?device=d&beat=1"
        );
        assert_eq!(
            registry_rows("https://e.sh", "o", "d", 7, true),
            "https://e.sh/registry/o/rows?device=d&beat=1&since=7&relay=1"
        );
        assert_eq!(
            chat_rows("https://e.sh", "c", 3, "d"),
            "https://e.sh/chat2/c/rows?after=3&device=d"
        );
        assert_eq!(
            registry_push_target("https://e.sh/", "org_1", "ios-1"),
            "https://e.sh/registry/org_1/push-target?device=ios-1"
        );
        assert_eq!(
            nudge("https://e.sh", "dev-mac"),
            "https://e.sh/device/dev-mac/nudge"
        );
    }
}
