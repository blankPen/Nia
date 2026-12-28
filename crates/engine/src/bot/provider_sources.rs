//! 从本机已有代理配置里发现可用的原生前台模型供应商候选。
//!
//! 只读取用户显式配置的 API key / 网关 token / base URL 与模型名：
//! - Claude Code：`~/.claude/settings.json` 与 `settings.local.json` 的 `env`
//!   （`ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY` / `ANTHROPIC_BASE_URL` / 模型字段），
//!   不读 `~/.claude/.credentials.json`，不复用订阅 OAuth 凭据。
//! - Codex：`~/.codex/config.toml` 的 `model` / `[model_providers.*]` 与
//!   `~/.codex/auth.json` 的 `OPENAI_API_KEY`；**绝不读取** `auth.json` 的 `tokens`
//!   （ChatGPT 订阅 OAuth）。
//! - CCSwitch：`~/.cc-switch/cc-switch.db` 的 `providers` 表，当前使用的排前面。
//! - Magpie：`~/.config/magpie/gateway.json` 的本地 Anthropic 兼容网关地址，
//!   配合 `applied.json` / Claude 配置里的模型与 token。
//!
//! 候选里的密钥只留在内存；给 RPC/UI 的视图只有后 4 位 hint。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use nia_proto::bot::NativeProvider;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// 给界面展示的候选：不含密钥本身。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCandidateView {
    pub id: String,
    /// `claude-code` | `codex` | `cc-switch` | `magpie`
    pub source: String,
    pub label: String,
    pub provider: NativeProvider,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub has_credential: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_hint: Option<String>,
}

/// 检测到的候选（带密钥，进程内使用）。
#[derive(Debug, Clone)]
pub struct ProviderCandidate {
    pub id: String,
    pub source: String,
    pub label: String,
    pub provider: NativeProvider,
    pub model: String,
    pub base_url: Option<String>,
    pub credential: Option<String>,
}

impl ProviderCandidate {
    pub fn view(&self) -> ProviderCandidateView {
        ProviderCandidateView {
            id: self.id.clone(),
            source: self.source.clone(),
            label: self.label.clone(),
            provider: self.provider,
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            has_credential: self.credential.is_some(),
            credential_hint: self.credential.as_deref().map(key_hint),
        }
    }

    /// 密钥槽位名：基于候选 id，重命名/更新不会丢凭据。
    pub fn credential_slot(&self) -> String {
        format!("frontdesk-{}", self.id.trim_start_matches("prov_"))
    }
}

fn key_hint(secret: &str) -> String {
    let chars: Vec<char> = secret.trim().chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 4 {
        return "••••".into();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("••••{tail}")
}

/// 本机配置文件位置；测试里指向临时目录。
#[derive(Debug, Clone, Default)]
pub struct ProviderLocations {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub cc_switch: Option<PathBuf>,
    pub magpie: Option<PathBuf>,
}

impl ProviderLocations {
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".claude")));
        let codex = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".codex")));
        let cc_switch = home.as_ref().map(|home| home.join(".cc-switch"));
        let magpie = std::env::var_os("XDG_CONFIG_HOME")
            .map(|dir| PathBuf::from(dir).join("magpie"))
            .or_else(|| home.as_ref().map(|home| home.join(".config").join("magpie")));
        Self { claude, codex, cc_switch, magpie }
    }
}

/// 检测本机所有可用的原生前台供应商候选。
pub fn detect_provider_candidates() -> Vec<ProviderCandidate> {
    detect_candidates(&ProviderLocations::from_env())
}

