//! 原生前台模型与在线模型目录的对齐。
//!
//! 原生前台的 `frontdesk.model` 必须以供应商在线模型目录为唯一真源：
//! - 启动 / 模型目录刷新后 reconcile：失效模型按版本/别名映射到在线模型，或回退到
//!   同 provider 的默认在线模型，并回写配置、记录日志、发系统提示；
//! - 每轮请求前校验并自愈：发现模型不在线时先切换；请求仍因模型不存在失败时
//!   刷新目录、切换可用模型重试一次，失败时在错误里列出当前模型与可用模型。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use nia_frontdesk::model::{ChatModel, ModelError, ModelRequest, ModelStream};
use nia_proto::bot::{FrontDeskRuntime, NativeProvider};
use nia_proto::Bot;
use serde_json::Value;

use crate::bot::{BotHost, native};

const FETCH_TIMEOUT: Duration = Duration::from_secs(6);

/// 一次 reconcile 的结果，供调用方发系统提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileChange {
    pub bot_id: String,
    pub home_chat_id: Option<String>,
    pub old_model: String,
    pub new_model: String,
}

impl ReconcileChange {
    pub fn notice(&self) -> String {
        format!(
            "原生前台模型 `{}` 已不在在线模型目录中，已自动切换为 `{}`。",
            self.old_model, self.new_model
        )
    }
}

/// 模型目录来源抽象：生产走供应商 HTTP 接口，单测注入脚本目录。
#[async_trait]
pub trait CatalogFetcher: Send + Sync {
    async fn fetch(
        &self,
        provider: NativeProvider,
        base_url: Option<&str>,
        credential: Option<&str>,
    ) -> Result<Vec<String>, String>;
}

/// 直接查询供应商的在线 `/models` 接口。
pub struct HttpCatalogFetcher;

#[async_trait]
impl CatalogFetcher for HttpCatalogFetcher {
    async fn fetch(
        &self,
        provider: NativeProvider,
        base_url: Option<&str>,
        credential: Option<&str>,
    ) -> Result<Vec<String>, String> {
        fetch_online_models(provider, base_url, credential).await
    }
}

/// 模型目录的请求地址。Anthropic 用 `/v1/models`（base 已带 `/v1` 时不重复），
/// OpenAI 兼容 / 本地端点用 `{base}/models`。
pub fn models_endpoint(provider: NativeProvider, base_url: Option<&str>) -> String {
    let trimmed = base_url.map(str::trim).filter(|url| !url.is_empty());
    match provider {
        NativeProvider::Anthropic => {
            let base = trimmed.unwrap_or("https://api.anthropic.com").trim_end_matches('/');
            if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            }
        }
        NativeProvider::OpenAi | NativeProvider::OpenAiCompat | NativeProvider::Local => {
            let base = trimmed.unwrap_or("https://api.openai.com/v1").trim_end_matches('/');
            format!("{base}/models")
        }
    }
}

