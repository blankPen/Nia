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

local M = {}

local id = ui.state("bots_tab_id", "")
-- The Bot's own chat: closed with it when it's taken away.
local home = ui.state("bots_tab_home", "")
local name = ui.state("bots_tab_name", "")
local soul = ui.state("bots_tab_soul", "")
local harness = ui.state("bots_tab_harness", "")
local model = ui.state("bots_tab_model", "")
local access = ui.state("bots_tab_access", "full-access")
local sandbox = ui.state("bots_tab_sandbox", "workspace-write")
local concurrency = ui.state("bots_tab_concurrency", 5)
local open_tickets = ui.state("bots_tab_open", 20)
local paused = ui.state("bots_tab_paused", false)
local memory_files = ui.state("bots_tab_memory_files", 0)
local memory_lines = ui.state("bots_tab_memory_lines", 0)
local editing_soul = ui.state("bots_tab_editing_soul", false)
local saving = ui.state("bots_tab_saving", false)
local removing = ui.state("bots_tab_removing", false)
local confirm = ui.state("bots_tab_confirm", false)

local HARNESSES = {
	{ value = "claude-code", label = "Claude Code" },
	{ value = "codex", label = "Codex" },
	{ value = "cursor", label = "Cursor" },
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
		maxConcurrentTickets = concurrency:get(),
		maxOpenTickets = open_tickets:get(),
		access = access:get(),
		sandbox = sandbox:get(),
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
			memory_files:set(0)
			memory_lines:set(0)
			editing_soul:set(false)
		end)
	end
	bots.call("GetBot", { botId = bot_id }):after(function(bot: any)
		if id:get() ~= bot_id then
			return
		end
		local p = bot.policy or {}
		ui.batch(function()
			name:set(bot.name or "")
			home:set(bot.homeChatId or "")
			soul:set(bot.soulText or "")
			harness:set(tostring(bot.harness or ""))
			model:set(bot.model or "")
			access:set(p.access or "full-access")
			sandbox:set(p.sandbox or "workspace-write")
			concurrency:set(p.maxConcurrentTickets or 5)
			open_tickets:set(p.maxOpenTickets or 20)
			paused:set(bot.paused == true)
			memory_files:set(bot.memoryFiles or 0)
			memory_lines:set(bot.memoryLines or 0)
		end)
	end, function()
		toast.show { title = ui.t("bots.settings.toast_read"):get(), tone = "danger" }
	end)
end

local function save()
	saving:set(true)
	bots.call("UpdateBot", {
		botId = id:get(),
		soul = soul:get(),
		harness = harness:get(),
		model = model:get(),
		paused = paused:get(),
		policy = policy(),
	}):after(function()
		saving:set(false)
		bots.refresh()
	end, function()
		saving:set(false)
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
			ds.Surface {
				kind = "sunken",
				w = 36,
				h = 36,
				items = "center",
				justify = "center",
				ds.Icon { name = "bot", size = 20, color = "$text.secondary" },
			},
			-- (One line, fading: a long name must not wrap under the face and
			-- push it out of line.)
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
		},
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
				on_change = function(value: string)
					harness:set(value)
					save()
				end,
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
				on_change = function(value: string)
					access:set(value)
					save()
				end,
			},
		},
		ds.Settings.Row {
			icon = "monitor",
			label = ui.t("bots.settings.computer"):get(),
			control = said(ui.t("bots.settings.computer_local"):get()),
		},
		ds.Settings.Row {
			icon = "status-working",
			label = ui.t("bots.settings.enabled"):get(),
			description = ui.t("bots.settings.enabled_hint"):get(),
			control = toggle(paused, true),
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
				on_change = function(value: number)
					concurrency:set(value)
					save()
				end,
			},
		},
		ds.Settings.Row {
			icon = "list",
			label = ui.t("bots.settings.open_tickets"):get(),
			truncate = true,
			description = ui.t("bots.settings.open_tickets_hint"):get(),
			control = ds.Select {
				value = open_tickets,
				options = counted(1, 40),
				name = ui.t("bots.settings.open_tickets"):get(),
				w = 90,
				on_change = function(value: number)
					open_tickets:set(value)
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
				on_click = function()
					editing_soul:set(not editing_soul:get())
				end,
			},
		},
		ui.show(editing_soul, ds.Surface {
			kind = "sunken",
			w_full = true,
			ui.column {
				w_full = true,
				gap = "$space.2",
				p = "$space.3",
				ds.TextArea {
					value = soul,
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
		}),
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
	return ui.column {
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
	}
end

-- The tab's page, for the Bot whose main chat's panel shows it.
function M.view(bot_id: string): Node
	M.load(bot_id)
	return ui.column {
		w_full = true,
		h_full = true,
		min_h = 0,
		ui.scroll {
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
				agent_rows(),
				plan_rows(),
				item_rows(),
				soul_rows(),
				access_rows(),
				notice_rows(),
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
	}
end

return M
