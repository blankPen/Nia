-- A Bot's settings tab on its own, for tests/bots_settings.test.luau: the
-- panel's tab for one Bot (its row as the engine answers it), with the
-- groups down one column.
require("@app/test_english")

local bots = require("@account/bots")
local saved_runtime = ui.state("fixture_saved_runtime", {} :: any)
local saved_avatar = ui.state("fixture_saved_avatar", "")
local saved_projects = ui.state("fixture_saved_projects", {
	{
		spaceId = "space_01",
		alias = "relay",
		baseBranch = "main",
		checkout = "worktree",
		instructions = "",
	},
})
local saved_channels = ui.state("fixture_saved_channels", {})
local hidden_projects = ui.state("fixture_hidden_projects", {})
local fixture_projects = {
	{
		spaceId = "space_01",
		alias = "relay",
		path = "/Users/ada/relay",
		git = true,
		repository = "",
		baseBranch = "main",
		baseBranchValid = false,
		detectedBaseBranch = "master",
		branches = { "master", "release" },
		checkout = "worktree",
		instructions = "",
		bound = true,
	},
	{
		spaceId = "space_02",
		alias = "docs",
		path = "/Users/ada/docs",
		git = true,
		repository = "",
		baseBranch = "master",
		baseBranchValid = true,
		detectedBaseBranch = "master",
		branches = { "master" },
		checkout = "worktree",
		instructions = "",
		bound = false,
	},
}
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
					projects = saved_projects:get(),
					policy = {
						maxConcurrentTickets = 5,
						access = "full-access",
						sandbox = "workspace-write",
					},
				})
			end,
		}
	end
	local function list_rows(): { any }
		local rows = {}
		local hidden = hidden_projects:get()
		for _, row in fixture_projects do
			if not table.find(hidden, row.spaceId) then
				local copy = {}
				for k, v in pairs(row) do
					copy[k] = v
				end
				local bound = false
				for _, binding in saved_projects:get() do
					if binding.spaceId == row.spaceId then
						bound = true
						copy.baseBranch = binding.baseBranch
						copy.baseBranchValid = table.find(row.branches, binding.baseBranch) ~= nil
					end
				end
				copy.bound = bound
				table.insert(rows, copy)
			end
		end
		return rows
	end
	if method == "ListBotProjects" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok(list_rows())
			end,
		}
	end
	if method == "RemoveBotProject" and params and params.botId == "bot_01" then
		local kept = {}
		for _, binding in saved_projects:get() do
			if binding.spaceId ~= params.spaceId then
				table.insert(kept, binding)
			end
		end
		saved_projects:set(kept)
		local hidden = {}
		for _, id in hidden_projects:get() do
			table.insert(hidden, id)
		end
		if not table.find(hidden, params.spaceId) then
			table.insert(hidden, params.spaceId)
		end
		hidden_projects:set(hidden)
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok(list_rows())
			end,
		}
	end
	if method == "GetLarkCliStatus" then
		return {
			after = function(_self: any, ok: (any) -> ())
				ok({ state = "ready", version = "1.0.101" })
			end,
		}
	end
	if method == "ListBotChannels" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok(saved_channels:get())
			end,
		}
	end
	if method == "UpsertBotChannel" and params and params.botId == "bot_01" then
		saved_channels:set({ params })
		return { after = function(_self: any, ok: (any) -> ()) ok({}) end }
	end
	if method == "DeleteBotChannel" and params and params.botId == "bot_01" then
		saved_channels:set({})
		return { after = function(_self: any, ok: (any) -> ()) ok({}) end }
	end
	if method == "UpdateBot" and params and params.botId == "bot_01" then
		if params.policy then
			saved_runtime:set(params)
		end
		if params.avatar ~= nil then
			saved_avatar:set(params.avatar)
		end
		if params.projects ~= nil then
			saved_projects:set(params.projects)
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
