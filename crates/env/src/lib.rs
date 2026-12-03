//! The environment variables that name a deployment's own services.
//!
//! Nia renamed its variables from the upstream `ZERON_` prefix to `NIA_`.
//! A deployment's environment — a systemd unit, a `~/.nia/env` file, a shell
//! profile — keeps the old names until someone edits it, so both prefixes
//! are read: `NIA_` first, `ZERON_` as the fallback.
//!
//! Only the deployment-facing variables come through here. The test and
//! development ones (`NIA_ZGX_TEST_UI`, `NIA_MOCK_*`, …) name this
//! repository's own scripts, are set by its CI, and never outlive a rename.

/// The value of the deployment variable `key`: `NIA_<KEY>`, else the legacy
/// upstream name `ZERON_<KEY>`.
///
/// A blank value is no value, so a variable left empty falls through to the
/// other prefix — the same convention the relay and the release feed use.
pub fn var(key: &str) -> Option<String> {
    var_from(|name| std::env::var(name).ok(), key)
}

/// [`var`] from a lookup of the caller's own, so a test can pass its own
/// environment.
pub fn var_from(lookup: impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    [format!("NIA_{key}"), format!("ZERON_{key}")]
        .iter()
        .find_map(|name| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })
}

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
    fn the_new_prefix_wins() {
        assert_eq!(
            var_from(env(&[("NIA_RELAY_URL", "https://new.example"), ("ZERON_RELAY_URL", "https://old.example")]), "RELAY_URL"),
            Some("https://new.example".to_owned())
        );
    }

    #[test]
    fn the_legacy_prefix_is_still_read() {
        assert_eq!(
            var_from(env(&[("ZERON_RELAY_URL", "https://old.example")]), "RELAY_URL"),
            Some("https://old.example".to_owned())
        );
    }

    #[test]
    fn a_blank_value_is_no_value() {
        assert_eq!(
            var_from(env(&[("NIA_RELAY_URL", "   "), ("ZERON_RELAY_URL", "https://old.example")]), "RELAY_URL"),
            Some("https://old.example".to_owned())
        );
    }

    #[test]
    fn an_unset_variable_is_none() {
        assert_eq!(var_from(env(&[]), "RELAY_URL"), None);
    }

    #[test]
    fn the_value_is_trimmed() {
        assert_eq!(
            var_from(env(&[("NIA_RELAY_URL", "  https://new.example\n")]), "RELAY_URL"),
            Some("https://new.example".to_owned())
        );
    }
}
