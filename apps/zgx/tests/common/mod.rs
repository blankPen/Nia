//! What the tests share: the words they read are English, whatever the
//! Mac's language. The app follows the system's (Settings → General →
//! Language: "system"), so on a Chinese Mac a test that reads words would
//! fail on words alone. Here the system's languages are English, as on CI
//! (whose runners are English).
//!
//! (The Luau UI tests do the same from their side: `ui/test_english.luau`,
//! which every fixture requires.)

/// The system's languages: English, so the app's words are English.
pub fn english() {
    zgx::i18n::set_system_languages(|| vec!["en".to_string()]);
}
