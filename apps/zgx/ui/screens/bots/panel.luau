-- One Bot's own settings (screens/bots, from a Bot's row): its persona as
-- its `SOUL.md` holds it (an edit lands on the next turn, no session
-- rebuilt), how much it may run at once, whether it's paused, the projects
-- it works in, and taking it away — its folder and ledger row go; the
-- tickets it made and the chats they ran in stay.

local ds = require("@ds")
local toast = require("@ds/toast")
local sessions = require("@account/sessions")
local bots = require("@account/bots")

local M = {}

local open = ui.state("bots_panel_open", false)
local bot_id = ui.state("bots_panel_id", "" :: string)
local name = ui.state("bots_panel_name", "")
local soul = ui.state("bots_panel_soul", "")
local concurrency = ui.state("bots_panel_concurrency", "5")
local paused = ui.state("bots_panel_paused", false)
local projects = ui.state("bots_panel_projects", "" :: string)
local saving = ui.state("bots_panel_saving", false)
local removing = ui.state("bots_panel_removing", false)
local confirm = ui.state("bots_panel_confirm", false)

function M.open(id: string)
	ui.batch(function()
		bot_id:set(id)
		name:set("")
		soul:set("")
		projects:set("")
		concurrency:set("5")
		paused:set(false)
		open:set(true)
	end)
	bots.call("GetBot", { botId = id }):after(function(bot: any)
		ui.batch(function()
			name:set(bot.name or "")
			soul:set(bot.soulText or "")
			concurrency:set(tostring((bot.policy or {}).maxConcurrentTickets or 5))
			paused:set(bot.paused == true)
			local aliases = {}
			for _, project in bot.projects or {} do
				table.insert(aliases, project.alias or project.spaceId or "")
			end
			projects:set(table.concat(aliases, ", "))
		end)
	end, function()
		toast.show { title = ui.t("bots.panel.toast_read"):get(), tone = "danger" }
	end)
end

local function save()
	local n = math.floor(tonumber(concurrency:get()) or 5)
	saving:set(true)
	bots.call("UpdateBot", {
		botId = bot_id:get(),
		soul = soul:get(),
		paused = paused:get(),
		policy = { maxConcurrentTickets = n },
	}):after(function()
		ui.batch(function()
			saving:set(false)
			open:set(false)
		end)
		bots.refresh()
	end, function()
		saving:set(false)
		toast.show { title = ui.t("bots.panel.toast_save"):get(), tone = "danger" }
	end)
end

local function remove()
	removing:set(true)
	bots.call("DeleteBot", { botId = bot_id:get() }):after(function()
		ui.batch(function()
			removing:set(false)
			confirm:set(false)
			open:set(false)
		end)
		bots.refresh()
	end, function()
		removing:set(false)
		toast.show { title = ui.t("bots.panel.toast_remove"):get(), tone = "danger" }
	end)
end

function M.view(): Node
	return ds.Sheet {
		open = open,
		title = function(): string
			return if name:get() ~= "" then name:get() else ui.t("bots.panel.title"):get()
		end,
		description = ui.t("bots.panel.description"):get(),
		ui.column {
			gap = "$space.4",
			w_full = true,
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("bots.panel.persona"):get(),
					description = ui.t("bots.panel.persona_hint"):get(),
					stacked = true,
					control = ds.TextArea {
						value = soul,
						rows = 6,
						name = ui.t("bots.panel.persona"):get(),
					},
				},
				ds.Settings.Row {
					label = ui.t("bots.panel.concurrency"):get(),
					description = ui.t("bots.panel.concurrency_hint"):get(),
					control = ds.TextField {
						value = concurrency,
						inputmode = "numeric",
						name = ui.t("bots.panel.concurrency"):get(),
					},
				},
				ds.Settings.Row {
					label = ui.t("bots.panel.paused"):get(),
					description = ui.t("bots.panel.paused_hint"):get(),
					control = ds.Switch {
						value = paused,
						label = ui.t("bots.panel.paused"):get(),
					},
				},
				ds.Settings.Row {
					label = ui.t("bots.panel.projects"):get(),
					description = function(): string
						return projects:get()
					end,
				},
			},
			ds.Settings.Group {
				ds.Settings.Row {
					label = ui.t("bots.panel.remove"):get(),
					description = ui.t("bots.panel.remove_hint"):get(),
					danger = true,
					on_click = function()
						confirm:set(true)
					end,
				},
			},
		},
		foot = ui.row {
			gap = "$space.2",
			justify = "end",
			w_full = true,
			ds.Button {
				ui.t("bots.panel.close"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					open:set(false)
				end,
			},
			ds.Button {
				ui.t("bots.panel.save"):get(),
				tone = "primary",
				size = "sm",
				busy = function(): boolean
					return saving:get()
				end,
				on_click = save,
			},
		},
		ds.Dialog {
			open = confirm,
			title = ui.t("bots.panel.remove_title"):get(),
			body = ui.t("bots.panel.remove_body"):get(),
			tone = "danger",
			confirm = {
				label = ui.t("bots.panel.remove_confirm"):get(),
				on_click = remove,
				busy = function(): boolean
					return removing:get()
				end,
			},
		},
	}
end

return M
