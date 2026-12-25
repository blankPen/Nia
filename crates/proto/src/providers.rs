//! Which agents Nia signs in to and how: the rules every app's provider
//! settings follow (desktop Settings → Providers, the phone's Providers), so
//! the platforms offer the same sign-ins, labels and switching. Pure.

use crate::HarnessId;

/// The providers nia can sign into, in display order: (harness, name, CLI
/// command — named in the empty-state copy, nia settings.agents.tsx
/// `PROVIDERS`). Every agent with a login of its own is here; what each one
/// supports is documented engine-side (`agent_accounts` module docs).
pub const PROVIDERS: [(HarnessId, &str, &str); 10] = [
    (HarnessId::ClaudeCode, "Claude Code", "claude"),
    (HarnessId::Codex, "Codex", "codex"),
    (HarnessId::Cursor, "Cursor", "cursor-agent"),
    (HarnessId::Antigravity, "Antigravity", "Antigravity"),
    (HarnessId::Grok, "Grok", "grok login"),
    (HarnessId::Devin, "Devin", "devin auth login"),
    (HarnessId::Opencode, "OpenCode", "opencode auth login"),
    (HarnessId::Pi, "Pi", "pi"),
    (HarnessId::Hermes, "Hermes", "hermes auth add"),
    (HarnessId::Muse, "Muse Code", "muse login"),
];

/// Whether `harness` has an Accounts section (and sign-in flow). Pure.
pub fn signs_in(harness: HarnessId) -> bool {
    PROVIDERS
        .iter()
        .any(|(provider, _, _)| *provider == harness)
}

pub fn provider_name(harness: HarnessId) -> &'static str {
    if harness == HarnessId::Fx {
        return "fx";
    }
    PROVIDERS
        .iter()
        .find(|(provider, _, _)| *provider == harness)
        .map_or("this provider", |(_, name, _)| name)
}

/// Whether the provider reports plan usage. One that doesn't shows no meters
/// and no "usage unavailable" note — there is nothing missing. Pure.
pub fn reports_usage(harness: HarnessId) -> bool {
    harness != HarnessId::Fx
}

/// Providers whose agent holds exactly ONE login: once it is connected there
/// is nothing to add. None now — Antigravity keeps each Google account it
/// signs in to as a login of its own, switched like any other agent's.
pub fn keeps_one_login(_harness: HarnessId) -> bool {
    false
}

/// Whether nia switches this agent's logins. Hermes rotates through its
/// own credential pool (listed, never reordered); fx has none.
pub fn switches_accounts(harness: HarnessId) -> bool {
    !matches!(harness, HarnessId::Hermes | HarnessId::Fx)
}

/// A standing note under a provider's Accounts label, for an agent whose
/// accounts work differently. Hermes owns its credential pool: nia lists
/// it and adds to it through Hermes' own CLI, but never switches or removes
/// its entries. Pure.
pub fn provider_note(harness: HarnessId) -> Option<&'static str> {
    match harness {
        HarnessId::Hermes => Some(
            "Hermes manages its own credential pool and rotates through it. Accounts added \
             here go through `hermes auth add`; remove one with `hermes auth remove`.",
        ),
        _ => None,
    }
}

/// One way to add an account: agents that keep a login PER model provider
/// (OpenCode, Pi, Hermes) sign in to a named provider; the rest have one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginOption {
    /// The engine's `provider` param (`None` = the agent's only login).
    pub provider: Option<&'static str>,
    /// Who the user signs in to.
    pub label: &'static str,
}

