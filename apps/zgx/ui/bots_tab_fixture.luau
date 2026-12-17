-- A Bot's settings tab on its own, for tests/bots_settings.test.luau: the
-- panel's tab for one Bot (its row as the engine answers it), with the
-- groups down one column.
require("@app/test_english")

local bots = require("@account/bots")
local saved_avatar = ui.state("fixture_saved_avatar", "")
bots.call = function(method: string, params: any?): any
	if method == "GetBot" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({
					id = "bot_01",
					name = "Repo keeper",
					harness = "claude-code",
					soulText = "Keeps the relay's tests green.",
					paused = false,
					avatar = saved_avatar:get(),
					avatarFile = "",
					memoryFiles = 2,
					memoryLines = 12,
					policy = {
						maxConcurrentTickets = 5,
						maxOpenTickets = 20,
						access = "full-access",
						sandbox = "workspace-write",
					},
				})
			end,
		}
	end
	if method == "UpdateBot" and params and params.botId == "bot_01" then
		if params.avatar ~= nil then
			saved_avatar:set(params.avatar)
		end
		return {
			after = function(_self: any, ok: (any) -> ())
				ok({})
			end,
		}
	end
	return { after = function() end }
end

local ds = require("@ds")
ds.setup()

-- (What picture the default face picks in each scheme, for the test.)
local face = require("@app/screens/bots/face")
ui.state("fixture_default_faces", {
	light = face.default_src(true),
	dark = face.default_src(false),
})

bots.now:set({
	state = "ready",
	bots = {
		{
			id = "bot_01",
			name = "Repo keeper",
			folder = "repo-keeper",
			harness = "claude-code",
			soulSummary = "Keeps the relay's tests green.",
			homeChatId = "chat_home_01",
			projectCount = 2,
			runningTickets = 1,
			todoTickets = 0,
			paused = false,
		},
	},
})

return ui.component(function(): Node
	return require("@app/screens/bots/settings_tab").view("bot_01")
end)({})
