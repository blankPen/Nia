-- One Bot's own settings, in the right panel as a tab of its main chat's
-- panel, in Orca's shape: the Bot's card at the top, then groups of rows
-- down one column (智能体 / 计划 / 事项 / 灵魂与记忆 / 访问权限 / 通知), each row
-- a line with its icon at the left, its value at the right, a switch where
-- the value is on or off, and "删掉这个 Bot…" at the bottom in red.
--
-- What a person can change here is little on purpose — the agent it thinks
-- with, how much it may do before it asks, how much it may run at once, its
-- persona, and taking it away. The persona it edits is its `SOUL.md`: the
-- edit lands on the file, and the next turn reads the file as it is then
-- (no session rebuilt). Taking a Bot away goes with its folder and its
-- ledger row; the tickets it made and the chats they ran in stay.
--
--   SettingsTab.view(bot_id)   the tab's page (a Node)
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
local harness = ui.state("bots_tab_harness", "")
local model = ui.state("bots_tab_model", "")
local runtime = ui.state("bots_tab_runtime", { slimClaude = false } :: any)
-- Select writes the value before calling on_change. Remember the previous
-- selection so re-selecting it preserves a custom model and reasoning level.
local selected_harness = ""
local selected_worker = "inherit"
local runtime_editor = ui.state("bots_tab_runtime_editor", false)
local slim = ui.state("bots_tab_slim", false)
local home_model = ui.state("bots_tab_home_model", "")
local home_effort = ui.state("bots_tab_home_effort", "default")
local worker_agent = ui.state("bots_tab_worker_agent", "inherit")
local worker_model = ui.state("bots_tab_worker_model", "")
local worker_effort = ui.state("bots_tab_worker_effort", "default")
local access = ui.state("bots_tab_access", "full-access")
local sandbox = ui.state("bots_tab_sandbox", "workspace-write")
local concurrency = ui.state("bots_tab_concurrency", 5)
local rotate_percent = ui.state("bots_tab_rotate_percent", 80)
local paused = ui.state("bots_tab_paused", false)
local automatic = ui.state("bots_tab_automatic", true)
local memory_files = ui.state("bots_tab_memory_files", 0)
local memory_lines = ui.state("bots_tab_memory_lines", 0)
local editing_soul = ui.state("bots_tab_editing_soul", false)
local saving = ui.state("bots_tab_saving", false)
local removing = ui.state("bots_tab_removing", false)
local confirm = ui.state("bots_tab_confirm", false)
local avatar = ui.state("bots_tab_avatar", "")
local avatar_file = ui.state("bots_tab_avatar_file", "")
local remote = ui.state("bots_tab_remote", false)
local device = ui.state("bots_tab_device", "")
local avatar_picker = ui.state("bots_tab_avatar_picker", false)
local avatar_saving = ui.state("bots_tab_avatar_saving", false)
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
local channel_busy = ui.state("bots_tab_channel_busy", false)
local channel_cli_status = ui.state("bots_tab_channel_cli_status", "checking")
local channel_cli_version = ui.state("bots_tab_channel_cli_version", "")
local channel_cli_error = ui.state("bots_tab_channel_cli_error", "")
local channel_cli_poll = 0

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