/// The sign-ins nia offers for `harness`, in button order. Pure.
///
/// For an agent that keeps a login per model provider, these are the
/// providers its own auth supports AND nia can sign in to unattended
/// (engine `agent_accounts::oauth` / `stores` say how): Pi's Claude is the
/// same Claude Pro/Max sign-in Pi's own `/login` runs. Left out: OpenCode's
/// Claude (OpenCode has no Anthropic OAuth — removed upstream, absent from
/// 2.x); Pi's xAI, Kimi, Meta and OpenRouter logins (nia can't tell their
/// accounts apart yet); and Hermes' Claude, Qwen, MiniMax and OpenRouter
/// (not unattended device codes: a pasted code, another CLI's login, a
/// minted API key, unverified). API keys are [`api_key_options`].
pub fn login_options(harness: HarnessId) -> Vec<LoginOption> {
    let option = |provider, label| LoginOption {
        provider: Some(provider),
        label,
    };
    match harness {
        HarnessId::Opencode => vec![
            option("openai", "ChatGPT"),
            option("github-copilot", "GitHub Copilot"),
        ],
        HarnessId::Pi => vec![
            option("openai-codex", "ChatGPT"),
            option("anthropic", "Claude"),
            option("github-copilot", "GitHub Copilot"),
        ],
        HarnessId::Hermes => vec![
            option("openai-codex", "ChatGPT"),
            option("nous", "Nous Portal"),
            option("xai-oauth", "xAI"),
        ],
        _ => vec![LoginOption {
            provider: None,
            label: provider_name(harness),
        }],
    }
}

/// A provider an agent reaches with an API key Nia can add for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiKeyOption {
    /// The agent's own id for the provider: its store key (Pi's and
    /// OpenCode's `auth.json`) or Hermes' pool / `hermes auth add` name.
    pub provider: &'static str,
    /// Who issues the key ("OpenRouter", "OpenAI").
    pub label: &'static str,
}

/// The providers whose API key Nia adds for `harness`, as the agent's own
/// CLI would store it (engine `agent_accounts::api_keys`), each checked
/// with the provider before it's saved. Pure.
pub fn api_key_options(harness: HarnessId) -> Vec<ApiKeyOption> {
    let key = |provider, label| ApiKeyOption { provider, label };
    match harness {
        HarnessId::Pi | HarnessId::Opencode => vec![
            key("anthropic", "Anthropic"),
            key("openai", "OpenAI"),
            key("openrouter", "OpenRouter"),
            key("google", "Google Gemini"),
            key("xai", "xAI"),
            key("deepseek", "DeepSeek"),
        ],
        HarnessId::Hermes => vec![
            key("anthropic", "Anthropic"),
            key("openai-api", "OpenAI"),
            key("openrouter", "OpenRouter"),
            key("gemini", "Google Gemini"),
            key("xai", "xAI"),
            key("deepseek", "DeepSeek"),
        ],
        _ => Vec::new(),
    }
}

/// The API key Nia adds for `provider` of `harness`, if it adds one.
pub fn api_key_option(harness: HarnessId, provider: &str) -> Option<ApiKeyOption> {
    api_key_options(harness)
        .into_iter()
        .find(|option| option.provider == provider)
}

/// Whether `harness` keeps one login PER model provider (OpenCode, Pi,
/// Hermes): its accounts show grouped by provider, each group with its own
/// account in use, and a run uses the account of its model's provider.
/// Every other agent has one group: its own. Pure.
pub fn groups_by_provider(harness: HarnessId) -> bool {
    matches!(
        harness,
        HarnessId::Opencode | HarnessId::Pi | HarnessId::Hermes
    )
}

/// The sign-in nia offers for `provider` of `harness`, if it offers one.
pub fn login_option(harness: HarnessId, provider: &str) -> Option<LoginOption> {
    login_options(harness)
        .into_iter()
        .find(|option| option.provider == Some(provider))
}

