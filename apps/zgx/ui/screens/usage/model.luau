-- The usage page's numbers: the engine's local ledger (`GetUsageStats`)
-- tallied into the heatmap, the streaks and the Agents / Models breakdowns.
-- Pure functions over the stats table, so the screen only draws what they
-- return.

local M = {}

export type DayTotal = { day: string, tokens: number }
export type Record = { day: string, agent: string, model: string, tokens: number, inputTokens: number?, outputTokens: number? }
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

export type Cell = { level: number, tokens: number, day: number?, blank: boolean }
export type Activity = {
	columns: { { Cell } },
	months: { { col: number, month: number } },
	total: number,
	max: number,
}

export type Item = { name: string, tokens: number, share: number, percent: string }
export type Breakdown = { total: number, items: { Item } }

-- Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm; no
-- timezone or clock involved).
local function days_from_civil(y: number, m: number, d: number): number
	if m <= 2 then
		y -= 1
	end
	local era = math.floor(y / 400)
	local yoe = y - era * 400
	local mp = (m + 9) % 12
	local doy = math.floor((153 * mp + 2) / 5) + d - 1
	local doe = yoe * 365 + math.floor(yoe / 4) - math.floor(yoe / 100) + doy
	return era * 146097 + doe - 719468
end

local function civil_from_days(z: number): (number, number, number)
	z += 719468
	local era = math.floor(z / 146097)
	local doe = z - era * 146097
	local yoe = math.floor((doe - math.floor(doe / 1460) + math.floor(doe / 36524) - math.floor(doe / 146096)) / 365)
	local y = yoe + era * 400
	local doy = doe - (365 * yoe + math.floor(yoe / 4) - math.floor(yoe / 100))
	local mp = math.floor((5 * doy + 2) / 153)
	local d = doy - math.floor((153 * mp + 2) / 5) + 1
	local m = mp + (if mp < 10 then 3 else -9)
	if m <= 2 then
		y += 1
	end
	return y, m, d
end

