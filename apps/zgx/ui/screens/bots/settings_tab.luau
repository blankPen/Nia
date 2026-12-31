-- One Bot's own settings, in the right panel as a tab of its main chat's
-- panel, in Orca's shape: the Bot's card at the top, then groups of rows
-- down one column (智能体 / 计划 / 事项 / 提示词文件 / 访问权限 / 通知), each row
-- a line with its icon at the left, its value at the right, a switch where
-- the value is on or off, and "删掉这个 Bot…" at the bottom in red.
--
-- What a person can change here is little on purpose — the agent it thinks
-- with, how much it may do before it asks, how much it may run at once,
-- and taking it away. Its prompt files (`HEARTBEAT.md`, `SOUL.md`, …) are
-- not edited in this page: each row opens its file in the panel's files
-- tab (the built-in file manager), edited and saved there like any other
-- file, and the next turn reads the file as it is then (no session
-- rebuilt). Taking a Bot away goes with its folder and its ledger row; the
-- tickets it made and the chats they ran in stay.
--
--   SettingsTab.view(bot_id, open_file?)   the tab's page (a Node);
--                                           `open_file(path)` opens a file
--                                           of the Bot's folder in the
--                                           panel's files tab
--
-- The two groups this phase has nothing behind (计划's patrol and memory
-- upkeep, 通知) show their rows greyed with a word on why, so the shape
-- matches Orca's page without pretending the work is there.

local ds = require("@ds")
local toast = require("@ds/toast")
local bots = require("@account/bots")
local face = require("@app/screens/bots/face")

local M = {}

local id = ui.state("bots_tab_id", "")
-- The Bot's own chat: closed with it when it's taken away.
local home = ui.state("bots_tab_home", "")
local name = ui.state("bots_tab_name", "")
local soul = ui.state("bots_tab_soul", "")
local runtime = ui.state("bots_tab_runtime", {} :: any)
-- Select writes the value before calling on_change. Remember the previous
-- selection so re-selecting it preserves a custom model and reasoning level.
local selected_worker = "inherit"
local runtime_editor = ui.state("bots_tab_runtime_editor", false)
local worker_agent = ui.state("bots_tab_worker_agent", "inherit")
local worker_model = ui.state("bots_tab_worker_model", "")
local worker_effort = ui.state("bots_tab_worker_effort", "default")
local access = ui.state("bots_tab_access", "full-access")
local sandbox = ui.state("bots_tab_sandbox", "workspace-write")
local concurrency = ui.state("bots_tab_concurrency", 5)
local paused = ui.state("bots_tab_paused", false)
local automatic = ui.state("bots_tab_automatic", true)
local memory_files = ui.state("bots_tab_memory_files", 0)
local memory_lines = ui.state("bots_tab_memory_lines", 0)
local saving = ui.state("bots_tab_saving", false)
local removing = ui.state("bots_tab_removing", false)
local confirm = ui.state("bots_tab_confirm", false)
local avatar = ui.state("bots_tab_avatar", "")
local avatar_file = ui.state("bots_tab_avatar_file", "")
local remote = ui.state("bots_tab_remote", false)
local device = ui.state("bots_tab_device", "")
local avatar_picker = ui.state("bots_tab_avatar_picker", false)
local avatar_saving = ui.state("bots_tab_avatar_saving", false)
local editing_name = ui.state("bots_tab_editing_name", false)
local name_draft = ui.state("bots_tab_name_draft", "")
local saving_name = ui.state("bots_tab_saving_name", false)
-- (The Bot's project bindings as saved, then every project it can work in
-- with each repository's branches: base branches live on the Bot's
-- ProjectBinding, so this is where the person sees and changes them.)
local projects = ui.state("bots_tab_projects", {})
local project_rows = ui.state("bots_tab_project_rows", {})
local editing_project = ui.state("bots_tab_editing_project", "")
local project_draft = ui.state("bots_tab_project_draft", "")
local project_saving = ui.state("bots_tab_project_saving", false)
local channels = ui.state("bots_tab_channels", {})
local channel_editor = ui.state("bots_tab_channel_editor", false)
local channel_id = ui.state("bots_tab_channel_id", "")
local channel_kind = ui.state("bots_tab_channel_kind", "feishu")
local channel_app_id = ui.state("bots_tab_channel_app_id", "")
local channel_app_secret = ui.state("bots_tab_channel_app_secret", "")
local channel_credentials_configured = ui.state("bots_tab_channel_credentials_configured", false)
local channel_status = ui.state("bots_tab_channel_status", "unchecked")
local channel_conversation = ui.state("bots_tab_channel_conversation", "")
local channel_mode = ui.state("bots_tab_channel_mode", "mention")
local channel_project = ui.state("bots_tab_channel_project", "")
local channel_branch = ui.state("bots_tab_channel_branch", "")
local channel_users = ui.state("bots_tab_channel_users", "")
local channel_admins = ui.state("bots_tab_channel_admins", "")
local channel_progress = ui.state("bots_tab_channel_progress", true)
local channel_delivery = ui.state("bots_tab_channel_delivery", true)
local channel_enabled = ui.state("bots_tab_channel_enabled", true)
local channel_busy = ui.state("bots_tab_channel_busy", false)
local channel_cli_status = ui.state("bots_tab_channel_cli_status", "checking")
local channel_cli_version = ui.state("bots_tab_channel_cli_version", "")
local channel_cli_error = ui.state("bots_tab_channel_cli_error", "")
local channel_cli_poll = 0

-- Native frontdesk configuration: mode, provider, credentials, and the
-- locally detected API settings from Claude Code / Codex / CCSwitch / Magpie.
local frontdesk_dialog = ui.state("bots_tab_frontdesk_dialog", false)
local frontdesk_mode = ui.state("bots_tab_frontdesk_mode", "harness")
local native_provider = ui.state("bots_tab_native_provider", "anthropic")
local native_model = ui.state("bots_tab_native_model", "")
local native_base_url = ui.state("bots_tab_native_base_url", "")
local native_credential = ui.state("bots_tab_native_credential", "")
local native_rounds = ui.state("bots_tab_native_rounds", 4)
local native_reasoning = ui.state("bots_tab_native_reasoning", "default")
local native_secret = ui.state("bots_tab_native_secret", "")
local native_busy = ui.state("bots_tab_native_busy", false)
local provider_scanning = ui.state("bots_tab_provider_scanning", false)
local provider_candidates = ui.state("bots_tab_provider_candidates", {})
local provider_error = ui.state("bots_tab_provider_error", "")
local provider_scanned = ui.state("bots_tab_provider_scanned", false)
local native_models = ui.state("bots_tab_native_models", {})
local native_models_loading = ui.state("bots_tab_native_models_loading", false)
local native_models_stale = ui.state("bots_tab_native_models_stale", false)
local native_models_suggestion = ui.state("bots_tab_native_models_suggestion", "")

local usage_dialog = ui.state("bots_tab_usage_dialog", false)
local usage = ui.state("bots_tab_usage", {} :: any)
local usage_recent = ui.state("bots_tab_usage_recent", {})
local usage_loading = ui.state("bots_tab_usage_loading", false)
local usage_error = ui.state("bots_tab_usage_error", "")

local report_dialog = ui.state("bots_tab_report_dialog", false)
local rp_silent = ui.state("bots_tab_rp_silent", true)
local rp_done = ui.state("bots_tab_rp_done", true)
local rp_failure = ui.state("bots_tab_rp_failure", true)
local rp_waiting = ui.state("bots_tab_rp_waiting", true)
local rp_merge = ui.state("bots_tab_rp_merge", 800)
-- Kept in one table: the module chunk has a fixed limit of 200 locals.
local policy_extras = {
	rp_progress_quiet = ui.state("bots_tab_rp_progress_quiet", 90000),
	rp_notify_progress = ui.state("bots_tab_rp_notify_progress", false),
	rp_notify_delivery = ui.state("bots_tab_rp_notify_delivery", true),
	context_rotate = ui.state("bots_tab_context_rotate", 80),
	heartbeat_dialog = ui.state("bots_tab_heartbeat_dialog", false),
	hb_enabled = ui.state("bots_tab_hb_enabled", false),
	hb_interval = ui.state("bots_tab_hb_interval", 30),
	hb_quiet_start = ui.state("bots_tab_hb_quiet_start", 22),
	hb_quiet_end = ui.state("bots_tab_hb_quiet_end", 8),
	hb_max_runs = ui.state("bots_tab_hb_max_runs", 4),
	hb_daily_tokens = ui.state("bots_tab_hb_daily_tokens", 200000),
	hb_after_user = ui.state("bots_tab_hb_after_user", 5),
	hb_max_suggestions = ui.state("bots_tab_hb_max_suggestions", 3),
	hb_dedupe_days = ui.state("bots_tab_hb_dedupe_days", 7),
	outcome_grant_dialog = ui.state("bots_tab_outcome_grant_dialog", false),
	outcome_grant_project = ui.state("bots_tab_outcome_grant_project", ""),
	outcome_grant_mode = ui.state("bots_tab_outcome_grant_mode", "observe"),
	outcome_grant_revision = ui.state("bots_tab_outcome_grant_revision", 0),
}

local memory_dialog = ui.state("bots_tab_memory_dialog", false)
local memory_entries = ui.state("bots_tab_memory_entries", {})
local memory_candidates = ui.state("bots_tab_memory_candidates", {})
local memory_summaries = ui.state("bots_tab_memory_summaries", {})
local memory_stats = ui.state("bots_tab_memory_stats", {} :: any)
local memory_loading = ui.state("bots_tab_memory_loading", false)
local memory_busy = ui.state("bots_tab_memory_busy", false)
local memory_filter = ui.state("bots_tab_memory_filter", "")
local memory_notice = ui.state("bots_tab_memory_notice", "")
local memory_edit_id = ui.state("bots_tab_memory_edit_id", "")
local memory_edit_text = ui.state("bots_tab_memory_edit_text", "")
local memory_edit_kind = ui.state("bots_tab_memory_edit_kind", "workflow")
local memory_edit_scope = ui.state("bots_tab_memory_edit_scope", "global")
local memory_edit_pinned = ui.state("bots_tab_memory_edit_pinned", false)
local memory_editing = ui.state("bots_tab_memory_editing", false)

local HARNESSES = {
	{ value = "claude-code", label = "Claude Code" },
	{ value = "codex", label = "Codex" },
	{ value = "cursor", label = "Cursor" },
	{ value = "pi", label = "Pi" },
}

local ACCESS = {
	{ value = "supervised", label = "bots.settings.access_supervised" },
	{ value = "auto-accept-edits", label = "bots.settings.access_auto" },
	{ value = "full-access", label = "bots.settings.access_full" },
}

local function access_options(): { { value: string, label: string } }
	local out = {}
	for _, option in ACCESS do
		table.insert(out, { value = option.value, label = ui.t(option.label):get() })
	end
	return out
end

local function counted(from: number, to: number): { { value: any, label: string } }
	local out = {}
	for n = from, to do
		table.insert(out, { value = n, label = tostring(n) })
	end
	return out
end

policy_extras.number_or = function(value: any, fallback: number): number
	return if type(value) == "number" then value else fallback
end

policy_extras.whole = function(value: any, fallback: number, lo: number, hi: number): number
	return math.floor(math.clamp(policy_extras.number_or(value, fallback), lo, hi) + 0.5)
end

-- The whole policy travels with every save, so a field nobody touched keeps
-- its value.
local function policy(): any
	return {
		runtime = runtime:get(),
		maxConcurrentTickets = concurrency:get(),
		access = access:get(),
		sandbox = sandbox:get(),
		contextRotatePercent = policy_extras.context_rotate:get(),
		reportPolicy = {
			silentProgress = rp_silent:get(),
			wakeOnDone = rp_done:get(),
			wakeOnFailure = rp_failure:get(),
			wakeOnWaiting = rp_waiting:get(),
			mergeWindowMs = rp_merge:get(),
			progressQuietMs = policy_extras.rp_progress_quiet:get(),
			notifyProgress = policy_extras.rp_notify_progress:get(),
			notifyDelivery = policy_extras.rp_notify_delivery:get(),
		},
		heartbeat = {
			enabled = policy_extras.hb_enabled:get(),
			intervalMs = math.floor(policy_extras.hb_interval:get()) * 60000,
			quietStartHour = math.floor(policy_extras.hb_quiet_start:get()),
			quietEndHour = math.floor(policy_extras.hb_quiet_end:get()),
			maxRunsPerHour = math.floor(policy_extras.hb_max_runs:get()),
			dailyTokenBudget = math.floor(policy_extras.hb_daily_tokens:get()),
			minIntervalAfterUserMs = math.floor(policy_extras.hb_after_user:get()) * 60000,
			maxSuggestions = math.floor(policy_extras.hb_max_suggestions:get()),
			suggestionDedupeDays = math.floor(policy_extras.hb_dedupe_days:get()),
		},
	}
end

