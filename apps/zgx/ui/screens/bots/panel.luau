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
		toast.show { title = "The Bot couldn't be read", tone = "danger" }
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
		toast.show { title = "The change wasn't saved", tone = "danger" }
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
		toast.show { title = "The Bot wasn't removed", tone = "danger" }
	end)
end

function M.view(): Node
	return ds.Sheet {
		open = open,
		title = function(): string
			return if name:get() ~= "" then name:get() else "Bot"
		end,
		description = "Its persona, its limits, where it works.",
		ui.column {
			gap = "$space.4",
			w_full = true,
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Persona",
					description = "`SOUL.md` — the next turn reads it as it is then.",
					stacked = true,
					control = ds.TextArea {
						value = soul,
						rows = 6,
						name = "Persona",
					},
				},
				ds.Settings.Row {
					label = "Tickets at once",
					description = "1–8",
					control = ds.TextField {
						value = concurrency,
						inputmode = "numeric",
						name = "Tickets at once",
					},
				},
				ds.Settings.Row {
					label = "Paused",
					description = "No new ticket starts while paused.",
					control = ds.Switch {
						value = paused,
						label = "Paused",
					},
				},
				ds.Settings.Row {
					label = "Projects",
					description = function(): string
						return projects:get()
					end,
				},
			},
			ds.Settings.Group {
				ds.Settings.Row {
					label = "Remove this Bot",
					description = "Its folder and ledger row go; the tickets and their chats stay.",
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
				"Close",
				tone = "ghost",
				size = "sm",
				on_click = function()
					open:set(false)
				end,
			},
			ds.Button {
				"Save",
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
			title = "Remove this Bot?",
			body = "Its folder (persona, memory, home) and its ledger row go. The tickets it opened and the chats they ran in stay.",
			tone = "danger",
			confirm = {
				label = "Remove",
				on_click = remove,
				busy = function(): boolean
					return removing:get()
				end,
			},
		},
	}
end

return M
