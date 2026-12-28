//! Feishu channel adapter for Bot messages and lark-cli event integration.

use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;

use nia_bot::{AttachmentRef, ChannelBinding, ChannelCapabilities, ChannelKind, ChannelUser, InboundEvent, OutboundMessage, ReplyTarget};

use super::channel_host::{ChannelAdapter, ChannelError};

/// Pinned lark-cli release installed into Nia's own data directory. The
/// system-wide `lark-cli` (and its `~/.lark-cli` credentials) is never used.
const LARK_CLI_VERSION: &str = "1.0.101";
const LARK_CLI_NAME: &str = "lark-cli";

struct LarkCliArchive {
    asset: String,
    entry: &'static str,
    sha256: &'static str,
}

fn lark_cli_archive() -> Result<LarkCliArchive, ChannelError> {
    let (platform, sha256) = if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
        ("darwin-arm64", "c59d07d9de7e3179c29129c2d5334abc6820b2ae656d99f60b0a653c835e58d8")
    } else if cfg!(target_os = "macos") && cfg!(target_arch = "x86_64") {
        ("darwin-amd64", "c87827a0fc615465d40a891b21cc1699da882bd567691b1a757fe2cbb4865c2b")
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "aarch64") {
        ("linux-arm64", "0d464632c2ab595c454de36f42f0d85d7e2f26dbc5254cd863effaabc0fcba8a")
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        ("linux-amd64", "39bdfb5e290bd81061117b66d994f2cdf160a23139ee7bb2e01301c4e3253334")
    } else if cfg!(target_os = "linux") && cfg!(target_arch = "riscv64") {
        ("linux-riscv64", "6d7168975dc5dbce6c9c10f9dc4ff104dc9355064243d163d516b80bcb2f6191")
    } else if cfg!(target_os = "windows") && cfg!(target_arch = "x86_64") {
        ("windows-amd64", "3263e8368bd24c8ec523cd4757b23cff0c8c78de11d9b77cf7eb41c7d22bffde")
    } else if cfg!(target_os = "windows") && cfg!(target_arch = "aarch64") {
        ("windows-arm64", "bb8528320d4af5ff1b284ca20f82a7e4c077f99646d0c20f1335fc4e6bdef888")
    } else {
        return Err(ChannelError::Failed("lark-cli is not available for this platform".into()));
    };
    let extension = if cfg!(windows) { "zip" } else { "tar.gz" };
    Ok(LarkCliArchive {
        asset: format!("{LARK_CLI_NAME}-{LARK_CLI_VERSION}-{platform}.{extension}"),
        entry: if cfg!(windows) { "lark-cli.exe" } else { "lark-cli" },
        sha256,
    })
}

/// The built-in lark-cli entry when it is already installed.
pub(crate) fn lark_cli_installed() -> Option<PathBuf> {
    let archive = lark_cli_archive().ok()?;
    nia_harness::archive_install::installed_entry_with_marker(
        LARK_CLI_NAME,
        LARK_CLI_VERSION,
        archive.entry,
        archive.sha256,
    )
}

#[derive(Clone)]
enum LarkCliInstall {
    Idle,
    Downloading,
    Failed { message: String, at: Instant },
}

fn lark_cli_install_state() -> &'static Mutex<LarkCliInstall> {
    static STATE: OnceLock<Mutex<LarkCliInstall>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LarkCliInstall::Idle))
}

fn lock_lark_cli_install() -> std::sync::MutexGuard<'static, LarkCliInstall> {
    lark_cli_install_state().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Kick off the built-in lark-cli download in the background. Safe to call
/// repeatedly; failed attempts retry after a short cooldown.
pub(crate) fn spawn_lark_cli_install() {
    if lark_cli_installed().is_some() {
        return;
    }
    {
        let mut state = lock_lark_cli_install();
        match &*state {
            LarkCliInstall::Downloading => return,
            LarkCliInstall::Failed { at, .. } if at.elapsed() < Duration::from_secs(60) => return,
            _ => {}
        }
        *state = LarkCliInstall::Downloading;
    }
    tokio::spawn(async move {
        let result = download_lark_cli().await;
        let mut state = lock_lark_cli_install();
        *state = match result {
            Ok(_) => LarkCliInstall::Idle,
            Err(error) => {
                tracing::warn!(target: "nia::bot", %error, "background lark-cli install failed");
                LarkCliInstall::Failed { message: error.to_string(), at: Instant::now() }
            }
        };
    });
}

