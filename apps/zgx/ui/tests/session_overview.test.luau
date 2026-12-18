-- The session overview card (ds/session_overview) in the default template:
-- the device, its folder, branch, changes and earlier agents from Nia's
-- own session, project and git data; rows act on what they show; the
-- remembered switch closes it; the card keeps beside the conversation's
-- column at the chat's width. On ui/overview_fixture.luau.

-- A chat wide enough (1600) to hold the card beside the conversation.
local function open(): any
	local app = mount("overview_fixture.luau")
	app:resize(1600, 900)
	app:frames(30)
	return app
end

-- A chat too narrow (1200) for the card beside the conversation: it is a
-- popover, hidden until the switch opens it.
local function narrow(): any
	local app = mount("overview_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function calls(app: any): string
	return tostring(app:state("test_files_calls") or "")
end

test("the card lists the session's device, folder, branch and agents", function()
	local app = open()
	expect(app:has("#session-overview")).to_be(true)
	local tree = app:tree("#session-overview")
	expect(tree).to_contain("pz的 Mac mini")
	expect(tree).to_contain("Open in Finder")
	expect(tree).to_contain("Add project script")
	expect(tree).to_contain("t3/extract-core-ticket-router-service")
	expect(tree).to_contain("界面：会话详情面板响应式")
	expect(tree).to_contain("Commit")
	expect(tree).to_contain("Changes")
	expect(tree).to_contain("+193")
	expect(tree).to_contain("−39")
	expect(tree).to_contain("Previous agents")
	expect(tree).to_contain("2")
	-- No linked pull request: no made-up PR/merge row.
	expect(tree:find("Merge", 1, true) == nil).to_be(true)
end)

test("Open in Finder reveals the session's project folder", function()
	local app = open()
	app:click("#overview-finder")
	app:frames(10)
	expect(calls(app)).to_contain("reveal:")
end)

test("Changes shows the worktree's git counts and folds its files", function()
	local app = open()
	expect(app:has("#overview-changes")).to_be(true)
	expect(app:tree("#overview-changes")).to_contain("+193")
	expect(app:tree("#overview-changes")).to_contain("−39")
	expect(app:has('#session-overview >> "src/core.luau"')).to_be(false)
	app:click("#overview-changes")
	app:frames(20)
	expect(app:has('#session-overview >> "src/core.luau"')).to_be(true)
	expect(app:has('#session-overview >> "src/new.luau"')).to_be(true)
end)

test("a session on another device hides Open in Finder, keeping its changes and commit", function()
	local app = open()
	expect(app:has("#overview-finder")).to_be(true)
	app:command("away")
	app:frames(20)
	expect(app:has("#overview-finder")).to_be(false)
	expect(app:tree("#session-overview")).to_contain("+193")
	expect(app:tree("#session-overview")).to_contain("界面：会话详情面板响应式")
end)

test("Previous agents folds open to the side chats, newest first", function()
	local app = open()
	local folded = app:tree("#session-overview") or ""
	expect(folded:find("梳理 channel 与 runtime 接口", 1, true) == nil).to_be(true)
	app:click("#overview-agents-head")
	app:frames(20)
	local tree = app:tree("#session-overview") or ""
	expect(tree).to_contain("梳理 channel 与 runtime 接口")
	expect(tree).to_contain("梳理 WebUI 与配置面")
	local newer = tree:find("梳理 channel 与 runtime 接口", 1, true)
	local older = tree:find("梳理 WebUI 与配置面", 1, true)
	expect(newer ~= nil and older ~= nil and newer < older).to_be(true)
	-- Its count gives way to the list.
	app:click("#overview-agents-head")
	app:frames(20)
	local again = app:tree("#session-overview") or ""
	expect(again:find("梳理 channel 与 runtime 接口", 1, true) == nil).to_be(true)
end)

test("the card follows the remembered switch", function()
	local app = open()
	app:command("close_card")
	app:frames(20)
	expect(app:has("#session-overview")).to_be(false)
	app:command("read_open")
	app:frames(5)
	expect(app:state("test_overview_open")).to_be(false)
	app:command("open_card")
	app:frames(20)
	expect(app:has("#session-overview")).to_be(true)
end)

test("the card's device row shows an icon, not the word laptop", function()
	local app = open()
	local row = app:tree("#overview-device") or ""
	expect(row).to_contain("pz的 Mac mini")
	-- (The glyph is drawn as an icon now: no stray "laptop" text in the row.)
	expect(row:find("laptop", 1, true) == nil).to_be(true)
end)

test("wide chats dock the card; narrow or full-width chats hide it", function()
	local app = open()
	expect(app:has("#session-overview")).to_be(true)
	app:set_state("shell_chat_width", "full")
	app:frames(20)
	expect(app:has("#session-overview")).to_be(false)
	app:set_state("shell_chat_width", "default")
	app:frames(20)
	expect(app:has("#session-overview")).to_be(true)
	-- Narrowing below the room for the column and the card hides it, and
	-- widening brings it back (T3 Code's inline presentation).
	app:resize(1200, 900)
	app:frames(30)
	expect(app:has("#session-overview")).to_be(false)
	app:resize(1600, 900)
	app:frames(30)
	expect(app:has("#session-overview")).to_be(true)
end)

test("narrow chats open the card as a popover on the switch, closed on a press away", function()
	local app = narrow()
	expect(app:has("#session-overview")).to_be(false)
	app:command("toggle_card")
	app:frames(20)
	expect(app:has("#session-overview")).to_be(true)
	app:command("read_shown")
	app:frames(5)
	expect(app:state("test_overview_shown")).to_be(true)
	-- A press outside the card puts it away.
	app:click("#overview-outside")
	app:frames(20)
	app:command("read_shown")
	app:frames(5)
	expect(app:state("test_overview_shown")).to_be(false)
end)

test("widening a chat closes the popover and docks the card", function()
	local app = narrow()
	app:command("toggle_card")
	app:frames(20)
	expect(app:has("#session-overview")).to_be(true)
	app:resize(1600, 900)
	app:frames(30)
	expect(app:has("#session-overview")).to_be(true)
	app:resize(1200, 900)
	app:frames(30)
	expect(app:has("#session-overview")).to_be(false)
end)