pub fn detect_candidates(locations: &ProviderLocations) -> Vec<ProviderCandidate> {
    let mut raw: Vec<Raw> = Vec::new();
    let claude_layers = locations
        .claude
        .as_deref()
        .and_then(read_claude_settings_layers)
        .unwrap_or_default();
    for layer in &claude_layers {
        if let Some(candidate) = claude_candidate(layer) {
            raw.push(candidate);
        }
    }
    if let Some(codex) = locations.codex.as_deref() {
        if let Some(candidate) = read_codex(codex) {
            raw.push(candidate);
        }
    }
    if let Some(cc) = locations.cc_switch.as_deref() {
        raw.extend(read_cc_switch(cc));
    }
    if let Some(magpie) = locations.magpie.as_deref() {
        if let Some(candidate) = read_magpie(magpie, &claude_layers) {
            raw.push(candidate);
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let base_key = item.base_url.as_deref().unwrap_or("").trim_end_matches('/').to_lowercase();
        let fingerprint = format!(
            "{:?}|{}|{}|{}",
            item.provider,
            base_key,
            item.model.to_lowercase(),
            item.credential.as_deref().unwrap_or("")
        );
        if !seen.insert(fingerprint) {
            continue;
        }
        let id = candidate_id(&item.source, &item.label, &item.provider, item.base_url.as_deref(), &item.model);
        out.push(ProviderCandidate {
            id,
            source: item.source,
            label: item.label,
            provider: item.provider,
            model: item.model,
            base_url: item.base_url,
            credential: item.credential,
        });
    }
    out
}

struct Raw {
    source: String,
    label: String,
    provider: NativeProvider,
    model: String,
    base_url: Option<String>,
    credential: Option<String>,
}

fn candidate_id(
    source: &str,
    label: &str,
    provider: &NativeProvider,
    base_url: Option<&str>,
    model: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    hasher.update(b"\0");
    hasher.update(label.as_bytes());
    hasher.update(b"\0");
    hasher.update(format!("{provider:?}").as_bytes());
    hasher.update(b"\0");
    hasher.update(base_url.unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(model.as_bytes());
    let digest = hasher.finalize();
    format!(
        "prov_{:x}",
        digest[..4].iter().fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
    )
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn apply_claude_settings(env: &mut HashMap<String, String>, value: &Value) {
    if let Some(map) = value.get("env").and_then(Value::as_object) {
        for (key, value) in map {
            if let Some(text) = value.as_str().map(str::trim).filter(|text| !text.is_empty()) {
                env.insert(key.clone(), text.to_string());
            }
        }
    }
    if let Some(model) = value
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        env.insert("__model".into(), model.to_string());
    }
}

/// Claude Code 的 env 层：第一层是 settings.json 叠加 settings.local.json（后者优先），
/// 若 main 与合并结果不同，再附上仅 settings.json 的一层作为备选（本地覆盖可能指向
/// 已失效的本地代理地址，调用方会跳过不可达端点，或回退到这层）。
fn read_claude_settings_layers(dir: &Path) -> Option<Vec<HashMap<String, String>>> {
    let main = read_json(&dir.join("settings.json"));
    let local = read_json(&dir.join("settings.local.json"));
    if main.is_none() && local.is_none() {
        return None;
    }
    let mut main_env: HashMap<String, String> = HashMap::new();
    if let Some(value) = &main {
        apply_claude_settings(&mut main_env, value);
    }
    let mut merged = main_env.clone();
    if let Some(value) = &local {
        apply_claude_settings(&mut merged, value);
    }
    let mut layers = vec![merged.clone()];
    if main.is_some() && main_env != merged {
        layers.push(main_env);
    }
    Some(layers)
}

fn claude_model(env: &HashMap<String, String>) -> Option<String> {
    [
        "ANTHROPIC_MODEL",
        "__model",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL",
    ]
    .iter()
    .find_map(|key| env.get(*key).cloned())
}

fn claude_candidate(env: &HashMap<String, String>) -> Option<Raw> {
    let credential = env
        .get("ANTHROPIC_AUTH_TOKEN")
        .or_else(|| env.get("ANTHROPIC_API_KEY"))
        .cloned();
    let base_url = env.get("ANTHROPIC_BASE_URL").cloned();
    let model = claude_model(env)?;
    // 没有显式 API key 的不收（不能拿订阅 OAuth 顶替）。
    let credential = credential?;
    Some(Raw {
        source: "claude-code".into(),
        label: format!("Claude Code · {model}"),
        provider: NativeProvider::Anthropic,
        model,
        base_url,
        credential: Some(credential),
    })
}

fn read_codex(dir: &Path) -> Option<Raw> {
    let config = std::fs::read_to_string(dir.join("config.toml")).ok()?;
    let auth = read_json(&dir.join("auth.json"));
    parse_codex(&config, auth.as_ref(), "codex", "Codex")
}

/// 解析 Codex 的 config.toml + auth.json。只认 `OPENAI_API_KEY`，不碰 `tokens`。
fn parse_codex(config_text: &str, auth: Option<&Value>, source: &str, prefix: &str) -> Option<Raw> {
    let config: toml::Value = config_text.parse().ok()?;
    let model = config
        .get("model")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|model| !model.is_empty())?
        .to_string();
    let provider_id = config
        .get("model_provider")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or("openai");
    let entry = config
        .get("model_providers")
        .and_then(|value| value.as_table())
        .and_then(|table| table.get(provider_id))
        .and_then(|value| value.as_table());
    let base_url = entry
        .and_then(|table| table.get("base_url"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    let env_key = entry
        .and_then(|table| table.get("env_key"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let inline = entry
        .and_then(|table| table.get("experimental_bearer_token"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    let provider = match base_url.as_deref() {
        Some(url) if !url.to_lowercase().contains("api.openai.com") => NativeProvider::OpenAiCompat,
        _ => NativeProvider::OpenAi,
    };
    let env_credential = env_key
        .and_then(|key| std::env::var(key).ok())
        .map(|secret| secret.trim().to_string())
        .filter(|secret| !secret.is_empty());
    let mut credential = inline.or(env_credential);
    if credential.is_none() && provider == NativeProvider::OpenAi {
        // 官方 OpenAI 才用 auth.json 的 OPENAI_API_KEY；tokens 是订阅 OAuth，绝不读取。
        credential = auth
            .and_then(|auth| auth.get("OPENAI_API_KEY"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_string);
    }
    if credential.is_none() && base_url.is_none() {
        return None;
    }
    Some(Raw {
        source: source.into(),
        label: format!("{prefix} · {model}"),
        provider,
        model,
        base_url,
        credential,
    })
}

fn read_cc_switch(dir: &Path) -> Vec<Raw> {
    let db = dir.join("cc-switch.db");
    if !db.is_file() {
        return Vec::new();
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let conn = match rusqlite::Connection::open_with_flags(&db, flags) {
        Ok(conn) => conn,
        Err(error) => {
            tracing::debug!(target: "bot.providers", %error, "open cc-switch db failed");
            return Vec::new();
        }
    };
    // 只收当前启用的 provider：历史 / 已停用（is_current = 0）的配置可能仍留着
    // 已下架的模型名，自动挑选时不能拿它当候选。
    let mut statement = match conn.prepare(
        "SELECT app_type, name, settings_config FROM providers \
         WHERE COALESCE(is_current, 0) != 0 ORDER BY is_current DESC, sort_index ASC",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            tracing::debug!(target: "bot.providers", %error, "query cc-switch providers failed");
            return Vec::new();
        }
    };
    let rows = match statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    }) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (app_type, name, config_text) = row;
        let Some(config) = serde_json::from_str::<Value>(&config_text).ok() else { continue; };
        let raw = (|| -> Option<Raw> {
            match app_type.as_str() {
                "claude" => {
                    let mut env = HashMap::new();
                    if let Some(map) = config.get("env").and_then(Value::as_object) {
                        for (key, value) in map {
                            if let Some(text) = value.as_str().map(str::trim).filter(|text| !text.is_empty()) {
                                env.insert(key.clone(), text.to_string());
                            }
                        }
                    }
                    let mut raw = claude_candidate(&env);
                    if let Some(raw) = raw.as_mut() {
                        raw.source = "cc-switch".into();
                        raw.label = format!("CCSwitch · {name} · {}", raw.model);
                    }
                    raw
                }
                "codex" => {
                    let config_toml = config.get("config").and_then(Value::as_str).unwrap_or("");
                    let auth = config.get("auth");
                    let mut raw = parse_codex(config_toml, auth, "cc-switch", "CCSwitch")?;
                    raw.label = format!("CCSwitch · {name} · {}", raw.model);
                    Some(raw)
                }
                "hermes" => {
                    let base_url = config
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|url| !url.is_empty())
                        .map(str::to_string)?;
                    let credential = config
                        .get("api_key")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(str::to_string);
                    let model = config
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            config
                                .get("models")
                                .and_then(Value::as_array)
                                .and_then(|models| models.first())
                                .and_then(|model| {
                                    model
                                        .as_str()
                                        .or_else(|| model.get("id").and_then(Value::as_str))
                                        .or_else(|| model.get("name").and_then(Value::as_str))
                                })
                                .map(str::to_string)
                        })?;
                    Some(Raw {
                        source: "cc-switch".into(),
                        label: format!("CCSwitch · {name} · {model}"),
                        provider: NativeProvider::OpenAiCompat,
                        model,
                        base_url: Some(base_url),
                        credential,
                    })
                }
                _ => None,
            }
        })();
        if let Some(raw) = raw {
            out.push(raw);
        }
    }
    out
}

/// Magpie 的 `providers.json` 里被标成 `off: true`（或同组全部成员都已停用）的
/// 模型不能作为前台候选。模型名可能是 `provider/model`、`group/name` 或裸模型名。
fn magpie_model_disabled(model: &str, providers: &Value) -> bool {
    let list = providers.get("providers").and_then(Value::as_array);
    let is_off = |provider: &str| -> Option<bool> {
        let list = list?;
        let entry = list
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_str) == Some(provider))?;
        Some(entry.get("off").and_then(Value::as_bool).unwrap_or(false))
    };
    if let Some((prefix, rest)) = model.split_once('/') {
        if prefix == "group" {
            let groups = providers.get("groups");
            let group = groups.and_then(|groups| match groups {
                Value::Array(items) => items
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(rest)),
                Value::Object(map) => map.get(rest),
                _ => None,
            });
            if let Some(group) = group {
                let disabled = group
                    .get("off")
                    .and_then(Value::as_array)
                    .map(|off| {
                        off.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect::<HashSet<_>>()
                    })
                    .unwrap_or_default();
                let members: Vec<&str> = group
                    .get("members")
                    .and_then(Value::as_array)
                    .map(|members| {
                        members
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|member| !disabled.contains(*member))
                            .collect()
                    })
                    .unwrap_or_default();
                if !members.is_empty() {
                    return members.iter().all(|member| magpie_model_disabled(member, providers));
                }
            }
            // 没有分组信息时，group/ 不是供应商 id，不能按未停用处理。
            return false;
        }
        if let Some(off) = is_off(prefix) {
            return off;
        }
        // 带命名空间的模型也可能直接等于某个 provider 的 models 条目。
    }
    let Some(list) = list else {
        return false;
    };
    let mut matched = false;
    let mut all_off = true;
    for entry in list {
        let owns = entry
            .get("models")
            .and_then(Value::as_array)
            .is_some_and(|models| {
                models.iter().any(|item| {
                    item.as_str().or_else(|| item.get("id").and_then(Value::as_str))
                        == Some(model)
                })
            });
        if owns {
            matched = true;
            let off = entry.get("off").and_then(Value::as_bool).unwrap_or(false);
            if !off {
                all_off = false;
            }
        }
    }
    matched && all_off
}

