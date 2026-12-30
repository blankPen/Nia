-- The usage page: the sidebar's foot (you / Local) opens this device's usage
-- page in the middle of the window, over the chats, with the sidebar still
-- beside it. The page draws the local ledger's numbers (shared state
-- `usage_stats`, set here as the host would): the five figures, the
-- activity heatmap with its Daily / Weekly / Cumulative switch, and the
-- Usage breakdown by agent and model over 7 days / 30 days / all time,
-- models folding past the top five behind "Show all". On the shell in
-- ui/shell_fixture.luau.

local SIDE = "#shell-sidebar"

local TODAY = "2026-12-29"

-- The shell fixture's count of `usage.refresh` calls (`fixture_usage_refresh_calls`).

local function stats(): any
	return {
		state = "ready",
		stats = {
			lifetimeTokens = 700,
			peakDayTokens = 300,
			activeDays = 5,
			longestStreak = 2,
			currentStreak = 2,
			today = TODAY,
			days = {
				{ day = "2026-12-29", tokens = 300 },
				{ day = "2026-12-28", tokens = 200 },
				{ day = "2026-12-20", tokens = 50 },
				{ day = "2026-11-01", tokens = 100 },
				{ day = "2026-10-01", tokens = 50 },
			},
			records = {
				{ day = "2026-12-29", agent = "claude-code", model = "claude-opus-4-5", tokens = 300, inputTokens = 200, outputTokens = 100 },
				{ day = "2026-12-28", agent = "codex", model = "gpt-5", tokens = 200, inputTokens = 150, outputTokens = 50 },
				{ day = "2026-12-20", agent = "claude-code", model = "m5", tokens = 10, inputTokens = 6, outputTokens = 4 },
				{ day = "2026-12-20", agent = "claude-code", model = "m6", tokens = 10, inputTokens = 6, outputTokens = 4 },
				{ day = "2026-12-20", agent = "claude-code", model = "m7", tokens = 10, inputTokens = 6, outputTokens = 4 },
				{ day = "2026-12-20", agent = "claude-code", model = "m8", tokens = 10, inputTokens = 6, outputTokens = 4 },
				{ day = "2026-12-20", agent = "claude-code", model = "m9", tokens = 10, inputTokens = 6, outputTokens = 4 },
				{ day = "2026-11-01", agent = "cursor", model = "claude-sonnet-4-5", tokens = 100, inputTokens = 60, outputTokens = 40 },
				{ day = "2026-10-01", agent = "claude-code", model = "claude-opus-4-5", tokens = 50, inputTokens = 30, outputTokens = 20 },
			},
		},
	}
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function opened(): any
	local app = open()
	app:click(`{SIDE} >> role:button "Local"`)
	app:frames(30)
	-- (The usage screen is loaded with the route: its shared value exists now.)
	app:set_state("usage_stats", stats())
	app:frames(30)
	return app
end

test("usage: the foot's you opens the page in the middle of the window, the sidebar staying", function()
	local app = opened()
	expect(app:state("shell_route_path")).to_be("/usage")
	expect(app:has("#shell-usage")).to_be(true)
	expect(app:has("#shell-sidebar")).to_be(true)
	expect((app:tree("#shell-page"):match("[^\n]+")) :: string).to_contain(" hidden")
	expect(app:error()).to_be_nil()
end)