/// 从各家 `/models` 响应里抽出模型 id，保持原顺序并去重。
pub fn parse_model_ids(value: &Value) -> Vec<String> {
    fn push(out: &mut Vec<String>, item: &Value) {
        let id = match item {
            Value::String(text) => Some(text.as_str()),
            Value::Object(map) => ["id", "name", "model"]
                .iter()
                .find_map(|key| map.get(*key).and_then(Value::as_str)),
            _ => None,
        };
        if let Some(id) = id.map(str::trim).filter(|id| !id.is_empty())
            && !out.iter().any(|existing| existing == id)
        {
            out.push(id.to_string());
        }
    }
    let mut out = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                push(&mut out, item);
            }
        }
        Value::Object(map) => {
            let mut found = false;
            for key in ["data", "models"] {
                match map.get(key) {
                    Some(Value::Array(items)) => {
                        found = true;
                        for item in items {
                            push(&mut out, item);
                        }
                    }
                    Some(Value::Object(entries)) => {
                        found = true;
                        for (id, item) in entries {
                            if item.is_object() || item.is_string() {
                                if !out.iter().any(|existing| existing == id) {
                                    out.push(id.clone());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !found {
                push(&mut out, value);
            }
        }
        _ => {}
    }
    out
}

/// 查询供应商在线模型目录。
pub async fn fetch_online_models(
    provider: NativeProvider,
    base_url: Option<&str>,
    credential: Option<&str>,
) -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?;
    let endpoint = models_endpoint(provider, base_url);
    let credential = credential.map(str::trim).filter(|key| !key.is_empty());
    let mut models = Vec::new();
    let mut after_id: Option<String> = None;
    for _ in 0..8 {
        let mut url = endpoint.clone();
        if provider == NativeProvider::Anthropic {
            let limit = "limit=1000";
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(limit);
            if let Some(after) = after_id.as_deref() {
                url.push_str("&after_id=");
                url.push_str(&urlencode(after));
            }
        }
        let mut request = client.get(&url).header("accept", "application/json");
        if provider == NativeProvider::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
            if let Some(key) = credential {
                request = request.header("x-api-key", key);
            }
        }
        if let Some(key) = credential {
            request = request.header("authorization", format!("Bearer {key}"));
        }
        let response = request
            .send()
            .await
            .map_err(|error| format!("查询在线模型目录失败（{url}）：{error}"))?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!(
                "在线模型目录返回 HTTP {}：{}",
                status.as_u16(),
                body.chars().take(300).collect::<String>()
            ));
        }
        let value: Value = serde_json::from_str(&body)
            .map_err(|error| format!("在线模型目录响应不是 JSON：{error}"))?;
        for id in parse_model_ids(&value) {
            if !models.contains(&id) {
                models.push(id);
            }
        }
        if provider != NativeProvider::Anthropic {
            break;
        }
        let has_more = value.get("has_more").and_then(Value::as_bool).unwrap_or(false);
        let last_id = value
            .get("last_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| after_id.clone());
        if !has_more {
            break;
        }
        match last_id {
            Some(id) if after_id.as_deref() != Some(id.as_str()) => after_id = Some(id),
            _ => break,
        }
    }
    Ok(models)
}

fn urlencode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            out.push(ch);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// 同步上下文（引擎装配、创建 Bot）里查询在线目录：网络请求放到独立线程，
/// 避免在 tokio 运行时的线程里创建阻塞运行时。
pub fn fetch_online_models_blocking(
    provider: NativeProvider,
    base_url: Option<&str>,
    credential: Option<&str>,
) -> Result<Vec<String>, String> {
    let provider = provider;
    let base_url = base_url.map(str::to_string);
    let credential = credential.map(str::to_string);
    std::thread::Builder::new()
        .name("nia-frontdesk-catalog".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            runtime.block_on(async {
                tokio::time::timeout(
                    FETCH_TIMEOUT + Duration::from_secs(1),
                    fetch_online_models(provider, base_url.as_deref(), credential.as_deref()),
                )
                .await
                .map_err(|_| "查询在线模型目录超时".to_string())?
            })
        })
        .map_err(|error| error.to_string())?
        .join()
        .map_err(|_| "在线模型目录线程异常退出".to_string())?
}

/// 配置里的模型是否精确出现在在线目录中（模型名大小写敏感，`[1m]` 与 `[1M]`
/// 可能是两个不同的模型）。
pub fn is_model_online(model: &str, online: &[String]) -> bool {
    let model = model.trim();
    online.iter().any(|item| item == model)
}

fn split_suffix(model: &str) -> (&str, Option<&str>) {
    match model.rfind('[') {
        Some(index) if model.ends_with(']') => (&model[..index], Some(&model[index..])),
        _ => (model, None),
    }
}

fn tokens(model: &str) -> Vec<&str> {
    model
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect()
}

fn model_score(configured: &str, candidate: &str) -> i32 {
    let configured_lower = configured.to_lowercase();
    let candidate_lower = candidate.to_lowercase();
    let (configured_base, configured_suffix) = split_suffix(&configured_lower);
    let (candidate_base, candidate_suffix) = split_suffix(&candidate_lower);
    let mut score = if configured_base == candidate_base {
        100
    } else {
        let configured_tokens = tokens(configured_base);
        let candidate_tokens = tokens(candidate_base);
        let common = configured_tokens
            .iter()
            .filter(|token| candidate_tokens.contains(token))
            .count() as i32;
        if common == 0 {
            // 纯前缀相似（例如带日期/版本后缀的别名）。
            let prefix = configured_base
                .chars()
                .zip(candidate_base.chars())
                .take_while(|(left, right)| left == right)
                .count();
            if prefix < 4 {
                return -1;
            }
            (prefix / 2) as i32
        } else {
            common * 10
        }
    };
    if configured_suffix.is_some() && configured_suffix == candidate_suffix {
        score += 5;
        // 同一上下文标记的原始大小写一致更好（`[1M]` 优先于 `[1m]`）。
        let (_, raw_configured) = split_suffix(configured);
        let (_, raw_candidate) = split_suffix(candidate);
        if raw_configured == raw_candidate {
            score += 2;
        }
    }
    score
}

