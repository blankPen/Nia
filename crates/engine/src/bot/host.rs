//! Making and unmaking a Bot: its folder, its ledger row and its main chat.
//!
//! The three are created in that order — folder first, so a crash leaves a
//! directory nobody points at rather than a Bot whose soul is missing; the
//! chat last, because a chat without a Bot is a chat the person can still
//! use. Deleting goes the other way and keeps the tickets: a ticket records
//! what was asked of the Bot, and the ledger outlives the Bot's folder.

use chrono::Utc;
use nia_bot::{BotFiles, folder_slug, new_bot_id, unique_folder_slug};
use nia_proto::{Bot, BotPolicy, ChatConfig, HarnessId, ProjectBinding};

use crate::EngineCore;
use crate::EngineError;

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
pub fn create_bot(core: &EngineCore, new: NewBot) -> Result<Bot, EngineError> {
    let name = new.name.trim();
    if name.is_empty() {
        return Err(EngineError::Other("a bot needs a name".into()));
    }
    let store = core.bot.store();
    // Folders are the identity people see in `~/.nia/.../bots/`, so a name
    // collision is resolved here rather than by renaming later.
    let mut existing = store
        .bots()?
        .into_iter()
        .map(|bot| bot.folder)
        .collect::<Vec<_>>();
    let folder = unique_folder_slug(name, |candidate| existing.iter().any(|f| f == candidate));
    existing.push(folder.clone());

    let files = BotFiles::new(core.bot.folder(&folder));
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
        created_at: now,
        updated_at: now,
    };
    store.upsert_bot(&bot)?;

    // The main chat lives in the Bot's home: the only place its file tools
    // may write. Its cwd is absolute so nothing rewrites it into a scratch
    // directory on the way through.
    let chat_id = uuid::Uuid::new_v4().to_string();
    let config = ChatConfig {
        harness: bot.harness,
        model: bot.model.clone(),
        reasoning: None,
        model_options: serde_json::Map::new(),
        sandbox: bot.policy.sandbox,
        access: bot.policy.access,
        plan: false,
    };
    let cwd = files.home_dir().to_string_lossy().to_string();
    core.workspace.create_chat_hosted(
        &chat_id,
        None,
        Some(&core.device_id),
        None,
        Some(config),
        Some(cwd),
        None,
        None,
    )?;
    core.workspace.rename_chat(&chat_id, name)?;
    store.set_home_chat(&bot.id, &chat_id)?;

    // The first turn: the soul arrives as the chat's own instructions on
    // every run (T7); this message is what makes the Bot introduce itself
    // instead of sitting silent.
    let opening = format!(
        "你是「{name}」。我刚刚建好你，你的文件夹在 {}。\n\n\
         先说说你是谁、按什么守则做事，再说说你现在绑定了哪些项目、能接什么样的工单。\
         这一轮不用动任何文件。",
        files.root().display()
    );
    if let Err(error) = core
        .doc_host
        .queue_message_with_behavior(&chat_id, &opening, Vec::new(), false)
    {
        tracing::warn!(target: "nia::bot", bot = %bot.id, %error, "first message not queued");
    }

    let mut bot = bot;
    bot.home_chat_id = Some(chat_id);
    Ok(bot)
}

/// Delete a Bot: its folder, its ledger row, and its main chat (archived, not
/// deleted — its history is the record of what the Bot was asked).
pub fn delete_bot(core: &EngineCore, bot_id: &str) -> Result<(), EngineError> {
    let Some(bot) = core.bot.store().bot(bot_id)? else {
        return Ok(());
    };
    let folder = core.bot.folder(&bot.folder);
    if let Some(home) = bot.home_chat_id.as_deref() {
        let _ = core.workspace.set_chat_archived(home, true);
    }
    BotFiles::new(&folder)
        .remove()
        .map_err(|error| EngineError::Other(format!("remove bot folder: {error}")))?;
    core.bot.store().delete_bot(bot_id)?;
    Ok(())
}

/// The folder a Bot's files live in, given its name — exposed for the
/// wizard's preview so the person sees where it will land.
pub fn folder_preview(core: &EngineCore, name: &str) -> String {
    let existing = core
        .bot
        .store()
        .bots()
        .map(|bots| bots.into_iter().map(|bot| bot.folder).collect::<Vec<_>>())
        .unwrap_or_default();
    let slug = unique_folder_slug(name, |candidate| existing.iter().any(|f| f == candidate));
    let _ = folder_slug(name);
    slug
}
