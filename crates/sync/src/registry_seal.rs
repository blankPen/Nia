//! Registry field sealing: user content the relay merges and stores.
//!
//! The registry room is a plaintext LWW merge — every device's rows are
//! stored on the relay as they are (`relay/src/registry-core.ts`). Ids,
//! clocks and routing flags must stay readable (the merge compares them),
//! but a chat's title, its last-message preview and the workspace paths are
//! what a person wrote. [`nia_doc::registry::FieldCodec`] is the seam: this
//! implementation seals those values under the group key before they are
//! queued, and opens them on read.
//!
//! Sealed values carry [`SEALED_FIELD_PREFIX_V2`] and hold JSON, so any value
//! — a title, a chat's source context, a session's background tasks —
//! survives the round trip exactly. Values without a marker — history, or rows
//! written by an unpaired build — pass through unchanged, so old and new data
//! coexist. The field name is sealed in with the value, so a sealed title
//! cannot be replayed into `cwd`.

use std::sync::Arc;

use base64::Engine as _;
use serde_json::Value;

use nia_doc::registry::{FieldCodec, SEALED_FIELD_PREFIX, SEALED_FIELD_PREFIX_V2};

use crate::cipher::{GroupKeySource, open, seal};

/// A [`FieldCodec`] backed by the group key.
pub struct GroupFieldCodec {
    source: Arc<dyn GroupKeySource>,
}

impl GroupFieldCodec {
    pub fn new(source: Arc<dyn GroupKeySource>) -> Self {
        Self { source }
    }
}

impl FieldCodec for GroupFieldCodec {
    /// Whether user content can leave this device sealed right now.
    ///
    /// A device that is in no group shares nothing: its values travel as
    /// they are. A device that is in a group but holds no key cannot seal
    /// anything, and must not fall back to sending in the clear — a write of
    /// user content waits for the key instead.
    fn can_seal(&self) -> bool {
        !self.source.in_group() || self.source.group_key().is_some()
    }