-- Reading one Bot's row into the tab. Called as the tab opens, and again when
-- the list moves under it (a Bot renamed elsewhere shows here too).
function M.load(bot_id: string)
	if bot_id == "" then
		return
	end
	if id:get() ~= bot_id then
		ui.batch(function()
			id:set(bot_id)
			home:set("")
			name:set("")
			soul:set("")
			runtime:set({})
			runtime_editor:set(false)
			memory_files:set(0)
			memory_lines:set(0)
			avatar:set("")
			avatar_file:set("")
			remote:set(false)
			device:set("")
			avatar_picker:set(false)
			editing_name:set(false)
			name_draft:set("")
			saving_name:set(false)
			projects:set({})
			project_rows:set({})
			editing_project:set("")
			project_draft:set("")
			channels:set({})
			channel_editor:set(false)
			frontdesk_dialog:set(false)
			usage_dialog:set(false)
			report_dialog:set(false)
			policy_extras.heartbeat_dialog:set(false)
			memory_dialog:set(false)
			policy_extras.hb_enabled:set(false)
			policy_extras.hb_interval:set(30)
			policy_extras.hb_quiet_start:set(22)
			policy_extras.hb_quiet_end:set(8)
			policy_extras.hb_max_runs:set(4)
			policy_extras.hb_daily_tokens:set(200000)
			policy_extras.hb_after_user:set(5)
			policy_extras.hb_max_suggestions:set(3)
			policy_extras.hb_dedupe_days:set(7)
			provider_candidates:set({})
			provider_error:set("")
			provider_scanned:set(false)
			usage_recent:set({})
			memory_entries:set({})
			memory_candidates:set({})
			memory_summaries:set({})
			memory_stats:set({})
			memory_edit_id:set("")
			memory_editing:set(false)
			memory_notice:set("")
		end)
	end
	local ok, get_bot = pcall(function()
		return bots.call("GetBot", { botId = bot_id })
	end)
	if not ok then
		return
	end
	get_bot:after(function(bot: any)
		if id:get() ~= bot_id then
			return
		end
		local p = bot.policy or {}
		local elsewhere = bot.remote == true or (bot.deviceId ~= nil and bot.deviceId ~= "")
		local saved = bot.projects or {}
		ui.batch(function()
			name:set(bot.name or "")
			home:set(bot.homeChatId or "")
			soul:set(bot.soulText or "")
			runtime:set(p.runtime or {})
			access:set(p.access or "full-access")
			sandbox:set(p.sandbox or "workspace-write")
			concurrency:set(p.maxConcurrentTickets or 5)
			policy_extras.context_rotate:set(policy_extras.whole(p.contextRotatePercent, 80, 1, 100))
			paused:set(bot.paused == true)
			automatic:set(bot.paused ~= true)
			memory_files:set(bot.memoryFiles or 0)
			memory_lines:set(bot.memoryLines or 0)
			avatar:set(bot.avatar or "")
			avatar_file:set(bot.avatarFile or "")
			remote:set(elsewhere)
			device:set(if elsewhere then bots.device_name(bot.deviceId) else "")
			projects:set(saved)
			local rp = p.reportPolicy or {}
			rp_silent:set(rp.silentProgress ~= false)
			rp_done:set(rp.wakeOnDone ~= false)
			rp_failure:set(rp.wakeOnFailure ~= false)
			rp_waiting:set(rp.wakeOnWaiting ~= false)
			rp_merge:set(policy_extras.number_or(rp.mergeWindowMs, 800))
			policy_extras.rp_progress_quiet:set(policy_extras.number_or(rp.progressQuietMs, 90000))
			policy_extras.rp_notify_progress:set(rp.notifyProgress == true)
			policy_extras.rp_notify_delivery:set(rp.notifyDelivery ~= false)
			local hb = p.heartbeat or {}
			policy_extras.hb_enabled:set(hb.enabled == true)
			policy_extras.hb_interval:set(policy_extras.whole(policy_extras.number_or(hb.intervalMs, 1800000) / 60000, 30, 1, 1440))
			policy_extras.hb_quiet_start:set(policy_extras.whole(hb.quietStartHour, 22, 0, 23))
			policy_extras.hb_quiet_end:set(policy_extras.whole(hb.quietEndHour, 8, 0, 23))
			policy_extras.hb_max_runs:set(policy_extras.whole(hb.maxRunsPerHour, 4, 1, 60))
			policy_extras.hb_daily_tokens:set(policy_extras.whole(hb.dailyTokenBudget, 200000, 1000, 10000000))
			policy_extras.hb_after_user:set(policy_extras.whole(policy_extras.number_or(hb.minIntervalAfterUserMs, 300000) / 60000, 5, 0, 720))
			policy_extras.hb_max_suggestions:set(policy_extras.whole(hb.maxSuggestions, 3, 1, 10))
			policy_extras.hb_dedupe_days:set(policy_extras.whole(hb.suggestionDedupeDays, 7, 1, 365))
			local rt = p.runtime or {}
			local fd = rt.frontdesk
			if type(fd) == "table" and fd.kind == "native" then
				frontdesk_mode:set("native")
				native_provider:set(fd.provider or "anthropic")
				native_model:set(fd.model or "")
				native_base_url:set(fd.baseUrl or "")
				native_credential:set(fd.credential or "")
				native_rounds:set(fd.maxRounds or 4)
				native_reasoning:set(fd.reasoning or "default")
			else
				frontdesk_mode:set("harness")
				native_provider:set("anthropic")
				native_model:set("")
				native_base_url:set("")
				native_credential:set("")
				native_rounds:set(4)
				native_reasoning:set("default")
			end
		end)
		-- (A Bot on another device has no local bindings to list; show what
		-- its row carries without branches.)
		local function fallback_rows(): { any }
			local rows = {}
			for _, binding in saved do
				table.insert(rows, {
					spaceId = binding.spaceId,
					alias = binding.alias or binding.spaceId,
					path = "",
					baseBranch = binding.baseBranch or "",
					baseBranchValid = true,
					detectedBaseBranch = "",
					branches = {},
					bound = true,
				})
			end
			return rows
		end
		if elsewhere then
			project_rows:set(fallback_rows())
		else
			local projects_ok, list_projects = pcall(function()
				return bots.call("ListBotProjects", { botId = bot_id })
			end)
			if not projects_ok then
				project_rows:set(fallback_rows())
				return
			end
			list_projects:after(function(rows: any)
				if id:get() ~= bot_id then
					return
				end
				project_rows:set(rows or {})
			end, function()
				if id:get() ~= bot_id then
					return
				end
				project_rows:set(fallback_rows())
			end)
		end
	end, function()
		toast.show { title = ui.t("bots.settings.toast_read"):get(), tone = "danger" }
	end)
	local channels_ok, list_channels = pcall(function()
		return bots.call("ListBotChannels", { botId = bot_id })
	end)
	if not channels_ok then
		return
	end
	list_channels:after(function(rows: any)
		if id:get() == bot_id then
			channels:set(rows or {})
		end
	end)
end

local function save(done: (() -> ())?)
	saving:set(true)
	bots.call("UpdateBot", {
		botId = id:get(),
		soul = soul:get(),
		paused = not automatic:get(),
		policy = policy(),
	}):after(function()
		saving:set(false)
		if done then
			done()
		end
		bots.refresh()
	end, function()
		saving:set(false)
		toast.show { title = ui.t("bots.settings.toast_save"):get(), tone = "danger" }
	end)
end

-- Changing just the picture: the rest of the Bot's fields ride untouched.
local function save_avatar(params: any)
	if remote:get() then
		return
	end
	avatar_saving:set(true)
	params.botId = id:get()
	bots.call("UpdateBot", params):after(function()
		avatar_saving:set(false)
		avatar_picker:set(false)
		bots.refresh()
		M.load(id:get())
	end, function()
		avatar_saving:set(false)
		toast.show { title = ui.t("bots.settings.toast_avatar"):get(), tone = "danger" }
	end)
end

local function choose_avatar()
	ui.open_files({
		title = ui.t("bots.settings.avatar_choose"):get(),
		filters = {
			{
				ui.t("bots.settings.avatar_images"):get(),
				{ "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff" },
			},
		},
	}):after(function(files: { File })
		local picked = files[1]
		if picked then
			save_avatar({ avatarPath = picked.path })
		end
	end)
end

-- Renaming just the Bot: UpdateBot takes a partial update, so the rest of
-- the Bot stays as it is. The name beside the face turns into a field where
-- it stands; Enter saves, Escape cancels.
local function trimmed_name(): string
	local value = name_draft:peek()
	return string.match(value, "^%s*(.-)%s*$") or ""
end

local function edit_name()
	if remote:peek() then
		return
	end
	name_draft:set(name:peek())
	editing_name:set(true)
end

local function cancel_name()
	if saving_name:peek() then
		return
	end
	editing_name:set(false)
	name_draft:set("")
end

local function save_name()
	if remote:peek() or saving_name:peek() then
		return
	end
	local next_name = trimmed_name()
	if next_name == "" then
		return
	end
	if next_name == name:peek() then
		editing_name:set(false)
		name_draft:set("")
		return
	end
	saving_name:set(true)
	bots.call("UpdateBot", { botId = id:get(), name = next_name }):after(function()
		saving_name:set(false)
		editing_name:set(false)
		name_draft:set("")
		name:set(next_name)
		bots.refresh()
	end, function()
		saving_name:set(false)
		toast.show { title = ui.t("bots.settings.toast_save"):get(), tone = "danger" }
	end)
end

local function remove()
	local chat = home:peek()
	removing:set(true)
	bots.call("DeleteBot", { botId = id:get() }):after(function()
		ui.batch(function()
			removing:set(false)
			confirm:set(false)
			id:set("")
			home:set("")
		end)
		-- (Its own chat is gone with it: the window closes it.)
		bots.gone(chat)
		bots.refresh()
	end, function()
		removing:set(false)
		toast.show { title = ui.t("bots.settings.toast_remove"):get(), tone = "danger" }
	end)
end

-- What a saved binding looks like when sent back whole (UpdateBot replaces
-- the list, so a field nobody touched keeps its value).
local function copy_binding(binding: any): any
	local copy = {
		spaceId = binding.spaceId,
		alias = binding.alias,
		baseBranch = binding.baseBranch or "",
		checkout = binding.checkout or "worktree",
		instructions = binding.instructions or "",
	}
	return copy
end

local function save_project_branch(row: any)
	if project_saving:peek() or remote:peek() then
		return
	end
	local branch = string.match(project_draft:peek(), "^%s*(.-)%s*$") or ""
	local next_projects = {}
	local found = false
	for _, binding in projects:peek() do
		local copy = copy_binding(binding)
		if copy.spaceId == row.spaceId then
			copy.baseBranch = branch
			found = true
		end
		table.insert(next_projects, copy)
	end
	if not found then
		table.insert(next_projects, {
			spaceId = row.spaceId,
			alias = row.alias,
			baseBranch = branch,
			checkout = "worktree",
			instructions = "",
		})
	end
	project_saving:set(true)
	bots.call("UpdateBot", { botId = id:get(), projects = next_projects }):after(function()
		project_saving:set(false)
		editing_project:set("")
		bots.refresh()
		M.load(id:get())
	end, function()
		project_saving:set(false)
		toast.show { title = ui.t("bots.settings.toast_save"):get(), tone = "danger" }
	end)
end

local function remove_project(row: any)
	if project_saving:peek() or remote:peek() then
		return
	end
	project_saving:set(true)
	bots.call("RemoveBotProject", { botId = id:get(), spaceId = row.spaceId }):after(function()
		project_saving:set(false)
		if editing_project:peek() == row.spaceId then
			editing_project:set("")
		end
		bots.refresh()
		M.load(id:get())
	end, function()
		project_saving:set(false)
		toast.show { title = ui.t("bots.settings.project_remove_failed"):get(), tone = "danger" }
	end)
end

local function project_cell(row: any): Node
	local function branch_text(): string
		local base = row.baseBranch or ""
		if base == "" then
			return ui.t("bots.settings.project_branch_unset"):get()
		end
		if row.baseBranchValid == false then
			return ui.t("bots.settings.project_branch_missing", { branch = base }):get()
		end
		return base
	end
	return ui.column {
		w_full = true,
		ds.Settings.Row {
			icon = "folder",
			label = if (row.alias or "") ~= "" then row.alias else row.spaceId,
			description = function(): string
				local base = row.baseBranch or ""
				if base == "" or row.baseBranchValid == false then
					return ui.t("bots.settings.project_branch_missing_hint"):get()
				end
				return row.path or ""
			end,
			truncate = true,
			control = ui.row {
				items = "center",
				gap = "$space.2",
				ui.text {
					branch_text,
					text_size = "$font.size.sm",
					color = function(): string
						local base = row.baseBranch or ""
						if base == "" or row.baseBranchValid == false then
							return "$danger"
						end
						return "$text.secondary"
					end,
				},
				ds.Button {
					ui.t("bots.settings.project_branch_edit"):get(),
					tone = "ghost",
					size = "sm",
					disabled = remote,
					on_click = function()
						local base = row.baseBranch or ""
						project_draft:set(if base ~= "" then base else (row.detectedBaseBranch or ""))
						editing_project:set(row.spaceId)
					end,
				},
				ds.IconButton {
					icon = "shield-check",
					label = ui.t("bots.settings.outcome_grant"):get(),
					tooltip = ui.t("bots.settings.outcome_grant"):get(),
					tone = "quiet",
					size = "sm",
					disabled = remote,
					on_click = function()
						policy_extras.outcome_grant_project:set(row.spaceId)
						bots.call("GetOutcomeGrant", { botId = id:get(), spaceId = row.spaceId }):after(function(grant: any)
							policy_extras.outcome_grant_mode:set(if grant and grant.mode then grant.mode else "observe")
							policy_extras.outcome_grant_revision:set(if grant and grant.revision then grant.revision else 0)
							policy_extras.outcome_grant_dialog:set(true)
						end, function()
							toast.show { title = ui.t("bots.settings.outcome_grant_failed"):get(), tone = "danger" }
						end)
					end,
				},
				ds.IconButton {
					icon = "close-circle",
					label = ui.t("bots.settings.project_remove"):get(),
					tooltip = ui.t("bots.settings.project_remove"):get(),
					tone = "quiet",
					size = "sm",
					disabled = remote,
					on_click = function()
						remove_project(row)
					end,
				},
			},
		},
		ds.Reveal {
			open = function(): boolean
				return editing_project:get() == row.spaceId
			end,
			ds.Surface {
			kind = "sunken",
			w_full = true,
			ui.column {
				w_full = true,
				gap = "$space.2",
				p = "$space.3",
				ui.row {
					w_full = true,
					items = "center",
					ds.TextField {
						value = project_draft,
						label = ui.t("bots.settings.project_branch"):get(),
						placeholder = ui.t("bots.settings.project_branch_placeholder"):get(),
						w_full = true,
					},
				},
				ui.row {
					w_full = true,
					gap = "$space.2",
					justify = "end",
					ds.Button {
						ui.t("bots.settings.project_branch_cancel"):get(),
						tone = "ghost",
						size = "sm",
						on_click = function()
							editing_project:set("")
						end,
					},
					ds.Button {
						ui.t("bots.settings.project_branch_save"):get(),
						tone = "primary",
						size = "sm",
						busy = project_saving,
						on_click = function()
							save_project_branch(row)
						end,
					},
				},
			},
			},
		},
	}
