//! Identifiers and folder names for Bots and tickets.
//!
//! Three rules live here:
//!
//! * A Bot's id is `bot_<ulid>` — a ULID is a lexicographically sortable
//!   timestamp plus randomness, so a list of ids sorts by creation time.
//! * A Bot's folder is a slug derived from its name: NFKD, lower case,
//!   non-alphanumerics become `-`, trimmed, at most 40 characters. A name
//!   that collides with an existing folder gets `-2`, `-3`, … appended.
//! * A ticket's id is `NIA-<number>`, where the number is the ledger's
//!   running count of tickets.

use unicode_normalization::UnicodeNormalization;

/// Longest folder slug a Bot may have.
pub const MAX_FOLDER_LENGTH: usize = 40;

/// Names Windows refuses as a directory, whatever the extension.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A fresh Bot id: `bot_<ulid>`.
pub fn new_bot_id() -> String {
    format!("bot_{}", new_ulid())
}

/// A ticket id for a running number: `NIA-12`.
pub fn ticket_id(number: u32) -> String {
    format!("NIA-{number}")
}

/// A background task id for a running number: `bg-3`.
pub fn task_id(number: u32) -> String {
    format!("bg-{number}")
}

/// A fresh scheduled task id: `st_<ulid>`.
pub fn new_scheduled_task_id() -> String {
    format!("st_{}", new_ulid())
}

/// A fresh scheduled task run id: `sr_<ulid>`.
pub fn new_scheduled_run_id() -> String {
    format!("sr_{}", new_ulid())
}

/// A fresh webhook endpoint token: `wh_<32 hex>` — URL-safe, unguessable.
pub fn new_webhook_token() -> String {
    format!("wh_{}", uuid::Uuid::new_v4().simple())
}

/// The slug a Bot's folder takes, before collision handling.
///
/// NFKD first, so `café` folds to `cafe`; Han characters transliterate to
/// plain pinyin (the same rule session titles follow on their way to a
/// branch name), so a Chinese name still names its folder instead of
/// collapsing to nothing. Everything that is neither becomes a `-`.
pub fn folder_slug(name: &str) -> String {
    let mut slug = slug_core(name);
    if slug.is_empty() {
        // A name with nothing slug-worthy in it still needs a folder.
        return "bot".to_string();
    }
    if WINDOWS_RESERVED.contains(&slug.as_str()) {
        slug.push_str("-bot");
    }
    slug
}

/// The slug a ticket title takes, empty when the title has nothing
/// slug-worthy in it.
///
/// Unlike [`folder_slug`] this does not fall back to `bot`: a title is
/// only ever the tail of a name that already identifies the ticket, so
/// an empty slug means "leave it out" rather than "call it a bot".
pub fn title_slug(title: &str) -> String {
    slug_core(title)
}

/// Longest a Bot-supplied branch slug may be. The worker's branch leaf is
/// `NIA-<number>-<slug>`, so this stays short enough to read in a branch list.
const MAX_BRANCH_SLUG_LENGTH: usize = 32;

/// Clean the semantic branch slug a Bot supplies when it opens a ticket
/// (`limit-bot-reply-length`), before the engine prefixes `NIA-<number>-`.
///
/// Unlike [`title_slug`] this does *not* transliterate Han characters to
/// pinyin: the whole point of the field is a semantic English slug the Bot
/// wrote itself, so a Chinese character is dropped rather than turned into
/// pinyin (which is the behaviour this field replaces). Lower-case ASCII
/// letters and digits are kept; every other character separates words or is
/// dropped. An empty result tells the caller to fall back to the title.
pub fn branch_slug(slug: &str) -> String {
    let mut out = String::new();
    for c in slug.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out: String = out.trim_matches('-').chars().take(MAX_BRANCH_SLUG_LENGTH).collect();
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// The slug of `name` before any fallback: NFKD-folded, lower case,
/// non-alphanumerics folded to `-`, trimmed, at most [`MAX_FOLDER_LENGTH`]
/// characters.
fn slug_core(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.nfkd().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            continue;
        }
        if let Some(pinyin) = pinyin::ToPinyin::to_pinyin(&ch) {
            if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
            slug.push_str(pinyin.plain());
            continue;
        }
        if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let mut slug: String = slug.chars().take(MAX_FOLDER_LENGTH).collect();
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// The folder name for a Bot called `name`, given the folders already taken:
/// `code-steward`, `code-steward-2`, `code-steward-3`, …
pub fn unique_folder_slug(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let base = folder_slug(name);
    if !taken(&base) {
        return base;
    }
    let mut suffix = 2;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
        suffix += 1;
        if suffix > 1000 {
            // A thousand collisions means something else is wrong; stop
            // rather than spin.
            return format!("{base}-{suffix}");
        }
    }
}

/// A ULID: 48 bits of millisecond timestamp, 80 bits of randomness, encoded
/// as 26 Crockford base-32 characters. Lexicographic order is time order.
pub fn new_ulid() -> String {
    let mut bytes = [0u8; 16];
    // 16 random bytes; the ULID only needs 10 of them.
    let random = uuid::Uuid::new_v4();
    bytes[6..].copy_from_slice(&random.as_bytes()[..10]);
    ulid_from_millis(chrono::Utc::now().timestamp_millis().max(0), bytes)
}