-- The whole policy travels with every save, so a field nobody touched keeps
-- its value.
local function policy(): any
	return {
		runtime = runtime:get(),
		maxConcurrentTickets = concurrency:get(),
		access = access:get(),
		sandbox = sandbox:get(),
		contextRotatePercent = rotate_percent:get(),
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
			harness:set("")
			model:set("")
			runtime:set({ slimClaude = false })
			runtime_editor:set(false)
			memory_files:set(0)
			memory_lines:set(0)
			editing_soul:set(false)
			avatar:set("")
			avatar_file:set("")
			remote:set(false)
			device:set("")
			avatar_picker:set(false)
			projects:set({})
			project_rows:set({})
			editing_project:set("")
			project_draft:set("")
			channels:set({})
			channel_editor:set(false)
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
			selected_harness = tostring(bot.harness or "")
			harness:set(selected_harness)
			model:set(bot.model or "")
			runtime:set(p.runtime or { slimClaude = false })
			access:set(p.access or "full-access")
			sandbox:set(p.sandbox or "workspace-write")
			concurrency:set(p.maxConcurrentTickets or 5)
			rotate_percent:set(p.contextRotatePercent or 80)
			paused:set(bot.paused == true)
			automatic:set(bot.paused ~= true)
			memory_files:set(bot.memoryFiles or 0)
			memory_lines:set(bot.memoryLines or 0)
			avatar:set(bot.avatar or "")
			avatar_file:set(bot.avatarFile or "")
			remote:set(elsewhere)
			device:set(if elsewhere then bots.device_name(bot.deviceId) else "")
			projects:set(saved)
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

local function save()
	saving:set(true)
	bots.call("UpdateBot", {
		botId = id:get(),
		soul = soul:get(),
		harness = harness:get(),
		model = model:get(),
		paused = not automatic:get(),
		policy = policy(),
	}):after(function()
		saving:set(false)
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
			face.view {
				avatar = function(): string
					return avatar:get()
				end,
				avatar_file = function(): string
					return avatar_file:get()
				end,
				size = 56,
			},
			-- (One line, fading: a long name must not wrap under the face and
			-- push it out of line.)
			ui.column {
				grow = 1,
				min_w = 0,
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

local function avatar_rows(): Node
	return group(ui.t("bots.settings.group_avatar"):get(), ui.column {
		ds.Settings.Row {
			icon = "gallery",
			label = ui.t("bots.settings.avatar"):get(),
			description = ui.t("bots.settings.avatar_hint"):get(),
			truncate = true,
			control = ds.IconButton {
				icon = "plus",
				label = ui.t("bots.settings.avatar_change"):get(),
				tooltip = ui.t("bots.settings.avatar_change"):get(),
				tone = "quiet",
				size = "sm",
				disabled = remote,
				on_click = function()
					avatar_picker:set(true)
				end,
			},
		},
		ui.show(remote, ds.Settings.Row {
			icon = "monitor",
			label = ui.t("bots.settings.avatar_remote"):get(),
			description = ui.t("bots.settings.avatar_remote_hint"):get(),
		}),
	})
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

local function channel_cell(binding: any): Node
	return ds.Settings.Row {
		icon = "chat-round-line",
		label = channel_label(binding),
		description = function(): string
			local target = binding.conversationId or ""
			local mode = binding.mode or "mention"
			return `{target} · {mode}`
		end,
		truncate = true,
		control = ui.row {
			items = "center",
			gap = "$space.1",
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
		enabled = true,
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
			label = ui.t("bots.settings.channel_save"):get(),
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
					channel_editor:set(true)
					refresh_cli_status()
				end,
			},
		},
	})
end

local function edit_runtime()
	local current = runtime:get()
	local worker = current.worker or {}
	ui.batch(function()
		slim:set(current.slimClaude == true)
		home_model:set(model:get())
		home_effort:set(current.reasoning or "default")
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
	local front = home_model:get():match("^%s*(.-)%s*$") or ""
	local back = worker_model:get():match("^%s*(.-)%s*$") or ""
	local next_runtime: any = {
		slimClaude = harness:get() == "claude-code" and slim:get(),
		reasoning = if home_effort:get() == "default" then nil else home_effort:get(),
	}
	if worker_agent:get() ~= "inherit" then
		next_runtime.worker = {
			harness = worker_agent:get(),
			model = if back == "" then nil else back,
			reasoning = if worker_effort:get() == "default" then nil else worker_effort:get(),
		}
	end
	local next_policy = policy()
	next_policy.runtime = next_runtime
	saving:set(true)
	bots.call("UpdateBot", { botId = bot_id, model = front, policy = next_policy }):after(function()
		saving:set(false)
		if id:get() == bot_id then
			model:set(front)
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
		title = ui.t("bots.settings.runtime"):get(),
		size = "md",
		ui.column {
			w_full = true,
			gap = "$space.4",
			-- (What the chat itself thinks with, on one block.)
			ui.column {
				w_full = true,
				gap = "$space.3",
				model_fields(home_model, home_effort, ui.t("bots.settings.home_model"):get()),
				ds.Reveal {
					open = function(): boolean
						return harness:get() == "claude-code"
					end,
					ds.Checkbox {
						value = slim,
						label = ui.t("bots.settings.slim"):get(),
						description = ui.t("bots.settings.slim_hint"):get(),
					},
				},
			},
			-- (And what its workers use, apart from it: a hairline is the
			-- one separation between the two blocks, no box in a box.)
			ds.Divider {},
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
			},
			ds.Text { ui.t("bots.settings.runtime_hint"):get(), style = "caption", tone = "secondary" },
		},
		confirm = {
			label = ui.t("bots.settings.save"):get(),
			busy = saving,
			on_click = save_runtime,
		},
		cancel = ui.t("bots.settings.cancel"):get(),
	}
end

local function agent_rows(): Node
	return group(ui.t("bots.settings.group_agent"):get(), ui.column {
		ds.Settings.Row {
			icon = "bot",
			label = ui.t("bots.settings.harness"):get(),
			truncate = true,
			control = ds.Select {
				value = harness,
				options = (function(): { { value: string, label: string } }
					local out = {}
					for _, option in HARNESSES do
						table.insert(out, { value = option.value, label = option.label })
					end
					return out
				end)(),
				name = ui.t("bots.settings.harness"):get(),
				w = 170,
				disabled = remote,
				on_change = function(value: string)
					if value == selected_harness then
						return
					end
					selected_harness = value
					model:set("")
					runtime:set({ slimClaude = false, worker = runtime:get().worker })
					save()
				end,
			},
		},
		ds.Settings.Row {
			icon = "bot",
			label = ui.t("bots.settings.roles"):get(),
			description = ui.t("bots.settings.roles_hint"):get(),
			control = ds.Button {
				ui.t("bots.settings.runtime"):get(),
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
		ds.Settings.Row {
			icon = "refresh",
			label = ui.t("bots.settings.rotate_percent"):get(),
			truncate = true,
			description = ui.t("bots.settings.rotate_percent_hint"):get(),
			control = ds.Select {
				value = rotate_percent,
				options = (function(): { { value: any, label: string } }
					local out = {}
					for _, n in { 50, 60, 70, 75, 80, 85, 90, 95 } do
						table.insert(out, { value = n, label = n .. "%" })
					end
					return out
				end)(),
				name = ui.t("bots.settings.rotate_percent"):get(),
				w = 90,
				disabled = remote,
				on_change = function(value: number)
					rotate_percent:set(value)
					save()
				end,
			},
		},
	})
end

local function soul_rows(): Node
	return group(ui.t("bots.settings.group_soul"):get(), ui.column {
		ds.Settings.Row {
			icon = "pen",
			label = ui.t("bots.settings.soul"):get(),
			description = ui.t("bots.settings.soul_hint"):get(),
			control = ds.Button {
				ui.t("bots.settings.soul_edit"):get(),
				tone = "ghost",
				size = "sm",
				disabled = remote,
				on_click = function()
					editing_soul:set(not editing_soul:get())
				end,
			},
		},
		ds.Reveal {
			open = editing_soul,
			ds.Surface {
			kind = "sunken",
			w_full = true,
			ui.column {
				w_full = true,
				gap = "$space.2",
				p = "$space.3",
				ds.TextArea {
					value = soul,
					label = ui.t("bots.settings.soul"):get(),
					w_full = true,
					rows = 8,
					placeholder = ui.t("bots.settings.soul_hint"):get(),
					on_submit = function()
						save()
					end,
				},
				ui.row {
					w_full = true,
					gap = "$space.2",
					justify = "end",
					ds.Button {
						ui.t("bots.settings.save"):get(),
						tone = "primary",
						size = "sm",
						busy = saving,
						on_click = function()
							save()
						end,
					},
				},
			},
			},
		},
		ds.Settings.Row {
			icon = "archive-minimalistic",
			label = ui.t("bots.settings.memory"):get(),
			description = ui.t("bots.settings.memory_hint"):get(),
			control = said(ui.t("bots.settings.memory_count", {
				lines = memory_lines:get(),
				files = memory_files:get(),
			}):get()),
		},
	})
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
function M.view(bot_id: string): Node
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
				soul_rows(),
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
	}
end

return M