/// What a provider group of a per-provider agent is called (its heading in
/// Settings, the model picker's "<name> account"): the provider its models
/// come from — "ChatGPT" for the ChatGPT-only `openai-codex`, "OpenAI" for
/// `openai` (ChatGPT sign-ins and API keys alike), "Anthropic" for
/// `anthropic` (Claude sign-ins and API keys). An id nia doesn't know
/// reads as its words. Pure.
pub fn account_group_label(harness: HarnessId, provider: &str) -> String {
    let known = match provider {
        "openai-codex" => "ChatGPT",
        "openai" | "openai-api" => "OpenAI",
        "anthropic" => "Anthropic",
        "github-copilot" | "copilot" => "GitHub Copilot",
        "nous" => "Nous Portal",
        "xai" | "xai-oauth" => "xAI",
        "openrouter" => "OpenRouter",
        "google" | "gemini" => "Google Gemini",
        "google-gemini-cli" => "Gemini",
        "groq" => "Groq",
        "deepseek" => "DeepSeek",
        "mistral" => "Mistral",
        "kimi-coding" => "Kimi",
        "qwen-oauth" => "Qwen",
        "minimax-oauth" => "MiniMax",
        "meta" => "Meta",
        "vercel" | "vercel-ai-gateway" => "Vercel AI Gateway",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    if let Some(option) = login_option(harness, provider) {
        return option.label.to_string();
    }
    provider
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The list's last row: connect the first account, or add another. Pure.
pub fn add_account_label(harness: HarnessId, empty: bool) -> String {
    if empty {
        format!("Connect a {} account", provider_name(harness))
    } else {
        "Add account".to_string()
    }
}

/// [`add_account_label`] for one [`LoginOption`]: a per-provider sign-in
/// names its provider ("Connect ChatGPT", "Add GitHub Copilot account"). Pure.
pub fn add_option_label(harness: HarnessId, option: LoginOption, empty: bool) -> String {
    match option.provider {
        None => add_account_label(harness, empty),
        Some(_) if empty => format!("Connect {}", option.label),
        Some(_) => format!("Add {} account", option.label),
    }
}

// ── Credential providers ───────────────────────────────────────────────────

/// Credentials a credential store can hold. Logins (`codex`, `claude`,
/// `grok`, …) are one account's sign-in; `*-key` providers are the user's
/// own API keys, one vendor's each, used by every agent that reaches that
/// vendor.
///
/// The cloud vault that used to hold these is gone; the enum stays because
/// it is the wire's spelling of a credential provider, and the agent rules
/// below still name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VaultProvider {
    /// ChatGPT sign-in (a `codex login` token set).
    Codex,
    /// Claude subscription sign-in for Claude Code.
    Claude,
    /// GitHub App user token (device flow).
    Github,
    /// The user's own Anthropic API key.
    AnthropicKey,
    /// The user's own OpenAI API key.
    OpenaiKey,
    /// The user's own OpenRouter API key.
    OpenrouterKey,
    /// The user's own Google Gemini API key.
    GeminiKey,
    /// The user's own xAI API key.
    XaiKey,
    /// The user's own DeepSeek API key.
    DeepseekKey,
    /// The user's own Vercel AI Gateway API key.
    AiGatewayKey,
    /// The user's own Meta API key (Muse Code's `META_API_KEY`).
    MetaKey,
    /// A Cursor user API key: minted by Cursor's own browser sign-in (named
    /// and expiring) or pasted from cursor.com/settings.
    CursorKey,
    /// A GitHub Copilot sign-in: the GitHub token of Copilot's editor app
    /// (device flow), which agents exchange for Copilot sessions themselves.
    Copilot,
    /// A Devin sign-in: the long-lived key (and its servers) Devin's own
    /// browser sign-in writes to `credentials.toml`.
    Devin,
    /// A Grok (xAI) sign-in: the OIDC token set `grok login` writes.
    Grok,
    /// Hermes' xAI sign-in (`hermes auth add xai-oauth`): its own xAI OAuth
    /// grant (API scopes).
    XaiOauth,
    /// Hermes' Nous Portal sign-in.
    Nous,
    /// Antigravity's Google sign-in.
    Antigravity,
    /// Muse Code's Meta sign-in: its long-lived access token, used until it
    /// expires (Muse mints its model keys from it).
    Muse,
}

impl VaultProvider {
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == value)
    }

    pub const ALL: [VaultProvider; 19] = [
        VaultProvider::Codex,
        VaultProvider::Claude,
        VaultProvider::Github,
        VaultProvider::AnthropicKey,
        VaultProvider::OpenaiKey,
        VaultProvider::OpenrouterKey,
        VaultProvider::GeminiKey,
        VaultProvider::XaiKey,
        VaultProvider::DeepseekKey,
        VaultProvider::AiGatewayKey,
        VaultProvider::MetaKey,
        VaultProvider::CursorKey,
        VaultProvider::Copilot,
        VaultProvider::Devin,
        VaultProvider::Grok,
        VaultProvider::XaiOauth,
        VaultProvider::Nous,
        VaultProvider::Antigravity,
        VaultProvider::Muse,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            VaultProvider::Codex => "codex",
            VaultProvider::Claude => "claude",
            VaultProvider::Github => "github",
            VaultProvider::AnthropicKey => "anthropic-key",
            VaultProvider::OpenaiKey => "openai-key",
            VaultProvider::OpenrouterKey => "openrouter-key",
            VaultProvider::GeminiKey => "gemini-key",
            VaultProvider::XaiKey => "xai-key",
            VaultProvider::DeepseekKey => "deepseek-key",
            VaultProvider::AiGatewayKey => "ai-gateway-key",
            VaultProvider::MetaKey => "meta-key",
            VaultProvider::CursorKey => "cursor-key",
            VaultProvider::Copilot => "copilot",
            VaultProvider::Devin => "devin",
            VaultProvider::Grok => "grok",
            VaultProvider::XaiOauth => "xai-oauth",
            VaultProvider::Nous => "nous",
            VaultProvider::Antigravity => "antigravity",
            VaultProvider::Muse => "muse",
        }
    }

    /// A pasted API key (`{key}` material), as opposed to a sign-in.
    pub fn is_api_key(self) -> bool {
        self.as_str().ends_with("-key")
    }


}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_provider_agents_group_and_offer_a_sign_in_per_provider() {
        for harness in [HarnessId::Opencode, HarnessId::Pi, HarnessId::Hermes] {
            assert!(groups_by_provider(harness), "{harness:?}");
            assert!(
                login_options(harness).iter().all(|o| o.provider.is_some()),
                "{harness:?} names each provider"
            );
            assert!(!api_key_options(harness).is_empty(), "{harness:?}");
        }
        for harness in [HarnessId::ClaudeCode, HarnessId::Codex, HarnessId::Grok] {
            assert!(!groups_by_provider(harness), "{harness:?}");
            assert!(api_key_options(harness).is_empty(), "{harness:?}");
        }
        let pi: Vec<_> = login_options(HarnessId::Pi)
            .iter()
            .map(|o| (o.provider.unwrap(), o.label))
            .collect();
        assert_eq!(
            pi,
            [
                ("openai-codex", "ChatGPT"),
                ("anthropic", "Claude"),
                ("github-copilot", "GitHub Copilot")
            ]
        );
        let hermes: Vec<_> = login_options(HarnessId::Hermes)
            .iter()
            .map(|o| o.provider.unwrap())
            .collect();
        assert_eq!(hermes, ["openai-codex", "nous", "xai-oauth"]);
        // OpenCode has no Claude sign-in of its own: none offered.
        assert!(login_option(HarnessId::Opencode, "anthropic").is_none());
        let copilot = login_option(HarnessId::Pi, "github-copilot").unwrap();
        assert_eq!(
            add_option_label(HarnessId::Pi, copilot, false),
            "Add GitHub Copilot account"
        );
        assert_eq!(
            add_option_label(HarnessId::Pi, copilot, true),
            "Connect GitHub Copilot"
        );
        assert!(api_key_option(HarnessId::Hermes, "openai").is_none());
        assert!(api_key_option(HarnessId::Hermes, "openai-api").is_some());
    }

    #[test]
    fn provider_groups_are_named_for_the_provider() {
        assert_eq!(
            account_group_label(HarnessId::Pi, "openai-codex"),
            "ChatGPT"
        );
        assert_eq!(account_group_label(HarnessId::Opencode, "openai"), "OpenAI");
        assert_eq!(account_group_label(HarnessId::Pi, "anthropic"), "Anthropic");
        assert_eq!(
            account_group_label(HarnessId::Hermes, "github-copilot"),
            "GitHub Copilot"
        );
        assert_eq!(account_group_label(HarnessId::Hermes, "xai-oauth"), "xAI");
        assert_eq!(
            account_group_label(HarnessId::Hermes, "gemini"),
            "Google Gemini"
        );
        assert_eq!(
            account_group_label(HarnessId::Hermes, "my-local_llm"),
            "My Local Llm"
        );
    }
}
