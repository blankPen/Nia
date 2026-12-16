-- Bots: every Bot the account has (one folder, one main chat, one persona),
-- with what it is doing — its tickets running and waiting, its projects.
-- A row opens its main chat (talking to it there opens tickets); a Bot's own
-- settings live in its chat's panel, a tab that is always there.

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local wizard = require("@app/screens/bots/wizard")
local face = require("@app/screens/bots/face")

local M = {}

local function counts(bot: bots.BotSummary): string
	local parts = {
		ui.t("bots.list.projects", { n = bot.projectCount }):get(),
	}
	if bot.runningTickets > 0 then
		table.insert(parts, ui.t("bots.list.running", { n = bot.runningTickets }):get())
	end
	if bot.todoTickets > 0 then
		table.insert(parts, ui.t("bots.list.todo", { n = bot.todoTickets }):get())
	end
	if bot.paused then
		table.insert(parts, ui.t("bots.list.paused"):get())
	end
	return table.concat(parts, " · ")
end

local function row(bot: bots.BotSummary): Node
	local about = if bot.soulSummary ~= "" then bot.soulSummary else counts(bot)
	if bots.is_remote(bot) then
		about = ui.t("bots.list.from_device", {
			device = bots.device_name(bot.deviceId),
			about = about,
		}):get()
	end
	return ds.Settings.Row {
		label = bot.name,
		description = about,
		lead = face.view { avatar = bot.avatar, avatar_file = bot.avatarFile, size = 28 },
		control = ds.Button {
			ui.t("bots.list.open"):get(),
			tone = "ghost",
			size = "sm",
			disabled = bot.homeChatId == nil,
			on_click = function()
				if bot.homeChatId then
					route.open_session(bot.homeChatId)
				end
			end,
		},
	}
end

function M.view(): Node
	local ready = ui.computed(function(): boolean
		return bots.now:get().state == "ready"
	end)
	return ds.Settings.Section {
		title = ui.t("bots.list.title"):get(),
		trail = ds.Button {
			ui.row {
				gap = "$space.2",
				items = "center",
				ds.Icon { name = "bot", size = 14 },
				ui.t("bots.list.new"):get(),
			},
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
			title = ui.t("bots.list.empty_title"):get(),
			body = ui.t("bots.list.empty_body"):get(),
			action = {
				label = ui.t("bots.list.new"):get(),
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
	}
end

return M