end

function policy_extras.save_outcome_grant(mode: string)
	local expires = os.time() + 3600
	bots.call("SetOutcomeGrant", {
		botId = id:get(),
		spaceId = policy_extras.outcome_grant_project:get(),
		mode = mode,
		expectedRevision = policy_extras.outcome_grant_revision:get(),
		expiresAt = expires,
	}):after(function(grant: any)
		policy_extras.outcome_grant_mode:set(if grant and grant.mode then grant.mode else mode)
		policy_extras.outcome_grant_revision:set(if grant and grant.revision then grant.revision else 0)
		toast.show { title = ui.t("bots.settings.outcome_grant_saved"):get(), tone = "positive" }
	end, function()
		toast.show { title = ui.t("bots.settings.outcome_grant_failed"):get(), tone = "danger" }
	end)
end

function policy_extras.outcome_grant_dialog_view(): Node
	return ds.Dialog {
		open = policy_extras.outcome_grant_dialog,
		title = ui.t("bots.settings.outcome_grant"):get(),
		size = "sm",
		ds.Text { ui.t("bots.settings.outcome_grant_hint"):get(), style = "caption", tone = "secondary" },
		ui.column {
			w_full = true,
			gap = "$space.1",
			ui.each({ { value = "observe" }, { value = "repair-conflicts" }, { value = "repair-checks" } }, function(option: any): Node
				return ds.Button {
					ui.t(`bots.settings.outcome_mode_{option.value}`):get(),
					tone = if policy_extras.outcome_grant_mode:get() == option.value then "primary" else "ghost",
					size = "sm",
					on_click = function() policy_extras.save_outcome_grant(option.value) end,
				}
			end),
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

-- Orca's group heading: a small word above its card of rows, no card of its
-- own.
local function group(title: string, rows: Node?): Node
	return ui.column {
		w_full = true,
		gap = "$space.2",
		pt = "$space.3",
		ds.Text { title, style = "label", tone = "tertiary" },
		ds.Settings.Group { rows or nil },
	}
end

local function project_rows_group(): Node
	return ui.show(function(): boolean
		return #project_rows:get() > 0
	end, group(ui.t("bots.settings.group_projects"):get(), ui.column {
		ui.each(project_rows, project_cell, { key = function(row: any): string
			return row.spaceId
		end }),
	}))
end

-- A row that only says something (no chevron, no switch).
local function said(text: any): Node
	return ui.text { text, text_size = "$font.size.md", color = "$text.secondary" }
end

local function toggle(value: ui.State<boolean>, enabled: boolean?): Node
	return ds.Switch {
		value = value,
		disabled = enabled == false,
		on_change = function()
			save()
		end,
	}
end

local function soon(): Node
	return ds.Text { ui.t("bots.settings.soon"):get(), style = "caption", tone = "tertiary" }
end

-- The face at the top of the card is the way to change it: clicking it opens
-- the same picker the old avatar row opened.
local function avatar_button(): Node
	local label = ui.t("bots.settings.avatar_edit"):get()
	return ui.button {
		id = "bots-settings-avatar",
		label = label,
		tooltip = label,
		disabled = remote,
		w = 56,
		h = 56,
		shrink = 0,
		p = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.lg",
		bg = "#00000000",
		hover = { opacity = 0.85 },
		active = { opacity = 0.7 },
		cursor = function(): string
			if remote:get() then
				return "default"
			end
			return "pointer"
		end,
		on_click = function()
			if remote:peek() then
				return
			end
			avatar_picker:set(true)
		end,
		face.view {
			avatar = function(): string
				return avatar:get()
			end,
			avatar_file = function(): string
				return avatar_file:get()
			end,
			size = 56,
		},
	}
end

-- The name in place, turned into a field with Save and Cancel under it.
local function name_editor(): Node
	return ui.column {
		w_full = true,
		gap = "$space.2",
		ds.TextField {
			value = name_draft,
			name = ui.t("bots.settings.name_field"):get(),
			placeholder = ui.t("bots.wizard.name_placeholder"):get(),
			size = "sm",
			w_full = true,
			autofocus = true,
			select_on_focus = true,
			on_commit = function()
				save_name()
			end,
			on_key = function(e: any): boolean?
				if e.key == "Escape" then
					cancel_name()
					return true
				end
				return nil
			end,
		},
		ui.row {
			w_full = true,
			gap = "$space.1",
			items = "center",
			justify = "end",
			ds.Button {
				id = "bots-settings-name-cancel",
				ui.t("bots.settings.cancel"):get(),
				tone = "ghost",
				size = "sm",
				on_click = cancel_name,
			},
			ds.Button {
				id = "bots-settings-name-save",
				ui.t("bots.settings.save"):get(),
				tone = "primary",
				size = "sm",
				busy = saving_name,
				disabled = function(): boolean
					return trimmed_name() == ""
				end,
				on_click = save_name,
			},
		},
	}
end

local function card(): Node
	return ds.Surface {
		kind = "plain",
		w_full = true,
		ui.row {
			w_full = true,
			gap = "$space.3",
			items = "center",
			pt = "$space.2",
			pb = "$space.2",
			pl = "$space.3",
			pr = "$space.3",
			avatar_button(),
			-- (One line, fading: a long name must not wrap under the face and
			-- push it out of line.)
			ui.column {
				grow = 1,
				min_w = 0,
				gap = "$space.1",
				ui.show(ui.computed(function(): boolean
					return not editing_name:get()
				end), ui.row {
					w_full = true,
					items = "center",
					gap = "$space.1",
					ds.FadeText {
						function(): string
							return name:get()
						end,
						grow = 1,
						min_w = 0,
						text_size = "$font.size.lg",
						line_height = "$font.line.lg",
						weight = "$font.weight.medium",
						color = "$text.primary",
					},
					ds.IconButton {
						id = "bots-settings-name-edit",
						icon = "pen",
						label = ui.t("bots.settings.name_edit"):get(),
						tooltip = ui.t("bots.settings.name_edit"):get(),
						tone = "quiet",
						size = "sm",
						disabled = remote,
						on_click = edit_name,
					},
				}),
				ui.show(editing_name, name_editor()),
				ui.show(ui.computed(function(): boolean
					return device:get() ~= ""
				end), ui.row {
					gap = "$space.1",
					items = "center",
					ds.Icon { name = "monitor", size = 12, color = "$text.tertiary" },
					ds.FadeText {
						function(): string
							return ui.t("bots.section.from_device", { device = device:get() }):get()
						end,
						text_size = "$font.size.sm",
						color = "$text.tertiary",
					},
				}),
			},
		},
	}
end

local function preset_cell(name: string): Node
	local value = `preset:{name}`
	return ds.Surface {
		kind = "plain",
		interactive = true,
		selected = function(): boolean
			return avatar:get() == value
		end,
		on_click = function()
			save_avatar({ avatar = value })
		end,
		ui.column {
			gap = "$space.1",
			items = "center",
			p = "$space.2",
			face.view { avatar = value, avatar_file = "", size = 44 },
			ds.Text {
				ui.t(`bots.settings.avatar_preset_{name}`):get(),
				style = "caption",
				tone = "secondary",
			},
		},
	}
end

local function avatar_dialog(): Node
	return ds.Dialog {
		open = avatar_picker,
		title = ui.t("bots.settings.avatar"):get(),
		size = "sm",
		ds.Text {
			ui.t("bots.settings.avatar_pick_hint"):get(),
			style = "caption",
			tone = "secondary",
		},
		ui.row {
			w_full = true,
			gap = "$space.2",
			ui.each(face.PRESETS, preset_cell, { key = function(value: string): string
				return value
			end }),
		},
		ui.row {
			w_full = true,
			gap = "$space.2",
			items = "center",
			ds.IconButton {
				icon = "plus",
				label = ui.t("bots.settings.avatar_choose"):get(),
				tooltip = ui.t("bots.settings.avatar_choose"):get(),
				tone = "quiet",
				size = "sm",
				disabled = avatar_saving,
				on_click = function()
					choose_avatar()
				end,
			},
			ui.show(ui.computed(function(): boolean
				return avatar:get() ~= ""
			end), ds.Button {
				ui.t("bots.settings.avatar_default"):get(),
				tone = "ghost",
				size = "sm",
				disabled = avatar_saving,
				on_click = function()
					save_avatar({ avatar = "" })
				end,
			}),
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

-- (The avatar is changed from the card at the top; a Bot living on another
-- device still says here why its face and name won't open.)
local function avatar_rows(): Node
	return ui.show(remote, group(ui.t("bots.settings.group_avatar"):get(), ds.Settings.Row {
		icon = "monitor",
		label = ui.t("bots.settings.avatar_remote"):get(),
		description = ui.t("bots.settings.avatar_remote_hint"):get(),
	}))
end

local function csv_values(value: string): { string }
	local out = {}
	for item in string.gmatch(value, "[^,]+") do
		local trimmed = string.match(item, "^%s*(.-)%s*$")
		if trimmed ~= "" then
			table.insert(out, trimmed)
		end
	end
	return out
end

local function channel_label(binding: any): string
	if binding.channel == "feishu" then
		return ui.t("bots.settings.channel_feishu"):get()
	end
	return tostring(binding.channel or "Channel")
end

local function refresh_cli_status(): ()
	channel_cli_poll = channel_cli_poll + 1
	local gen = channel_cli_poll
	local ok, call = pcall(function()
		return bots.call("GetLarkCliStatus", { botId = id:get() })
	end)
	if not ok then
		channel_cli_status:set("unavailable")
		return
	end
	call:after(function(status: any)
		if gen ~= channel_cli_poll then
			return
		end
		local state = tostring((status and status.state) or "checking")
		channel_cli_status:set(state)
		channel_cli_version:set(tostring((status and status.version) or ""))
		channel_cli_error:set(tostring((status and status.error) or ""))
		if state == "downloading" and channel_editor:get() then
			ui.after(1500, function()
				if gen == channel_cli_poll and channel_editor:get() then
					refresh_cli_status()
				end
			end)
		end
	end, function()
		if gen == channel_cli_poll then
			channel_cli_status:set("unavailable")
		end
	end)
end

local function test_channel(binding: any?, include_form: boolean?): ()
	channel_status:set("testing")
	local params: { [string]: any } = {
		botId = id:get(),
		channel = if binding then binding.channel else channel_kind:get(),
	}
	if binding and binding.id then
		params.bindingId = binding.id
	end
	if not binding or include_form then
		local app_id = channel_app_id:peek()
		local app_secret = channel_app_secret:peek()
		if app_id ~= "" then params.appId = app_id end
		if app_secret ~= "" then params.appSecret = app_secret end
	end
	bots.call("TestBotChannel", params):after(function()
		channel_status:set("connected")
		toast.show { title = ui.t("bots.settings.channel_connected"):get(), tone = "positive" }
	end, function()
		channel_status:set("failed")
		toast.show { title = ui.t("bots.settings.channel_failed"):get(), tone = "danger" }
	end)
end

local function set_channel_enabled(binding: any, enabled: boolean)
	bots.call("SetBotChannelEnabled", { botId = id:get(), bindingId = binding.id, enabled = enabled }):after(function()
		bots.call("ListBotChannels", { botId = id:get() }):after(function(rows: any)
			channels:set(rows or {})
		end)
	end, function()
		toast.show { title = ui.t("bots.settings.channel_toggle_failed"):get(), tone = "danger" }
	end)
end

local function channel_cell(binding: any): Node
	return ds.Settings.Row {
		icon = "chat-round-line",
		label = channel_label(binding),
		description = function(): string
			local target = binding.conversationId or ""
			local mode = binding.mode or "mention"
			local text = `{target} · {mode}`
			if binding.enabled == false then
				text = text .. ` · {ui.t("bots.settings.channel_disabled"):get()}`
			end
			if type(binding.deliveryHealth) == "table" then
				text = text .. ` · {ui.t("bots.settings.channel_health"):get()}`
			end
			return text
		end,
		truncate = true,
		control = ui.row {
			items = "center",
			gap = "$space.1",
			if type(binding.deliveryHealth) == "table" then ds.Button {
				ui.t("bots.settings.channel_health_dismiss"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					bots.call("DismissBotChannelHealth", { botId = id:get(), bindingId = binding.id }):after(function()
						bots.call("ListBotChannels", { botId = id:get() }):after(function(rows: any)
							channels:set(rows or {})
						end)
					end, function()
						toast.show { title = ui.t("bots.settings.channel_delivery_failed"):get(), tone = "danger" }
					end)
				end,
			} else nil,
			ds.Button {
				(if binding.enabled == false then ui.t("bots.settings.channel_enable"):get() else ui.t("bots.settings.channel_disable"):get()),
				tone = "ghost",
				size = "sm",
				on_click = function()
					set_channel_enabled(binding, binding.enabled == false)
				end,
			},
			ds.Button {
				ui.t("bots.settings.channel_test"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					test_channel(binding)
				end,
			},
			ds.IconButton {
				icon = "pen",
				label = ui.t("bots.settings.channel_edit"):get(),
				tooltip = ui.t("bots.settings.channel_edit"):get(),
				tone = "quiet",
				size = "sm",
				on_click = function()
					channel_id:set(binding.id or "")
					channel_kind:set(binding.channel or "feishu")
					channel_app_id:set(binding.appId or "")
					channel_app_secret:set("")
					channel_credentials_configured:set(binding.credentialsConfigured == true)
					channel_status:set(if binding.credentialsConfigured == true then "configured" else "missing")
					channel_conversation:set(binding.conversationId or "")
					channel_mode:set(binding.mode or "mention")
					channel_project:set(binding.defaultProject or "")
					channel_branch:set(binding.defaultBranch or "")
					channel_users:set(table.concat(binding.allowedUsers or {}, ", "))
					channel_admins:set(table.concat(binding.adminUsers or {}, ", "))
					channel_progress:set(binding.notifyProgress ~= false)
					channel_delivery:set(binding.notifyDelivery ~= false)
					channel_enabled:set(binding.enabled ~= false)
					channel_editor:set(true)
					refresh_cli_status()
				end,
			},
			ds.IconButton {
				icon = "close-circle",
				label = ui.t("bots.settings.channel_delete"):get(),
				tooltip = ui.t("bots.settings.channel_delete"):get(),
				tone = "quiet",
				size = "sm",
				on_click = function()
					bots.call("DeleteBotChannel", { botId = id:get(), bindingId = binding.id }):after(function()
						bots.call("ListBotChannels", { botId = id:get() }):after(function(rows: any)
							channels:set(rows or {})
						end)
					end, function()
						toast.show { title = ui.t("bots.settings.channel_delete_failed"):get(), tone = "danger" }
					end)
				end,
			},
		}
	}
end

local function save_channel()
	local conversation = string.match(channel_conversation:peek(), "^%s*(.-)%s*$") or ""
	local binding_id = channel_id:peek()
	if binding_id == "" then
		if conversation == "" then
			binding_id = "feishu-direct"
		else
			binding_id = string.gsub(`feishu-{conversation}`, "[^%w%-]", "-")
		end
	end
	channel_busy:set(true)
	bots.call("UpsertBotChannel", {
		botId = id:get(),
		id = binding_id,
		channel = channel_kind:get(),
		tenantId = "",
		conversationId = conversation,
		appId = channel_app_id:peek(),
		appSecret = if channel_app_secret:peek() == "" then nil else channel_app_secret:peek(),
		mode = channel_mode:get(),
		enabled = channel_enabled:peek(),
		allowedUsers = csv_values(channel_users:peek()),
		adminUsers = csv_values(channel_admins:peek()),
		defaultProject = if channel_project:peek() == "" then nil else channel_project:peek(),
		defaultBranch = if channel_branch:peek() == "" then nil else channel_branch:peek(),
		notifyProgress = channel_progress:get(),
		notifyDelivery = channel_delivery:get(),
	}):after(function()
		channel_busy:set(false)
		channel_editor:set(false)
		bots.call("ListBotChannels", { botId = id:get() }):after(function(rows: any)
			channels:set(rows or {})
		end)
	end, function()
		channel_busy:set(false)
		toast.show { title = ui.t("bots.settings.channel_save_failed"):get(), tone = "danger" }
	end)
end

local function channel_dialog(): Node
	local function status(): string
		local state = channel_status:get()
		if state == "connected" then
			return ui.t("bots.settings.channel_status_connected"):get()
		elseif state == "testing" then
			return ui.t("bots.settings.channel_status_testing"):get()
		elseif state == "missing" then
			return ui.t("bots.settings.channel_status_missing"):get()
		elseif state == "configured" then
			return ui.t("bots.settings.channel_status_configured"):get()
		elseif state == "failed" then
			return ui.t("bots.settings.channel_status_failed"):get()
		end
		return ui.t("bots.settings.channel_status_unchecked"):get()
	end
	return ds.Dialog {
		open = channel_editor,
		title = ui.t("bots.settings.channel_dialog_title"):get(),
		size = "md",
		ui.column {
			w_full = true,
			gap = "$space.3",
			ds.Text { ui.t("bots.settings.channel_dialog_hint"):get(), style = "caption", tone = "secondary" },
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ds.Icon {
					name = if channel_cli_status:get() == "ready" then "check-circle" elseif channel_cli_status:get() == "failed" then "close-circle" else "clock-circle",
					size = 16,
					color = if channel_cli_status:get() == "ready" then "$success" elseif channel_cli_status:get() == "failed" then "$danger" else "$text.tertiary",
				},
				ds.Text { function(): string
					local state = channel_cli_status:get()
					if state == "ready" then
						return ui.t("bots.settings.lark_cli_ready", { version = channel_cli_version:get() }):get()
					end
					if state == "downloading" then
						return ui.t("bots.settings.lark_cli_downloading"):get()
					end
					if state == "failed" then
						local detail = channel_cli_error:get()
						if detail ~= "" then
							return ui.t("bots.settings.lark_cli_failed"):get() .. ": " .. string.sub(detail, 1, 120)
						end
						return ui.t("bots.settings.lark_cli_failed"):get()
					end
					if state == "unavailable" then
						return ui.t("bots.settings.lark_cli_unavailable"):get()
					end
					return ui.t("bots.settings.lark_cli_checking"):get()
				end, style = "caption", tone = "secondary" },
			},
			-- (The connection first: what it is and whether it answers.)
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.TextField { value = channel_conversation, label = ui.t("bots.settings.channel_conversation"):get(), placeholder = ui.t("bots.settings.channel_conversation_placeholder"):get(), w_full = true },
				ds.TextField { value = channel_app_id, label = ui.t("bots.settings.channel_app_id"):get(), placeholder = "cli_xxx", w_full = true },
				ds.TextField { value = channel_app_secret, label = ui.t("bots.settings.channel_app_secret"):get(), placeholder = function(): string
					return if channel_credentials_configured:get() then ui.t("bots.settings.channel_app_secret_configured"):get() else "app secret"
				end, password = true, w_full = true },
				ui.row {
					w_full = true,
					items = "center",
					gap = "$space.2",
					ui.row {
						grow = 1,
						min_w = 0,
						items = "center",
						gap = "$space.2",
						ds.Icon { name = if channel_status:get() == "connected" then "check-circle" elseif channel_status:get() == "failed" then "close-circle" else "shield-check", size = 16, color = if channel_status:get() == "connected" then "$success" elseif channel_status:get() == "failed" then "$danger" else "$text.tertiary" },
						ds.Text { status, grow = 1, min_w = 0, style = "caption", tone = "secondary" },
					},
					ds.Button {
						ui.t("bots.settings.channel_test"):get(),
						tone = "ghost",
						size = "sm",
						on_click = function()
							local existing_id = channel_id:peek()
							local existing_binding = nil
							if existing_id ~= "" then
								existing_binding = { id = existing_id, channel = channel_kind:get() }
							end
							test_channel(existing_binding, true)
						end,
					},
				},
			},
			ds.Divider {},
			-- (Then where its messages go and what it sends back.)
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Select {
					value = channel_mode,
					options = {
						{ value = "mention", label = ui.t("bots.settings.channel_mode_mention"):get() },
						{ value = "all", label = ui.t("bots.settings.channel_mode_all"):get() },
						{ value = "direct", label = ui.t("bots.settings.channel_mode_direct"):get() },
					},
					label = ui.t("bots.settings.channel_mode"):get(),
					w_full = true,
				},
				ui.row {
					w_full = true,
					gap = "$space.2",
					ds.TextField { value = channel_project, label = ui.t("bots.settings.channel_project"):get(), placeholder = ui.t("bots.settings.channel_project_placeholder"):get(), grow = 1, min_w = 0 },
					ds.TextField { value = channel_branch, label = ui.t("bots.settings.channel_branch"):get(), placeholder = ui.t("bots.settings.channel_branch_placeholder"):get(), grow = 1, min_w = 0 },
				},
				ds.TextField { value = channel_users, label = ui.t("bots.settings.channel_users"):get(), placeholder = ui.t("bots.settings.channel_users_placeholder"):get(), w_full = true },
				ds.TextField { value = channel_admins, label = ui.t("bots.settings.channel_admins"):get(), placeholder = ui.t("bots.settings.channel_admins_placeholder"):get(), w_full = true },
				ds.Checkbox {
					value = channel_progress,
					label = ui.t("bots.settings.channel_progress"):get(),
					description = ui.t("bots.settings.channel_progress_hint"):get(),
				},
				ds.Checkbox {
					value = channel_delivery,
					label = ui.t("bots.settings.channel_delivery"):get(),
					description = ui.t("bots.settings.channel_delivery_hint"):get(),
				},
			},
		},
		confirm = {
			label = function(): string
				if channel_id:peek() ~= "" then
					return ui.t("bots.settings.save"):get()
				end
				return ui.t("bots.settings.channel_save"):get()
			end,
			busy = channel_busy,
			on_click = save_channel,
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

local function channel_rows(): Node
	return group(ui.t("bots.settings.group_channels"):get(), ui.column {
		ui.show(function(): boolean
			return #channels:get() == 0
		end, ds.Settings.Row {
			icon = "plug-circle",
			label = ui.t("bots.settings.channel_empty"):get(),
			description = ui.t("bots.settings.channel_empty_hint"):get(),
		}),
		ui.each(channels, channel_cell, { key = function(binding: any): string return binding.id end }),
		ds.Settings.Row {
			icon = "plus",
			label = ui.t("bots.settings.channel_add"):get(),
			description = ui.t("bots.settings.channel_add_hint"):get(),
			control = ds.Button {
				ui.t("bots.settings.channel_add"):get(),
				tone = "primary",
				size = "sm",
				on_click = function()
					channel_id:set("")
					channel_kind:set("feishu")
					channel_app_id:set("")
					channel_app_secret:set("")
					channel_credentials_configured:set(false)
					channel_status:set("unchecked")
					channel_conversation:set("")
					channel_mode:set("mention")
					channel_project:set("")
					channel_branch:set("")
					channel_users:set("")
					channel_admins:set("")
					channel_progress:set(true)
					channel_delivery:set(true)
					channel_enabled:set(true)
					channel_editor:set(true)
					refresh_cli_status()
				end,
			},
		},
	})
end

-- Native frontdesk: provider detection, credentials, usage, report policy.

local PROVIDERS = {
	{ value = "anthropic", label = "bots.settings.frontdesk_provider_anthropic" },
	{ value = "openAi", label = "bots.settings.frontdesk_provider_openai" },
	{ value = "openAiCompat", label = "bots.settings.frontdesk_provider_compat" },
	{ value = "local", label = "bots.settings.frontdesk_provider_local" },
}

local function provider_options(): { { value: string, label: string } }
	local out = {}
	for _, option in PROVIDERS do
		table.insert(out, { value = option.value, label = ui.t(option.label):get() })
	end
	return out
end

local function provider_label(value: any): string
	for _, option in PROVIDERS do
		if option.value == value then
			return ui.t(option.label):get()
		end
	end
	return tostring(value or "")
end

local function reasoning_options(): { { value: string, label: string } }
	local out = {}
	for _, level in { "default", "low", "medium", "high", "xhigh", "max" } do
		table.insert(out, { value = level, label = ui.t("bots.settings.effort_" .. level):get() })
	end
	return out
end

local function trim_text(value: string): string
	return string.match(value or "", "^%s*(.-)%s*$") or ""
end

local function usage_cost_text(value: any): string
	if value == nil then
		return "—"
	end
	local n = tonumber(value)
	if not n then
		return "—"
	end
	if n >= 1 then
		return string.format("$%.2f", n)
	end
	if n >= 0.01 then
		return string.format("$%.3f", n)
	end
	return string.format("$%.4f", n)
end

local function usage_tokens_text(value: any): string
	local n = tonumber(value) or 0
	if n >= 1000000 then
		return string.format("%.1fM", n / 1000000)
	end
	if n >= 1000 then
		return string.format("%.1fK", n / 1000)
	end
	return tostring(n)
end

local function usage_ms_text(value: any): string
	if value == nil then
		return "—"
	end
	local n = tonumber(value)
	if not n then
		return "—"
	end
	if n >= 1000 then
		return string.format("%.2fs", n / 1000)
	end
	return string.format("%dms", math.floor(n + 0.5))
end

local function load_native_models()
	if native_models_loading:get() then
		return
	end
	local provider = native_provider:get()
	local base_url = trim_text(native_base_url:peek())
	local credential = trim_text(native_credential:peek())
	if provider == "" then
		return
	end
	native_models_loading:set(true)
	local bot_id = id:get()
	local ok, call = pcall(function()
		return bots.call("ListFrontDeskModels", {
			botId = bot_id,
			provider = provider,
			baseUrl = base_url,
			credential = credential,
		})
	end)
	if not ok then
		native_models_loading:set(false)
		native_models:set({})
		native_models_stale:set(false)
		native_models_suggestion:set("")
		return
	end
	call:after(function(result: any)
		native_models_loading:set(false)
		result = result or {}
		local models = result.models or {}
		native_models:set(models)
		local current = trim_text(native_model:get())
		local stale = result.stale == true
		if current == "" then
			stale = false
		end
		native_models_stale:set(stale)
		native_models_suggestion:set(tostring(result.suggestion or ""))
	end, function()
		native_models_loading:set(false)
		native_models:set({})
		native_models_stale:set(false)
		native_models_suggestion:set("")
	end)
end

local function model_options(): { { value: string, label: string } }
	local out = {}
	local current = trim_text(native_model:get())
	local models = native_models:get()
	local found = false
	for _, model in models do
		local id_value = tostring(model)
		if id_value == current then
			found = true
		end
		table.insert(out, { value = id_value, label = id_value })
	end
	if current ~= "" and not found then
		table.insert(out, 1, {
			value = current,
			label = ui.t("bots.settings.frontdesk_model_unavailable", { model = current }):get(),
		})
	end
	return out
end

local function scan_providers()
	provider_scanning:set(true)
	provider_error:set("")
	local ok, call = pcall(function()
		return bots.call("DetectFrontDeskProviders", {})
	end)
	if not ok then
		provider_scanning:set(false)
		provider_scanned:set(true)
		provider_error:set(ui.t("bots.settings.frontdesk_scan_failed"):get())
		return
	end
	call:after(function(result: any)
		provider_scanning:set(false)
		provider_scanned:set(true)
		provider_candidates:set((result and result.candidates) or {})
	end, function()
		provider_scanning:set(false)
		provider_scanned:set(true)
		provider_error:set(ui.t("bots.settings.frontdesk_scan_failed"):get())
	end)
end

local function open_frontdesk()
	provider_error:set("")
	provider_candidates:set({})
	native_models:set({})
	native_models_stale:set(false)
	native_models_suggestion:set("")
	frontdesk_dialog:set(true)
	scan_providers()
	load_native_models()
end

local function apply_native_runtime(fd: any)
	if type(fd) ~= "table" or fd.kind ~= "native" then
		return
	end
	local next_runtime: any = {}
	for k, v in pairs(runtime:get()) do
		next_runtime[k] = v
	end
	next_runtime.frontdesk = fd
	runtime:set(next_runtime)
	frontdesk_mode:set("native")
	native_provider:set(fd.provider or "anthropic")
	native_model:set(fd.model or "")
	native_base_url:set(fd.baseUrl or "")
	native_credential:set(fd.credential or "")
	native_rounds:set(fd.maxRounds or 4)
	native_reasoning:set(fd.reasoning or "default")
end

local function apply_candidate(candidate: any)
	if native_busy:get() or remote:get() then
		return
	end
	native_busy:set(true)
	local bot_id = id:get()
	bots.call("ApplyFrontDeskProvider", { botId = bot_id, candidateId = candidate.id }):after(function(result: any)
		native_busy:set(false)
		if id:get() ~= bot_id then
			return
		end
		local bot = result and result.bot
		local fd = bot and bot.policy and bot.policy.runtime and bot.policy.runtime.frontdesk
		apply_native_runtime(fd)
		native_models:set({})
		native_models_stale:set(false)
		native_models_suggestion:set("")
		frontdesk_dialog:set(false)
		toast.show { title = ui.t("bots.settings.frontdesk_applied"):get(), tone = "positive" }
		bots.refresh()
	end, function()
		native_busy:set(false)
		toast.show { title = ui.t("bots.settings.frontdesk_apply_failed"):get(), tone = "danger" }
	end)
end

local function save_native_secret()
	if native_busy:get() or remote:get() then
		return
	end
	local secret = trim_text(native_secret:peek())
	if secret == "" then
		return
	end
	local slot = trim_text(native_credential:peek())
	if slot == "" then
		slot = "frontdesk-manual"
	end
	native_busy:set(true)
	bots.call("SaveFrontDeskCredential", { name = slot, secret = secret }):after(function()
		native_busy:set(false)
		native_secret:set("")
		native_credential:set(slot)
		toast.show { title = ui.t("bots.settings.frontdesk_secret_saved"):get(), tone = "positive" }
	end, function()
		native_busy:set(false)
		toast.show { title = ui.t("bots.settings.frontdesk_secret_failed"):get(), tone = "danger" }
	end)
end

local function save_native()
	if saving:get() or remote:get() then
		return
	end
	local model = trim_text(native_model:peek())
	if model == "" then
		toast.show { title = ui.t("bots.settings.frontdesk_model_required"):get(), tone = "danger" }
		return
	end
	local base_url = trim_text(native_base_url:peek())
	local credential = trim_text(native_credential:peek())
	local reasoning = native_reasoning:peek()
	local fd: any = {
		kind = "native",
		provider = native_provider:peek(),
		model = model,
		maxRounds = native_rounds:get(),
	}
	if base_url ~= "" then
		fd.baseUrl = base_url
	end
	if credential ~= "" then
		fd.credential = credential
	end
	if reasoning ~= "default" then
		fd.reasoning = reasoning
	end
	local next_runtime: any = {}
	for k, v in pairs(runtime:get()) do
		next_runtime[k] = v
	end
	next_runtime.frontdesk = fd
	local next_policy = policy()
	next_policy.runtime = next_runtime
	local bot_id = id:get()
	saving:set(true)
	bots.call("UpdateBot", { botId = bot_id, policy = next_policy }):after(function()
		saving:set(false)
		if id:get() == bot_id then
			runtime:set(next_runtime)
			frontdesk_mode:set("native")
			frontdesk_dialog:set(false)
			toast.show { title = ui.t("bots.settings.frontdesk_saved"):get(), tone = "positive" }
		end
		bots.refresh()
	end, function()
		saving:set(false)
		toast.show { title = ui.t("bots.settings.toast_save"):get(), tone = "danger" }
	end)
end

local function candidate_source_label(source: any): string
	if source == "claude-code" then
		return ui.t("bots.settings.frontdesk_source_claude"):get()
	end
	if source == "codex" then
		return ui.t("bots.settings.frontdesk_source_codex"):get()
	end
	if source == "cc-switch" then
		return ui.t("bots.settings.frontdesk_source_ccswitch"):get()
	end
	if source == "magpie" then
		return ui.t("bots.settings.frontdesk_source_magpie"):get()
	end
	return tostring(source or "")
end

local function candidate_cell(candidate: any): Node
	return ds.Settings.Row {
		icon = "plug-circle",
		label = if (candidate.label or "") ~= "" then candidate.label else candidate_source_label(candidate.source),
		description = function(): string
			local parts = { provider_label(candidate.provider), candidate.model or "" }
			if candidate.baseUrl and candidate.baseUrl ~= "" then
				table.insert(parts, candidate.baseUrl)
			end
			if candidate.hasCredential then
				table.insert(parts, ui.t("bots.settings.frontdesk_candidate_credential", { hint = candidate.credentialHint or "" }):get())
			else
				table.insert(parts, ui.t("bots.settings.frontdesk_candidate_no_credential"):get())
			end
			return table.concat(parts, " · ")
		end,
		truncate = true,
		control = ds.Button {
			ui.t("bots.settings.frontdesk_apply"):get(),
			tone = "primary",
			size = "sm",
			disabled = native_busy,
			on_click = function()
				apply_candidate(candidate)
			end,
		},
	}
end

local function frontdesk_dialog_view(): Node
	return ds.Dialog {
		open = frontdesk_dialog,
		title = ui.t("bots.settings.frontdesk_dialog_title"):get(),
		size = "lg",
		ui.column {
			w_full = true,
			gap = "$space.3",
			ds.Text { ui.t("bots.settings.frontdesk_dialog_hint"):get(), style = "caption", tone = "secondary" },
			ui.text {
				function(): string
					if frontdesk_mode:get() == "native" then
						return ui.t("bots.settings.frontdesk_current", {
							provider = provider_label(native_provider:get()),
							model = native_model:get(),
						}):get()
					end
					return ui.t("bots.settings.frontdesk_unconfigured"):get()
				end,
				text_size = "$font.size.sm",
				color = "$text.secondary",
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Button {
					ui.t("bots.settings.frontdesk_detect"):get(),
					tone = "secondary",
					size = "sm",
					disabled = provider_scanning,
					on_click = function()
						scan_providers()
					end,
				},
				ui.show(function(): boolean
					return provider_scanning:get()
				end, ds.Text { ui.t("bots.settings.frontdesk_detecting"):get(), style = "caption", tone = "secondary" }),
				ui.show(function(): boolean
					return provider_error:get() ~= ""
				end, ds.Text { provider_error, style = "caption", tone = "danger" }),
				ui.show(function(): boolean
					return not provider_scanning:get() and #provider_candidates:get() > 0
				end, ui.column {
					w_full = true,
					gap = "$space.1",
					ds.Text { ui.t("bots.settings.frontdesk_detected"):get(), style = "label", tone = "tertiary" },
					ui.each(provider_candidates, candidate_cell, { key = function(candidate: any): string
						return candidate.id
					end }),
				}),
				ui.show(function(): boolean
					return not provider_scanning:get() and #provider_candidates:get() == 0
				end, ds.Text {
					function(): string
						if provider_scanned:get() then
							return ui.t("bots.settings.frontdesk_none"):get()
						end
						return ui.t("bots.settings.frontdesk_scan_hint"):get()
					end,
					style = "caption",
					tone = "secondary",
				}),
			},
			ui.column {
				w_full = true,
				gap = "$space.2",
				ds.Text { ui.t("bots.settings.frontdesk_manual"):get(), style = "label", tone = "tertiary" },
				ds.Select {
					value = native_provider,
					options = provider_options(),
					label = ui.t("bots.settings.frontdesk_provider"):get(),
					w_full = true,
				},
				ui.show(function(): boolean
					return #native_models:get() > 0
				end, ds.Select {
					value = native_model,
					options = model_options(),
					label = ui.t("bots.settings.frontdesk_model"):get(),
					w_full = true,
				}),
				ui.show(function(): boolean
					return #native_models:get() == 0
				end, ds.TextField {
					value = native_model,
					label = ui.t("bots.settings.frontdesk_model"):get(),
					placeholder = ui.t("bots.settings.model_default"):get(),
					w_full = true,
				}),
				ui.show(function(): boolean
					return native_models_loading:get()
				end, ds.Text { ui.t("bots.settings.frontdesk_models_loading"):get(), style = "caption", tone = "secondary" }),
				ui.show(function(): boolean
					return native_models_stale:get()
				end, ui.column {
					w_full = true,
					gap = "$space.1",
					ds.Text {
						function(): string
							return ui.t("bots.settings.frontdesk_model_stale", { model = native_model:get() }):get()
						end,
						style = "caption",
						tone = "danger",
					},
					ui.show(function(): boolean
						return native_models_suggestion:get() ~= ""
					end, ds.Button {
						function(): string
							return ui.t("bots.settings.frontdesk_model_use", { model = native_models_suggestion:get() }):get()
						end,
						tone = "primary",
						size = "sm",
						on_click = function()
							local suggestion = native_models_suggestion:get()
							if suggestion ~= "" then
								native_model:set(suggestion)
								native_models_stale:set(false)
							end
						end,
					}),
				}),
				ui.row {
					w_full = true,
					items = "end",
					gap = "$space.2",
					ds.Button {
						ui.t("bots.settings.frontdesk_models_refresh"):get(),
						tone = "secondary",
						size = "sm",
						disabled = native_models_loading,
						on_click = function()
							load_native_models()
						end,
					},
				},
				ds.TextField {
					value = native_base_url,
					label = ui.t("bots.settings.frontdesk_base_url"):get(),
					placeholder = "https://api.example.com/v1",
					w_full = true,
				},
				ds.TextField {
					value = native_credential,
					label = ui.t("bots.settings.frontdesk_credential_slot"):get(),
					placeholder = "frontdesk-manual",
					w_full = true,
				},
				ui.row {
					w_full = true,
					items = "end",
					gap = "$space.2",
					ui.column {
						grow = 1,
						min_w = 0,
						ds.TextField {
							value = native_secret,
							label = ui.t("bots.settings.frontdesk_secret"):get(),
							placeholder = ui.t("bots.settings.frontdesk_secret_placeholder"):get(),
							password = true,
							w_full = true,
						},
					},
					ds.Button {
						ui.t("bots.settings.frontdesk_secret_save"):get(),
						tone = "secondary",
						size = "sm",
						disabled = native_busy,
						on_click = function()
							save_native_secret()
						end,
					},
				},
				ui.row {
					w_full = true,
					gap = "$space.2",
					ui.column {
						grow = 1,
						min_w = 0,
						ds.Select {
							value = native_reasoning,
							options = reasoning_options(),
							label = ui.t("bots.settings.effort"):get(),
							w_full = true,
						},
					},
					ui.column {
						w = 150,
						ds.Select {
							value = native_rounds,
							options = counted(1, 8),
							label = ui.t("bots.settings.frontdesk_max_rounds"):get(),
							w_full = true,
						},
					},
				},
			},
		},
		confirm = {
			label = ui.t("bots.settings.frontdesk_save"):get(),
			busy = saving,
			on_click = function()
				save_native()
			end,
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

local function load_usage()
	usage_loading:set(true)
	usage_error:set("")
	local ok, call = pcall(function()
		return bots.call("GetFrontDeskUsage", { botId = id:get() })
	end)
	if not ok then
		usage_loading:set(false)
		usage_error:set(ui.t("bots.settings.frontdesk_usage_failed"):get())
		return
	end
	call:after(function(result: any)
		usage_loading:set(false)
		result = result or {}
		usage:set(result)
		local turns = result.turns or {}
		local recent = {}
		local first = #turns
		for i = #turns, 1, -1 do
			if #recent >= 20 then
				break
			end
			local record = turns[i]
			table.insert(recent, {
				id = tostring(record.turnId or i),
				model = tostring(record.model or ""),
				source = tostring(record.source or ""),
				at = tostring(record.at or ""),
				input = tonumber(record.metrics and record.metrics.inputTokens) or 0,
				output = tonumber(record.metrics and record.metrics.outputTokens) or 0,
				cost = record.estimatedCostUsd,
			})
		end
		usage_recent:set(recent)
	end, function()
		usage_loading:set(false)
		usage_error:set(ui.t("bots.settings.frontdesk_usage_failed"):get())
	end)
end

local function open_usage()
	usage:set({})
	usage_recent:set({})
	usage_error:set("")
	usage_dialog:set(true)
	load_usage()
end

local function usage_line(label: string, value: any): Node
	return ui.row {
		w_full = true,
		items = "center",
		justify = "space-between",
		gap = "$space.3",
		ui.text { label, text_size = "$font.size.sm", color = "$text.secondary" },
		ui.text { value, text_size = "$font.size.sm", color = "$text.primary" },
	}
end

local function usage_turn_cell(record: any): Node
	return ui.column {
		w_full = true,
		gap = "$space.1",
		ui.text {
			`{record.model} · {record.source} · {usage_tokens_text(record.input + record.output)} tok · {usage_cost_text(record.cost)}`,
			text_size = "$font.size.sm",
			color = "$text.primary",
		},
		ui.text {
			string.sub(record.at, 1, 19),
			text_size = "$font.size.xs",
			color = "$text.tertiary",
		},
	}
end

local function usage_dialog_view(): Node
	return ds.Dialog {
		open = usage_dialog,
		title = ui.t("bots.settings.frontdesk_usage_title"):get(),
		size = "lg",
		ui.column {
			w_full = true,
			gap = "$space.3",
			ui.show(usage_loading, ds.Text { ui.t("bots.settings.frontdesk_usage_loading"):get(), style = "caption", tone = "secondary" }),
			ui.show(function(): boolean
				return usage_error:get() ~= ""
			end, ds.Text { usage_error, style = "caption", tone = "danger" }),
			ui.show(function(): boolean
				return not usage_loading:get() and usage_error:get() == "" and (tonumber((usage:get().totals or {}).turns) or 0) == 0
			end, ds.Text { ui.t("bots.settings.frontdesk_usage_empty"):get(), style = "caption", tone = "secondary" }),
			ui.show(function(): boolean
				return (tonumber((usage:get().totals or {}).turns) or 0) > 0
			end, ui.column {
				w_full = true,
				gap = "$space.2",
				ui.column {
					w_full = true,
					gap = "$space.1",
					usage_line(ui.t("bots.settings.frontdesk_usage_turns"):get(), function(): string
						local totals = usage:get().totals or {}
						return tostring(totals.turns or 0)
					end),
					usage_line(ui.t("bots.settings.frontdesk_usage_tokens"):get(), function(): string
						local totals = usage:get().totals or {}
						return ui.t("bots.settings.frontdesk_usage_tokens_value", {
							input = usage_tokens_text(totals.inputTokens),
							output = usage_tokens_text(totals.outputTokens),
							cache_read = usage_tokens_text(totals.cacheReadTokens),
							cache_write = usage_tokens_text(totals.cacheWriteTokens),
						}):get()
					end),
					usage_line(ui.t("bots.settings.frontdesk_usage_cost"):get(), function(): string
						local totals = usage:get().totals or {}
						local priced = ui.t("bots.settings.frontdesk_usage_priced", {
							priced = tostring(totals.pricedTurns or 0),
							turns = tostring(totals.turns or 0),
						}):get()
						return `{usage_cost_text(totals.estimatedCostUsd)} · {priced}`
					end),
				},
				ui.show(function(): boolean
					return (tonumber((usage:get().totals or {}).unpricedTurns) or 0) > 0
				end, ds.Text { ui.t("bots.settings.frontdesk_usage_unpriced"):get(), style = "caption", tone = "secondary" }),
				ds.Text { ui.t("bots.settings.frontdesk_usage_latency"):get(), style = "label", tone = "tertiary" },
				ui.column {
					w_full = true,
					gap = "$space.1",
					ui.row {
						w_full = true,
						items = "center",
						justify = "space-between",
						ui.text { ui.t("bots.settings.frontdesk_usage_first_token"):get(), text_size = "$font.size.sm", color = "$text.secondary" },
						ui.text {
							function(): string
								local percentiles = (usage:get().percentiles or {}).firstTokenMs
								if percentiles == nil then
									return "—"
								end
								return `P50 {usage_ms_text(percentiles.p50Ms)} · P95 {usage_ms_text(percentiles.p95Ms)}`
							end,
							text_size = "$font.size.sm",
							color = "$text.primary",
						},
					},
					ui.row {
						w_full = true,
						items = "center",
						justify = "space-between",
						ui.text { ui.t("bots.settings.frontdesk_usage_total"):get(), text_size = "$font.size.sm", color = "$text.secondary" },
						ui.text {
							function(): string
								local percentiles = (usage:get().percentiles or {}).totalMs
								if percentiles == nil then
									return "—"
								end
								return `P50 {usage_ms_text(percentiles.p50Ms)} · P95 {usage_ms_text(percentiles.p95Ms)}`
							end,
							text_size = "$font.size.sm",
							color = "$text.primary",
						},
					},
				},
				ds.Text { ui.t("bots.settings.frontdesk_usage_recent"):get(), style = "label", tone = "tertiary" },
				ui.scroll {
					id = "bots-usage-scroll",
					w_full = true,
					h = 220,
					ui.column {
						w_full = true,
						gap = "$space.2",
						ui.each(usage_recent, usage_turn_cell, { key = function(record: any): string
							return record.id
						end }),
					},
				},
			}),
		},
		cancel = ui.t("bots.settings.frontdesk_close"):get(),
	}
end

local function report_row(icon: string, label_key: string, hint_key: string, value: any): Node
	return ds.Settings.Row {
		icon = icon,
		label = ui.t(label_key):get(),
		description = ui.t(hint_key):get(),
		truncate = true,
		control = ds.Switch { value = value },
	}
end

local function report_dialog_view(): Node
	return ds.Dialog {
		open = report_dialog,
		title = ui.t("bots.settings.report_dialog_title"):get(),
		size = "md",
		ui.column {
			w_full = true,
			gap = "$space.2",
			ds.Text { ui.t("bots.settings.report_dialog_hint"):get(), style = "caption", tone = "secondary" },
			report_row(
				"eye",
				"bots.settings.report_silent_progress",
				"bots.settings.report_silent_progress_hint",
				rp_silent
			),
			report_row(
				"check-circle",
				"bots.settings.report_wake_done",
				"bots.settings.report_wake_done_hint",
				rp_done
			),
			report_row(
				"close-circle",
				"bots.settings.report_wake_failure",
				"bots.settings.report_wake_failure_hint",
				rp_failure
			),
			report_row(
				"clock-circle",
				"bots.settings.report_wake_waiting",
				"bots.settings.report_wake_waiting_hint",
				rp_waiting
			),
			ds.Settings.Row {
				icon = "refresh",
				label = ui.t("bots.settings.report_merge_window"):get(),
				description = ui.t("bots.settings.report_merge_window_hint"):get(),
				truncate = true,
				control = ds.Select {
					value = rp_merge,
					options = {
						{ value = 0, label = "0 ms" },
						{ value = 300, label = "300 ms" },
						{ value = 500, label = "500 ms" },
						{ value = 800, label = "800 ms" },
						{ value = 1500, label = "1500 ms" },
						{ value = 3000, label = "3000 ms" },
					},
					name = ui.t("bots.settings.report_merge_window"):get(),
					w = 120,
				},
			},
		},
		confirm = {
			label = ui.t("bots.settings.save"):get(),
			busy = saving,
			on_click = function()
				save(function()
					report_dialog:set(false)
				end)
			end,
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

policy_extras.heartbeat_summary = function(): string
	if not policy_extras.hb_enabled:get() then
		return ui.t("bots.settings.heartbeat_summary_off"):get()
	end
	return ui.t("bots.settings.heartbeat_summary_on", { minutes = policy_extras.hb_interval:get() }):get()
end

policy_extras.heartbeat_number_row = function(icon: string, label_key: string, hint_key: string, value: any, props: any): Node
	local stepper = ds.NumberStepper {
		value = value,
		min = props.min,
		max = props.max,
		step = props.step,
		unit = props.unit,
		name = ui.t(label_key):get(),
		w = props.w or 150,
		disabled = remote,
	}
	return ds.Settings.Row {
		icon = icon,
		label = ui.t(label_key):get(),
		description = ui.t(hint_key):get(),
		truncate = true,
		control = if props.id
			then ui.row { id = props.id, items = "center", gap = "$space.1", stepper }
			else stepper,
	}
end

policy_extras.heartbeat_dialog_view = function(): Node
	return ds.Dialog {
		open = policy_extras.heartbeat_dialog,
		title = ui.t("bots.settings.heartbeat_dialog_title"):get(),
		size = "md",
		ui.column {
			w_full = true,
			gap = "$space.2",
			ds.Text { ui.t("bots.settings.heartbeat_dialog_hint"):get(), style = "caption", tone = "secondary" },
			policy_extras.heartbeat_number_row(
				"clock-circle",
				"bots.settings.heartbeat_interval",
				"bots.settings.heartbeat_interval_hint",
				policy_extras.hb_interval,
				{ id = "hb-interval", min = 1, max = 1440, step = 5, unit = ui.t("bots.settings.heartbeat_unit_minutes"):get() }
			),
			policy_extras.heartbeat_number_row(
				"clock-circle",
				"bots.settings.heartbeat_quiet_start",
				"bots.settings.heartbeat_quiet_start_hint",
				policy_extras.hb_quiet_start,
				{ id = "hb-quiet-start", min = 0, max = 23, step = 1, unit = ":00", w = 126 }
			),
			policy_extras.heartbeat_number_row(
				"clock-circle",
				"bots.settings.heartbeat_quiet_end",
				"bots.settings.heartbeat_quiet_end_hint",
				policy_extras.hb_quiet_end,
				{ id = "hb-quiet-end", min = 0, max = 23, step = 1, unit = ":00", w = 126 }
			),
			policy_extras.heartbeat_number_row(
				"refresh",
				"bots.settings.heartbeat_max_runs",
				"bots.settings.heartbeat_max_runs_hint",
				policy_extras.hb_max_runs,
				{ id = "hb-max-runs", min = 1, max = 60, step = 1, w = 112 }
			),
			policy_extras.heartbeat_number_row(
				"wallet",
				"bots.settings.heartbeat_daily_tokens",
				"bots.settings.heartbeat_daily_tokens_hint",
				policy_extras.hb_daily_tokens,
				{ id = "hb-daily-tokens", min = 1000, max = 10000000, step = 10000, unit = ui.t("bots.settings.heartbeat_unit_tokens"):get(), w = 170 }
			),
			policy_extras.heartbeat_number_row(
				"clock-circle",
				"bots.settings.heartbeat_after_user",
				"bots.settings.heartbeat_after_user_hint",
				policy_extras.hb_after_user,
				{ id = "hb-after-user", min = 0, max = 720, step = 1, unit = ui.t("bots.settings.heartbeat_unit_minutes"):get() }
			),
			policy_extras.heartbeat_number_row(
				"list",
				"bots.settings.heartbeat_max_suggestions",
				"bots.settings.heartbeat_max_suggestions_hint",
				policy_extras.hb_max_suggestions,
				{ id = "hb-max-suggestions", min = 1, max = 10, step = 1, w = 112 }
			),
			policy_extras.heartbeat_number_row(
				"refresh",
				"bots.settings.heartbeat_dedupe_days",
				"bots.settings.heartbeat_dedupe_days_hint",
				policy_extras.hb_dedupe_days,
				{ id = "hb-dedupe-days", min = 1, max = 365, step = 1, unit = ui.t("bots.settings.heartbeat_unit_days"):get(), w = 130 }
			),
		},
		confirm = {
			label = ui.t("bots.settings.save"):get(),
			busy = saving,
			on_click = function()
				save(function()
					policy_extras.heartbeat_dialog:set(false)
				end)
			end,
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

-- Memory management: entries from Markdown, pending candidates, summaries.

local MEMORY_KINDS = {
	{ value = "preference", label = "bots.settings.memory_kind_preference" },
	{ value = "project-rule", label = "bots.settings.memory_kind_project_rule" },
	{ value = "verification", label = "bots.settings.memory_kind_verification" },
	{ value = "failure-pattern", label = "bots.settings.memory_kind_failure_pattern" },
	{ value = "architecture", label = "bots.settings.memory_kind_architecture" },
	{ value = "workflow", label = "bots.settings.memory_kind_workflow" },
}

local function memory_kind_label(kind: any): string
	local value = tostring(kind or "")
	for _, option in MEMORY_KINDS do
		if option.value == value then
			return ui.t(option.label):get()
		end
	end
	return ui.t("bots.settings.memory_kind_general"):get()
end

local function memory_kind_options(): { { value: string, label: string } }
	local out = {}
	for _, option in MEMORY_KINDS do
		table.insert(out, { value = option.value, label = ui.t(option.label):get() })
	end
	return out
end

local function memory_scope_label(entry: any): string
	local scope = tostring(entry.scope or "global")
	if scope == "private" then
		return ui.t("bots.settings.memory_scope_private"):get()
	end
	if string.sub(scope, 1, 8) == "project:" then
		local project = entry.project or string.sub(scope, 9)
		return ui.t("bots.settings.memory_scope_project", { project = tostring(project) }):get()
	end
	return ui.t("bots.settings.memory_scope_global"):get()
end

local function refresh_memory()
	if id:get() == "" then
		return
	end
	memory_loading:set(true)
	local ok, call = pcall(function()
		return bots.call("ListBotMemory", { botId = id:get() })
	end)
	if not ok then
		memory_loading:set(false)
		return
	end
	call:after(function(result: any)
		memory_loading:set(false)
		result = result or {}
		local pending = {}
		for _, candidate in ipairs(result.candidates or {}) do
			if (candidate.review or "pending") == "pending" then
				table.insert(pending, candidate)
			end
		end
		memory_entries:set(result.entries or {})
		memory_candidates:set(pending)
		memory_summaries:set(result.taskSummaries or {})
		memory_stats:set(result.stats or {})
	end, function()
		memory_loading:set(false)
	end)
end

local function open_memory()
	memory_notice:set("")
	memory_filter:set("")
	memory_editing:set(false)
	memory_edit_id:set("")
	memory_dialog:set(true)
	refresh_memory()
end

local function consolidate_memory()
	if memory_busy:get() or remote:get() then
		return
	end
	memory_busy:set(true)
	local bot_id = id:get()
	bots.call("ConsolidateBotMemory", { botId = bot_id }):after(function(result: any)
		memory_busy:set(false)
		if id:get() ~= bot_id then
			return
		end
		local report = (result and result.report) or {}
		memory_notice:set(ui.t("bots.settings.memory_consolidated", {
			duplicates = tostring(report.duplicatesArchived or 0),
			stale = tostring(report.staleArchived or 0),
			summaries = tostring(report.taskSummaries or 0),
		}):get())
		refresh_memory()
		M.load(bot_id)
		bots.refresh()
	end, function()
		memory_busy:set(false)
		toast.show { title = ui.t("bots.settings.memory_consolidate_failed"):get(), tone = "danger" }
	end)
end

local function start_memory_edit(entry: any)
	memory_edit_id:set(entry.id or "")
	memory_edit_text:set(entry.text or "")
	memory_edit_kind:set(entry.kind or "workflow")
	memory_edit_scope:set(entry.scope or "global")
	memory_edit_pinned:set(entry.pinned == true)
	memory_editing:set(true)
end

local function save_memory_edit()
	if memory_busy:get() or remote:get() then
		return
	end
	local text = trim_text(memory_edit_text:get())
	if text == "" then
		return
	end
	local bot_id = id:get()
	local scope = trim_text(memory_edit_scope:get())
	if scope == "" then
		scope = "global"
	end
	memory_busy:set(true)
	bots.call("EditBotMemory", {
		botId = bot_id,
		id = memory_edit_id:get(),
		text = text,
		kind = memory_edit_kind:get(),
		scope = scope,
		pinned = memory_edit_pinned:get(),
	}):after(function()
		memory_busy:set(false)
		memory_editing:set(false)
		memory_notice:set(ui.t("bots.settings.memory_edited"):get())
		refresh_memory()
		M.load(bot_id)
		bots.refresh()
	end, function()
		memory_busy:set(false)
		toast.show { title = ui.t("bots.settings.memory_edit_failed"):get(), tone = "danger" }
	end)
end

local function toggle_memory_pin(entry: any)
	if memory_busy:get() or remote:get() then
		return
	end
	local bot_id = id:get()
	memory_busy:set(true)
	bots.call("EditBotMemory", {
		botId = bot_id,
		id = entry.id,
		pinned = entry.pinned ~= true,
	}):after(function()
		memory_busy:set(false)
		refresh_memory()
		M.load(bot_id)
	end, function()
		memory_busy:set(false)
		toast.show { title = ui.t("bots.settings.memory_edit_failed"):get(), tone = "danger" }
	end)
end

local function forget_memory(entry: any)
	if memory_busy:get() or remote:get() then
		return
	end
	local bot_id = id:get()
	memory_busy:set(true)
	bots.call("DeleteBotMemory", { botId = bot_id, id = entry.id }):after(function()
		memory_busy:set(false)
		memory_notice:set(ui.t("bots.settings.memory_deleted"):get())
		refresh_memory()
		M.load(bot_id)
		bots.refresh()
	end, function()
		memory_busy:set(false)
		toast.show { title = ui.t("bots.settings.memory_delete_failed"):get(), tone = "danger" }
	end)
end

local function review_memory_candidate(candidate: any, review: string)
	if memory_busy:get() or remote:get() then
		return
	end
	local bot_id = id:get()
	local failed = "bots.settings.memory_reject_failed"
	if review == "accepted" then
		failed = "bots.settings.memory_accept_failed"
	end
	memory_busy:set(true)
	bots.call("ReviewBotMemory", {
		botId = bot_id,
		candidateId = candidate.id,
		review = review,
	}):after(function()
		memory_busy:set(false)
		refresh_memory()
		M.load(bot_id)
		bots.refresh()
	end, function()
		memory_busy:set(false)
		toast.show { title = ui.t(failed):get(), tone = "danger" }
	end)
end

local function memory_entry_visible(entry: any): boolean
	local query = string.lower(trim_text(memory_filter:get()))
	if query == "" then
		return true
	end
	return string.find(string.lower(entry.text or ""), query, 1, true) ~= nil
end

local function memory_entry_cell(entry: any): Node
	local pin_label = if entry.pinned then ui.t("bots.settings.memory_unpin"):get() else ui.t("bots.settings.memory_pin"):get()
	return ui.show(function(): boolean
		return memory_entry_visible(entry)
	end, ui.column {
		w_full = true,
		gap = "$space.1",
		ds.Settings.Row {
			icon = "archive-minimalistic",
			label = entry.text or "",
			description = function(): string
				local parts = { memory_kind_label(entry.kind), memory_scope_label(entry) }
				local uses = tonumber(entry.useCount) or 0
				if uses > 0 then
					table.insert(parts, ui.t("bots.settings.memory_use_count", { n = tostring(uses) }):get())
				else
					table.insert(parts, ui.t("bots.settings.memory_never_used"):get())
				end
				if entry.pinned then
					table.insert(parts, ui.t("bots.settings.memory_pinned"):get())
				end
				if entry.lastUsedAt and entry.lastUsedAt ~= "" then
					local at = string.sub(tostring(entry.lastUsedAt), 1, 16)
					local reason = tostring(entry.lastReason or "")
					if reason ~= "" then
						table.insert(parts, ui.t("bots.settings.memory_last_used", { at = at, reason = reason }):get())
					else
						table.insert(parts, ui.t("bots.settings.memory_last_used_plain", { at = at }):get())
					end
				end
				if entry.evidence and #entry.evidence > 0 then
					table.insert(parts, ui.t("bots.settings.memory_evidence", { evidence = table.concat(entry.evidence, ", ") }):get())
				end
				return table.concat(parts, " · ")
			end,
			control = ui.row {
				items = "center",
				gap = "$space.1",
				ds.Button {
					pin_label,
					tone = "ghost",
					size = "sm",
					disabled = memory_busy,
					on_click = function()
						toggle_memory_pin(entry)
					end,
				},
				ds.Button {
					ui.t("bots.settings.memory_edit"):get(),
					tone = "ghost",
					size = "sm",
					disabled = memory_busy,
					on_click = function()
						start_memory_edit(entry)
					end,
				},
				ds.Button {
					ui.t("bots.settings.memory_delete"):get(),
					tone = "ghost",
					size = "sm",
					disabled = memory_busy,
					on_click = function()
						forget_memory(entry)
					end,
				},
			},
		},
	})
end

local function memory_candidate_cell(candidate: any): Node
	local evidence = candidate.evidence or {}
	local confidence = math.floor((tonumber(candidate.confidence) or 0) * 100 + 0.5)
	local description = ui.t("bots.settings.memory_candidate_meta", {
		kind = memory_kind_label(candidate.kind),
		confidence = tostring(confidence),
		evidence = table.concat(evidence, ", "),
	}):get()
	return ds.Settings.Row {
		icon = "lightbulb-minimalistic",
		label = candidate.fact or "",
		description = description,
		control = ui.row {
			items = "center",
			gap = "$space.1",
			ds.Button {
				ui.t("bots.settings.memory_accept"):get(),
				tone = "primary",
				size = "sm",
				disabled = memory_busy,
				on_click = function()
					review_memory_candidate(candidate, "accepted")
				end,
			},
			ds.Button {
				ui.t("bots.settings.memory_reject"):get(),
				tone = "ghost",
				size = "sm",
				disabled = memory_busy,
				on_click = function()
					review_memory_candidate(candidate, "rejected")
				end,
			},
		},
	}
end

local function memory_summary_cell(summary: any): Node
	return ds.Settings.Row {
		icon = "list",
		label = summary.title or summary.ticketId or "",
		description = function(): string
			local project = summary.project or ""
			if project ~= "" then
				return `{project} · {summary.summary or ""}`
			end
			return summary.summary or ""
		end,
	}
end

local function memory_dialog_view(): Node
	return ds.Dialog {
		open = memory_dialog,
		title = ui.t("bots.settings.memory_dialog_title"):get(),
		size = "lg",
		ui.column {
			w_full = true,
			gap = "$space.3",
			ds.Text { ui.t("bots.settings.memory_dialog_hint"):get(), style = "caption", tone = "secondary" },
			ui.row {
				w_full = true,
				items = "center",
				gap = "$space.2",
				ui.text {
					function(): string
						local stats = memory_stats:get()
						return ui.t("bots.settings.memory_stat_line", {
							entries = tostring(stats.total or 0),
							pinned = tostring(stats.pinned or 0),
							used = tostring(stats.used or 0),
							pending = tostring(#memory_candidates:get()),
							summaries = tostring(#memory_summaries:get()),
						}):get()
					end,
					text_size = "$font.size.sm",
					color = "$text.secondary",
					grow = 1,
				},
				ds.Button {
					ui.t("bots.settings.memory_consolidate"):get(),
					tone = "secondary",
					size = "sm",
					disabled = memory_busy,
					on_click = function()
						consolidate_memory()
					end,
				},
			},
			ui.show(function(): boolean
				return memory_notice:get() ~= ""
			end, ds.Text { memory_notice, style = "caption", tone = "secondary" }),
			ui.show(memory_editing, ds.Surface {
				kind = "sunken",
				w_full = true,
				ui.column {
					w_full = true,
					gap = "$space.2",
					p = "$space.3",
					ds.Text { ui.t("bots.settings.memory_edit_dialog_title"):get(), style = "label", tone = "tertiary" },
					ds.TextArea {
						value = memory_edit_text,
						w_full = true,
						rows = 3,
						placeholder = ui.t("bots.settings.memory_text_label"):get(),
					},
					ui.row {
						w_full = true,
						gap = "$space.2",
						ui.column {
							grow = 1,
							min_w = 0,
							ds.Select {
								value = memory_edit_kind,
								options = memory_kind_options(),
								label = ui.t("bots.settings.memory_kind_label"):get(),
								w_full = true,
							},
						},
						ui.column {
							grow = 1,
							min_w = 0,
							ds.TextField {
								value = memory_edit_scope,
								label = ui.t("bots.settings.memory_scope_label"):get(),
								placeholder = ui.t("bots.settings.memory_scope_placeholder"):get(),
								w_full = true,
							},
						},
					},
					ui.row {
						w_full = true,
						items = "center",
						gap = "$space.2",
						ui.text { ui.t("bots.settings.memory_pinned"):get(), text_size = "$font.size.sm", color = "$text.secondary", grow = 1 },
						ds.Switch { value = memory_edit_pinned },
					},
					ui.row {
						w_full = true,
						gap = "$space.2",
						justify = "end",
						ds.Button {
							ui.t("bots.settings.cancel"):get(),
							tone = "ghost",
							size = "sm",
							disabled = memory_busy,
							on_click = function()
								memory_editing:set(false)
							end,
						},
						ds.Button {
							ui.t("bots.settings.memory_save"):get(),
							tone = "primary",
							size = "sm",
							disabled = memory_busy,
							on_click = function()
								save_memory_edit()
							end,
						},
					},
				},
			}),
			ui.scroll {
				id = "bots-memory-scroll",
				w_full = true,
				h = 440,
				ui.column {
					w_full = true,
					gap = "$space.3",
					ui.show(function(): boolean
						return #memory_candidates:get() > 0
					end, ui.column {
						w_full = true,
						gap = "$space.1",
						ds.Text { ui.t("bots.settings.memory_candidates_title"):get(), style = "label", tone = "tertiary" },
						ui.each(memory_candidates, memory_candidate_cell, { key = function(candidate: any): string
							return candidate.id
						end }),
					}),
					ui.show(function(): boolean
						return #memory_summaries:get() > 0
					end, ui.column {
						w_full = true,
						gap = "$space.1",
						ds.Text { ui.t("bots.settings.memory_summaries_title"):get(), style = "label", tone = "tertiary" },
						ui.each(memory_summaries, memory_summary_cell, { key = function(summary: any): string
							return summary.ticketId or summary.title or ""
						end }),
					}),
					ui.column {
						w_full = true,
						gap = "$space.1",
						ui.row {
							w_full = true,
							items = "center",
							gap = "$space.2",
							ds.Text {
								ui.t("bots.settings.memory_entries_title"):get(),
								style = "label",
								tone = "tertiary",
								grow = 1,
							},
							ui.show(memory_loading, ds.Text { ui.t("bots.settings.memory_loading"):get(), style = "caption", tone = "secondary" }),
						},
						ds.TextField {
							value = memory_filter,
							placeholder = ui.t("bots.settings.memory_filter_placeholder"):get(),
							w_full = true,
						},
						ui.show(function(): boolean
							return #memory_entries:get() == 0 and not memory_loading:get()
						end, ds.Text { ui.t("bots.settings.memory_empty"):get(), style = "caption", tone = "secondary" }),
						ui.each(memory_entries, memory_entry_cell, { key = function(entry: any): string
							return entry.id
						end }),
					},
				},
			},
		},
		cancel = ui.t("bots.settings.frontdesk_close"):get(),
	}
end

local function edit_runtime()
	local current = runtime:get()
	local worker = current.worker or {}
	ui.batch(function()
		selected_worker = worker.harness or "inherit"
		worker_agent:set(selected_worker)
		worker_model:set(worker.model or "")
		worker_effort:set(worker.reasoning or "default")
		runtime_editor:set(true)
	end)
end

local function save_runtime()
	if remote:get() or saving:get() then
		return
	end
	local bot_id = id:get()
	local back = worker_model:get():match("^%s*(.-)%s*$") or ""
	local next_runtime: any = {}
	for k, v in pairs(runtime:get()) do
		next_runtime[k] = v
	end
	if worker_agent:get() ~= "inherit" then
		next_runtime.worker = {
			harness = worker_agent:get(),
			model = if back == "" then nil else back,
			reasoning = if worker_effort:get() == "default" then nil else worker_effort:get(),
		}
	else
		next_runtime.worker = nil
	end
	local next_policy = policy()
	next_policy.runtime = next_runtime
	saving:set(true)
	bots.call("UpdateBot", { botId = bot_id, policy = next_policy }):after(function()
		saving:set(false)
		if id:get() == bot_id then
			runtime:set(next_runtime)
			runtime_editor:set(false)
		end
		bots.refresh()
	end, function()
		saving:set(false)
		toast.show { title = ui.t("bots.settings.toast_save"):get(), tone = "danger" }
	end)
end

local function model_fields(value: State<string>, effort: State<string>, label: string): Node
	local options = {}
	for _, level in { "default", "low", "medium", "high", "xhigh", "max" } do
		table.insert(options, { value = level, label = ui.t("bots.settings.effort_" .. level):get() })
	end
	return ui.row {
		gap = "$space.2",
		w_full = true,
		items = "end",
		ui.column {
			grow = 1,
			min_w = 0,
			ds.TextField {
				value = value,
				label = label,
				placeholder = ui.t("bots.settings.model_default"):get(),
				w_full = true,
			},
		},
		ds.Select {
			value = effort,
			label = ui.t("bots.settings.effort"):get(),
			options = options,
			w = 130,
		},
	}
end

local function runtime_dialog(): Node
	local agents = { { value = "inherit", label = ui.t("bots.settings.worker_inherit"):get() } }
	for _, option in HARNESSES do
		table.insert(agents, option)
	end
	return ds.Dialog {
		open = runtime_editor,
		title = ui.t("bots.settings.worker_runtime"):get(),
		size = "md",
		ui.column {
			w_full = true,
			gap = "$space.3",
			ds.Select {
				value = worker_agent,
				options = agents,
				label = ui.t("bots.settings.worker_agent"):get(),
				w_full = true,
				on_change = function(value: string)
					if value == selected_worker then
						return
					end
					selected_worker = value
					worker_model:set("")
					worker_effort:set("default")
				end,
			},
			ds.Reveal {
				open = function(): boolean
					return worker_agent:get() ~= "inherit"
				end,
				model_fields(worker_model, worker_effort, ui.t("bots.settings.worker_model"):get()),
			},
			ds.Text { ui.t("bots.settings.worker_hint"):get(), style = "caption", tone = "secondary" },
		},
		confirm = {
			label = ui.t("bots.settings.save"):get(),
			busy = saving,
			on_click = save_runtime,
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

local function frontdesk_summary(): string
	if frontdesk_mode:get() == "native" then
		return ui.t("bots.settings.frontdesk_current", {
			provider = provider_label(native_provider:get()),
			model = native_model:get(),
		}):get()
	end
	return ui.t("bots.settings.frontdesk_unconfigured"):get()
end

local function worker_summary(): string
	local worker = runtime:get().worker
	if type(worker) == "table" and worker.harness then
		local agent = tostring(worker.harness)
		for _, option in HARNESSES do
			if option.value == worker.harness then
				agent = option.label
			end
		end
		if worker.model and worker.model ~= "" then
			return agent .. " · " .. worker.model
		end
		return agent
	end
	return ui.t("bots.settings.worker_summary_inherit"):get()
end

local function agent_rows(): Node
	return group(ui.t("bots.settings.group_agent"):get(), ui.column {
		ds.Settings.Row {
			icon = "bot",
			label = ui.t("bots.settings.frontdesk"):get(),
			description = frontdesk_summary,
			truncate = true,
			control = ds.Button {
				ui.t("bots.settings.frontdesk_configure"):get(),
				tone = "ghost",
				size = "sm",
				disabled = remote,
				on_click = function()
					open_frontdesk()
				end,
			},
		},
		ds.Settings.Row {
			icon = "status-working",
			label = ui.t("bots.settings.worker_runtime"):get(),
			description = worker_summary,
			truncate = true,
			control = ds.Button {
				ui.t("bots.settings.worker_configure"):get(),
				tone = "ghost",
				size = "sm",
				disabled = remote,
				on_click = edit_runtime,
			},
		},
		ds.Settings.Row {
			icon = "shield-check",
			label = ui.t("bots.settings.access"):get(),
			truncate = true,
			control = ds.Select {
				value = access,
				options = access_options(),
				name = ui.t("bots.settings.access"):get(),
				w = 170,
				disabled = remote,
				on_change = function(value: string)
					access:set(value)
					save()
				end,
			},
		},
		ds.Settings.Row {
			icon = "monitor",
			label = ui.t("bots.settings.computer"):get(),
			description = ui.t("bots.settings.computer_hint"):get(),
			control = said(function(): string
				if remote:get() then
					return ui.t("bots.settings.computer_remote", { device = device:get() }):get()
				end
				return ui.t("bots.settings.computer_local"):get()
			end),
		},
		ds.Settings.Row {
			icon = "status-working",
			label = ui.t("bots.settings.automatic"):get(),
			description = ui.t("bots.settings.automatic_hint"):get(),
			control = ds.Switch {
				value = automatic,
				disabled = remote,
				on_change = function()
					paused:set(not automatic:get())
					save()
				end,
			},
		},
		ds.Settings.Row {
			icon = "clock-circle",
			label = ui.t("bots.settings.heartbeat"):get(),
			description = policy_extras.heartbeat_summary,
			truncate = true,
			control = ui.row {
				items = "center",
				gap = "$space.1",
				ds.Switch {
					value = policy_extras.hb_enabled,
					label = ui.t("bots.settings.heartbeat"):get(),
					disabled = remote,
					on_change = function()
						save()
					end,
				},
				ds.Button {
					ui.t("bots.settings.heartbeat_open"):get(),
					tone = "ghost",
					size = "sm",
					disabled = remote,
					on_click = function()
						policy_extras.heartbeat_dialog:set(true)
					end,
				},
				ds.Button {
					id = "bots-heartbeat-history",
					ui.t("bots.settings.heartbeat_history"):get(),
					tone = "ghost",
					size = "sm",
					on_click = function()
						local bot_id = id:get()
						bots.call("GetBot", { botId = bot_id }):after(function(bot: any)
							if id:get() ~= bot_id then
								return
							end
							if bot and bot.heartbeatChatId and bot.heartbeatChatId ~= "" then
								require("@app/screens/shell/route").open_session(bot.heartbeatChatId)
							else
								toast.show { title = ui.t("bots.settings.heartbeat_no_history"):get() }
							end
						end, function()
							toast.show { title = ui.t("bots.settings.heartbeat_history_failed"):get(), tone = "danger" }
						end)
					end,
				},
			},
		},
		ds.Settings.Row {
			icon = "wallet",
			label = ui.t("bots.settings.frontdesk_usage"):get(),
			description = ui.t("bots.settings.frontdesk_usage_hint"):get(),
			truncate = true,
			control = ui.row {
				items = "center",
				gap = "$space.1",
				ds.Button {
					ui.t("bots.settings.frontdesk_usage_open"):get(),
					tone = "ghost",
					size = "sm",
					on_click = function()
						open_usage()
					end,
				},
				ds.Button {
					ui.t("bots.settings.report_policy_open"):get(),
					tone = "ghost",
					size = "sm",
					disabled = remote,
					on_click = function()
						report_dialog:set(true)
					end,
				},
			},
		},
	})
end

local function plan_rows(): Node
	return group(ui.t("bots.settings.group_plan"):get(), ui.column {
		ds.Settings.Row {
			icon = "eye",
			label = ui.t("bots.settings.patrol"):get(),
			control = soon(),
			disabled = true,
		},
		ds.Settings.Row {
			icon = "refresh",
			label = ui.t("bots.settings.memory_upkeep"):get(),
			control = soon(),
			disabled = true,
		},
	})
end

local function item_rows(): Node
	return group(ui.t("bots.settings.group_items"):get(), ui.column {
		ds.Settings.Row {
			icon = "list",
			label = ui.t("bots.settings.concurrency"):get(),
			truncate = true,
			description = ui.t("bots.settings.concurrency_hint"):get(),
			control = ds.Select {
				value = concurrency,
				options = counted(1, 8),
				name = ui.t("bots.settings.concurrency"):get(),
				w = 90,
				disabled = remote,
				on_change = function(value: number)
					concurrency:set(value)
					save()
				end,
			},
		},
	})
end

-- The Bot's prompt files in its folder, each a row that opens the file in
-- the panel's files tab (the built-in file manager) instead of editing it
-- here: the file is edited and saved there, as any other file is. A file
-- that isn't there opens on the viewer's "gone" notice, not an error, and
-- is not created behind the person's back.
local PROMPT_FILES: { { file: string, icon: any, hint: string, id: string } } = {
	{ file = "HEARTBEAT.md", icon = "clock-circle", hint = "heartbeat_hint", id = "bots-open-heartbeat" },
	{ file = "SOUL.md", icon = "pen", hint = "soul_hint", id = "bots-open-soul" },
	{ file = "MEMORY.md", icon = "archive-minimalistic", hint = "memory_hint", id = "bots-open-memory" },
	{ file = "AGENTS.md", icon = "document", hint = "agents_hint", id = "bots-open-agents" },
	{ file = "worker.md", icon = "checklist", hint = "worker_hint", id = "bots-open-worker" },
}

local function soul_rows(open_file: ((path: string) -> ())?): Node
	local function prompt_row(file: string, icon: any, hint: string, id: string, extra: string?, extra_button: Node?): Node
		local description = ui.t("bots.settings." .. hint):get()
		if extra and extra ~= "" then
			description = description .. " · " .. extra
		end
		local open_button = ds.Button {
			id = id,
			ui.t("bots.settings.open_file"):get(),
			tone = "ghost",
			size = "sm",
			disabled = remote,
			on_click = function()
				if open_file then
					open_file(file)
				end
			end,
		}
		local control = if extra_button
			then ui.row { items = "center", gap = "$space.2", open_button, extra_button }
			else open_button
		return ds.Settings.Row {
			icon = icon,
			label = file,
			description = description,
			control = control,
		}
	end
	local rows: { any } = {}
	for _, spec in PROMPT_FILES do
		local extra = nil
		local manage = nil
		if spec.file == "MEMORY.md" then
			extra = ui.t("bots.settings.memory_count", { lines = memory_lines:get(), files = memory_files:get() }):get()
			manage = ds.Button {
				ui.t("bots.settings.memory_manage"):get(),
				tone = "ghost",
				size = "sm",
				disabled = remote,
				on_click = function()
					open_memory()
				end,
			}
		end
		table.insert(rows, prompt_row(spec.file, spec.icon, spec.hint, spec.id, extra, manage))
	end
	return group(ui.t("bots.settings.group_soul"):get(), ui.column(rows))
end

local function access_rows(): Node
	return group(ui.t("bots.settings.group_access"):get(), ui.column {
		ds.Settings.Row {
			icon = "users-group-rounded",
			label = ui.t("bots.settings.who"):get(),
			description = ui.t("bots.settings.who_hint"):get(),
			control = said(ui.t("bots.settings.who_only_you"):get()),
		},
		ds.Settings.Row {
			icon = "settings-minimalistic",
			label = ui.t("bots.settings.tools"):get(),
			description = ui.t("bots.settings.tools_hint"):get(),
			control = said(ui.t("bots.settings.tools_count"):get()),
		},
	})
end

local function notice_rows(): Node
	return group(ui.t("bots.settings.group_notice"):get(), ui.column {
		ds.Settings.Row {
			icon = "bell",
			label = ui.t("bots.settings.mute"):get(),
			control = soon(),
			disabled = true,
		},
		ds.Settings.Row {
			icon = "check-circle",
			label = ui.t("bots.settings.when_done"):get(),
			control = soon(),
			disabled = true,
		},
	})
end

local function remove_row(): Node
	return ui.show(ui.computed(function(): boolean
		return not remote:get()
	end), ui.column {
		w_full = true,
		pt = "$space.4",
		pb = "$space.6",
		ds.Button {
			tone = "ghost",
			size = "sm",
			ui.text { ui.t("bots.settings.remove"):get(), color = "$danger" },
			on_click = function()
				confirm:set(true)
			end,
		},
	})
end

-- The tab's page, for the Bot whose main chat's panel shows it.
function M.view(bot_id: string, open_file: ((path: string) -> ())?): Node
	M.load(bot_id)
	return ui.column {
		w_full = true,
		h_full = true,
		min_h = 0,
		ui.scroll {
			id = "bots-settings-scroll",
			grow = 1,
			w_full = true,
			min_h = 0,
			ui.column {
				w_full = true,
				pt = "$space.4",
				pb = "$space.4",
				pl = "$space.4",
				pr = "$space.4",
				gap = "$space.1",
				card(),
				project_rows_group(),
				avatar_rows(),
				agent_rows(),
				item_rows(),
				soul_rows(open_file),
				access_rows(),
				channel_rows(),
				remove_row(),
			},
		},
		ds.Dialog {
			open = confirm,
			title = ui.t("bots.settings.remove_title"):get(),
			size = "sm",
			tone = "danger",
			body = ui.t("bots.settings.remove_body"):get(),
			confirm = {
				label = ui.t("bots.settings.remove_confirm"):get(),
				busy = function(): boolean
					return removing:get()
				end,
				on_click = function()
					remove()
				end,
			},
			cancel = ui.t("bots.settings.cancel"):get(),
		},
		avatar_dialog(),
		runtime_dialog(),
		channel_dialog(),
		frontdesk_dialog_view(),
		usage_dialog_view(),
		report_dialog_view(),
		policy_extras.outcome_grant_dialog_view(),
		policy_extras.heartbeat_dialog_view(),
		memory_dialog_view(),
	}
end

return M
