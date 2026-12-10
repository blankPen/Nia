-- One Bot's own settings, in Orca's shape: a page of grouped rows, with the
-- groups down the side and the group's own rows beside them. What a person
-- can change here is little on purpose — the agent it thinks with, how much
-- it may do before it asks, how much it may run at once, its persona, and
-- taking it away.
--
-- The persona it edits is its `SOUL.md`: the edit lands on the file, and the
-- next turn reads the file as it is then (no session rebuilt). Taking a Bot
-- away goes with its folder and its ledger row; the tickets it made and the
-- chats they ran in stay.

local ds = require("@ds")
local SettingsTypes = require("@ds/settings")
local toast = require("@ds/toast")
local bots = require("@account/bots")

local M = {}

local selected = ui.state("bots_panel_selected", "" :: string)
local group = ui.state("bots_panel_group", "agent")
local name = ui.state("bots_panel_name", "")
local soul = ui.state("bots_panel_soul", "")
local harness = ui.state("bots_panel_harness", "")
local model = ui.state("bots_panel_model", "")
local access = ui.state("bots_panel_access", "full-access")
local sandbox = ui.state("bots_panel_sandbox", "workspace-write")
local concurrency = ui.state("bots_panel_concurrency", 5)
local open_tickets = ui.state("bots_panel_open", 20)
local paused = ui.state("bots_panel_paused", false)
local memory_files = ui.state("bots_panel_memory_files", 0)
local memory_lines = ui.state("bots_panel_memory_lines", 0)
local saving = ui.state("bots_panel_saving", false)
local removing = ui.state("bots_panel_removing", false)
local confirm = ui.state("bots_panel_confirm", false)

local GROUPS = {
	{ value = "agent", label = "bots.settings.group_agent" },
	{ value = "items", label = "bots.settings.group_items" },
	{ value = "soul", label = "bots.settings.group_soul" },
	{ value = "access", label = "bots.settings.group_access" },
}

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

local function concurrency_options(): { { value: any, label: string } }
	local out = {}
	for n = 1, 8 do
		table.insert(out, { value = n, label = tostring(n) })
	end
	return out
end

-- What a person may change, and what it means: the whole policy travels
-- with every save, so a field nobody touched keeps its value.
local function policy(): any
	return {
		maxConcurrentTickets = concurrency:get(),
		maxOpenTickets = open_tickets:get(),
		access = access:get(),
		sandbox = sandbox:get(),
	}
end

function M.selected(): string
	return selected:get()
end

