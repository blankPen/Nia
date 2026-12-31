-- The scheduled tasks page inside the real main-window shell, with made-up
-- tasks and run history and no engine: for screenshots and UI tests.
-- The shell fixture's host stubs stay underneath; `bots.call` answers the
-- scheduled methods from the data below.

require("@app/test_english")
-- (Chinese: the person's words and the fixture's own, as the app shows them.)
require("@app/screens/language").chosen:set("zh-Hans")
local Shell = require("@app/shell_fixture")
local route = require("@app/screens/shell/route")
local scheduled = require("@account/scheduled")
local bots = require("@account/bots")
local chat = require("@app/screens/chat/store")

-- (The shell fixture's own answers for every other method.)
local base_call = bots.call

-- A fuller model catalog than the shell fixture's single entry, so the
-- form's grouped Model select has something to show.
chat.catalog:set({
	state = "ready",
	harnesses = { { id = "claude-code", label = "Claude", mark = "claude" } },
	models = {
		{ value = "opus", label = "Opus", harness = "claude-code", default = true },
		{ value = "sonnet", label = "Sonnet", harness = "claude-code" },
		{ value = "haiku", label = "Haiku", harness = "claude-code" },
	},
} :: any)

local tasks: { scheduled.Task } = {
	{
		id = "st_01",
		name = "早间收件箱摘要",
		prompt = "检查仓库里未合并的 PR，总结今天需要我关注的事项，列出被阻塞的部分，并给出每一步的下一步建议。",
		projectSpaceId = "atlas",
		projectName = "Atlas",
		projectPath = "/work/atlas",
		deviceId = "mac",
		deviceName = "MacBook Pro",
		threadMode = "continue",
		chatId = "chat_scheduled_04",
		workspace = { kind = "worktree", baseRef = "main", startFromOrigin = true },
		model = { harness = "claude-code", model = "opus" },
		schedule = { kind = "daily", time = "09:00", days = {} },
		enabled = true,
		nextRunAt = "2027-01-01T01:00:00Z",
		lastRunAt = "2026-12-31T01:00:00Z",
		lastRunStatus = "ok",
		lastRunSummary = "3 个 PR 等待审阅；#235 已可合并，没有被阻塞的事项。",
		runCount = 12,
		createdAt = "2026-12-01T02:00:00Z",
		updatedAt = "2026-12-31T01:04:00Z",
	},
	{
		id = "st_02",
		name = "依赖更新检查",
		prompt = "运行测试套件，汇报失败的用例，并检查有没有值得本周升级的依赖补丁版本。",
		projectSpaceId = "borealis",
		projectName = "Borealis",
		projectPath = "/srv/borealis",
		deviceId = "box",
		deviceName = "devbox",
		threadMode = "new_thread",
		workspace = { kind = "root" },
		model = { harness = "claude-code", model = "sonnet" },
		schedule = { kind = "interval", everyMinutes = 720 },
		enabled = true,
		nextRunAt = "2026-12-31T13:00:00Z",
		lastRunAt = "2026-12-31T01:00:00Z",
		lastRunStatus = "failed",
		lastRunSummary = "node --test 退出码 1：relay/groups.test.js",
		runCount = 5,
		createdAt = "2026-12-10T08:00:00Z",
		updatedAt = "2026-12-31T01:02:00Z",
	},
	{
		id = "st_03",
		name = "每周更新日志草稿",
		prompt = "阅读上周 tag 以来的提交，按功能、修复、杂项分组写一份简短的更新日志草稿。",
		projectSpaceId = "atlas",
		projectName = "Atlas",
		projectPath = "/work/atlas",
		threadMode = "fresh_session",
		workspace = { kind = "existingWorktree", worktreePath = "/work/atlas-release" },
		model = { harness = "claude-code", model = "haiku" },
		schedule = { kind = "daily", time = "18:30", days = { 4 } },
		enabled = false,
		runCount = 0,
		createdAt = "2026-12-20T10:00:00Z",
		updatedAt = "2026-12-20T10:00:00Z",
	},
	{
		id = "st_04",
		name = "新 Issue 分诊",
		prompt = "处理这个 webhook 请求：\n{{body}}",
		projectSpaceId = "atlas",
		projectName = "Atlas",
		projectPath = "/work/atlas",
		deviceId = "mac",
		deviceName = "MacBook Pro",
		threadMode = "new_thread",
		workspace = { kind = "root" },
		model = { harness = "claude-code", model = "opus" },
		schedule = {
			kind = "webhook",
			endpointToken = "wh_a1b2c3d4e5f60718",
			maxDeliveryAgeMinutes = 30,
			filters = {
				{ path = "body.action", op = "equals", value = "opened" },
				{ path = "body.issue.labels", op = "in", value = { "bug", "p0" } },
				{ path = "headers.x-github-event", op = "exists" },
			},
			dedupe = {
				replayKey = "{{headers.x-github-delivery}}",
				coalesceKey = "{{body.issue.number}}",
				coalesceWindowSeconds = 120,
			},
			signature = { header = "x-hub-signature-256", prefix = "sha256=", encoding = "hex" },
		},
		webhook = {
			path = "/api/hooks/scheduled-task/wh_a1b2c3d4e5f60718",
			url = "http://127.0.0.1:28872/api/hooks/scheduled-task/wh_a1b2c3d4e5f60718",
			hasSecret = true,
		},
		enabled = true,
		lastRunAt = "2026-12-31T02:05:00Z",
		lastRunStatus = "ok",
		lastRunSummary = "已分诊 #412：标记为 bug 并指派给后端组。",
		runCount = 3,
		createdAt = "2026-12-18T06:00:00Z",
		updatedAt = "2026-12-31T02:06:10Z",
	},
}

local RUNS: { scheduled.Run } = {
	{
		id = "sr_04",
		taskId = "st_01",
		trigger = "manual",
		status = "running",
		chatId = "chat_scheduled_04",
		startedAt = "2026-12-31T02:15:00Z",
	},
	{
		id = "sr_03",
		taskId = "st_01",
		trigger = "schedule",
		status = "ok",
		chatId = "chat_scheduled_03",
		scheduledFor = "2026-12-31T01:00:00Z",
		summary = "3 个 PR 等待审阅；#235 已可合并，没有被阻塞的事项。",
		startedAt = "2026-12-31T01:00:00Z",
		finishedAt = "2026-12-31T01:03:20Z",
	},
	{
		id = "sr_02",
		taskId = "st_01",
		trigger = "schedule",
		status = "ok",
		chatId = "chat_scheduled_02",
		scheduledFor = "2026-12-30T01:00:00Z",
		summary = "两个 PR 等待审阅，没有阻塞。",
		startedAt = "2026-12-30T01:00:00Z",
		finishedAt = "2026-12-30T01:02:41Z",
	},
	{
		id = "sr_01",
		taskId = "st_01",
		trigger = "schedule",
		status = "failed",
		chatId = "chat_scheduled_01",
		scheduledFor = "2026-12-29T01:00:00Z",
		error = "gh 退出码 128：不是 git 仓库",
		startedAt = "2026-12-29T01:00:00Z",
		finishedAt = "2026-12-29T01:00:02Z",
	},
	{
		id = "sr_05",
		taskId = "st_04",
		trigger = "webhook",
		status = "ok",
		chatId = "chat_scheduled_05",
		summary = "已分诊 #412：标记为 bug 并指派给后端组。",
		startedAt = "2026-12-31T02:05:00Z",
		finishedAt = "2026-12-31T02:06:10Z",
	},
}

local function answer(value: any): any
	return {
		after = function(_: any, ok: (any) -> ())
			ok(value)
		end,
	}
end

local function find_task(id: string): scheduled.Task?
	for _, task in tasks do
		if task.id == id then
			return task
		end
	end
	return nil
end

-- Mirrors the engine's create/update: the webhook endpoint gets a token
-- (kept when the update doesn't pass one) and a URL from the token, the
-- thread binding is cleared when the run's shape changes, and a secret
-- is never echoed back — only `hasSecret`.
local function apply_params(existing: scheduled.Task?, params: any): scheduled.Task
	local base: any = if existing then existing else {
		id = "st_" .. tostring(#tasks + 1),
		runCount = 0,
		createdAt = "2026-12-31T03:00:00Z",
	}
	local schedule: any = table.clone(params.schedule or {})
		local old_ws: any = if existing then existing.workspace else nil
		local new_ws: any = params.workspace
		local same_shape = existing ~= nil
			and existing.threadMode == params.threadMode
			and existing.deviceId == params.deviceId
			and existing.projectSpaceId == params.projectSpaceId
			and existing.projectPath == params.projectPath
			and (if old_ws then old_ws.kind else "root") == (if new_ws then new_ws.kind else "root")
	local task: any = table.clone(base)
	task.name = params.name
	task.prompt = params.prompt
	task.projectSpaceId = params.projectSpaceId
	task.projectName = params.projectName
	task.projectPath = params.projectPath
	task.deviceId = params.deviceId
	task.deviceName = params.deviceName
	task.threadMode = params.threadMode
	task.workspace = params.workspace
	task.model = params.model
	task.schedule = schedule
	task.updatedAt = "2026-12-31T03:00:00Z"
	if not same_shape then
		task.chatId = nil
	end
	if existing == nil then
		task.enabled = params.enabled ~= false
	end
	if schedule.kind == "webhook" then
		local token = schedule.endpointToken
		if token == nil or token == "" then
			local old = existing and existing.schedule and existing.schedule.kind == "webhook"
				and existing.schedule.endpointToken
			token = if old and old ~= "" then old else "wh_0f1e2d3c4b5a6978"
			schedule.endpointToken = token
		end
		local path = "/api/hooks/scheduled-task/" .. token
		local has_secret = params.webhookSecret ~= nil
			or (existing ~= nil and existing.webhook ~= nil and existing.webhook.hasSecret == true)
		if schedule.signature == nil then
			has_secret = false
		end
		task.webhook = {
			path = path,
			url = "http://127.0.0.1:28872" .. path,
			hasSecret = has_secret,
		}
	end
	return task
end

scheduled.call = function(method: string, params: any?): any
	if method == "ListScheduledTaskRuns" then
		local out = {}
		for _, run in RUNS do
			if params == nil or params.taskId == nil or params.taskId == run.taskId then
				table.insert(out, run)
			end
		end
		return answer(out)
	end
	if method == "ListBranches" then
		local path = if params then params.repoPath else nil
		if path == "/work/atlas" then
			return answer({ "main", "develop", "feat/scheduled-tasks" })
		elseif path == "/srv/borealis" then
			return answer({ "master", "release/2.4" })
		end
		return answer({ "main" })
	end
	if method == "SetScheduledTaskEnabled" and params and params.taskId then
		local next_tasks = table.clone(tasks)
		for i, task in next_tasks do
			if task.id == params.taskId then
				local copy: any = table.clone(task)
				copy.enabled = params.enabled == true
				next_tasks[i] = copy
			end
		end
		tasks = next_tasks
		scheduled.tasks_now:set({ state = "ready", tasks = tasks })
		return answer(find_task(params.taskId))
	end
	if method == "DeleteScheduledTask" and params and params.taskId then
		local next_tasks = {}
		for _, task in tasks do
			if task.id ~= params.taskId then
				table.insert(next_tasks, task)
			end
		end
		tasks = next_tasks
		scheduled.tasks_now:set({ state = "ready", tasks = tasks })
		return answer({ deleted = true })
	end
	if method == "CreateScheduledTask" or method == "UpdateScheduledTask" then
		local existing = if method == "UpdateScheduledTask" and params then find_task(params.taskId) else nil
		local task = apply_params(existing, params or {})
		local next_tasks = {}
		local replaced = false
		for _, item in tasks do
			if item.id == task.id then
				table.insert(next_tasks, task)
				replaced = true
			else
				table.insert(next_tasks, item)
			end
		end
		if not replaced then
			table.insert(next_tasks, task)
		end
		tasks = next_tasks
		scheduled.tasks_now:set({ state = "ready", tasks = tasks })
		return answer(task)
	end
	if method == "RunScheduledTask" then
		return answer(RUNS[1])
	end
	if method == "CancelScheduledTaskRun" then
		return answer({ cancelled = true })
	end
	return base_call(method, params)
end

scheduled.tasks_now:set({ state = "ready", tasks = tasks })

route.scheduled()

return Shell
