//! Making and unmaking a Bot: its folder, its ledger row and its main chat.
//!
//! The three are created in that order — folder first, so a crash leaves a
//! directory nobody points at rather than a Bot whose soul is missing; the
//! chat last, because a chat without a Bot is a chat the person can still
//! use. Deleting goes the other way and keeps the tickets: a ticket records
//! what was asked of the Bot, and the ledger outlives the Bot's folder.

use chrono::Utc;
use nia_bot::{BotFiles, new_bot_id, unique_folder_slug};
use nia_proto::{Bot, BotPolicy, HarnessId, ProjectBinding};

use crate::EngineError;
use crate::bot::{BotDeps, BotHost};

/// What the person filled into the wizard.
#[derive(Debug, Clone)]
pub struct NewBot {
    /// The name as typed; the folder is derived from it.
    pub name: String,
    /// The soul's body. Empty means "start from the template".
    pub soul: String,
    pub harness: HarnessId,
    pub model: Option<String>,
    pub policy: BotPolicy,
    pub projects: Vec<ProjectBinding>,
}

/// Create a Bot: folder (soul, memory, home), ledger row, main chat, and the
/// first message that makes the chat say who it is.
pub fn create_bot(deps: &BotDeps, new: NewBot) -> Result<Bot, EngineError> {
    let name = new.name.trim();
    if name.is_empty() {
        return Err(EngineError::Other("a bot needs a name".into()));
    }
    let store = deps.bot.store();
    // Folders are the identity people see in `~/.nia/.../bots/`, so a name
    // collision is resolved here rather than by renaming later.
    let mut existing = store
        .bots()?
        .into_iter()
        .map(|bot| bot.folder)
        .collect::<Vec<_>>();
    let folder = unique_folder_slug(name, |candidate| existing.iter().any(|f| f == candidate));
    existing.push(folder.clone());

    let files = BotFiles::new(deps.bot.folder(&folder));
    files
        .create(name)
        .map_err(|error| EngineError::Other(format!("create bot folder: {error}")))?;
    let soul = if new.soul.trim().is_empty() {
        nia_bot::soul_template(name)
    } else {
        new.soul.clone()
    };
    files
        .write_soul(&soul)
        .map_err(|error| EngineError::Other(format!("write soul: {error}")))?;

    let now = Utc::now();
    let bot = Bot {
        id: new_bot_id(),
        name: name.to_string(),
        folder: folder.clone(),
        harness: new.harness,
        model: new.model.clone(),
        home_chat_id: None,
        policy: new.policy.clone(),
        projects: new.projects,
        paused: false,
        avatar: None,
        device_id: None,
        created_at: now,
        updated_at: now,
    };
    store.upsert_bot(&bot)?;
    deps.bot.notify();

    // The main chat is bound to the Bot's own folder — where its `SOUL.md`,
    // `MEMORY.md` and `memory/` live — the way a session is bound to a
    // project: a fixed directory, chosen once, not a path passed in a
    // message. Its cwd is absolute so nothing rewrites it into a scratch
    // directory on the way through.
    let chat_id = uuid::Uuid::new_v4().to_string();
    let config = bot.home_config();
    let cwd = files.root().to_string_lossy().to_string();
    deps.workspace.create_chat_hosted(
        &chat_id,
        None,
        Some(&deps.doc_host.device_id()),
        None,
        Some(config),
        Some(cwd),
        None,
        None,
    )?;
    deps.workspace.rename_chat(&chat_id, name)?;
    // Mark the chat as a Bot's home chat so every device (including ones
    // that haven't seen the Bot row yet) keeps it out of the dynamic list.
    let _ = deps.workspace.set_chat_bot(&chat_id, Some(&bot.id));
    store.set_home_chat(&bot.id, &chat_id)?;
    // Every Bot also gets a dedicated Channel session: same folder/memory,
    // separate history from the main chat above.
    if let Err(error) = crate::bot::channel::ensure_channel_session(deps, &bot) {
        tracing::warn!(target: "nia::bot", bot = %bot.id, %error, "Channel session not created yet");
    }

    // The first turn: the soul arrives as the chat's own instructions on
    // every run (T7); this message is what makes the Bot introduce itself
    // instead of sitting silent.
    let opening = crate::bot::prompt::opening_message(&bot, &files);
    if let Err(error) = deps
        .doc_host
        .queue_bot_notice(&chat_id, &opening)
    {
        tracing::warn!(target: "nia::bot", bot = %bot.id, %error, "first message not queued");
    }

    let mut bot = bot;
    bot.home_chat_id = Some(chat_id);
    Ok(bot)
}