/// Return the built-in lark-cli path, starting a background download when it
/// is not installed yet. Never waits for the download.
fn builtin_lark_cli() -> Result<PathBuf, ChannelError> {
    if let Some(path) = lark_cli_installed() {
        return Ok(path);
    }
    spawn_lark_cli_install();
    let state = lock_lark_cli_install().clone();
    Err(match state {
        LarkCliInstall::Failed { message, at } if at.elapsed() < Duration::from_secs(60) => {
            ChannelError::Failed(format!(
                "内置 lark-cli 下载失败，稍后自动重试：{}",
                message.chars().take(200).collect::<String>()
            ))
        }
        _ => ChannelError::Failed("内置 lark-cli 正在后台下载，请稍后重试".into()),
    })
}

async fn download_lark_cli() -> Result<PathBuf, ChannelError> {
    if let Some(path) = lark_cli_installed() {
        return Ok(path);
    }
    let archive = lark_cli_archive()?;
    let mirror = format!(
        "https://registry.npmmirror.com/-/binary/lark-cli/v{LARK_CLI_VERSION}/{}",
        archive.asset
    );
    let github = format!(
        "https://github.com/larksuite/cli/releases/download/v{LARK_CLI_VERSION}/{}",
        archive.asset
    );
    let mut last_error = String::new();
    for url in [github, mirror] {
        let release = nia_harness::archive_install::VerifiedRelease {
            name: LARK_CLI_NAME,
            version: LARK_CLI_VERSION,
            url: &url,
            entry: archive.entry,
            sha512: None,
            sha256: Some(archive.sha256),
            marker: archive.sha256,
        };
        match nia_harness::archive_install::install_verified(&release, "lark-cli", |_| async {
            Ok::<(), nia_harness::HarnessError>(())
        }).await {
            Ok(path) => {
                tracing::info!(target: "nia::bot", path = %path.display(), "built-in lark-cli installed");
                return Ok(path);
            }
            Err(error) => {
                tracing::warn!(target: "nia::bot", %url, %error, "lark-cli download failed");
                last_error = error.to_string();
            }
        }
    }
    Err(ChannelError::Failed(format!(
        "lark-cli install failed: {}",
        last_error.chars().take(300).collect::<String>()
    )))
}

/// Readiness of the built-in lark-cli for the settings screen. Triggers a
/// background download when it is missing.
pub(crate) fn lark_cli_status() -> serde_json::Value {
    if lark_cli_installed().is_some() {
        return serde_json::json!({ "state": "ready", "version": LARK_CLI_VERSION });
    }
    spawn_lark_cli_install();
    let state = lock_lark_cli_install().clone();
    match state {
        LarkCliInstall::Failed { message, at } if at.elapsed() < Duration::from_secs(60) => {
            serde_json::json!({ "state": "failed", "version": LARK_CLI_VERSION, "error": message })
        }
        _ => serde_json::json!({ "state": "downloading", "version": LARK_CLI_VERSION }),
    }
}