fn read_magpie(dir: &Path, claude_layers: &[HashMap<String, String>]) -> Option<Raw> {
    let gateway = read_json(&dir.join("gateway.json"))?;
    let addr = gateway
        .get("addr")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|addr| !addr.is_empty())?;
    let base_url = if addr.starts_with("http://") || addr.starts_with("https://") {
        addr.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", addr.trim_end_matches('/'))
    };
    let applied = read_json(&dir.join("applied.json"));
    let model = applied
        .as_ref()
        .and_then(|applied| applied.get("claude"))
        .and_then(|claude| claude.get("fields"))
        .and_then(|fields| fields.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .or_else(|| claude_layers.iter().find_map(claude_model))?;
    // 已停用（off: true）的供应商不能作为前台候选：它指向的模型不可用。
    if let Some(providers) = read_json(&dir.join("providers.json"))
        && magpie_model_disabled(&model, &providers)
    {
        tracing::debug!(target: "bot.providers", %model, "skip disabled magpie provider");
        return None;
    }
    // 本地网关的 token：优先复用 Claude 配置里指向同一网关的 token
    // （任意一层，例如 settings.json 与 settings.local.json 指向不同地址时），
    // 其次看环境变量。没有 token 也保留候选，UI 会提示补凭据。
    let credential = claude_layers
        .iter()
        .find(|layer| {
            layer
                .get("ANTHROPIC_BASE_URL")
                .map(|url| url.trim_end_matches('/'))
                == Some(base_url.as_str())
        })
        .and_then(|layer| {
            layer
                .get("ANTHROPIC_AUTH_TOKEN")
                .or_else(|| layer.get("ANTHROPIC_API_KEY"))
                .cloned()
        })
        .or_else(|| {
            std::env::var("MAGPIE_API_KEY")
                .ok()
                .map(|secret| secret.trim().to_string())
                .filter(|secret| !secret.is_empty())
        });
    Some(Raw {
        source: "magpie".into(),
        label: format!("Magpie 网关 · {model}"),
        provider: NativeProvider::Anthropic,
        model,
        base_url: Some(base_url),
        credential,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn detects_claude_codex_ccswitch_magpie_without_leaking_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let claude = home.join(".claude");
        fs::create_dir_all(&claude).unwrap();
        fs::write(
            claude.join("settings.json"),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://gateway.example/anthropic",
                    "ANTHROPIC_AUTH_TOKEN": "sk-ant-secret-1234",
                    "ANTHROPIC_MODEL": "claude-sonnet-4-5"
                }
            })
            .to_string(),
        )
        .unwrap();
        // 订阅 OAuth 文件存在也不该被读取或产生候选。
        fs::write(claude.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"oauth"}}"#).unwrap();

        let codex = home.join(".codex");
        fs::create_dir_all(&codex).unwrap();
        fs::write(
            codex.join("config.toml"),
            r#"
model = "gpt-5"
model_provider = "openai"

[model_providers.openai]
base_url = "https://api.openai.com/v1"
env_key = "CODEX_TEST_UNUSED_ENV"
"#,
        )
        .unwrap();
        fs::write(
            codex.join("auth.json"),
            json!({
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": "sk-openai-key-5678",
                "tokens": {"access_token": "must-not-appear"}
            })
            .to_string(),
        )
        .unwrap();

        let cc = home.join(".cc-switch");
        fs::create_dir_all(&cc).unwrap();
        let conn = rusqlite::Connection::open(cc.join("cc-switch.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, settings_config TEXT, is_current INTEGER, sort_index INTEGER);
             CREATE INDEX idx_providers ON providers(is_current, sort_index);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "p1",
                "claude",
                "MiniMax",
                json!({"env": {
                    "ANTHROPIC_BASE_URL": "https://api.minimaxi.com/anthropic",
                    "ANTHROPIC_AUTH_TOKEN": "sk-minimax-abcd",
                    "ANTHROPIC_MODEL": "MiniMax-M2"
                }})
                .to_string(),
                1,
                0
            ],
        )
        .unwrap();
        // 已停用的旧 provider（is_current = 0）即使排在前面也不能成为候选。
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                "p0",
                "claude",
                "Stale",
                json!({"env": {
                    "ANTHROPIC_BASE_URL": "https://stale.example/anthropic",
                    "ANTHROPIC_AUTH_TOKEN": "sk-stale-0000",
                    "ANTHROPIC_MODEL": "deepseek-v4-flash[1M]"
                }})
                .to_string(),
                0,
                0
            ],
        )
        .unwrap();
        drop(conn);

        let magpie = home.join(".config/magpie");
        fs::create_dir_all(&magpie).unwrap();
        fs::write(magpie.join("gateway.json"), json!({"addr": "127.0.0.1:3425"}).to_string()).unwrap();
        fs::write(magpie.join("applied.json"), json!({"claude": {"fields": {"model": "group/never-stuck[1m]"}}}).to_string()).unwrap();

        let candidates = detect_candidates(&ProviderLocations {
            claude: Some(claude),
            codex: Some(codex),
            cc_switch: Some(cc),
            magpie: Some(magpie),
        });
        let views: Vec<ProviderCandidateView> = candidates.iter().map(|c| c.view()).collect();
        assert!(views.iter().any(|v| v.source == "claude-code" && v.provider == NativeProvider::Anthropic));
        assert!(views.iter().any(|v| v.source == "codex" && v.model == "gpt-5"));
        assert!(views.iter().any(|v| v.source == "cc-switch" && v.label.contains("MiniMax")));
        assert!(!views.iter().any(|v| v.source == "cc-switch" && v.label.contains("Stale")));
        assert!(candidates.iter().all(|c| c.model != "deepseek-v4-flash[1M]"));
        assert!(views.iter().any(|v| v.source == "magpie" && v.base_url.as_deref() == Some("http://127.0.0.1:3425")));

        let rendered = serde_json::to_string(&views).unwrap();
        assert!(!rendered.contains("sk-ant-secret-1234"));
        assert!(!rendered.contains("sk-openai-key-5678"));
        assert!(!rendered.contains("sk-minimax-abcd"));
        assert!(!rendered.contains("must-not-appear"));
        assert!(rendered.contains("1234"), "hint keeps last 4 chars");
        // OAuth tokens 绝不变成凭据。
        assert!(candidates.iter().all(|c| c.credential.as_deref() != Some("must-not-appear")));
        assert!(candidates.iter().all(|c| c.credential.as_deref() != Some("oauth")));
        let magpie_candidate = candidates.iter().find(|c| c.source == "magpie").unwrap();
        assert!(!magpie_candidate.view().has_credential, "different gateway gets no token");
    }

    #[test]
    fn local_settings_override_keeps_main_layer_and_magpie_reuses_token() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let claude = home.join(".claude");
        fs::create_dir_all(&claude).unwrap();
        fs::write(
            claude.join("settings.json"),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "http://127.0.0.1:3425",
                    "ANTHROPIC_AUTH_TOKEN": "sk-gateway-1234",
                    "ANTHROPIC_MODEL": "group/never-stuck[1m]"
                }
            })
            .to_string(),
        )
        .unwrap();
        // A stale local override pointing at a dead local proxy.
        fs::write(
            claude.join("settings.local.json"),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "http://127.0.0.1:18787/bili/http://127.0.0.1:3425",
                    "ANTHROPIC_AUTH_TOKEN": "sk-gateway-1234"
                }
            })
            .to_string(),
        )
        .unwrap();
        let magpie = home.join(".config/magpie");
        fs::create_dir_all(&magpie).unwrap();
        fs::write(magpie.join("gateway.json"), json!({"addr": "127.0.0.1:3425"}).to_string()).unwrap();
        fs::write(
            magpie.join("applied.json"),
            json!({"claude": {"fields": {"model": "group/never-stuck[1m]"}}}).to_string(),
        )
        .unwrap();

        let layers = read_claude_settings_layers(&claude).unwrap();
        let candidates = detect_candidates(&ProviderLocations {
            claude: Some(claude),
            codex: None,
            cc_switch: None,
            magpie: Some(magpie.clone()),
        });
        let claude_bases: Vec<_> = candidates
            .iter()
            .filter(|c| c.source == "claude-code")
            .filter_map(|c| c.base_url.as_deref())
            .collect();
        assert!(claude_bases.contains(&"http://127.0.0.1:18787/bili/http://127.0.0.1:3425"));
        assert!(claude_bases.contains(&"http://127.0.0.1:3425"));
        // Magpie reuses the token from the layer that actually points at the gateway.
        let magpie_candidate = read_magpie(&magpie, &layers).unwrap();
        assert_eq!(magpie_candidate.base_url.as_deref(), Some("http://127.0.0.1:3425"));
        assert_eq!(magpie_candidate.credential.as_deref(), Some("sk-gateway-1234"));
        // Nothing secret leaks through the view.
        let views: Vec<_> = candidates.iter().map(|c| c.view()).collect();
        assert!(!serde_json::to_string(&views).unwrap().contains("sk-gateway-1234"));
    }

    #[test]
    fn codex_oauth_only_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join(".codex");
        fs::create_dir_all(&codex).unwrap();
        fs::write(codex.join("config.toml"), "model = \"gpt-5\"\n").unwrap();
        fs::write(
            codex.join("auth.json"),
            json!({"auth_mode": "chatgpt", "OPENAI_API_KEY": null, "tokens": {"access_token": "oauth"}}).to_string(),
        )
        .unwrap();
        let locations = ProviderLocations { codex: Some(codex), ..Default::default() };
        assert!(detect_candidates(&locations).is_empty());
    }

    #[test]
    fn skips_disabled_magpie_providers_and_models() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let magpie = home.join(".config/magpie");
        fs::create_dir_all(&magpie).unwrap();
        fs::write(magpie.join("gateway.json"), json!({"addr": "127.0.0.1:3425"}).to_string()).unwrap();
        fs::write(
            magpie.join("providers.json"),
            json!({
                "providers": [
                    {"id": "kimi-code-cn", "off": true, "models": ["k3-256k"]},
                    {"id": "volcengine", "models": ["deepseek-v4.1-flash"]}
                ],
                "groups": [
                    {"id": "all-off", "members": ["kimi-code-cn/k3-256k"]},
                    {"id": "mixed", "members": ["kimi-code-cn/k3-256k", "volcengine/deepseek-v4.1-flash"]}
                ]
            })
            .to_string(),
        )
        .unwrap();

        let disabled = ["kimi-code-cn/k3-256k", "k3-256k", "group/all-off"];
        for model in disabled {
            fs::write(
                magpie.join("applied.json"),
                json!({"claude": {"fields": {"model": model}}}).to_string(),
            )
            .unwrap();
            let candidates = detect_candidates(&ProviderLocations {
                magpie: Some(magpie.clone()),
                ..Default::default()
            });
            assert!(
                candidates.iter().all(|c| c.source != "magpie"),
                "{model} should be skipped"
            );
        }

        for model in ["volcengine/deepseek-v4.1-flash", "group/mixed"] {
            fs::write(
                magpie.join("applied.json"),
                json!({"claude": {"fields": {"model": model}}}).to_string(),
            )
            .unwrap();
            let candidates = detect_candidates(&ProviderLocations {
                magpie: Some(magpie.clone()),
                ..Default::default()
            });
            assert!(
                candidates.iter().any(|c| c.source == "magpie" && c.model == model),
                "{model} should remain a candidate"
            );
        }
    }

    #[test]
    fn local_settings_override_env_and_key_hint_is_short() {
        assert_eq!(key_hint("sk-abcdef"), "••••cdef");
        assert_eq!(key_hint("abcd"), "••••");
        assert_eq!(key_hint(""), "");
    }
}
