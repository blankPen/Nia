-- The session overview card (ds/session_overview), for
-- tests/session_overview.test.luau. No engine: one session on this Mac
-- in a project, two earlier agents (side chats), and the files host's stub
-- (files_stub.luau) with its git status filled in here.
require("@app/test_english")

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()
local stub = require("@app/files_stub")
local sessions = require("@account/sessions")
local store = require("@app/screens/chat/store")
local files = require("@app/screens/files/api")
local Overview = require("@ds/session_overview")

local NOW = os.time()
local children = {
	{ id = "side-a", parent = "chat-1", title = "梳理 channel 与 runtime 接口", device = "d", status = "done", updated = NOW - 120, created = NOW - 300, child_kind = "side" },
	{ id = "side-b", parent = "chat-1", title = "梳理 WebUI 与配置面", device = "d", status = "done", updated = NOW - 240, created = NOW - 420, child_kind = "side" },
}
sessions.now:set({
	state = "ready",
	here = "d",
	devices = { { id = "d", name = "pz的 Mac mini", platform = "macos", here = true } },
	projects = { { id = "p1", name = "router-agent", device = "d", path = "/proj", git = true } },
	chats = {
		{
			id = "chat-1",
			title = "设计解耦的 Issue 路由核心服务",
			project = "p1",
			device = "d",
			branch = "t3/extract-core-ticket-router-service",
			cwd = "/proj",
			updated = NOW,
			created = NOW - 3600,
			side_chats = #children,
		},
	},
	archived = {},
	children = { ["chat-1"] = table.clone(children) },
	places = { pinned = {}, sections = {} },
	places_ready = true,
} :: any)
store.session:set({
	id = "chat-1",
	state = "ready",
	title = "设计解耦的 Issue 路由核心服务",
	project = "p1",
	device = "d",
	branch = "t3/extract-core-ticket-router-service",
	cwd = "/proj",
} :: any)

-- The worktree's git status as the files host publishes it.
files.git:set({
	["d:/proj"] = {
		["src/core.luau"] = "modified",
		["src/new.luau"] = "untracked",
		["src/old.luau"] = "deleted",
		["src/moved.luau"] = "renamed",
	},
})
-- The diff summary and recent commits the host answers for the checkout.
files.git_diff = function(_target: any): any
	return {
		after = function(_self: any, on_value: any, _on_error: any): any
			if on_value then
				on_value({
					additions = 193,
					deletions = 39,
					truncated = false,
					files = {
						{ path = "src/core.luau", status = "modified", additions = 180, deletions = 35 },
						{ path = "src/new.luau", status = "added", additions = 10, deletions = 0 },
						{ path = "src/old.luau", status = "deleted", additions = 0, deletions = 4 },
						{ path = "src/moved.luau", status = "renamed", additions = 3, deletions = 0 },
					},
				})
			end
		end,
	}
end
files.git_commits = function(_target: any, _limit: number?): any
	return {
		after = function(_self: any, on_value: any, _on_error: any): any
			if on_value then
				on_value({
					commits = {
						{ sha = "abcdef1234567890", subject = "界面：会话详情面板响应式", author = "pz", at = "2026-12-18T10:00:00Z" },
						{ sha = "1234567abcdef", subject = "引擎：修复同步", author = "pz", at = "2026-12-17T10:00:00Z" },
					},
				})
			end
		end,
	}
end

ui.command { id = "no_branch", title = "The session has no branch", run = function()
	local now = sessions.now:peek() :: any
	local chats = table.clone(now.chats)
	chats[1] = table.clone(chats[1])
	chats[1].branch = nil
	now.chats = chats
	sessions.now:set(now)
	local s = table.clone(store.session:peek() :: any)
	s.branch = nil
	store.session:set(s)
end }
ui.command { id = "close_card", title = "Close the overview card", run = function()
	Overview.open:set(false)
end }
ui.command { id = "open_card", title = "Open the overview card", run = function()
	Overview.open:set(true)
end }
ui.command { id = "read_open", title = "Read the remembered switch", run = function()
	ui.state("test_overview_open", false):set(Overview.open:get())
end }
ui.command { id = "away", title = "Put the session on another device", run = function()
	local now = table.clone(sessions.now:peek() :: any)
	local devices = table.clone(now.devices)
	devices[1] = table.clone(devices[1])
	devices[1].here = false
	now.devices = devices
	sessions.now:set(now)
end }
ui.command { id = "toggle_card", title = "Toggle the overview card", run = function()
	Overview.toggle()
end }
ui.command { id = "read_shown", title = "Read whether the card shows", run = function()
	ui.state("test_overview_shown", false):set(Overview.shown())
end }
-- A chat `width()` across (the test sets it): the card keeps beside the
-- conversation's column with it, as the session page does with its own.
local page_w = ui.state("overview_fixture_w", 1200)

-- A page to float the card over, the session it is for.
return ui.column {
	id = "overview-page",
	w_full = true,
	h_full = true,
	bg = "$background",
	on_resize = function(size: { w: number, h: number })
		page_w:set(size.w)
	end,
	-- Somewhere outside the card for a press to land on (dismissing the
	-- popover).
	ui.div {
		id = "overview-outside",
		absolute = true,
		left = 40,
		top = 40,
		w = 160,
		h = 160,
		on_click = function() end,
	},
	Overview.Overlay(function(): string?
		return "chat-1"
	end, function(): number
		return page_w:get()
	end),
}
