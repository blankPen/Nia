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

use crate::EngineError;
use crate::bot::BotDeps;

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
    let config = ChatConfig {
        harness: bot.harness,
        model: bot.model.clone(),
        reasoning: None,
        model_options: serde_json::Map::new(),
        sandbox: bot.policy.sandbox,
        access: bot.policy.access,
        plan: false,
    };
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
    store.set_home_chat(&bot.id, &chat_id)?;

    // The first turn: the soul arrives as the chat's own instructions on
    // every run (T7); this message is what makes the Bot introduce itself
    // instead of sitting silent.
    let opening = crate::bot::prompt::opening_message(&bot, &files);
    if let Err(error) = deps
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
pub fn delete_bot(deps: &BotDeps, bot_id: &str) -> Result<(), EngineError> {
    let Some(bot) = deps.bot.store().bot(bot_id)? else {
        return Ok(());
    };
    let folder = deps.bot.folder(&bot.folder);
    if let Some(home) = bot.home_chat_id.as_deref() {
        let _ = deps.workspace.set_chat_archived(home, true);
    }
    BotFiles::new(&folder)
        .remove()
        .map_err(|error| EngineError::Other(format!("remove bot folder: {error}")))?;
    deps.bot.store().delete_bot(bot_id)?;
    deps.bot.notify();
    Ok(())
}

/// The folder a Bot's files live in, given its name — exposed for the
/// wizard's preview so the person sees where it will land.
pub fn folder_preview(deps: &BotDeps, name: &str) -> String {
    let existing = deps
        .bot
        .store()
        .bots()
        .map(|bots| bots.into_iter().map(|bot| bot.folder).collect::<Vec<_>>())
        .unwrap_or_default();
    let slug = unique_folder_slug(name, |candidate| existing.iter().any(|f| f == candidate));
    let _ = folder_slug(name);
    slug
}
