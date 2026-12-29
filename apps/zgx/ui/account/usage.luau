-- This device's usage ledger, as the host reads it (src/usage.rs): the
-- engine's local `GetUsageStats` answer, kept in a shared value. Every
-- record lives in the local registry (and syncs between paired devices
-- through the relay); the page only reads what the engine computed here.
--
--   usage.now:get()   { state = "loading" | "ready" | "error", stats?, error? }
--                     stats: { lifetimeTokens, peakDayTokens, activeDays,
--                       longestStreak, currentStreak, today,
--                       days: { { day, tokens } },
--                       records: { { day, agent, model, tokens,
--                         inputTokens, outputTokens } } }
--   usage.state:get() "loading" | "ready" | "error"
--   usage.refresh()   asks the host to read the ledger again

local M = {}

export type DayTotal = { day: string, tokens: number }
export type Record = {
	day: string,
	agent: string,
	model: string,
	tokens: number,
	inputTokens: number?,
	outputTokens: number?,
}
export type Stats = {
	lifetimeTokens: number,
	peakDayTokens: number,
	activeDays: number,
	longestStreak: number,
	currentStreak: number,
	today: string?,
	days: { DayTotal }?,
	records: { Record }?,
}
export type Now = { state: string, stats: Stats?, error: string? }

M.now = ui.shared("usage_stats", { state = "loading" } :: Now)

M.state = ui.computed(function(): string
	return M.now:get().state or "loading"
end)

M.stats = ui.computed(function(): Stats?
	return M.now:get().stats
end)

function M.refresh()
	-- (A test host has no such action: the screens read what the fixture
	-- set, and that's enough there.)
	pcall(ui.invoke, "usage.refresh")
end

return M
