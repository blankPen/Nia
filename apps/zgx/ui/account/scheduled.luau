-- Scheduled tasks behind the main window, as the host keeps them
-- (src/bots.rs, the engine's bot/scheduled.rs): each task's name, schedule,
-- bound project, natural-language instruction and latest run, plus the run
-- history loaded for the task on screen.
--
--   scheduled.tasks_now:get()   { state = "waiting" | "ready", tasks = {
--                                 { id, name, prompt, projectSpaceId?,
--                                   projectName?, projectPath?, schedule,
--                                   enabled, nextRunAt?, lastRunAt?,
--                                   lastRunStatus?, lastRunSummary?,
--                                   runCount, createdAt, updatedAt } } }
--   A schedule is `{ kind = "interval", everyMinutes }`,
--   `{ kind = "daily", time = "HH:MM", days = { 0..6 } }` (0 = Monday;
--   empty = every day), `{ kind = "once", runAt }` or
--   `{ kind = "webhook", endpointToken, signature?, maxDeliveryAgeMinutes?,
--   dedupe?, filters }`.
--   scheduled.call(method, params)  one of the engine's scheduled methods,
--                                 as a promise (`:after(ok, err)`)
--   scheduled.refresh()         reads the lists again (in case a watch
--                               hasn't come yet)

local locale = require("@ds/locale")

local M = {}

export type WebhookSignature = { header: string, prefix: string?, encoding: string }
export type WebhookDedupe = { replayKey: string?, coalesceKey: string?, coalesceWindowSeconds: number? }
export type WebhookFilter = { path: string, op: string, value: any? }
export type Schedule =
	{ kind: "interval", everyMinutes: number }
	| { kind: "daily", time: string, days: { number }? }
	| { kind: "once", runAt: string }
	| {
		kind: "webhook",
		endpointToken: string?,
		signature: WebhookSignature?,
		maxDeliveryAgeMinutes: number?,
		dedupe: WebhookDedupe?,
		filters: { WebhookFilter }?,
	}
export type Workspace =
	{ kind: "root" } | { kind: "existingWorktree", worktreePath: string } | { kind: "worktree", baseRef: string?, startFromOrigin: boolean? }
export type ModelSelection = { harness: string, model: string }
export type WebhookEndpoint = { path: string, url: string, hasSecret: boolean? }

export type Task = {
	id: string,
	name: string,
	prompt: string,
	projectSpaceId: string?,
	projectName: string?,
	projectPath: string?,
	deviceId: string?,
	deviceName: string?,
	threadMode: string?,
	chatId: string?,
	workspace: Workspace?,
	model: ModelSelection?,
	webhook: WebhookEndpoint?,
	schedule: Schedule,
	enabled: boolean,
	nextRunAt: string?,
	lastRunAt: string?,
	lastRunStatus: string?,
	lastRunSummary: string?,
	runCount: number,
	createdAt: string,
	updatedAt: string,
}

export type Run = {
	id: string,
	taskId: string,
	trigger: string,
	status: string,
	chatId: string?,
	scheduledFor: string?,
	summary: string?,
	error: string?,
	startedAt: string,
	finishedAt: string?,
}

M.tasks_now = ui.shared("scheduled_tasks", { state = "waiting", tasks = {} } :: { state: string, tasks: { Task } })

M.tasks = ui.computed(function(): { Task }
	return M.tasks_now:get().tasks or {}
end)

M.state = ui.computed(function(): string
	return M.tasks_now:get().state
end)

function M.call(method: string, params: any?): any
	return ui.call("bots.call", { method = method, params = params or {} })
end

function M.refresh()
	pcall(ui.invoke, "bots.refresh")
end

function M.task(id: string?): Task?
	if id == nil then
		return nil
	end
	for _, task in M.tasks:get() do
		if task.id == id then
			return task
		end
	end
	return nil
end

-- RFC 3339 (UTC, as the engine serializes `DateTime<Utc>`) to Unix seconds.
function M.unix(iso: string?): number?
	if type(iso) ~= "string" or #iso < 19 then
		return nil
	end
	local y, mo, d, h, mi, s = string.match(iso, "^(%d%d%d%d)-(%d%d)-(%d%d)T(%d%d):(%d%d):(%d%d)")
	if not y then
		return nil
	end
	local as_local = os.time({
		year = tonumber(y),
		month = tonumber(mo),
		day = tonumber(d),
		hour = tonumber(h),
		min = tonumber(mi),
		sec = tonumber(s),
	})
	if as_local == nil then
		return nil
	end
	-- os.time reads the table as local time; add the local offset back so
	-- the result is the true UTC instant.
	local utc_zero = os.time(os.date("!*t", 0)) or 0
	return as_local + utc_zero
end

-- "12月31日 09:00" in the language shown; the raw string if unreadable.
function M.when(iso: string?): string
	local at = M.unix(iso)
	if at == nil then
		return if type(iso) == "string" then iso else ""
	end
	return locale.s("time.date_time", { date = locale.month_day(at), time = locale.clock(at) })
end

function M.clock(iso: string?): string
	local at = M.unix(iso)
	if at == nil then
		return ""
	end
	return locale.clock(at)
end

function M.ago(iso: string?): string
	local at = M.unix(iso)
	if at == nil then
		return ""
	end
	local diff = os.time() - at
	if diff < 0 then
		return locale.s("scheduled.in_time", { when = M.when(iso) })
	end
	return locale.ago(diff)
end

local WEEKDAY_KEYS = {
	"scheduled.weekday.mon",
	"scheduled.weekday.tue",
	"scheduled.weekday.wed",
	"scheduled.weekday.thu",
	"scheduled.weekday.fri",
	"scheduled.weekday.sat",
	"scheduled.weekday.sun",
}

function M.weekday_name(day: number): string
	return ui.t(WEEKDAY_KEYS[day + 1] or "scheduled.weekday.mon"):get()
end

local SHORT_KEYS = {
	"scheduled.weekday_short.mon",
	"scheduled.weekday_short.tue",
	"scheduled.weekday_short.wed",
	"scheduled.weekday_short.thu",
	"scheduled.weekday_short.fri",
	"scheduled.weekday_short.sat",
	"scheduled.weekday_short.sun",
}

-- Two letters in English (Mo Tu We …), one character in Chinese (一二三…),
-- for a tight segmented row of weekdays.
function M.weekday_short(day: number): string
	return ui.t(SHORT_KEYS[day + 1] or "scheduled.weekday_short.mon"):get()
end

-- One line saying when a task runs: "每 30 分钟", "每天 09:00",
-- "周一、周三 09:30".
function M.describe(schedule: Schedule?): string
	if schedule == nil then
		return ""
	end
	if schedule.kind == "once" then
		return ui.t("scheduled.once_at", { when = M.when(schedule.runAt) }):get()
	elseif schedule.kind == "webhook" then
		return ui.t("scheduled.on_webhook"):get()
	elseif schedule.kind == "interval" then
		local every = math.max(1, math.floor(schedule.everyMinutes or 1))
		if every % 60 == 0 then
			local hours = every // 60
			if hours % 24 == 0 then
				return ui.t("scheduled.every_days", { n = hours // 24 }):get()
			end
			return ui.t("scheduled.every_hours", { n = hours }):get()
		end
		return ui.t("scheduled.every_minutes", { n = every }):get()
	end
	local time = schedule.time or "09:00"
	local days = schedule.days or {}
	if #days == 0 then
		return ui.t("scheduled.daily_at", { time = time }):get()
	end
	local names = {}
	local sorted = {}
	for _, day in days do
		table.insert(sorted, day)
	end
	table.sort(sorted)
	for _, day in sorted do
		table.insert(names, M.weekday_name(day))
	end
	return ui.t("scheduled.weekly_at", { days = table.concat(names, "、"), time = time }):get()
end

function M.thread_mode_name(mode: string?): string
	if mode == "continue" then
		return ui.t("scheduled.form.destination_continue"):get()
	elseif mode == "fresh_session" then
		return ui.t("scheduled.form.destination_fresh"):get()
	end
	return ui.t("scheduled.form.destination_new"):get()
end

function M.workspace_name(workspace: any?): string
	local kind = if type(workspace) == "table" then workspace.kind else nil
	if kind == "root" then
		return ui.t("scheduled.form.workspace_root"):get()
	elseif kind == "existingWorktree" then
		return ui.t("scheduled.form.workspace_existing"):get()
	end
	return ui.t("scheduled.form.workspace_worktree"):get()
end

function M.status_name(status: string?): string
	if status == "running" then
		return ui.t("scheduled.run.status_running"):get()
	elseif status == "ok" then
		return ui.t("scheduled.run.status_ok"):get()
	elseif status == "failed" then
		return ui.t("scheduled.run.status_failed"):get()
	elseif status == "cancelled" then
		return ui.t("scheduled.run.status_cancelled"):get()
	end
	return ""
end

function M.status_tone(status: string?): string
	if status == "running" then
		return "accent"
	elseif status == "ok" then
		return "success"
	elseif status == "failed" then
		return "danger"
	end
	return "neutral"
end

return M