function M.day_number(day: string?): number?
	if type(day) ~= "string" then
		return nil
	end
	local y, m, d = string.match(day, "^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
	if not y then
		return nil
	end
	return days_from_civil(tonumber(y) :: number, tonumber(m) :: number, tonumber(d) :: number)
end

function M.day_string(z: number): string
	local y, m, d = civil_from_days(z)
	return string.format("%04d-%02d-%02d", y, m, d)
end

-- Sunday = 0, as the heatmap's rows run.
function M.weekday(z: number): number
	return (z + 4) % 7
end

function M.today_number(stats: Stats): number
	return M.day_number(stats.today) or M.day_number(os.date("%Y-%m-%d")) or 0
end

local function by_day(stats: Stats): { [number]: number }
	local out: { [number]: number } = {}
	for _, row in stats.days or {} do
		local z = M.day_number(row.day)
		if z then
			out[z] = (out[z] or 0) + (row.tokens or 0)
		end
	end
	return out
end

local function level_of(value: number, max: number): number
	if value <= 0 or max <= 0 then
		return 0
	end
	local ratio = value / max
	if ratio <= 0.25 then
		return 1
	elseif ratio <= 0.5 then
		return 2
	elseif ratio <= 0.75 then
		return 3
	end
	return 4
end

-- The last 53 weeks (Sunday-first columns, ending with this week), colored
-- by one of "daily" | "weekly" (a rolling 7-day sum) | "cumulative" (all
-- tokens up to that day). Days outside the last year and days still ahead
-- are blanks.
function M.activity(stats: Stats, mode: string?): Activity
	local tokens = by_day(stats)
	local today = M.today_number(stats)
	local first = today - 364
	local start = today - M.weekday(today) - 52 * 7
	local WEEKS = 53

	-- Values per mode, only for the days in the last year (through today).
	local value: { [number]: number } = {}
	if mode == "weekly" then
		local running = 0
		for z = first - 6, today do
			local t = tokens[z] or 0
			running += t
			if z >= first then
				value[z] = running
			end
			running -= tokens[z - 6] or 0
		end
	elseif mode == "cumulative" then
		local sorted: { number } = {}
		for z in tokens do
			table.insert(sorted, z)
		end
		table.sort(sorted)
		local total = 0
		local i = 1
		for z = first, today do
			while i <= #sorted and sorted[i] <= z do
				total += tokens[sorted[i]] or 0
				i += 1
			end
			value[z] = total
		end
	else
		for z = first, today do
			value[z] = tokens[z] or 0
		end
	end

	local columns: { { Cell } } = {}
	local max = 0
	for col = 0, WEEKS - 1 do
		local week: { Cell } = {}
		for row = 0, 6 do
			local z = start + col * 7 + row
			local blank = z < first or z > today
			local v = if blank then 0 else (value[z] or 0)
			if v > max then
				max = v
			end
			table.insert(week, { level = 0, tokens = v, day = if blank then nil else z, blank = blank })
		end
		table.insert(columns, week)
	end
	for _, week in columns do
		for _, cell in week do
			cell.level = level_of(cell.tokens, max)
		end
	end

	-- A month's name over the column holding its first day.
	local months: { { col: number, month: number } } = {}
	local seen: { [number]: boolean } = {}
	for col = 0, WEEKS - 1 do
		for row = 0, 6 do
			local z = start + col * 7 + row
			if z >= first and z <= today then
				local _, m, d = civil_from_days(z)
				if d == 1 and not seen[m] then
					seen[m] = true
					table.insert(months, { col = col, month = m })
				end
			end
		end
	end

	local total = 0
	for z = first, today do
		total += tokens[z] or 0
	end
	return { columns = columns, months = months, total = total, max = max }
end

function M.range_bounds(range: string, today: number): (number?, number?)
	if range == "7d" then
		return today - 6, today
	elseif range == "30d" then
		return today - 29, today
	end
	return nil, nil
end

function M.in_range(day: string, range: string, today: number): boolean
	local z = M.day_number(day)
	if not z then
		return false
	end
	local lo, hi = M.range_bounds(range, today)
	if lo and z < lo then
		return false
	end
	if hi and z > hi then
		return false
	end
	return true
end

local function summarize(records: { Record }, field: "agent" | "model", range: string, today: number): Breakdown
	local totals: { [string]: number } = {}
	local total = 0
	for _, record in records do
		local tokens = record.tokens or 0
		if tokens > 0 and M.in_range(record.day, range, today) then
			local name = (record :: any)[field] or "default"
			if name == "" then
				name = "default"
			end
			totals[name] = (totals[name] or 0) + tokens
			total += tokens
		end
	end
	local items: { Item } = {}
	for name, tokens in totals do
		local share = if total > 0 then tokens / total else 0
		local percent = if share * 100 < 1 then ui.t("usage.percent_under_one"):get() else string.format("%d%%", math.floor(share * 100 + 0.5))
		table.insert(items, { name = name, tokens = tokens, share = share, percent = percent })
	end
	table.sort(items, function(a, b)
		if a.tokens ~= b.tokens then
			return a.tokens > b.tokens
		end
		return a.name < b.name
	end)
	return { total = total, items = items }
end

function M.agents(stats: Stats, range: string): Breakdown
	return summarize(stats.records or {}, "agent", range, M.today_number(stats))
end

function M.models(stats: Stats, range: string): Breakdown
	return summarize(stats.records or {}, "model", range, M.today_number(stats))
end

-- Tokens in a compact unit: 98.6bn, 2.3m, 169.6k.
function M.format_compact(n: number?): string
	n = math.max(0, n or 0)
	local function one(v: number): string
		local s = string.format("%.1f", v)
		return (string.gsub(s, "%.0$", ""))
	end
	if n >= 1e9 then
		return ui.t("usage.units.bn", { n = one(n / 1e9) }):get()
	elseif n >= 1e6 then
		return ui.t("usage.units.m", { n = one(n / 1e6) }):get()
	elseif n >= 1e3 then
		return ui.t("usage.units.k", { n = one(n / 1e3) }):get()
	end
	return tostring(math.floor(n + 0.5))
end

function M.days_value(n: number?): string
	return ui.t("usage.days_value", { n = math.floor(n or 0) }):get()
end

-- An agent's name as people read it (the ledger stores the harness slug).
local AGENT_NAMES: { [string]: string } = {
	["claude-code"] = "Claude Code",
	codex = "Codex",
	cursor = "Cursor",
	devin = "Devin",
	grok = "Grok",
	hermes = "Hermes",
	opencode = "OpenCode",
	antigravity = "Antigravity",
	pi = "Pi",
	muse = "Muse",
	fx = "Fx",
	mock = "Mock",
}

local AGENT_MARKS: { [string]: string } = {
	["claude-code"] = "claude",
	codex = "openai",
	cursor = "cursor",
	devin = "devin",
	grok = "grok",
	hermes = "hermes",
	opencode = "opencode",
	antigravity = "antigravity",
	pi = "pi",
	muse = "muse",
}

function M.agent_name(agent: string): string
	if AGENT_NAMES[agent] then
		return AGENT_NAMES[agent] :: string
	end
	local registry = string.match(agent, "^acp%.(.+)$")
	if registry then
		return registry
	end
	local own = string.match(agent, "^own%.(.+)$")
	if own then
		return own
	end
	return agent
end

function M.agent_mark(agent: string): string?
	return AGENT_MARKS[agent] or if string.match(agent, "^acp%.") then agent else nil
end

-- A model's maker mark, by the usual name prefixes (nil: an initial dot).
function M.model_mark(model: string): string?
	local s = string.lower(model)
	if string.find(s, "claude", 1, true) or string.find(s, "anthropic", 1, true) then
		return "claude"
	elseif string.find(s, "gpt", 1, true) or string.match(s, "^o%d") or string.find(s, "codex", 1, true) or string.find(s, "openai", 1, true) then
		return "openai"
	elseif string.find(s, "gemini", 1, true) then
		return "provider-gemini"
	elseif string.find(s, "grok", 1, true) then
		return "grok"
	elseif string.find(s, "deepseek", 1, true) then
		return "provider-deepseek"
	elseif string.find(s, "cursor", 1, true) then
		return "cursor"
	end
	return nil
end

M.COLORS = {
	"$palette.pink.500",
	"$palette.violet.500",
	"$palette.blue.500",
	"$palette.orange.500",
	"$palette.emerald.500",
	"$palette.amber.500",
	"$palette.cyan.500",
	"$palette.rose.500",
	"$palette.indigo.500",
	"$palette.teal.500",
}

function M.color_at(index: number): string
	return M.COLORS[((index - 1) % #M.COLORS) + 1] :: string
end

return M
