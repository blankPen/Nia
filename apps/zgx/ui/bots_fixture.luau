-- The Bots screens on their own, for tests/bots.test.luau: one Bot with a
-- ticket running, one waiting on a person and one done, and the inbox of
-- what waits. The host's answers stay on their way (a promise that never
-- settles), as the engine's would while the screens are drawn.
require("@app/test_english")

local bots = require("@account/bots")
-- The last call the screens made (`bots.last`), params and all, so a test
-- can check what was sent where.
local bots_last = ui.state("bots.last", {} :: any)
bots.call = function(method: string, params: any?): any
	bots_last:set({ method = method, params = params })
	-- (The engine answers GetBot; everything else stays on its way, as the
	-- engine's would while the screens are drawn.)
	if method == "GetBot" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({
					id = "bot_01",
					name = "Repo keeper",
					harness = "claude-code",
					soulText = "Keeps the relay's tests green.",
					paused = false,
					memoryFiles = 2,
					memoryLines = 12,
					policy = {
						maxConcurrentTickets = 10,
						access = "full-access",
						sandbox = "workspace-write",
					},
				})
			end,
		}
	end
	return { after = function() end }
end

local ds = require("@ds")
ds.setup()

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
bots.tickets_now:set({
	state = "ready",
	tickets = {
		{
			id = "NIA-1",
			botId = "bot_01",
			number = 1,
			title = "把登录超时改成 30 秒",
			status = "running",
			alias = "nia",
			workerChatId = "chat_worker_01",
			updatedAt = "2026-12-09T12:00:00Z",
		},
		{
			id = "NIA-2",
			botId = "bot_01",
			number = 2,
			title = "补一条 relay 的单测",
			status = "waiting",
			alias = "relay",
			needKind = "input",
			workerChatId = "chat_worker_02",
			updatedAt = "2026-12-09T12:01:00Z",
		},
		{
			id = "NIA-3",
			botId = "bot_01",
			number = 3,
			title = "发版 3.2.0",
			status = "done",
			alias = "nia",
			updatedAt = "2026-12-09T12:02:00Z",
		},
	},
})
bots.inbox_now:set({
	state = "ready",
	items = {
		{
			ticketId = "NIA-2",
			botId = "bot_01",
			botName = "Repo keeper",
			number = 2,
			title = "补一条 relay 的单测",
			need = { kind = "input", note = "用 node --test 还是 vitest？" },
			updatedAt = "2026-12-09T12:01:00Z",
		},
	},
})

return ui.component(function(): Node
	return require("@app/screens/bots").view()
end)({})
