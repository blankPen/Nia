-- The project scan, away from the shell: the engine's answers stood in for
-- here, as the tests drive them (tests/project_scan.test.luau). Mounted
-- like onboarding_order.luau, because account/project_scan's states need a
-- mounted app.
--
-- ui.commands:
--   project_scan.run        reset, then scan (the host's projects.scan
--                           answers three folders: one already a project,
--                           one recent, one old)
--   project_scan.run_many   reset, then scan with eight folders (newest
--                           first), to see how many start ticked
--   project_scan.untick_old clear one tick
--   project_scan.refuse     the next create fails (the old folder's)
--   project_scan.import     import the ticks, publishing { imported, failed }
--                           as `project_scan_result`
require("@app/test_english")

local sessions = require("@account/sessions")
local projects = require("@account/projects") :: any
local scan = require("@account/project_scan")

-- This Mac, with one project already.
sessions.now:set({
	state = "ready",
	here = "mac",
	devices = { { id = "mac", name = "Mac", here = true } },
	projects = { { id = "p_existing", name = "existing", device = "mac", path = "/work/existing" } },
	chats = {},
	archived = {},
	places = { pinned = {}, sections = {} },
	places_ready = true,
})

local calls = ui.state("project_scan_calls", {} :: { string })
local result = ui.state("project_scan_result", nil :: any)
local refuse = ui.state("project_scan_refuse", false)
local many = ui.state("project_scan_many", false)

local THREE = {
	{ path = "/work/recent", name = "recent", sources = { "claude", "codex" }, lastActiveAt = "2026-12-04T09:00:00.000Z" },
	{ path = "/work/existing", name = "existing", sources = { "claude" }, lastActiveAt = "2026-12-03T09:00:00.000Z" },
	{ path = "/work/old", name = "old", sources = { "opencode" }, lastActiveAt = "2026-01-01T09:00:00.000Z" },
}

local MANY = {
	{ path = "/work/new1", name = "new1", sources = { "claude" }, lastActiveAt = "2026-12-04T01:00:00.000Z" },
	{ path = "/work/new2", name = "new2", sources = { "claude" }, lastActiveAt = "2026-12-04T02:00:00.000Z" },
	{ path = "/work/new3", name = "new3", sources = { "codex" }, lastActiveAt = "2026-12-04T03:00:00.000Z" },
	{ path = "/work/new4", name = "new4", sources = { "codex" }, lastActiveAt = "2026-12-04T04:00:00.000Z" },
	{ path = "/work/new5", name = "new5", sources = { "opencode" }, lastActiveAt = "2026-12-04T05:00:00.000Z" },
	{ path = "/work/recent", name = "recent", sources = { "claude", "codex" }, lastActiveAt = "2026-12-03T09:00:00.000Z" },
	{ path = "/work/existing", name = "existing", sources = { "claude" }, lastActiveAt = "2026-12-02T09:00:00.000Z" },
	{ path = "/work/old", name = "old", sources = { "opencode" }, lastActiveAt = "2026-01-01T09:00:00.000Z" },
}

local function settle(value: any): any
	local promise = { done = true }
	function promise.after(_, ok: ((any) -> ())?)
		if ok then
			ok(value)
		end
	end
	return promise
end

local function fail(word: string): any
	local promise = { done = true }
	function promise.after(_, _ok: ((any) -> ())?, bad: ((any) -> ())?)
		if bad then
			bad({ message = word })
		end
	end
	return promise
end

projects.scan = function(): any
	calls:push("scan")
	-- Newest first, as the engine sorts them.
	return settle {
		projects = if many:peek() then MANY else THREE,
		truncated = false,
	}
end

projects.create = function(device: string, path: string, git: boolean): any
	calls:push(`create:{device}:{path}:{tostring(git)}`)
	if refuse:peek() and path == "/work/old" then
		refuse:set(false)
		return fail("couldn't add it")
	end
	return settle("new-id")
end

ui.command {
	id = "project_scan.run",
	title = "Fixture: scan",
	menu = "Fixture",
	run = function()
		many:set(false)
		scan.reset()
		scan.scan()
	end,
}
ui.command {
	id = "project_scan.run_many",
	title = "Fixture: scan eight folders",
	menu = "Fixture",
	run = function()
		many:set(true)
		scan.reset()
		scan.scan()
	end,
}
ui.command {
	id = "project_scan.untick_old",
	title = "Fixture: untick the old project",
	menu = "Fixture",
	run = function()
		scan.set_selected("/work/old", false)
	end,
}
ui.command {
	id = "project_scan.refuse",
	title = "Fixture: refuse the old project",
	menu = "Fixture",
	run = function()
		refuse:set(true)
	end,
}
ui.command {
	id = "project_scan.import",
	title = "Fixture: import",
	menu = "Fixture",
	run = function()
		scan.import(function(done: any)
			result:set(done)
		end)
	end,
}

return ui.text { "project scan fixture" }
