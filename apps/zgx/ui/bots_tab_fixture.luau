-- A Bot's settings tab on its own, for tests/bots_settings.test.luau: the
-- panel's tab for one Bot (its row as the engine answers it), with the
-- groups down one column.
require("@app/test_english")

local bots = require("@account/bots")
local saved_runtime = ui.state("fixture_saved_runtime", {} :: any)
local saved_avatar = ui.state("fixture_saved_avatar", "")
local saved_name = ui.state("fixture_saved_name", "Repo keeper")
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
local saved_soul = ui.state("fixture_saved_soul", "")
-- (The prompt file the page asked to open, as the panel's files tab would
-- take it.)
local opened_file = ui.state("fixture_opened_file", "")
local opened_heartbeat = ui.state("fixture_opened_heartbeat", "")
require("@app/screens/shell/route").open_session = function(chat_id: string)
	opened_heartbeat:set(chat_id)
end
local hidden_projects = ui.state("fixture_hidden_projects", {})
local saved_native = ui.state("fixture_saved_native", {} :: any)
local saved_credential = ui.state("fixture_saved_credential", {} :: any)
local saved_memory = ui.state("fixture_saved_memory", {
	{
		id = "mem_1",
		text = "Run cargo test -p nia-engine with --lib",
		at = "2026-12-25",
		source = "ticket:tk_1",
		kind = "verification",
		scope = "project:relay",
		pinned = true,
		status = "active",
		evidence = { "ticket:tk_1" },
		useCount = 3,
		lastUsedAt = "2026-12-25T10:00:00Z",
		lastReason = "term match",
		project = "relay",
	},
	{
		id = "mem_2",
		text = "User prefers concise Chinese replies",
		at = "2026-12-24",
		source = "chat",
		kind = "preference",
		scope = "private",
		pinned = false,
		status = "active",
		useCount = 0,
	},
} :: any)
local saved_candidates = ui.state("fixture_saved_candidates", {
	{
		id = "cand_1",
		bot_id = "bot_01",
		fact = "项目验证命令通过：cargo test --lib",
		kind = "verification",
		evidence = { "ticket:tk_2", "project:relay" },
		confidence = 0.92,
		sensitive = false,
		review = "pending",
		created_at = "2026-12-25T09:00:00Z",
	},
} :: any)
local provider_candidates = {
	{
		id = "prov_aaaa1111",
		source = "claude-code",
		label = "Claude Code (settings.json)",
		provider = "anthropic",
		model = "claude-sonnet-4-5",
		hasCredential = true,
		credentialHint = "••••1234",
	},
	{
		id = "prov_bbbb2222",
		source = "magpie",
		label = "Magpie gateway",
		provider = "openAiCompat",
		model = "gpt-5",
		baseUrl = "http://127.0.0.1:3425",
		hasCredential = false,
	},
}local fixture_projects = {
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
				local saved_policy = saved_runtime:get().policy or {}
				ok({
					id = "bot_01",
					heartbeatChatId = "heartbeat-chat",
					name = saved_name:get(),
					harness = "claude-code",
					soulText = "Keeps the relay's tests green.",
					paused = false,
					avatar = saved_avatar:get(),
					avatarFile = "",
					memoryFiles = 2,
					memoryLines = 12,
					projects = saved_projects:get(),
					policy = {
						maxConcurrentTickets = 10,
						access = "full-access",
						sandbox = "workspace-write",
						contextRotatePercent = 75,
						autoMergePr = saved_policy.autoMergePr == true,
						reportPolicy = {
							silentProgress = true,
							wakeOnDone = true,
							wakeOnFailure = true,
							wakeOnWaiting = true,
							mergeWindowMs = 800,
							progressQuietMs = 120000,
							notifyProgress = true,
							notifyDelivery = false,
						},
						heartbeat = {
							enabled = false,
							intervalMs = 1800000,
							quietStartHour = 22,
							quietEndHour = 8,
							maxRunsPerHour = 4,
							dailyTokenBudget = 200000,
							minIntervalAfterUserMs = 300000,
							maxSuggestions = 3,
							suggestionDedupeDays = 7,
						},
						runtime = {
							frontdesk = {
								kind = "native",
								provider = "anthropic",
								model = "claude-sonnet-4-5",
								maxRounds = 4,
							},
						},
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
		local rows = {}
		local found = false
		for _, row in saved_channels:get() do
			if row.id == params.id then
				local merged = {}
				for key, value in row do
					merged[key] = value
				end
				for key, value in params do
					if value ~= nil then
						merged[key] = value
					end
				end
				table.insert(rows, merged)
				found = true
			else
				table.insert(rows, row)
			end
		end
		if not found then
			table.insert(rows, params)
		end
		saved_channels:set(rows)
		return { after = function(_self: any, ok: (any) -> ()) ok({}) end }
	end
	if method == "DeleteBotChannel" and params and params.botId == "bot_01" then
		local rows = {}
		for _, row in saved_channels:get() do
			if row.id ~= params.bindingId then
				table.insert(rows, row)
			end
		end
		saved_channels:set(rows)
		return { after = function(_self: any, ok: (any) -> ()) ok({ deleted = true }) end }
	end
	if method == "SetBotChannelEnabled" and params and params.botId == "bot_01" then
		local rows = {}
		for _, row in saved_channels:get() do
			local copy = {}
			for key, value in row do
				copy[key] = value
			end
			if copy.id == params.bindingId then
				copy.enabled = params.enabled
			end
			table.insert(rows, copy)
		end
		saved_channels:set(rows)
		return { after = function(_self: any, ok: (any) -> ()) ok({ enabled = params.enabled, updated = true }) end }
	end
	if method == "DetectFrontDeskProviders" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({ candidates = provider_candidates })
			end,
		}
	end
	if method == "ListFrontDeskModels" then
		local fd = (saved_native:get() or {}).frontdesk
		local configured = (fd and fd.model) or "claude-sonnet-4-5"
		local models = { "claude-sonnet-4-5", "claude-opus-4-1" }
		local stale = true
		local suggestion = ""
		for _, model in models do
			if model == configured then
				stale = false
			end
		end
		if stale then
			suggestion = "claude-sonnet-4-5"
		end
		return {
			after = function(_self: any, ok: (any) -> ())
				ok({ models = models, configured = configured, stale = stale, suggestion = suggestion })
			end,
		}
	end
	if method == "ApplyFrontDeskProvider" and params and params.botId == "bot_01" then
		local picked = nil
		for _, candidate in provider_candidates do
			if candidate.id == params.candidateId then
				picked = candidate
			end
		end
		if not picked then
			return {
				after = function(_self: any, _ok: any, err: any)
					err({ message = "候选已失效" })
				end,
			}
		end
		local fd = {
			kind = "native",
			provider = picked.provider,
			model = picked.model,
			baseUrl = picked.baseUrl,
			credential = "frontdesk-" .. string.gsub(picked.id, "^prov_", ""),
			maxRounds = 4,
		}
		saved_native:set({ candidateId = picked.id, frontdesk = fd })
		return {
			after = function(_self: any, ok: (any) -> ())
				ok({
					bot = {
						id = "bot_01",
						policy = { runtime = { slimClaude = false, frontdesk = fd } },
					},
					candidate = picked,
				})
			end,
		}
	end
	if method == "SaveFrontDeskCredential" and params then
		saved_credential:set({ name = params.name, secret = params.secret })
		return {
			after = function(_self: any, ok: (any) -> ())
				ok({ ok = true, name = params.name })
			end,
		}
	end
	if method == "GetFrontDeskUsage" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({
					botId = "bot_01",
					percentiles = {
						turns = 2,
						firstTokenMs = { samples = 2, p50Ms = 420, p95Ms = 760 },
						totalMs = { samples = 2, p50Ms = 1400, p95Ms = 2300 },
					},
					totals = {
						turns = 2,
						inputTokens = 2400,
						outputTokens = 600,
						cacheReadTokens = 1000,
						cacheWriteTokens = 200,
						toolCalls = 3,
						recalledMemories = 1,
						pricedTurns = 1,
						unpricedTurns = 1,
						estimatedCostUsd = 0.0123,
					},
					turns = {
						{
							turnId = "t1",
							at = "2026-12-25T10:00:00Z",
							model = "claude-sonnet-4-5",
							source = "chat",
							metrics = { inputTokens = 1200, outputTokens = 300 },
							estimatedCostUsd = 0.0123,
						},
						{
							turnId = "t2",
							at = "2026-12-25T10:05:00Z",
							model = "custom-model",
							source = "feishu-ou_1",
							metrics = { inputTokens = 1200, outputTokens = 300 },
						},
					},
				})
			end,
		}
	end
	if method == "ListBotMemory" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({
					entries = saved_memory:get(),
					candidates = saved_candidates:get(),
					taskSummaries = {
						{
							botId = "bot_01",
							ticketId = "tk_1",
							project = "relay",
							title = "Fix tests",
							summary = "Added a regression test",
							createdAt = "2026-12-25T08:00:00Z",
						},
					},
					stats = {
						total = #saved_memory:get(),
						pinned = 1,
						used = 1,
						memoryLines = 12,
						memoryFiles = 2,
					},
				})
			end,
		}
	end
	if method == "EditBotMemory" and params and params.botId == "bot_01" then
		local next_memory = {}
		local edited = nil
		for _, entry in saved_memory:get() do
			local copy = {}
			for k, v in pairs(entry) do
				copy[k] = v
			end
			if copy.id == params.id then
				if params.text ~= nil then copy.text = params.text end
				if params.kind ~= nil then copy.kind = params.kind end
				if params.scope ~= nil then copy.scope = params.scope end
				if params.pinned ~= nil then copy.pinned = params.pinned end
				edited = copy
			end
			table.insert(next_memory, copy)
		end
		saved_memory:set(next_memory)
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({ entry = edited })
			end,
		}
	end
	if method == "DeleteBotMemory" and params and params.botId == "bot_01" then
		local next_memory = {}
		for _, entry in saved_memory:get() do
			if entry.id ~= params.id then
				table.insert(next_memory, entry)
			end
		end
		saved_memory:set(next_memory)
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({ deleted = true })
			end,
		}
	end
	if method == "ConsolidateBotMemory" and params and params.botId == "bot_01" then
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({ report = { duplicatesArchived = 1, staleArchived = 0, taskSummaries = 2 } })
			end,
		}
	end
	if method == "ReviewBotMemory" and params and params.botId == "bot_01" then
		local next_candidates = {}
		for _, candidate in saved_candidates:get() do
			if candidate.id ~= params.candidateId then
				table.insert(next_candidates, candidate)
			end
		end
		saved_candidates:set(next_candidates)
		return {
			after = function(_self: any, ok: (any) -> (), _err: any)
				ok({ changed = true })
			end,
		}
	end
	if method == "UpdateBot" and params and params.botId == "bot_01" then
		if params.policy then
			saved_runtime:set(params)
		end
		if params.avatar ~= nil then
			saved_avatar:set(params.avatar)
		end
		if params.name ~= nil then
			saved_name:set(params.name)
		end
		if params.projects ~= nil then
			saved_projects:set(params.projects)
		end
		if params.soul ~= nil then
			saved_soul:set(params.soul)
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
	return require("@app/screens/bots/settings_tab").view("bot_01", function(path: string)
		opened_file:set(path)
	end)
end)({})
