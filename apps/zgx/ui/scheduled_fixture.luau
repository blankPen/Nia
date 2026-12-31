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

-- (The shell fixture's own answers for every other method.)
local base_call = bots.call

local TASKS: { scheduled.Task } = {
	{
		id = "st_01",
		name = "早间收件箱摘要",
		prompt = "检查仓库里未合并的 PR，总结今天需要我关注的事项，列出被阻塞的部分，并给出每一步的下一步建议。",
		projectSpaceId = "atlas",
		projectName = "Atlas",
		projectPath = "/work/atlas",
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
		schedule = { kind = "daily", time = "18:30", days = { 4 } },
		enabled = false,
		runCount = 0,
		createdAt = "2026-12-20T10:00:00Z",
		updatedAt = "2026-12-20T10:00:00Z",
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
}

scheduled.call = function(method: string, params: any?): any
	if method == "ListScheduledTaskRuns" then
		local out = {}
		for _, run in RUNS do
			if params and params.taskId == nil or (params and params.taskId == run.taskId) then
				table.insert(out, run)
			end
		end
		return {
			after = function(_: any, ok: (any) -> ())
				ok(out)
			end,
		}
	end
	if method == "SetScheduledTaskEnabled" and params and params.taskId then
		local next_tasks = table.clone(TASKS)
		for i, task in next_tasks do
			if task.id == params.taskId then
				local copy = table.clone(task)
				copy.enabled = params.enabled == true
				next_tasks[i] = copy
			end
		end
		scheduled.tasks_now:set({ state = "ready", tasks = next_tasks })
		return {
			after = function(_: any, ok: (any) -> ())
				ok(TASKS)
			end,
		}
	end
	if method == "DeleteScheduledTask" and params and params.taskId then
		local next_tasks = {}
		for _, task in TASKS do
			if task.id ~= params.taskId then
				table.insert(next_tasks, task)
			end
		end
		scheduled.tasks_now:set({ state = "ready", tasks = next_tasks })
		return {
			after = function(_: any, ok: (any) -> ())
				ok({ deleted = true })
			end,
		}
	end
	if method == "CreateScheduledTask" or method == "UpdateScheduledTask" then
		return {
			after = function(_: any, ok: (any) -> ())
				ok(TASKS[1])
			end,
		}
	end
	if method == "RunScheduledTask" then
		return {
			after = function(_: any, ok: (any) -> ())
				ok(RUNS[1])
			end,
		}
	end
	if method == "CancelScheduledTaskRun" then
		return {
			after = function(_: any, ok: (any) -> ())
				ok({ cancelled = true })
			end,
		}
	end
	return base_call(method, params)
end

scheduled.tasks_now:set({ state = "ready", tasks = TASKS })

route.scheduled()

return Shell
