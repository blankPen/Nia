-- Bots: every Bot the account has (one folder, one main chat, one persona),
-- with what it is doing — its tickets running and waiting, its projects.
-- A row opens its main chat (talking to it there opens tickets); its ⋯
-- opens the Bot's own settings, and takes it away.

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local panel = require("@app/screens/bots/panel")
local wizard = require("@app/screens/bots/wizard")

local M = {}

local function counts(bot: bots.BotSummary): string
	local parts = {
		string.format("%d project%s", bot.projectCount, if bot.projectCount == 1 then "" else "s"),
	}
	if bot.runningTickets > 0 then
		table.insert(parts, string.format("%d running", bot.runningTickets))
	end
	if bot.todoTickets > 0 then
		table.insert(parts, string.format("%d to do", bot.todoTickets))
	end
	if bot.paused then
		table.insert(parts, "paused")
	end
	return table.concat(parts, " · ")
end

local function row(bot: bots.BotSummary): Node
	local about = if bot.soulSummary ~= "" then bot.soulSummary else counts(bot)
	return ds.Settings.Row {
		label = bot.name,
		description = about,
		control = ui.row {
			gap = "$space.1",
			items = "center",
			ds.Button {
				"Open",
				tone = "ghost",
				size = "sm",
				disabled = bot.homeChatId == nil,
				on_click = function()
					if bot.homeChatId then
						route.open_session(bot.homeChatId)
					end
				end,
			},
			ds.Button {
				"Settings",
				tone = "ghost",
				size = "sm",
				on_click = function()
					panel.open(bot.id)
				end,
			},
		},
	}
end

function M.view(): Node
	local ready = ui.computed(function(): boolean
		return bots.now:get().state == "ready"
	end)
	return ds.Settings.Section {
		title = "Bots",
		trail = ds.Button {
			ui.row { gap = "$space.2", items = "center", ds.Icon { name = "bot", size = 14 }, "New Bot" },
			tone = "primary",
			size = "sm",
			on_click = function()
				wizard.open()
			end,
		},
		ui.show(function(): boolean
			return ready:get() and #bots.bots:get() == 0
		end, ds.EmptyState {
			icon = "bot",
			title = "No Bots yet",
			body = "A Bot keeps its own folder, its own persona and the tickets it works on. Make one, and say what it is for.",
			action = {
				label = "New Bot",
				on_click = function()
					wizard.open()
				end,
			},
		}),
		ds.Settings.Group {
			ui.each(bots.bots, function(bot: bots.BotSummary): Node
				return row(bot)
			end, {
				key = function(bot: bots.BotSummary): string
					return bot.id
				end,
			}),
		},
		wizard.view(),
		panel.view(),
	}
end

return M