/// 把配置里失效的模型名映射到在线目录里的模型：
/// 精确命中返回 `Ok(None)`；否则按别名/版本相似度挑最佳，找不到相近的就回退到
/// 在线目录的第一个（默认）模型。
pub fn resolve_online_model(configured: &str, online: &[String]) -> Result<Option<String>, String> {
    let configured = configured.trim();
    if online.is_empty() {
        return Err("在线模型目录为空".into());
    }
    if is_model_online(configured, online) {
        return Ok(None);
    }
    if let Some(canonical) = online
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(configured))
    {
        return Ok(Some(canonical.clone()));
    }
    let mut best: Option<(i32, &String)> = None;
    for candidate in online {
        let score = model_score(configured, candidate);
        if score < 0 {
            continue;
        }
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, candidate));
        }
    }
    let chosen = best
        .map(|(_, candidate)| candidate.clone())
        .unwrap_or_else(|| online[0].clone());
    Ok(Some(chosen))
}

/// reconcile 用：配置模型已失效时给新模型，仍在线 / 目录为空时 `None`。
pub fn reconciled_model(configured: &str, online: &[String]) -> Option<String> {
    if online.is_empty() || is_model_online(configured, online) {
        return None;
    }
    resolve_online_model(configured, online).ok().flatten()
}