test("usage: every block is there, with the local-only mark and the five figures", function()
	local app = opened()
	local page: string = app:tree("#shell-usage")
	for _, word in {
		"Local records only",
		"Lifetime tokens",
		"Peak day",
		"Active days",
		"Longest streak",
		"Current streak",
		"Activity",
		"Daily",
		"Weekly",
		"Cumulative",
		"Usage",
		"7 days",
		"30 days",
		"All time",
		"Agents",
		"Models",
	} do
		expect(page:find(word, 1, true) ~= nil).to_be(true)
	end
	-- (The figures: 700 tokens over all time, 300 on the peak day, 5 days on.)
	expect(page:find("700", 1, true) ~= nil).to_be(true)
	expect(page:find("5 days", 1, true) ~= nil).to_be(true)
	expect(app:has("#usage-metrics")).to_be(true)
	expect(app:has("#usage-activity")).to_be(true)
	expect(app:has("#usage-heatmap")).to_be(true)
	expect(app:has("#usage-breakdown")).to_be(true)
	expect(app:has("#usage-agents-list")).to_be(true)
	expect(app:has("#usage-models-list")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("usage: all time lists every agent and model, and models fold past the top five", function()
	local app = opened()
	local agents: string = app:tree("#usage-agents-list")
	expect(agents:find("Claude Code", 1, true) ~= nil).to_be(true)
	expect(agents:find("Codex", 1, true) ~= nil).to_be(true)
	expect(agents:find("Cursor", 1, true) ~= nil).to_be(true)
	expect(agents:find("57%", 1, true) ~= nil).to_be(true)
	local models: string = app:tree("#usage-models-list")
	expect(models:find("claude-opus-4-5", 1, true) ~= nil).to_be(true)
	expect(models:find("50%", 1, true) ~= nil).to_be(true)
	expect(models:find("m6", 1, true) ~= nil).to_be(true)
	expect(models:find("m7", 1, true)).to_be(nil)
	expect(app:has('#usage-models-list >> role:button "Show all 8"')).to_be(true)
	app:click('#usage-models-list >> role:button "Show all 8"')
	app:frames(20)
	models = app:tree("#usage-models-list")
	expect(models:find("m9", 1, true) ~= nil).to_be(true)
	expect(app:has('#usage-models-list >> role:button "Show less"')).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("usage: 7 days and 30 days narrow the breakdown; all time brings it back", function()
	local app = opened()
	app:click('#usage-breakdown >> role:radio "7 days"')
	app:frames(20)
	local agents: string = app:tree("#usage-agents-list")
	expect(agents:find("Claude Code", 1, true) ~= nil).to_be(true)
	expect(agents:find("Codex", 1, true) ~= nil).to_be(true)
	expect(agents:find("Cursor", 1, true)).to_be(nil)
	local models: string = app:tree("#usage-models-list")
	expect(models:find("gpt-5", 1, true) ~= nil).to_be(true)
	expect(models:find("claude-sonnet-4-5", 1, true)).to_be(nil)
	expect(models:find("m5", 1, true)).to_be(nil)

	app:click('#usage-breakdown >> role:radio "30 days"')
	app:frames(20)
	agents = app:tree("#usage-agents-list")
	expect(agents:find("Cursor", 1, true)).to_be(nil)
	models = app:tree("#usage-models-list")
	expect(models:find("m5", 1, true) ~= nil).to_be(true)
	expect(models:find("claude-sonnet-4-5", 1, true)).to_be(nil)

	app:click('#usage-breakdown >> role:radio "All time"')
	app:frames(20)
	expect(app:tree("#usage-agents-list"):find("Cursor", 1, true) ~= nil).to_be(true)
	expect(app:tree("#usage-models-list"):find("claude-sonnet-4-5", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("usage: Daily, Weekly and Cumulative redraw the heatmap", function()
	local app = opened()
	local function words(): string
		return (string.gsub(app:tree("#usage-heatmap"), "@%d+", ""))
	end
	local before = words()
	for _, option in { "Weekly", "Cumulative", "Daily" } do
		app:click(`#usage-activity >> role:radio "{option}"`)
		app:frames(20)
		expect(app:has("#usage-heatmap")).to_be(true)
		expect(app:error()).to_be_nil()
	end
	expect(words()).to_be(before)
end)

test("usage: opening the page asks the host to read the ledger again, once", function()
	local app = open()
	app:set_state("fixture_usage_refresh_calls", 0)
	app:click(`{SIDE} >> role:button "Local"`)
	app:frames(30)
	expect(app:has("#shell-usage")).to_be(true)
	expect(app:state("fixture_usage_refresh_calls")).to_be(1)
	expect(app:error()).to_be_nil()
end)

-- The blocks every state shows: the figures, activity and usage sections,
-- their lists and the page's own ground (canvas, glow and halo).
local function complete_shape(app: any)
	for _, id in { "#usage-backdrop", "#usage-glow", "#usage-halo", "#usage-page" } do
		expect(app:has(id)).to_be(true)
	end
	for _, id in {
		"#usage-metrics",
		"#usage-activity",
		"#usage-heatmap",
		"#usage-breakdown",
		"#usage-agents-list",
		"#usage-models-list",
	} do
		expect(app:has(id)).to_be(true)
	end
end

test("usage: every block keeps its place while loading, and the page says it is loading", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Local"`)
	app:frames(20)
	local page: string = app:tree("#shell-usage")
	expect(page:find("Loading usage", 1, true) ~= nil).to_be(true)
	expect(app:has("#usage-loading")).to_be(true)
	complete_shape(app)
	-- (The whole shape is there, not only the status line: the skeleton
	-- spans the figures, the heatmap and both breakdown lists.)
	expect(app:has("#usage-skeleton")).to_be(true)
	expect(app:has("#usage-body")).to_be(true)
	local models: string = app:tree("#usage-models-list")
	expect(models:find("Models", 1, true) ~= nil).to_be(true)
	expect(models:find("Agents", 1, true)).to_be(nil)
	expect(app:error()).to_be_nil()
end)

test("usage: the empty page keeps the complete shape too, under its message", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Local"`)
	app:frames(20)
	app:set_state("usage_stats", {
		state = "ready",
		stats = {
			lifetimeTokens = 0,
			peakDayTokens = 0,
			activeDays = 0,
			longestStreak = 0,
			currentStreak = 0,
			today = TODAY,
			days = {},
			records = {},
		},
	} :: any)
	app:frames(30)
	local page: string = app:tree("#shell-usage")
	expect(page:find("No usage yet", 1, true) ~= nil).to_be(true)
	expect(page:find("Loading usage", 1, true)).to_be(nil)
	expect(app:has("#usage-empty")).to_be(true)
	complete_shape(app)
	expect(app:has("#usage-skeleton")).to_be(true)
	expect(app:has("#usage-loading")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("usage: a failed read says why, keeps the page's ground, and retries", function()
	local app = open()
	app:click(`{SIDE} >> role:button "Local"`)
	app:frames(20)
	app:set_state("usage_stats", { state = "error", error = "engine is out of date" } :: any)
	app:frames(30)
	local page: string = app:tree("#shell-usage")
	expect(page:find("engine is out of date", 1, true) ~= nil).to_be(true)
	expect(app:has('#shell-usage >> role:button "Try again"')).to_be(true)
	expect(app:has("#usage-backdrop")).to_be(true)
	expect(app:has("#usage-glow")).to_be(true)
	expect(app:has("#usage-halo")).to_be(true)
	app:set_state("fixture_usage_refresh_calls", 0)
	app:click('#shell-usage >> role:button "Try again"')
	app:frames(20)
	expect(app:state("fixture_usage_refresh_calls")).to_be(1)
	-- (Retrying shows the loading shape again while the host reads.)
	expect(app:has("#usage-loading")).to_be(true)
	expect(app:error()).to_be_nil()
end)