/// 把本地旧 Bot 的主会话迁到原生前台：还没有原生配置的，套用本机检测到的
/// 第一份带可用在线模型的 API 配置；已有配置（含手动选择的供应商）原样保留，
/// 但与在线模型目录对齐：模型已下架时按别名/版本映射或回退到可用模型并回写。
/// 返回模型被自动替换的 Bot，调用方据此发系统提示。
pub fn migrate_frontdesk(host: &BotHost) -> Vec<crate::bot::model_sync::ReconcileChange> {
    let mut changed = 0usize;
    if let Ok(bots) = host.store().bots() {
        for mut bot in bots {
            if !crate::bot::native::auto_configure_from_local(host, &mut bot.policy.runtime) {
                continue;
            }
            bot.updated_at = Utc::now();
            if host.store().upsert_bot(&bot).is_ok() {
                changed += 1;
            }
        }
    }
    if changed > 0 {
        tracing::info!(target: "nia::bot", count = changed, "migrated Bots to native frontdesk");
        host.notify();
    }
    crate::bot::model_sync::reconcile_bots_blocking(host)
}

/// Read a local image file and return it as a small `data:` URL suitable for
/// a Bot's avatar: centre-cropped to a square, 128×128 JPEG, kept under the
/// registry op budget (one op carries ~16 KB).
pub fn avatar_data_url(path: &str) -> Result<String, EngineError> {
    use base64::Engine as _;

    const SIZE: u32 = 128;
    // base64 of the JPEG should leave room for the rest of the Bot row in a
    // single registry op.
    const MAX_BASE64: usize = 8 * 1024;
    let bytes = std::fs::read(path)
        .map_err(|error| EngineError::Other(format!("read avatar image: {error}")))?;
    let image = image::load_from_memory(&bytes)
        .map_err(|error| EngineError::Other(format!("decode avatar image: {error}")))?;
    let side = image.width().min(image.height()).max(1);
    let square = image.crop_imm(
        (image.width() - side) / 2,
        (image.height() - side) / 2,
        side,
        side,
    );
    let small = square.resize_exact(SIZE, SIZE, image::imageops::FilterType::Lanczos3);
    let mut chosen: Option<Vec<u8>> = None;
    for quality in [75u8, 50, 30] {
        let mut out = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut out);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality)
            .encode_image(&small)
            .map_err(|error| EngineError::Other(format!("encode avatar image: {error}")))?;
        if out.len() * 4 / 3 <= MAX_BASE64 {
            chosen = Some(out);
            break;
        }
        chosen = Some(out);
    }
    let out = chosen.ok_or_else(|| EngineError::Other("avatar image not encoded".into()))?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(out);
    if encoded.len() > MAX_BASE64 {
        return Err(EngineError::Other(
            "that image is too detailed to fit as a Bot avatar".into(),
        ));
    }
    Ok(format!("data:image/jpeg;base64,{encoded}"))
}

/// Delete a Bot: its folder, its ledger row, and its main chat (archived, not
/// deleted — its history is the record of what the Bot was asked).
pub fn delete_bot(deps: &BotDeps, bot_id: &str) -> Result<(), EngineError> {
    let Some(bot) = deps.bot.store().bot(bot_id)? else {
        return Ok(());
    };
    let folder = deps.bot.folder(&bot.folder);
    if let Some(home) = bot.home_chat_id.as_deref() {
        let _ = deps.workspace.set_chat_archived(home, true);
    }
    if let Ok(Some(session)) = deps.bot.store().channel_session_for_bot(bot_id) {
        let _ = deps.workspace.set_chat_archived(&session.chat_id, true);
    }
    if let Ok(Some(heartbeat)) = deps.bot.store().heartbeat_session_for_bot(bot_id) {
        let _ = deps.workspace.set_chat_archived(&heartbeat, true);
    }
    BotFiles::new(&folder)
        .remove()
        .map_err(|error| EngineError::Other(format!("remove bot folder: {error}")))?;
    deps.bot.store().delete_bot(bot_id)?;
    deps.bot.notify();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_image_becomes_a_small_jpeg_data_url() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("pic.png");
        let img = image::RgbImage::from_fn(256, 128, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 120])
        });
        image::DynamicImage::ImageRgb8(img).save(&path).expect("write png");
        let url = avatar_data_url(path.to_str().unwrap()).expect("a data url");
        assert!(url.starts_with("data:image/jpeg;base64,"), "{url}");
        assert!(url.len() <= "data:image/jpeg;base64,".len() + 8 * 1024);
        // A file that isn't an image is refused.
        let bad = dir.path().join("note.txt");
        std::fs::write(&bad, "not a picture").expect("write text");
        assert!(avatar_data_url(bad.to_str().unwrap()).is_err());
    }
}