/// 请求失败是否属于「模型不可用」类错误（可换模型重试）；上下文超长、
/// 鉴权失败等不算。
pub fn needs_heal(error: &ModelError) -> bool {
    if error.is_context_overflow() {
        return false;
    }
    // 只看响应正文/错误细节，不看 `model returned status N:` 这个统一前缀，
    // 否则 `invalid api key` 会因为前缀里的 "model" 被误判成模型不可用。
    let text = match error {
        ModelError::Status { body, .. } => body.to_lowercase(),
        other => other.to_string().to_lowercase(),
    };
    if text.contains("scheduler.select_failed")
        || text.contains("no available model")
        || text.contains("model not found")
        || text.contains("no such model")
    {
        return true;
    }
    if matches!(error, ModelError::Status { status: 404, .. }) {
        return true;
    }
    if !text.contains("model") {
        return false;
    }
    [
        "not found",
        "does not exist",
        "doesn't exist",
        "not exist",
        "invalid",
        "unknown",
        "unsupported",
        "unavailable",
        "deprecated",
        "not available",
        "offline",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// 给失败信息补上当前配置模型与可用模型建议。
pub fn augment_error(
    error: ModelError,
    configured: &str,
    online: Option<&[String]>,
) -> ModelError {
    let suggestion = match online {
        Some(list) if !list.is_empty() => format!(
            "（当前配置模型：{configured}；可用模型：{}）",
            list.join(", ")
        ),
        _ => format!("（当前配置模型：{configured}；可用模型目录暂时无法获取）"),
    };
    match error {
        ModelError::Status { status, body } => ModelError::Status {
            status,
            body: format!("{body}{suggestion}"),
        },
        ModelError::Http(message) => ModelError::Http(format!("{message}{suggestion}")),
        ModelError::Protocol(message) => ModelError::Protocol(format!("{message}{suggestion}")),
        ModelError::Config(message) => ModelError::Config(format!("{message}{suggestion}")),
        ModelError::TruncatedToolCall { tools } => ModelError::TruncatedToolCall { tools },
        error @ (ModelError::NoReply | ModelError::ResponseTimeout) => error,
    }
}

fn persist_model(host: &BotHost, bot_id: &str, new_model: &str) -> bool {
    let store = host.store();
    let Ok(Some(mut latest)) = store.bot(bot_id) else {
        return false;
    };
    let Some(FrontDeskRuntime::Native { model, .. }) = latest.policy.runtime.frontdesk.as_mut()
    else {
        return false;
    };
    if model == new_model {
        return false;
    }
    *model = new_model.to_string();
    latest.updated_at = Utc::now();
    if store.upsert_bot(&latest).is_err() {
        return false;
    }
    host.notify();
    true
}

fn catalog_key(
    provider: NativeProvider,
    base_url: Option<&str>,
    credential: Option<&str>,
) -> String {
    format!(
        "{provider:?}|{}|{}",
        base_url.unwrap_or("").trim_end_matches('/').to_lowercase(),
        credential.unwrap_or("")
    )
}

fn native_config(bot: &Bot) -> Option<(NativeProvider, String, Option<String>, Option<String>)> {
    let Some(FrontDeskRuntime::Native {
        provider,
        model,
        base_url,
        credential,
        ..
    }) = bot.policy.runtime.frontdesk.as_ref()
    else {
        return None;
    };
    Some((
        *provider,
        model.clone(),
        base_url.clone(),
        credential.clone(),
    ))
}

/// 对所有原生前台 Bot 做一次在线目录 reconcile（异步版本，模型目录刷新后调用）。
pub async fn reconcile_bots(host: &BotHost) -> Vec<ReconcileChange> {
    let fetcher = HttpCatalogFetcher;
    reconcile_bots_with(host, &fetcher).await
}

pub async fn reconcile_bots_with(host: &BotHost, fetcher: &dyn CatalogFetcher) -> Vec<ReconcileChange> {
    let Ok(bots) = host.store().bots() else {
        return Vec::new();
    };
    let mut cache: HashMap<String, Result<Vec<String>, String>> = HashMap::new();
    let mut changes = Vec::new();
    for bot in bots {
        let Some((provider, model, base_url, credential)) = native_config(&bot) else {
            continue;
        };
        let key = catalog_key(
            provider,
            base_url.as_deref(),
            native::resolve_credential(host, credential.as_deref(), provider).as_deref(),
        );
        if !cache.contains_key(&key) {
            let secret = native::resolve_credential(host, credential.as_deref(), provider);
            let result = fetcher
                .fetch(provider, base_url.as_deref(), secret.as_deref())
                .await;
            cache.insert(key.clone(), result);
        }
        let Ok(online) = cache.get(&key).cloned().unwrap_or_else(|| Err("no catalog".into()))
        else {
            continue;
        };
        let Some(new_model) = reconciled_model(&model, &online) else {
            continue;
        };
        if persist_model(host, &bot.id, &new_model) {
            tracing::warn!(
                target: "nia::bot::native",
                bot = %bot.id,
                old = %model,
                new = %new_model,
                "frontdesk model missing from online catalog; reconciled"
            );
            changes.push(ReconcileChange {
                bot_id: bot.id.clone(),
                home_chat_id: bot.home_chat_id.clone(),
                old_model: model,
                new_model,
            });
        }
    }
    changes
}

/// 同步入口（引擎启动装配时调用）。
pub fn reconcile_bots_blocking(host: &BotHost) -> Vec<ReconcileChange> {
    let Ok(bots) = host.store().bots() else {
        return Vec::new();
    };
    let mut cache: HashMap<String, Result<Vec<String>, String>> = HashMap::new();
    let mut changes = Vec::new();
    for bot in bots {
        let Some((provider, model, base_url, credential)) = native_config(&bot) else {
            continue;
        };
        let secret = native::resolve_credential(host, credential.as_deref(), provider);
        let key = catalog_key(provider, base_url.as_deref(), secret.as_deref());
        if !cache.contains_key(&key) {
            let result = fetch_online_models_blocking(
                provider,
                base_url.as_deref(),
                secret.as_deref(),
            );
            cache.insert(key.clone(), result);
        }
        let Ok(online) = cache.get(&key).cloned().unwrap_or_else(|| Err("no catalog".into()))
        else {
            continue;
        };
        let Some(new_model) = reconciled_model(&model, &online) else {
            continue;
        };
        if persist_model(host, &bot.id, &new_model) {
            tracing::warn!(
                target: "nia::bot::native",
                bot = %bot.id,
                old = %model,
                new = %new_model,
                "frontdesk model missing from online catalog; reconciled"
            );
            changes.push(ReconcileChange {
                bot_id: bot.id.clone(),
                home_chat_id: bot.home_chat_id.clone(),
                old_model: model,
                new_model,
            });
        }
    }
    changes
}

/// 包在原生前台模型外面：请求前对齐在线目录，模型类失败时换可用模型重试一次，
/// 并把切换结果回写到 Bot 配置。
pub struct SelfHealingModel {
    inner: Mutex<Arc<dyn ChatModel>>,
    model: Mutex<String>,
    provider: NativeProvider,
    base_url: Option<String>,
    credential: Option<String>,
    fetcher: Arc<dyn CatalogFetcher>,
    rebuild: Arc<dyn Fn(&str) -> Result<Arc<dyn ChatModel>, String> + Send + Sync>,
    persist: Arc<dyn Fn(&str, &str) + Send + Sync>,
    /// ChatModel::name 需要 &str：保留构造时的模型名供日志/记录使用。
    initial_name: String,
    /// 预检用的短缓存：同一个模型实例里多轮工具调用不必每次都拉在线目录。
    catalog_cache: Mutex<Option<(std::time::Instant, Vec<String>)>>,
}

impl SelfHealingModel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        inner: Arc<dyn ChatModel>,
        model: String,
        provider: NativeProvider,
        base_url: Option<String>,
        credential: Option<String>,
        fetcher: Arc<dyn CatalogFetcher>,
        rebuild: Arc<dyn Fn(&str) -> Result<Arc<dyn ChatModel>, String> + Send + Sync>,
        persist: Arc<dyn Fn(&str, &str) + Send + Sync>,
    ) -> Self {
        let initial_name = model.clone();
        Self {
            inner: Mutex::new(inner),
            model: Mutex::new(model),
            provider,
            base_url,
            credential,
            fetcher,
            rebuild,
            persist,
            initial_name,
            catalog_cache: Mutex::new(None),
        }
    }

    fn current_model(&self) -> String {
        self.model.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn current_inner(&self) -> Arc<dyn ChatModel> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    async fn fetch_catalog(&self, force: bool) -> Result<Vec<String>, String> {
        if !force
            && let Some((at, list)) = self
                .catalog_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
            && at.elapsed() < Duration::from_secs(30)
        {
            return Ok(list);
        }
        let list = self
            .fetcher
            .fetch(
                self.provider,
                self.base_url.as_deref(),
                self.credential.as_deref(),
            )
            .await?;
        *self.catalog_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((std::time::Instant::now(), list.clone()));
        Ok(list)
    }

    /// 切换到指定模型并回写配置；重建失败时保留旧模型。
    fn switch_to(&self, new_model: &str) -> Result<(), String> {
        let old_model = self.current_model();
        if old_model == new_model {
            return Ok(());
        }
        let rebuilt = (self.rebuild)(new_model)?;
        (self.persist)(&old_model, new_model);
        *self.model.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
            new_model.to_string();
        *self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = rebuilt;
        tracing::warn!(
            target: "nia::bot::native",
            old = %old_model,
            new = %new_model,
            "frontdesk model unavailable; switched to online catalog model"
        );
        Ok(())
    }

    fn pick_alternative(&self, configured: &str, online: &[String], force_different: bool) -> Option<String> {
        match resolve_online_model(configured, online) {
            Ok(None) if !force_different => None,
            Ok(None) => online
                .iter()
                .find(|candidate| candidate.as_str() != configured)
                .cloned(),
            Ok(Some(replacement)) if replacement != configured => Some(replacement),
            Ok(Some(_)) if force_different => online
                .iter()
                .find(|candidate| candidate.as_str() != configured)
                .cloned(),
            _ => None,
        }
    }
}

#[async_trait]
impl ChatModel for SelfHealingModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        // 请求前校验并自愈：目录可用且当前模型不在线时先切换。
        let preflight = match self.fetch_catalog(false).await {
            Ok(online) if !online.is_empty() => Some(online),
            Err(error) => {
                tracing::debug!(target: "nia::bot::native", %error, "frontdesk online catalog unavailable; keeping configured model");
                None
            }
            Ok(_) => None,
        };
        if let Some(online) = preflight.as_deref() {
            let configured = self.current_model();
            if !is_model_online(&configured, online)
                && let Some(replacement) = self.pick_alternative(&configured, online, false)
                && let Err(error) = self.switch_to(&replacement)
            {
                tracing::warn!(target: "nia::bot::native", %error, "frontdesk model switch failed");
            }
        }
        let model = self.current_model();
        let inner = self.current_inner();
        match inner.stream(request.clone()).await {
            Ok(stream) => Ok(stream),
            Err(error) if needs_heal(&error) => {
                let refreshed = self.fetch_catalog(true).await;
                let online = match &refreshed {
                    Ok(list) if !list.is_empty() => list.as_slice(),
                    _ => preflight.as_deref().unwrap_or(&[]),
                };
                let replacement = if online.is_empty() {
                    None
                } else {
                    self.pick_alternative(&model, online, true)
                };
                if let Some(new_model) = replacement {
                    self.switch_to(&new_model).map_err(|switch_error| {
                        augment_error(
                            ModelError::Protocol(format!(
                                "{error}; 自动切换模型 {new_model} 失败：{switch_error}"
                            )),
                            &model,
                            Some(online),
                        )
                    })?;
                    let retry_inner = self.current_inner();
                    match retry_inner.stream(request).await {
                        Ok(stream) => Ok(stream),
                        Err(retry_error) => Err(augment_error(
                            retry_error,
                            &self.current_model(),
                            Some(online),
                        )),
                    }
                } else {
                    let online_opt = (!online.is_empty()).then_some(online);
                    Err(augment_error(error, &model, online_opt))
                }
            }
            Err(error) => {
                let available = match &preflight {
                    Some(list) if !list.is_empty() => Some(list.as_slice()),
                    _ => None,
                };
                if available.is_some() {
                    Err(augment_error(error, &model, available))
                } else {
                    match self.fetch_catalog(false).await {
                        Ok(list) if !list.is_empty() => {
                            Err(augment_error(error, &model, Some(list.as_slice())))
                        }
                        _ => Err(augment_error(error, &model, None)),
                    }
                }
            }
        }
    }

    fn name(&self) -> &str {
        &self.initial_name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use nia_frontdesk::model::StreamEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn model_ids() -> Vec<String> {
        vec![
            "deepseek-v4.1-flash".into(),
            "deepseek-v4.1-flash[1m]".into(),
            "deepseek-v4.1-flash[1M]".into(),
        ]
    }

    #[test]
    fn parses_model_lists_from_provider_shapes() {
        let anthropic = serde_json::json!({"data": [{"id": "claude-a"}, {"id": "claude-b"}]});
        assert_eq!(parse_model_ids(&anthropic), vec!["claude-a", "claude-b"]);
        let openai = serde_json::json!({"object": "list", "data": [{"id": "gpt-1"}, {"id": "gpt-1"}]});
        assert_eq!(parse_model_ids(&openai), vec!["gpt-1"]);
        let custom = serde_json::json!({"models": [{"name": "x"}, "y"]});
        assert_eq!(parse_model_ids(&custom), vec!["x", "y"]);
        assert_eq!(
            models_endpoint(NativeProvider::Anthropic, Some("https://gw.example/anthropic")),
            "https://gw.example/anthropic/v1/models"
        );
        assert_eq!(
            models_endpoint(NativeProvider::Anthropic, Some("https://gw.example/v1")),
            "https://gw.example/v1/models"
        );
        assert_eq!(
            models_endpoint(NativeProvider::OpenAiCompat, Some("http://127.0.0.1:3425/v1/")),
            "http://127.0.0.1:3425/v1/models"
        );
    }

    #[test]
    fn resolves_retired_model_to_online_version_or_default() {
        let online = model_ids();
        // 已下架的旧模型映射到同上下文标记的新版本。
        assert_eq!(
            resolve_online_model("deepseek-v4-flash[1M]", &online).unwrap(),
            Some("deepseek-v4.1-flash[1M]".into())
        );
        // 在线模型原样保留。
        assert_eq!(resolve_online_model("deepseek-v4.1-flash", &online).unwrap(), None);
        // 没有相近模型时回退到在线目录默认（第一项）。
        assert_eq!(
            resolve_online_model("totally-different-xyz", &online).unwrap(),
            Some("deepseek-v4.1-flash".into())
        );
        // 空目录不能给出可写入的配置。
        assert!(resolve_online_model("anything", &[]).is_err());
        assert_eq!(reconciled_model("deepseek-v4.1-flash", &online), None);
        assert_eq!(
            reconciled_model("deepseek-v4-flash[1M]", &online),
            Some("deepseek-v4.1-flash[1M]".into())
        );
    }

    #[test]
    fn classifies_model_unavailable_errors() {
        assert!(needs_heal(&ModelError::Status {
            status: 503,
            body: r#"{"error":{"code":"scheduler.select_failed","type":"scheduler.select_failed","message":"No available model."}}"#.into(),
        }));
        assert!(needs_heal(&ModelError::Status {
            status: 404,
            body: "model not found".into(),
        }));
        assert!(needs_heal(&ModelError::Status {
            status: 400,
            body: r#"{"error":{"message":"invalid model: deepseek-v4-flash[1M]"}}"#.into(),
        }));
        assert!(!needs_heal(&ModelError::Status {
            status: 400,
            body: r#"{"error":{"message":"invalid api key"}}"#.into(),
        }));
        assert!(!needs_heal(&ModelError::Status {
            status: 400,
            body: "prompt is too long: 210000 tokens > 200000 maximum".into(),
        }));
        assert!(!needs_heal(&ModelError::Status {
            status: 401,
            body: "unauthorized".into(),
        }));
    }

    #[test]
    fn failure_message_mentions_configured_and_available_models() {
        let error = augment_error(
            ModelError::Status {
                status: 503,
                body: "No available model.".into(),
            },
            "deepseek-v4-flash[1M]",
            Some(&model_ids()),
        );
        let text = error.to_string();
        assert!(text.contains("deepseek-v4-flash[1M]"), "{text}");
        assert!(text.contains("deepseek-v4.1-flash[1M]"), "{text}");
    }

    struct ScriptedCatalog {
        online: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl CatalogFetcher for ScriptedCatalog {
        async fn fetch(
            &self,
            _provider: NativeProvider,
            _base_url: Option<&str>,
            _credential: Option<&str>,
        ) -> Result<Vec<String>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.online.lock().unwrap().clone())
        }
    }

    /// 按模型名决定失败与否的脚本模型，记录每次请求看到的模型名。
    struct SwitchableModel {
        name: String,
        seen: Arc<Mutex<Vec<String>>>,
        fail_for: Vec<String>,
    }

    #[async_trait]
    impl ChatModel for SwitchableModel {
        async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
            self.seen.lock().unwrap().push(self.name.clone());
            if self.fail_for.iter().any(|bad| bad == &self.name) {
                return Err(ModelError::Status {
                    status: 503,
                    body: r#"{"error":{"code":"scheduler.select_failed","message":"No available model."}}"#.into(),
                });
            }
            Ok(Box::pin(futures::stream::iter(vec![Ok(StreamEvent::TextDelta(
                "ok".into(),
            ))])))
        }

        fn name(&self) -> &str {
            &self.name
        }
    }

    fn request() -> ModelRequest {
        ModelRequest::new("s", vec![nia_frontdesk::model::Message::user("hi")], vec![])
    }

    #[tokio::test]
    async fn fetches_models_from_http_endpoint() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                use std::io::{Read, Write};
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let _ = tx.send(request);
                let body = r#"{"object":"list","data":[{"id":"m1"},{"id":"m2"}]}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        let models = fetch_online_models(
            NativeProvider::OpenAiCompat,
            Some(&format!("http://{addr}/v1")),
            Some("sk-test-key"),
        )
        .await
        .unwrap();
        assert_eq!(models, vec!["m1", "m2"]);
        let request = rx.recv().unwrap();
        assert!(request.starts_with("GET /v1/models "), "{request}");
        assert!(request.contains("Bearer sk-test-key"), "{request}");
    }

    #[tokio::test]
    async fn reconcile_updates_stored_bot_model() {
        let dir = tempfile::tempdir().unwrap();
        let host = crate::bot::BotHost::open(dir.path()).unwrap();
        let now = chrono::Utc::now();
        let bot = Bot {
            id: "bot_1".into(),
            name: "Keeper".into(),
            folder: "keeper".into(),
            harness: nia_proto::HarnessId::ClaudeCode,
            model: None,
            home_chat_id: Some("chat_1".into()),
            policy: nia_proto::BotPolicy {
                runtime: nia_proto::bot::BotRuntime {
                    frontdesk: Some(FrontDeskRuntime::Native {
                        provider: NativeProvider::Anthropic,
                        model: "deepseek-v4-flash[1M]".into(),
                        base_url: Some("https://gw.example/anthropic".into()),
                        reasoning: None,
                        credential: None,
                        max_rounds: 4,
                    }),
                    ..Default::default()
                },
                ..Default::default()
            },
            projects: Vec::new(),
            paused: false,
            avatar: None,
            device_id: None,
            created_at: now,
            updated_at: now,
        };
        host.store().upsert_bot(&bot).unwrap();
        let catalog = ScriptedCatalog {
            online: Mutex::new(model_ids()),
            calls: AtomicUsize::new(0),
        };
        let changes = reconcile_bots_with(&host, &catalog).await;
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].old_model, "deepseek-v4-flash[1M]");
        assert_eq!(changes[0].new_model, "deepseek-v4.1-flash[1M]");
        assert_eq!(changes[0].home_chat_id.as_deref(), Some("chat_1"));
        let stored = host.store().bot("bot_1").unwrap().unwrap();
        let Some(FrontDeskRuntime::Native { model, .. }) = stored.policy.runtime.frontdesk else {
            panic!("native frontdesk kept");
        };
        assert_eq!(model, "deepseek-v4.1-flash[1M]");
        // 再 reconcile 一次是幂等的：模型已在线，不再改写。
        assert!(reconcile_bots_with(&host, &catalog).await.is_empty());
    }

    #[tokio::test]
    async fn self_heal_switches_model_retries_and_persists() {
        let catalog = Arc::new(ScriptedCatalog {
            online: Mutex::new(model_ids()),
            calls: AtomicUsize::new(0),
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let persist_log: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_for_rebuild = seen.clone();
        let rebuild = Arc::new(move |model: &str| -> Result<Arc<dyn ChatModel>, String> {
            Ok(Arc::new(SwitchableModel {
                name: model.to_string(),
                seen: seen_for_rebuild.clone(),
                fail_for: vec!["deepseek-v4-flash[1M]".into()],
            }))
        });
        let initial = rebuild("deepseek-v4-flash[1M]").unwrap();
        let persist_log_for = persist_log.clone();
        let persist = Arc::new(move |old: &str, new: &str| {
            persist_log_for
                .lock()
                .unwrap()
                .push((old.to_string(), new.to_string()));
        });
        let model = SelfHealingModel::new(
            initial,
            "deepseek-v4-flash[1M]".into(),
            NativeProvider::Anthropic,
            Some("https://gw.example".into()),
            Some("key".into()),
            catalog.clone(),
            rebuild,
            persist,
        );
        let mut stream = model.stream(request()).await.expect("healed stream");
        let event = stream.next().await.unwrap().unwrap();
        assert_eq!(event, StreamEvent::TextDelta("ok".into()));
        // 预检发现旧模型不在线就会切换到在线模型，并回写。
        let first_seen = seen.lock().unwrap().clone();
        assert_eq!(first_seen, vec!["deepseek-v4.1-flash[1M]"]);
        assert_eq!(
            persist_log.lock().unwrap().clone(),
            vec![(
                "deepseek-v4-flash[1M]".to_string(),
                "deepseek-v4.1-flash[1M]".to_string()
            )]
        );
    }

    #[tokio::test]
    async fn retries_once_when_online_model_fails_and_reports_available() {
        let catalog = Arc::new(ScriptedCatalog {
            online: Mutex::new(model_ids()),
            calls: AtomicUsize::new(0),
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_for_rebuild = seen.clone();
        let rebuild = Arc::new(move |model: &str| -> Result<Arc<dyn ChatModel>, String> {
            Ok(Arc::new(SwitchableModel {
                name: model.to_string(),
                seen: seen_for_rebuild.clone(),
                fail_for: vec!["deepseek-v4.1-flash".into(), "bad-model".into()],
            }))
        });
        let initial = rebuild("bad-model").unwrap();
        let persist = Arc::new(|_: &str, _: &str| {});
        let model = SelfHealingModel::new(
            initial,
            "bad-model".into(),
            NativeProvider::Anthropic,
            Some("https://gw.example".into()),
            None,
            catalog,
            rebuild,
            persist,
        );
        let mut stream = model.stream(request()).await.expect("fallback should succeed");
        assert!(stream.next().await.is_some());
        // bad-model 不在线 → 映射到一个在线模型；若该在线模型也失败，再换一个可用模型。
        assert!(seen.lock().unwrap().len() <= 3, "{:?}", seen.lock().unwrap());
        assert!(seen.lock().unwrap().last().unwrap() != "bad-model");
    }

    #[tokio::test]
    async fn exhausted_heal_reports_configured_and_available_models() {
        let catalog = Arc::new(ScriptedCatalog {
            online: Mutex::new(vec!["only-one".into(), "other".into()]),
            calls: AtomicUsize::new(0),
        });
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_for_rebuild = seen.clone();
        let rebuild = Arc::new(move |model: &str| -> Result<Arc<dyn ChatModel>, String> {
            Ok(Arc::new(SwitchableModel {
                name: model.to_string(),
                seen: seen_for_rebuild.clone(),
                // 两个可用模型都失败，最终应把可用列表带进错误。
                fail_for: vec!["only-one".into(), "other".into()],
            }))
        });
        let initial = rebuild("only-one").unwrap();
        let persist = Arc::new(|_: &str, _: &str| {});
        let model = SelfHealingModel::new(
            initial,
            "only-one".into(),
            NativeProvider::Anthropic,
            Some("https://gw.example".into()),
            None,
            catalog,
            rebuild,
            persist,
        );
        let error = match model.stream(request()).await {
            Ok(_) => panic!("both models fail"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("other"), "{error}");
        assert!(error.contains("可用模型"), "{error}");
    }
}