/// Nia-owned root for lark-cli's config, cache and encrypted secrets, kept
/// away from the user's system-wide `~/.lark-cli`.
fn lark_cli_state_root() -> Result<PathBuf, ChannelError> {
    let non_empty = |key: &str| std::env::var_os(key).filter(|value| !value.is_empty());
    if let Some(dir) = non_empty("NIA_DATA_DIR") {
        return Ok(PathBuf::from(dir).join("lark-cli"));
    }
    #[cfg(windows)]
    {
        if let Some(dir) = non_empty("LOCALAPPDATA") {
            return Ok(PathBuf::from(dir).join("Nia").join("lark-cli"));
        }
        if let Some(home) = non_empty("USERPROFILE") {
            return Ok(PathBuf::from(home).join("AppData").join("Local").join("Nia").join("lark-cli"));
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = non_empty("HOME") {
            return Ok(PathBuf::from(home).join(".nia").join("lark-cli"));
        }
    }
    Err(ChannelError::Failed("cannot locate Nia data directory for lark-cli".into()))
}

/// A lark-cli command with every path lark-cli derives from the home or config
/// directory redirected into Nia's own state root.
pub(crate) fn lark_cli_command(binary: &Path) -> Result<tokio::process::Command, ChannelError> {
    let root = lark_cli_state_root()?;
    let home = root.join("home");
    let config = root.join("config");
    std::fs::create_dir_all(&home)
        .and_then(|_| std::fs::create_dir_all(&config))
        .map_err(|error| ChannelError::Failed(format!("lark-cli state directory: {error}")))?;
    let mut command = tokio::process::Command::new(binary);
    command
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("LARKSUITE_CLI_CONFIG_DIR", &config)
        .env("LARKSUITE_CLI_NO_UPDATE_NOTIFIER", "1")
        .env("LARKSUITE_CLI_NO_SKILLS_NOTIFIER", "1");
    #[cfg(not(windows))]
    {
        command
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_DATA_HOME", home.join(".local").join("share"))
            .env("XDG_STATE_HOME", home.join(".local").join("state"));
    }
    #[cfg(windows)]
    {
        command
            .env("APPDATA", home.join("AppData").join("Roaming"))
            .env("LOCALAPPDATA", home.join("AppData").join("Local"));
    }
    Ok(command)
}

/// Configure the same lark-cli profile used by the event consumer. The
/// secret travels through stdin and is then owned by lark-cli's credential
/// store, so the event path does not need a tenant key or a raw HTTP token.
pub async fn configure_lark_cli(app_id: &str, app_secret: &str) -> Result<(), ChannelError> {
    let binary = builtin_lark_cli()?;
    let mut child = lark_cli_command(&binary)?
        .args(["config", "init", "--app-id", app_id.trim(), "--app-secret-stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| ChannelError::Failed(format!("lark-cli config: {error}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(format!("{}\n", app_secret.trim()).as_bytes()).await
            .map_err(|error| ChannelError::Failed(format!("lark-cli config input: {error}")))?;
    }
    let output = child.wait_with_output().await
        .map_err(|error| ChannelError::Failed(format!("lark-cli config wait: {error}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(240).collect::<String>();
        return Err(ChannelError::Failed(if detail.is_empty() { "lark-cli could not save Feishu credentials".into() } else { detail }));
    }
    Ok(())
}

/// Whether the isolated lark-cli config already has this app. Used by channel
/// startup to restore saved binding credentials without re-running the
/// validating `config init` on every supervisor tick.
fn lark_cli_config_has_app(app_id: &str) -> bool {
    let Ok(root) = lark_cli_state_root() else { return false; };
    let Ok(text) = std::fs::read_to_string(root.join("config").join("config.json")) else { return false; };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return false; };
    value.get("apps").and_then(serde_json::Value::as_array).is_some_and(|apps| {
        apps.iter().any(|app| {
            app.get("appId").and_then(serde_json::Value::as_str).is_some_and(|id| id.eq_ignore_ascii_case(app_id.trim()))
        })
    })
}

pub async fn probe_lark_cli() -> Result<(), ChannelError> {
    let binary = builtin_lark_cli()?;
    let output = lark_cli_command(&binary)?
        .args(["auth", "status", "--json"])
        .output().await
        .map_err(|error| ChannelError::Failed(format!("lark-cli auth status: {error}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(240).collect::<String>();
        return Err(ChannelError::Failed(if detail.is_empty() { "lark-cli Feishu authorization is unavailable".into() } else { detail }));
    }
    let body: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| ChannelError::Failed(format!("lark-cli auth status JSON: {error}")))?;
    let available = body.pointer("/identities/bot/available").and_then(serde_json::Value::as_bool).unwrap_or(false);
    if !available {
        return Err(ChannelError::Failed(body.pointer("/identities/bot/message").and_then(serde_json::Value::as_str)
            .unwrap_or("lark-cli Feishu bot authorization is not ready").into()));
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct FeishuAdapter;

/// Convert a Feishu v2 message event into the platform-neutral ingress model.
/// Signature verification and HTTP acknowledgement belong to the transport
/// layer. This function is pure and therefore easy to exercise with fixtures.
pub fn parse_message_event(binding_id: &str, payload: &serde_json::Value) -> Result<InboundEvent, ChannelError> {
    let event_id = payload.get("event_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/header/event_id").and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu event_id missing".into()))?;
    let tenant_id = payload.pointer("/header/tenant_key").and_then(serde_json::Value::as_str).map(str::to_owned);
    if payload.get("type").and_then(serde_json::Value::as_str) == Some("card.action.trigger")
        || payload.pointer("/header/event_type").and_then(serde_json::Value::as_str) == Some("card.action.trigger") {
        let conversation_id = payload.get("chat_id").and_then(serde_json::Value::as_str)
            .or_else(|| payload.pointer("/event/open_chat_id")
            .or_else(|| payload.pointer("/event/context/open_chat_id"))
            .and_then(serde_json::Value::as_str))
            .ok_or_else(|| ChannelError::Failed("Feishu card chat_id missing".into()))?;
        let sender_id = payload.get("sender_id").and_then(serde_json::Value::as_str)
            .or_else(|| payload.pointer("/event/operator/open_id").and_then(serde_json::Value::as_str))
            .unwrap_or("unknown");
        let action = payload.get("action").cloned()
            .or_else(|| payload.pointer("/event/action/value").cloned())
            .unwrap_or(serde_json::Value::Null);
        let text = format!("[Feishu 卡片操作] {}", serde_json::to_string(&action).unwrap_or_default());
        let message_id = payload.get("message_id").and_then(serde_json::Value::as_str)
            .or_else(|| payload.pointer("/event/open_message_id").and_then(serde_json::Value::as_str))
            .map(str::to_owned);
        return Ok(InboundEvent {
            event_id: event_id.into(), binding_id: binding_id.into(), channel: ChannelKind::Feishu,
            tenant_id,
            sender: ChannelUser { id: sender_id.into(), display_name: None },
            reply_target: ReplyTarget { conversation_id: conversation_id.into(), message_id, thread_id: None },
            text, attachments: Vec::new(), direct: false, mentioned: true, received_at: chrono::Utc::now(),
        });
    }
    let message_id = payload.get("message_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.get("id").and_then(serde_json::Value::as_str))
        .or_else(|| payload.pointer("/event/message/message_id").and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu message_id missing".into()))?;
    let conversation_id = payload.get("chat_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_id")
        .or_else(|| payload.pointer("/event/open_chat_id"))
        .or_else(|| payload.pointer("/event/context/open_chat_id"))
        .and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu chat_id missing".into()))?;
    let sender_id = payload.get("sender_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/sender/sender_id/open_id").and_then(serde_json::Value::as_str))
        .unwrap_or("unknown");
    let content = payload.get("content").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/content").and_then(serde_json::Value::as_str));
    let text = if payload.get("content").is_some() {
        content.unwrap_or_default().trim().to_owned()
    } else {
        content
        .and_then(|content| serde_json::from_str::<serde_json::Value>(content).ok())
        .and_then(|content| content.get("text").and_then(serde_json::Value::as_str).map(str::to_owned))
        .unwrap_or_default()
    };
    let attachments = payload.pointer("/event/message/content").and_then(serde_json::Value::as_str)
        .and_then(|content| serde_json::from_str::<serde_json::Value>(content).ok())
        .into_iter()
        .flat_map(|content| ["image_key", "file_key"].into_iter().filter_map(move |key| {
            content.get(key).and_then(serde_json::Value::as_str).map(|id| AttachmentRef {
                id: id.to_owned(), name: content.get("file_name").and_then(serde_json::Value::as_str).map(str::to_owned),
                mime_type: None, size: None,
            })
        }))
        .collect::<Vec<_>>();
    let direct = payload.get("chat_type").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_type").and_then(serde_json::Value::as_str))
        .map(|kind| kind == "p2p" || kind == "direct").unwrap_or(false);
    let mentioned = payload.get("mentions").and_then(serde_json::Value::as_array)
        .or_else(|| payload.pointer("/event/message/mentions").and_then(serde_json::Value::as_array))
        .is_some_and(|mentions| !mentions.is_empty())
        || text.contains("@Bot") || text.contains("@bot");
    let thread_id = payload.get("root_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/root_id").and_then(serde_json::Value::as_str))
        .map(str::to_owned);
    Ok(InboundEvent { event_id: event_id.into(), binding_id: binding_id.into(), channel: ChannelKind::Feishu,
        tenant_id,
        sender: ChannelUser { id: sender_id.into(), display_name: None },
        reply_target: ReplyTarget { conversation_id: conversation_id.into(), message_id: Some(message_id.into()), thread_id },
        text, attachments, direct, mentioned, received_at: chrono::Utc::now() })
}

pub fn resolve_binding_id(store: &nia_bot::BotStore, payload: &serde_json::Value) -> Result<String, ChannelError> {
    let conversation_id = payload.get("chat_id").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_id").and_then(serde_json::Value::as_str))
        .ok_or_else(|| ChannelError::Failed("feishu chat_id missing".into()))?;
    let tenant_id = payload.pointer("/header/tenant_key").and_then(serde_json::Value::as_str).unwrap_or_default();
    let direct = payload.get("chat_type").and_then(serde_json::Value::as_str)
        .or_else(|| payload.pointer("/event/message/chat_type").and_then(serde_json::Value::as_str))
        .is_some_and(|kind| kind == "p2p" || kind == "direct");
    let bindings = store.all_channel_bindings().map_err(|error| ChannelError::Failed(format!("list Feishu bindings: {error}")))?;
    let candidates = bindings.into_iter().filter(|binding| {
        binding.enabled && binding.channel == ChannelKind::Feishu
            && (binding.tenant_id.is_empty() || tenant_id.is_empty() || binding.tenant_id == tenant_id)
            && if direct { true } else { binding.conversation_id == conversation_id }
    }).collect::<Vec<_>>();
    if direct {
        let mut bot_ids = candidates.iter().map(|binding| binding.bot_id.as_str()).collect::<Vec<_>>();
        bot_ids.sort_unstable();
        bot_ids.dedup();
        if bot_ids.len() > 1 {
            return Err(ChannelError::Failed("multiple Bots accept Feishu direct messages; configure one direct binding".into()));
        }
        return candidates.iter()
            .find(|binding| binding.conversation_id.is_empty())
            .or_else(|| candidates.first())
            .cloned()
            .map(|binding| binding.id)
            .ok_or_else(|| ChannelError::Failed("no Bot is configured to accept Feishu direct messages".into()));
    }
    candidates.into_iter().find(|binding| !binding.conversation_id.is_empty())
        .map(|binding| binding.id)
        .ok_or_else(|| ChannelError::Failed("this Feishu group is not configured for a Bot".into()))
}

/// Parse and claim an event in one operation. A duplicate returns `Ok(None)`
/// and must still be acknowledged by the transport.
pub fn ingest_message(
    store: &nia_bot::BotStore,
    binding_id: &str,
    payload: &serde_json::Value,
) -> Result<Option<InboundEvent>, ChannelError> {
    let event = parse_message_event(binding_id, payload)?;
    let admitted = store.admits_inbound_event(&event)
        .map_err(|error| ChannelError::Failed(format!("admit feishu event: {error}")))?;
    if !admitted {
        return Ok(None);
    }
    let claimed = store.claim_inbound_event(&event)
        .map_err(|error| ChannelError::Failed(format!("claim feishu event: {error}")))?;
    if !claimed { return Ok(None); }
    Ok(Some(event))
}

/// Forward a claimed Feishu message into the Bot home chat. The Bot remains
/// responsible for admission, planning and ticket creation.
pub fn forward_to_bot(deps: &super::BotDeps, event: &InboundEvent) -> Result<(), ChannelError> {
    let binding = deps.bot.store().channel_binding(&event.binding_id)
        .map_err(|error| ChannelError::Failed(format!("read Feishu binding: {error}")))?
        .ok_or_else(|| ChannelError::Failed("binding is missing".into()))?;
    let bot_id = deps.bot.store().bot_id_for_channel_binding(&event.binding_id)
        .map_err(|error| ChannelError::Failed(format!("find bound Bot: {error}")))?
        .ok_or_else(|| ChannelError::Failed("binding is disabled or missing".into()))?;
    let bot = deps.bot.store().bot(&bot_id)
        .map_err(|error| ChannelError::Failed(format!("read Bot: {error}")))?
        .ok_or_else(|| ChannelError::Failed("bound Bot missing".into()))?;
    let home = bot.home_chat_id.ok_or_else(|| ChannelError::Failed("Bot home chat missing".into()))?;
    let defaults = match (binding.default_project.as_deref(), binding.default_branch.as_deref()) {
        (Some(project), Some(branch)) => format!("\n默认项目：{project}\n默认分支：{branch}"),
        (Some(project), None) => format!("\n默认项目：{project}"),
        (None, Some(branch)) => format!("\n默认分支：{branch}"),
        (None, None) => String::new(),
    };
    let header = format!(
        "[Feishu 消息，用户 {}，事件 {}]{}\n",
        event.sender.id, event.event_id, defaults
    );
    let message_id = deps.doc_host
        .queue_bot_inbound(&home, &header, event)
        .map_err(|error| ChannelError::Failed(format!("queue Bot message: {error}")))?;
    // 记住这条入站消息的回复路由：原生前台答完后按原会话/线程回写渠道；
    // `direct` 决定群聊场景不召回私人偏好。写失败不影响入站本身。
    let route = nia_bot::ChannelReplyRoute {
        message_id,
        binding_id: event.binding_id.clone(),
        conversation_id: event.reply_target.conversation_id.clone(),
        reply_message_id: event.reply_target.message_id.clone(),
        thread_id: event.reply_target.thread_id.clone(),
        direct: event.direct,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(error) = deps.bot.store().record_channel_reply_route(&route) {
        tracing::warn!(target: "nia::bot", %error, "feishu: cannot record reply route");
    }
    // Acknowledgement is sent through Outbox and keeps the original thread
    // reference.  The eventual Bot report can then be correlated by the
    // platform even when the user never opens the worker session.
    let ack = OutboundMessage {
        binding_id: event.binding_id.clone(),
        channel: ChannelKind::Feishu,
        target: event.reply_target.clone(),
        text: "消息已送达 Bot 主会话。".into(),
        attachments: Vec::new(),
        content: None,
        kind: "inbound-ack".into(),
        idempotency_key: format!("feishu-ack:{}", event.event_id),
    };
    deps.bot.store().enqueue_outbox(&ack)
        .map(|_| ())
        .map_err(|error| ChannelError::Failed(format!("queue Feishu acknowledgement: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_feishu_message_to_neutral_event() {
        let payload = serde_json::json!({
            "header": {"event_id": "evt-1"},
            "event": {"sender": {"sender_id": {"open_id": "ou_1"}},
                "message": {"message_id": "om_1", "chat_id": "oc_1", "chat_type": "p2p", "root_id": "om_root",
                    "content": "{\"text\":\"@Bot fix it\"}"}}
        });
        let event = parse_message_event("binding-1", &payload).expect("event");
        assert_eq!(event.event_id, "evt-1");
        assert_eq!(event.text, "@Bot fix it");
        assert_eq!(event.reply_target.thread_id.as_deref(), Some("om_root"));
    }

    #[test]
    fn parses_lark_cli_flat_message_event() {
        let payload = serde_json::json!({
            "event_id": "evt-flat",
            "message_id": "om-flat",
            "chat_id": "oc-flat",
            "chat_type": "p2p",
            "sender_id": "ou-user",
            "sender_type": "user",
            "content": "帮我开一个 Issue",
            "message_type": "text"
        });
        let event = parse_message_event("binding-1", &payload).expect("flat event");
        assert_eq!(event.event_id, "evt-flat");
        assert_eq!(event.reply_target.conversation_id, "oc-flat");
        assert_eq!(event.text, "帮我开一个 Issue");
        assert!(event.direct);
    }

    #[test]
    fn ingest_is_idempotent() {
        let store = nia_bot::BotStore::open_in_memory().expect("store");
        let now = chrono::Utc::now();
        store.upsert_channel_binding(&nia_bot::ChannelBinding {
            id: "binding".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "tenant".into(), conversation_id: "oc_1".into(), app_id: None, app_secret: None, credentials_configured: false, mode: nia_bot::ChannelMode::Direct,
            enabled: true, allowed_users: vec!["ou_1".into()], admin_users: Vec::new(),
            default_project: None, default_branch: None, notify_progress: true, notify_delivery: true,
            created_at: now, updated_at: now,
        }).expect("binding");
        let payload = serde_json::json!({ "header": {"event_id": "evt-1", "tenant_key": "tenant"}, "event": {
            "sender": {"sender_id": {"open_id": "ou_1"}}, "message": {
                "message_id": "om_1", "chat_id": "oc_1", "chat_type": "p2p", "content": "{\"text\":\"hi\"}" }}});
        assert!(ingest_message(&store, "binding", &payload).expect("first").is_some());
        assert!(ingest_message(&store, "binding", &payload).expect("second").is_none());
    }

    #[test]
    fn resolves_binding_from_tenant_and_conversation() {
        let store = nia_bot::BotStore::open_in_memory().expect("store");
        let now = chrono::Utc::now();
        store.upsert_channel_binding(&nia_bot::ChannelBinding {
            id: "binding".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "tenant".into(), conversation_id: "chat".into(), app_id: None, app_secret: None, credentials_configured: false, mode: nia_bot::ChannelMode::All,
            enabled: true, allowed_users: Vec::new(), admin_users: Vec::new(), default_project: None,
            default_branch: None, notify_progress: true, notify_delivery: true, created_at: now, updated_at: now,
        }).expect("binding");
        let payload = serde_json::json!({ "header": { "tenant_key": "tenant" }, "event": { "message": { "chat_id": "chat" } } });
        assert_eq!(resolve_binding_id(&store, &payload).expect("binding"), "binding");
    }

    #[test]
    fn resolves_direct_message_without_tenant_or_conversation_binding() {
        let store = nia_bot::BotStore::open_in_memory().expect("store");
        let now = chrono::Utc::now();
        store.upsert_channel_binding(&nia_bot::ChannelBinding {
            id: "direct".into(), bot_id: "bot".into(), channel: ChannelKind::Feishu,
            tenant_id: "".into(), conversation_id: "".into(), app_id: None, app_secret: None,
            credentials_configured: false, mode: nia_bot::ChannelMode::Mention, enabled: true,
            allowed_users: Vec::new(), admin_users: Vec::new(), default_project: None,
            default_branch: None, notify_progress: true, notify_delivery: true,
            created_at: now, updated_at: now,
        }).expect("binding");
        let payload = serde_json::json!({
            "event_id": "evt-direct", "message_id": "om-direct", "chat_id": "oc-direct",
            "chat_type": "p2p", "sender_id": "ou-user", "content": "hello"
        });
        assert_eq!(resolve_binding_id(&store, &payload).expect("direct binding"), "direct");
    }

    #[test]
    fn parses_card_action_with_an_admitted_thread_target() {
        let payload = serde_json::json!({
            "header": {"event_id": "action-1", "tenant_key": "tenant", "event_type": "card.action.trigger"},
            "event": {"open_chat_id": "chat", "open_message_id": "message",
                "operator": {"open_id": "ou_1"}, "action": {"value": {"ticketId": "NIA-1", "version": 3}}}
        });
        let event = parse_message_event("binding", &payload).expect("card action");
        assert_eq!(event.sender.id, "ou_1");
        assert!(event.mentioned);
        assert!(event.text.contains("ticketId"));
        assert_eq!(event.reply_target.message_id.as_deref(), Some("message"));
    }

    #[test]
    fn preserves_platform_attachment_as_a_reference() {
        let payload = serde_json::json!({
            "header": {"event_id": "evt-file", "tenant_key": "tenant"},
            "event": {"sender": {"sender_id": {"open_id": "ou_1"}}, "message": {
                "message_id": "om-file", "chat_id": "oc-file", "chat_type": "p2p",
                "content": "{\"file_key\":\"file-1\",\"file_name\":\"notes.txt\"}"
            }}
        });
        let event = parse_message_event("binding", &payload).expect("file event");
        assert_eq!(event.attachments.len(), 1, "file_name is a label, not a second attachment");
        assert_eq!(event.attachments[0].id, "file-1");
        assert_eq!(event.attachments[0].name.as_deref(), Some("notes.txt"));
    }

    #[test]
    fn parses_image_message_into_a_single_attachment_reference() {
        let payload = serde_json::json!({
            "header": {"event_id": "evt-img", "tenant_key": "tenant"},
            "event": {"sender": {"sender_id": {"open_id": "ou_1"}}, "message": {
                "message_id": "om-img", "chat_id": "oc-img", "chat_type": "p2p",
                "content": "{\"image_key\":\"img-1\"}"
            }}
        });
        let event = parse_message_event("binding", &payload).expect("image event");
        assert_eq!(event.attachments.len(), 1);
        assert_eq!(event.attachments[0].id, "img-1");
        assert!(event.attachments[0].name.is_none());
    }

    fn outbound(conversation_id: &str, thread_id: Option<&str>) -> OutboundMessage {
        OutboundMessage {
            binding_id: "feishu-direct".into(),
            channel: ChannelKind::Feishu,
            target: ReplyTarget {
                conversation_id: conversation_id.into(),
                message_id: None,
                thread_id: thread_id.map(str::to_owned),
            },
            text: "hi".into(),
            attachments: Vec::new(),
            content: None,
            kind: "ticket-progress".into(),
            idempotency_key: "k1".into(),
        }
    }

    #[test]
    fn send_args_refuse_an_empty_chat_target() {
        for target in [outbound("", None), outbound("   ", None)] {
            let error = send_command_args(&target).expect_err("empty target must not reach lark-cli");
            assert!(error.to_string().contains("missing delivery target"), "{error}");
        }
    }

    #[test]
    fn send_args_carry_the_chat_id_or_reply_to_the_thread() {
        let args = send_command_args(&outbound("oc_dm_chat", None)).expect("chat target");
        assert_eq!(&args[..4], ["im", "+messages-send", "--chat-id", "oc_dm_chat"]);
        assert!(args.iter().any(|arg| arg == "--text=hi"), "{args:?}");

        let reply = send_command_args(&outbound("", Some("om_root"))).expect("thread target");
        assert_eq!(
            &reply[..6],
            ["im", "+messages-reply", "--message-id", "om_root", "--reply-in-thread", "--text=hi"],
            "{reply:?}"
        );

        // An empty thread id is not a target: fall back to the chat id.
        let fallback = send_command_args(&outbound("oc_dm_chat", Some("  "))).expect("chat fallback");
        assert_eq!(&fallback[..4], ["im", "+messages-send", "--chat-id", "oc_dm_chat"]);
    }
}

/// Build the lark-cli arguments for one outbound message. Kept pure so target
/// validation is tested without invoking the CLI.
fn send_command_args(message: &OutboundMessage) -> Result<Vec<String>, ChannelError> {
    let markdown = message.content.as_ref().and_then(|content| content.markdown.as_deref())
        .or_else(|| message.content.as_ref().and_then(|content| content.card.as_ref()).map(|card| card.body.as_str()));
    let text = markdown.unwrap_or(&message.text);
    let mut args = vec!["im".to_owned()];
    let thread_id = message.target.thread_id.as_deref().map(str::trim).filter(|id| !id.is_empty());
    if let Some(thread_id) = thread_id {
        args.extend(["+messages-reply".into(), "--message-id".into(), thread_id.to_owned(), "--reply-in-thread".into()]);
    } else {
        // lark-cli rejects `+messages-send` without --chat-id/--user-id. Catch
        // the empty target here instead of spawning the CLI to fail it.
        let chat_id = message.target.conversation_id.trim();
        if chat_id.is_empty() {
            return Err(ChannelError::Failed(
                "missing delivery target: --chat-id is empty and no thread message id is set".into(),
            ));
        }
        args.extend(["+messages-send".into(), "--chat-id".into(), chat_id.to_owned()]);
    }
    args.push(format!("--{}={}", if markdown.is_some() { "markdown" } else { "text" }, text));
    args.extend(["--idempotency-key".into(), message.idempotency_key.clone(), "--as".into(), "bot".into(), "--json".into()]);
    Ok(args)
}

#[async_trait]
impl ChannelAdapter for FeishuAdapter {
    fn kind(&self) -> ChannelKind { ChannelKind::Feishu }

    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities { direct_message: true, group_message: true, mention: true,
            thread_reply: true, rich_text: true, cards: true, choices: true,
            attachments_in: true, attachments_out: false, idempotency: true,
            max_text_length: Some(30_000), ..Default::default() }
    }

    async fn start(&self, binding: ChannelBinding) -> Result<(), ChannelError> {
        if let (Some(app_id), Some(app_secret)) = (binding.app_id.as_deref(), binding.app_secret.as_deref())
            && !lark_cli_config_has_app(app_id)
        {
            configure_lark_cli(app_id, app_secret).await?;
        }
        probe_lark_cli().await?;
        Ok(())
    }

    async fn send(&self, message: OutboundMessage) -> Result<(), ChannelError> {
        let args = send_command_args(&message)?;
        let binary = builtin_lark_cli()?;
        let output = lark_cli_command(&binary)?.args(&args).output().await
            .map_err(|error| ChannelError::Failed(format!("lark-cli send: {error}")))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().chars().take(300).collect::<String>();
            return Err(ChannelError::Failed(if detail.is_empty() { "lark-cli Feishu send failed".into() } else { detail }));
        }
        Ok(())
    }

    async fn stop(&self, _binding_id: &str) -> Result<(), ChannelError> { Ok(()) }
}