function M.open(id: string)
	ui.batch(function()
		selected:set(id)
		group:set("agent")
		name:set("")
		soul:set("")
		harness:set("")
		model:set("")
		memory_files:set(0)
		memory_lines:set(0)
	end)
	bots.call("GetBot", { botId = id }):after(function(bot: any)
		local p = bot.policy or {}
		ui.batch(function()
			name:set(bot.name or "")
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

function M.close()
	selected:set("")
end

local function save(what: any?)
	saving:set(true)
	bots.call("UpdateBot", {
		botId = selected:get(),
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
	removing:set(true)
	bots.call("DeleteBot", { botId = selected:get() }):after(function()
		ui.batch(function()
			removing:set(false)
			confirm:set(false)
			selected:set("")
		end)
		bots.refresh()
	end, function()
		removing:set(false)
		toast.show { title = ui.t("bots.settings.toast_remove"):get(), tone = "danger" }
	end)
end

-- (A row's own `value` is only drawn when the row leads somewhere; a row
-- that only says something says it beside itself.)
local function said(text: string): Node
	return ui.text { text, text_size = "$font.size.md", color = "$text.secondary" }
end

local function agent_group(): Node
	return ds.Settings.Group {
		ds.Settings.Row {
			label = ui.t("bots.settings.harness"):get(),
			description = ui.t("bots.settings.harness_hint"):get(),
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
				w = 180,
				on_change = function(value: string)
					harness:set(value)
					save()
				end,
			},
		},
		ds.Settings.Row {
			label = ui.t("bots.settings.access"):get(),
			description = ui.t("bots.settings.access_hint"):get(),
			control = ds.Select {
				value = access,
				options = access_options,
				name = ui.t("bots.settings.access"):get(),
				w = 200,
				on_change = function(value: string)
					access:set(value)
					save()
				end,
			},
		},
		ds.Settings.Row {
			label = ui.t("bots.settings.computer"):get(),
			description = ui.t("bots.settings.computer_hint"):get(),
			control = said(ui.t("bots.settings.computer_local"):get()),
		},
		ds.Settings.Row {
			label = ui.t("bots.settings.enabled"):get(),
			description = ui.t("bots.settings.enabled_hint"):get(),
			control = ds.Switch {
				value = paused,
				label = ui.t("bots.settings.enabled"):get(),
				on_change = function(value: boolean)
					paused:set(not value)
					save()
				end,
			},
		},
	}
end

local function items_group(): Node
	return ds.Settings.Group {
		ds.Settings.Row {
			label = ui.t("bots.settings.concurrency"):get(),
			description = ui.t("bots.settings.concurrency_hint"):get(),
			control = ds.Select {
				value = concurrency,
				options = concurrency_options,
				name = ui.t("bots.settings.concurrency"):get(),
				w = 120,
				on_change = function(value: any)
					concurrency:set(value)
					save()
				end,
			},
		},
		ds.Settings.Row {
			label = ui.t("bots.settings.open_tickets"):get(),
			description = ui.t("bots.settings.open_tickets_hint"):get(),
			control = said(tostring(open_tickets:get())),
		},
	}
end

local function soul_group(): Node
	return ds.Settings.Group {
		ds.Settings.Row {
			label = ui.t("bots.settings.soul"):get(),
			description = ui.t("bots.settings.soul_hint"):get(),
			stacked = true,
			control = ds.TextArea {
				value = soul,
				rows = 8,
				name = ui.t("bots.settings.soul"):get(),
			},
		},
		ds.Settings.Row {
			label = ui.t("bots.settings.memory"):get(),
			description = ui.t("bots.settings.memory_hint"):get(),
			control = said(ui.t("bots.settings.memory_count", {
				files = memory_files:get(),
				lines = memory_lines:get(),
			}):get()),
		},
	}
end

local function access_group(): Node
	return ds.Settings.Group {
		ds.Settings.Row {
			label = ui.t("bots.settings.who"):get(),
			description = ui.t("bots.settings.who_hint"):get(),
			control = said(ui.t("bots.settings.who_only_you"):get()),
		},
		ds.Settings.Row {
			label = ui.t("bots.settings.tools"):get(),
			description = ui.t("bots.settings.tools_hint"):get(),
			control = said(ui.t("bots.settings.tools_count"):get()),
		},
	}
end

local function group_rows(which: string): Node
	if which == "items" then
		return items_group()
	end
	if which == "soul" then
		return soul_group()
	end
	if which == "access" then
		return access_group()
	end
	return agent_group()
end

function M.view(): Node
	return ui.column {
		w_full = true,
		h_full = true,
		gap = "$space.3",
		ui.row {
			gap = "$space.2",
			items = "center",
			ds.Button {
				ui.t("bots.settings.back"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					M.close()
				end,
			},
			ds.Text {
				function(): string
					local who = name:get()
					if who == "" then
						return ui.t("bots.settings.title"):get()
					end
					return ui.t("bots.settings.title_of", { name = who }):get()
				end,
				style = "title",
			},
		},
		ui.row {
			gap = "$space.4",
			w_full = true,
			ds.Settings.Nav {
				value = group,
				w = 170,
				items = (function(): { SettingsTypes.NavItem }
					local out = {}
					for _, item in GROUPS do
						table.insert(out, { value = item.value, label = ui.t(item.label):get() })
					end
					return out
				end)(),
				on_choose = function(value: any)
					group:set(value)
				end,
			},
			ui.scroll {
				grow = 1,
				min_h = 0,
				ui.column {
					gap = "$space.3",
					w_full = true,
					ui.presence(function(): string
						return group:get()
					end, function(which: string): Node
						return group_rows(which)
					end),
					ds.Settings.Group {
						ds.Settings.Row {
							label = ui.t("bots.settings.remove"):get(),
							description = ui.t("bots.settings.remove_hint"):get(),
							danger = true,
							on_click = function()
								confirm:set(true)
							end,
						},
					},
					ui.row {
						w_full = true,
						items = "end",
						ds.Button {
							ui.t("bots.settings.save"):get(),
							tone = "primary",
							size = "sm",
							busy = function(): boolean
								return saving:get()
							end,
							on_click = function()
								save()
							end,
						},
					},
				},
			},
		},
		ds.Dialog {
			open = confirm,
			title = ui.t("bots.settings.remove_title"):get(),
			body = ui.t("bots.settings.remove_body"):get(),
			tone = "danger",
			confirm = {
				label = ui.t("bots.settings.remove_confirm"):get(),
				on_click = remove,
				busy = function(): boolean
					return removing:get()
				end,
			},
		},
	}
end

return M