/// The ULID for a given timestamp and random bytes. Split out so the
/// ordering property can be tested without waiting for the clock.
fn ulid_from_millis(millis: i64, random: [u8; 16]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let millis = millis.max(0) as u64;
    let mut bytes = random;
    bytes[..6].copy_from_slice(&millis.to_be_bytes()[2..]);

    let mut out = String::with_capacity(26);
    // 26 base-32 characters carry 130 bits; the leading 10 bits are zero.
    let mut value = 0u128;
    for byte in bytes {
        value = (value << 8) | byte as u128;
    }
    for index in (0..26).rev() {
        let shift = index * 5;
        let index_value = ((value >> shift) & 0x1f) as usize;
        out.push(ALPHABET[index_value] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_slug_lowercases_and_dashes_separators() {
        assert_eq!(folder_slug("Code Steward"), "code-steward");
        assert_eq!(folder_slug("代码管家"), "dai-ma-guan-jia");
        assert_eq!(folder_slug("  hello--world  "), "hello-world");
    }

    #[test]
    fn folder_slug_folds_accents_and_drops_punctuation() {
        assert_eq!(folder_slug("Café Bot"), "cafe-bot");
        assert_eq!(folder_slug("bot!!"), "bot");
    }

    #[test]
    fn folder_slug_never_returns_empty() {
        assert_eq!(folder_slug(""), "bot");
        assert_eq!(folder_slug("!!!"), "bot");
        assert_eq!(folder_slug("   "), "bot");
    }

    #[test]
    fn title_slug_is_the_same_without_the_fallback() {
        assert_eq!(title_slug("Login timeout"), "login-timeout");
        assert_eq!(title_slug("改登录超时"), "gai-deng-lu-chao-shi");
        // No fallback: a title with nothing slug-worthy stays empty, so the
        // caller can leave it out of the name instead of calling it a bot.
        assert_eq!(title_slug("!!!"), "");
        assert_eq!(title_slug("   "), "");
    }

    #[test]
    fn branch_slug_cleans_without_transliterating_han() {
        assert_eq!(branch_slug("limit-bot-reply-length"), "limit-bot-reply-length");
        assert_eq!(branch_slug("  Limit Bot Reply  "), "limit-bot-reply");
        assert_eq!(branch_slug("limit_bot.reply"), "limit-bot-reply");
        // Han characters are dropped, not turned into pinyin: if nothing
        // English survives the caller falls back to the title instead.
        assert_eq!(branch_slug("限制回复长度"), "");
        assert_eq!(branch_slug("中文-abc"), "abc");
        // Not an ASCII word: trimming and the length cap leave no trailing dash.
        assert_eq!(branch_slug("!!!"), "");
        assert_eq!(branch_slug(&"a".repeat(40)).len(), 32);
        let long = format!("{}-tail", "b".repeat(31));
        assert!(!branch_slug(&long).ends_with('-'));
    }

    #[test]
    fn folder_slug_avoids_windows_reserved_names() {
        assert_eq!(folder_slug("con"), "con-bot");
        assert_eq!(folder_slug("LPT1"), "lpt1-bot");
        // Only the exact reserved name is escaped; `console` is fine.
        assert_eq!(folder_slug("console"), "console");
    }

    #[test]
    fn folder_slug_is_truncated_to_forty_characters() {
        let long = "a".repeat(60);
        let slug = folder_slug(&long);
        assert_eq!(slug.len(), 40);
        // …and truncation never leaves a trailing dash.
        let dashed = format!("{}-{}", "b".repeat(39), "tail");
        assert!(!folder_slug(&dashed).ends_with('-'));
    }

    #[test]
    fn unique_folder_slug_counts_up_on_collision() {
        let mut taken = vec!["code-steward".to_string(), "code-steward-2".to_string()];
        assert_eq!(
            unique_folder_slug("Code Steward", |candidate| taken.iter().any(|t| t == candidate)),
            "code-steward-3"
        );
        taken.push("code-steward-3".to_string());
        assert_eq!(
            unique_folder_slug("Code Steward", |candidate| taken.iter().any(|t| t == candidate)),
            "code-steward-4"
        );
    }

    #[test]
    fn ulid_is_26_characters_and_sorts_by_time() {
        let first = new_ulid();
        let second = new_ulid();
        assert_eq!(first.len(), 26);
        assert!(first.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(first, second);
    }

    #[test]
    fn ulid_orders_by_timestamp() {
        let random = [7u8; 16];
        let early = ulid_from_millis(1_700_000_000_000, random);
        let late = ulid_from_millis(1_700_000_000_001, random);
        assert!(early < late);
    }

    #[test]
    fn bot_id_and_ticket_id_have_their_prefixes() {
        assert!(new_bot_id().starts_with("bot_"));
        assert_eq!(ticket_id(12), "NIA-12");
    }
}
