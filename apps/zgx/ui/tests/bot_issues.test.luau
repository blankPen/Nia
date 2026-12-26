-- A Bot's main chat panel carries a fixed Issues tab (screens/bots/issues_tab):
-- its tickets grouped by state, searchable, filterable and archivable; a row
-- opens the worker chat as a panel tab beside the main chat, never by
-- switching the left page; worker chats never show in the left sidebar.

local SIDE = "#shell-sidebar"

local function ticket(n: number, title: string, status: string, extra: any?): any
	local out: any = {
		id = `tk-{n}`,
		botId = "bot-main",
		number = n,
		title = title,
		status = status,
		alias = "nia",
		updatedAt = `2026-12-21T12:{string.format("%02d", n)}:00Z`,
	}
	for k, v in extra or {} do
		out[k] = v
	end
	return out
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:set_state("bots", {
		state = "ready",
		bots = {
			{ id = "bot-main", name = "Keeper", folder = "keeper", harness = "claude-code", soulSummary = "", homeChatId = "a1", projectCount = 1, runningTickets = 1, todoTickets = 1, paused = false },
		},
	} :: any)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(1, "修复登录超时", "running", { workerChatId = "a2" }),
			ticket(2, "补 relay 单测", "waiting", { alias = "relay", needKind = "input", workerChatId = "b1" }),
			ticket(3, "整理发布说明", "todo", { workerChatId = "a3" }),
			ticket(4, "发布 3.2.0", "done", { workerChatId = "z1" }),
			ticket(5, "旧的归档工单", "done", { archived = true, workerChatId = "z1" }),
		},
	} :: any)
	app:frames(10)
	-- (Keeper's card opens its main chat; the panel opens beside it.)
	app:click('#shell-sidebar >> role:button "Keeper"')
	app:frames(30)
	app:command("shell.toggle_files")
	app:frames(30)
	return app
end

test("a Bot's main chat panel has a fixed Issues tab with its groups", function()
	local app = open()
	expect(app:has('#panel-strip >> role:tab "Issues"')).to_be(true)
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	expect(app:has("#bots-issues")).to_be(true)
	-- (Fixed: no close affordance, unlike the worker tabs opened below.)
	app:hover('#panel-strip >> role:tab "Issues"')
	app:hover('#panel-strip >> role:tab "Issues"')
	app:frames(5)
	expect(app:has('#panel-strip >> role:button "Close Tab"')).to_be(false)
	expect(app:has("#bots-issues-group-waiting")).to_be(true)
	expect(app:has("#bots-issues-group-running")).to_be(true)
	expect(app:has("#bots-issues-group-todo")).to_be(true)
	expect(app:has("#bots-issues-group-done")).to_be(true)
	expect(app:has("#bots-issues-group-archived")).to_be(true)
	expect(app:has("#bots-issue-tk-1")).to_be(true)
	expect(app:has("#bots-issue-tk-2")).to_be(true)
	-- (Both actions are there at rest, no hover needed.)
	expect(app:has('#bots-issue-tk-2 >> role:button "Archive issue"')).to_be(true)
	expect(app:has('#bots-issue-tk-1 >> role:button "Delete issue"')).to_be(true)
	-- (The archived group starts folded.)
	expect(app:has("#bots-issue-tk-5")).to_be(false)
	app:click("#bots-issues-group-archived")
	app:frames(10)
	expect(app:has("#bots-issue-tk-5")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("search and the status filter narrow the issue groups", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:type('#bots-issues >> role:textbox', "relay")
	app:frames(20)
	expect(app:has("#bots-issue-tk-2")).to_be(true)
	expect(app:has("#bots-issue-tk-1")).to_be(false)
	expect(app:has("#bots-issues-group-running")).to_be(false)
	app:key("Escape")
	app:frames(20)
	expect(app:has("#bots-issue-tk-1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("clicking an issue opens its worker chat as a panel tab, keeping the main page", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click("#bots-issue-tk-1")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/a1")
	expect(app:has('#panel-strip >> role:tab "Issues"')).to_be(true)
	expect(app:has('#panel-strip >> role:tab "tk-1 · 修复登录超时"')).to_be(true)
	local sessions = app:state("panel_sessions") :: any
	local tabs = sessions["chat:a1"].tabs or {}
	local worker = false
	for _, tab in tabs do
		if tab.kind == "worker" and tab.chat == "a2" then
			worker = true
		end
	end
	expect(worker).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("archiving moves an issue into the archived group and restoring brings it back", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click('#bots-issue-tk-2 >> role:button "Archive issue"')
	app:frames(30)
	expect(app:has("#bots-issue-tk-2")).to_be(false)
	app:click("#bots-issues-group-archived")
	app:frames(10)
	expect(app:has("#bots-issue-tk-2")).to_be(true)
	app:click('#bots-issue-tk-2 >> role:button "Restore issue"')
	app:frames(30)
	expect(app:has("#bots-issue-tk-2")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("worker chats stay out of the left sidebar", function()
	local app = open()
	local tree = app:tree(SIDE)
	expect(tree).never.to_contain("Write the docs")
	expect(tree).never.to_contain("Ship the release")
	expect(tree).never.to_contain("Tidy the tests")
	-- (The Bot home and the archived worker are not listed either; an
	-- ordinary chat stays.)
	expect(tree).to_contain("Keeper")
	expect(tree).to_contain("Answer the review")
	expect(app:has('#shell-sidebar >> "Fix the build"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("deleting an issue removes it, and a peer's issue stays read-only", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click('#bots-issue-tk-3 >> role:button "Delete issue"')
	app:frames(30)
	expect(app:has("#bots-issue-tk-3")).to_be(false)
	expect(app:has("#bots-issues-group-todo")).to_be(false)
	-- (A peer's ticket shows in the list but carries no local actions.)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(6, "别的设备的工单", "running", { deviceId = "dev-other" }),
		},
	} :: any)
	app:frames(20)
	expect(app:has("#bots-issue-tk-6")).to_be(true)
	expect(app:has('#bots-issue-tk-6 >> role:button "Delete issue"')).to_be(false)
	expect(app:has('#bots-issue-tk-6 >> role:button "Archive issue"')).to_be(false)
	expect(app:error()).to_be(nil)
end)


test("clicking a stuck issue with no worker says why it is stuck", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(7, "检视 nia 项目近期变动", "waiting", {
				needKind = "unblock",
				needNote = "It failed 3 times and needs a decision: 项目「nia」还没有设置基分支",
			}),
		},
	} :: any)
	app:frames(20)
	app:click("#bots-issue-tk-7")
	for _ = 1, 20 do
		app:frames(1)
		if app:has("role:alert") then
			break
		end
	end
	expect(app:has('role:alert >> ~"Issue tk-7 is stuck"')).to_be(true)
	expect(app:has('role:alert >> ~"还没有设置基分支"')).to_be(true)
	expect(app:has('role:alert >> ~"no worker chat"')).to_be(false)
	expect(app:error()).to_be(nil)
end)