    fn seal(&self, field: &str, value: &Value) -> Value {
        // No key at all (unpaired, dev mode): no group shares this value, so
        // it travels as it always did. A device that IS in a group but has
        // not received the key yet (a member waiting for the wrapped key)
        // must not fall back to plaintext: the value is hidden (as it already
        // is on read) rather than handed to the relay.
        let Some(key) = self.source.group_key() else {
            if self.source.in_group() {
                return Value::Null;
            }
            return value.clone();
        };
        // The value travels as one string: the field name, a separator, then
        // the value as JSON. JSON, so that an object (a chat's source
        // context) and an array (a session's background tasks) are sealed as
        // well as a title — and so that the reader gets back exactly what
        // was sealed, whatever it was.
        let Ok(json) = serde_json::to_vec(value) else {
            return value.clone();
        };
        let mut plain = Vec::with_capacity(field.len() + json.len() + 1);
        plain.extend_from_slice(field.as_bytes());
        plain.push(0);
        plain.extend_from_slice(&json);
        match seal(&key, &plain) {
            Ok(bytes) => Value::String(format!(
                "{SEALED_FIELD_PREFIX_V2}{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )),
            Err(_) => value.clone(),
        }
    }

    fn open(&self, field: &str, value: &Value) -> Value {
        let Some(text) = value.as_str() else {
            return value.clone();
        };
        // The current envelope holds JSON; the older one holds text.
        let (encoded, legacy) = match text.strip_prefix(SEALED_FIELD_PREFIX_V2) {
            Some(encoded) => (encoded, false),
            None => match text.strip_prefix(SEALED_FIELD_PREFIX) {
                Some(encoded) => (encoded, true),
                None => return value.clone(),
            },
        };
        // Sealed, but this device cannot open it yet (in a group without its
        // key): show nothing rather than an envelope. The value is not lost —
        // it lives in the row and reads back once the key arrives.
        let Some(key) = self.source.group_key() else {
            return Value::Null;
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(encoded) else {
            return Value::Null;
        };
        let Ok(plain) = open(&key, &bytes) else {
            return Value::Null;
        };
        let Some(split) = plain.iter().position(|b| *b == 0) else {
            return Value::Null;
        };
        if plain.get(..split) != Some(field.as_bytes()) {
            return Value::Null;
        }
        let payload = &plain[split + 1..];
        if legacy {
            return Value::String(String::from_utf8_lossy(payload).into_owned());
        }
        match serde_json::from_slice::<Value>(payload) {
            Ok(value) => value,
            Err(_) => Value::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cipher::StaticGroupKey;
    use serde_json::json;

    fn codec(key: Option<[u8; 32]>) -> GroupFieldCodec {
        GroupFieldCodec::new(Arc::new(StaticGroupKey(key)))
    }

    #[test]
    fn a_title_round_trips_and_carries_no_plaintext() {
        let c = codec(Some([7u8; 32]));
        let sealed = c.seal("title", &json!("Fix the relay"));
        let text = sealed.as_str().expect("a string");
        assert!(text.starts_with(SEALED_FIELD_PREFIX_V2));
        assert!(!text.contains("Fix the relay"));
        assert_eq!(c.open("title", &sealed), json!("Fix the relay"));
    }

    #[test]
    fn a_sealed_value_does_not_open_as_another_field() {
        let c = codec(Some([7u8; 32]));
        let sealed = c.seal("title", &json!("one"));
        assert_eq!(c.open("cwd", &sealed), Value::Null);
    }

    #[test]
    fn another_key_cannot_open_it() {
        let a = codec(Some([1u8; 32]));
        let b = codec(Some([2u8; 32]));
        let sealed = a.seal("title", &json!("secret"));
        assert_eq!(b.open("title", &sealed), Value::Null);
    }

    #[test]
    fn without_a_key_plain_values_pass_through_and_sealed_ones_hide() {
        let c = codec(None);
        let plain = json!("plain history");
        assert_eq!(c.seal("title", &plain), plain);
        assert_eq!(c.open("title", &plain), plain);
        let sealed = json!(format!("{SEALED_FIELD_PREFIX}AAAA"));
        assert_eq!(c.open("title", &sealed), Value::Null);
    }

    #[test]
    fn a_member_waiting_for_its_key_does_not_publish_plaintext() {
        #[derive(Debug)]
        struct InGroupWithoutKey;
        impl GroupKeySource for InGroupWithoutKey {
            fn group_key(&self) -> Option<[u8; 32]> {
                None
            }
            fn in_group(&self) -> bool {
                true
            }
        }

        let c = GroupFieldCodec::new(Arc::new(InGroupWithoutKey));
        assert_eq!(c.seal("title", &json!("Fix the relay")), Value::Null);
        assert_eq!(c.seal("cwd", &json!("/home/pz/secret-project")), Value::Null);
    }

    #[test]
    fn a_non_string_value_is_sealed_as_json_and_reads_back_whole() {
        let c = codec(Some([7u8; 32]));
        let value = json!({
            "checkout_id": "c1",
            "repo_root": "/Users/someone/work/app",
            "branch": "main",
        });
        let sealed = c.seal("sourceContext", &value);
        let text = sealed.as_str().expect("a string");
        assert!(text.starts_with(SEALED_FIELD_PREFIX_V2));
        assert!(
            !text.contains("/Users/someone/work/app"),
            "the path leaked into the envelope: {text}"
        );
        assert_eq!(c.open("sourceContext", &sealed), value);
    }

    #[test]
    fn a_sealed_array_reads_back_as_an_array() {
        let c = codec(Some([7u8; 32]));
        let value = json!([{ "id": "t1", "command": "curl -H 'token: s3cret' example" }]);
        let sealed = c.seal("backgroundTasks", &value);
        assert!(!sealed.as_str().unwrap().contains("s3cret"));
        assert_eq!(c.open("backgroundTasks", &sealed), value);
    }

    #[test]
    fn a_string_that_looks_like_json_is_still_a_string() {
        let c = codec(Some([7u8; 32]));
        // A title that reads as JSON is still a title, not a number.
        let value = json!("123");
        let sealed = c.seal("title", &value);
        assert_eq!(c.open("title", &sealed), value);
    }

    #[test]
    fn an_older_text_envelope_still_opens_as_text() {
        let c = codec(Some([7u8; 32]));
        // `nseal1:` held the text of a string field, with no tag saying so.
        let mut plain = Vec::new();
        plain.extend_from_slice(b"title");
        plain.push(0);
        plain.extend_from_slice(b"Fix the relay");
        let bytes = seal(&[7u8; 32], &plain).expect("seal");
        let legacy = json!(format!(
            "{SEALED_FIELD_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ));
        assert_eq!(c.open("title", &legacy), json!("Fix the relay"));
    }

    #[test]
    fn a_null_value_seals_to_an_envelope_and_reads_back_as_null() {
        let c = codec(Some([7u8; 32]));
        let null = Value::Null;
        let sealed = c.seal("title", &null);
        assert!(
            sealed.as_str().is_some_and(|text| text.starts_with(SEALED_FIELD_PREFIX_V2)),
            "a null is still a value: {sealed:?}"
        );
        assert_eq!(c.open("title", &sealed), Value::Null);
    }
}
