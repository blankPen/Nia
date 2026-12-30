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
--   usage.refresh()   asks the host to read the ledger again (a host
--                     async action: `ui.call`, not `ui.invoke`, which only
--                     reaches plain actions and would silently do nothing)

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
	-- (Retrying a failed read shows the loading skeleton again while the
	-- host asks the engine.)
	if M.now:peek().state == "error" then
		M.now:set({ state = "loading" })
	end
	-- (The host registers `usage.refresh` as an async action, reached with
	-- `ui.call`; a test host has none, and the screens read what the
	-- fixture set. The promise's rejection is heard here: an unhandled one
	-- is reported as a script error, and the host publishes failures as
	-- the shared value's `error` state instead.)
	local ok, promise = pcall(ui.call, "usage.refresh", nil)
	if ok and promise and promise.after then
		promise:after(function() end, function() end)
	end
end

return M
