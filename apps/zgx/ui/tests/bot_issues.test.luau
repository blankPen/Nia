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
			ticket(2, "补 relay 单测", "waiting", {
				alias = "relay",
				needKind = "input",
				workerChatId = "b1",
				pullRequest = "https://github.com/blankPen/Nia/pull/186",
				pullRequestState = "open",
			}),
			ticket(7, "占位 PR 链接不该显示", "done", {
				workerChatId = "z1",
				pullRequest = "https://github.com/example/repo/pull/7",
			}),
			ticket(3, "整理发布说明", "todo", { workerChatId = "a3" }),
			ticket(4, "发布 3.2.0", "done", { workerChatId = "z1" }),
			ticket(5, "旧的归档 Issue", "done", { archived = true, workerChatId = "z1" }),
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

local function status_of(app: any, ticket_id: string): string?
	local now = app:state("bot_tickets") :: any
	for _, ticket in (now and now.tickets) or {} do
		if ticket.id == ticket_id then
			return ticket.status
		end
	end
	return nil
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
	-- (The group headers carry no "New issue" plus: an issue is opened by
	-- asking the Bot in its main chat.)
	expect(app:has('#bots-issues-group-running >> role:button "New issue"')).to_be(false)
	expect(app:has('#bots-issues-group-waiting >> role:button "New issue"')).to_be(false)
	expect(app:has('#bots-issue-tk-2 >> role:button "Archive issue"')).to_be(true)
	expect(app:has('#bots-issue-tk-1 >> role:button "Delete issue"')).to_be(false)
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
	expect(app:has('#panel-strip >> role:tab "NIA-1 · 修复登录超时"')).to_be(true)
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

test("archiving an issue keeps its record, and a peer archives on its own device", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click('#bots-issue-tk-3 >> role:button "Archive issue"')
	app:frames(30)
	expect(app:has("#bots-issue-tk-3")).to_be(false)
	expect(app:has("#bots-issues-group-todo")).to_be(false)
	expect((app:state("bots_account.last") :: any).params.targetDeviceId).to_be(nil)
	expect(status_of(app, "tk-3")).to_be("todo")
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(6, "别的设备的 Issue", "running", { deviceId = "dev-other" }),
		},
	} :: any)
	app:frames(20)
	expect(app:has("#bots-issue-tk-6")).to_be(true)
	expect(app:has('#bots-issue-tk-6 >> role:button "Delete issue"')).to_be(false)
	expect(app:has('#bots-issue-tk-6 >> role:button "Archive issue"')).to_be(true)
	app:click('#bots-issue-tk-6 >> role:button "Archive issue"')
	app:frames(30)
	local last = app:state("bots_account.last") :: any
	expect(last.method).to_be("ArchiveTicket")
	expect(last.params.ticketId).to_be("tk-6")
	expect(last.params.targetDeviceId).to_be("dev-other")
	expect(app:has("#bots-issue-tk-6")).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a remote Bot's tickets are edited here, naming its device even without a deviceId on each row", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	-- (The Bot row says it lives on another device; its tickets may arrive
	-- here without a deviceId of their own, and still take edits.)
	app:set_state("bots", {
		state = "ready",
		bots = {
			{ id = "bot-main", name = "Keeper", folder = "keeper", harness = "claude-code", soulSummary = "", homeChatId = "a1", projectCount = 1, runningTickets = 1, todoTickets = 1, paused = false, deviceId = "dev-other" },
		},
	} :: any)
	app:frames(20)
	for _, id in { "tk-1", "tk-2", "tk-3", "tk-4" } do
		expect(app:has(`#bots-issue-{id}`)).to_be(true)
		expect(app:has(`#bots-issue-{id} >> role:button "Delete issue"`)).to_be(false)
		expect(app:has(`#bots-issue-{id} >> role:button "Archive issue"`)).to_be(true)
		expect(app:has(`#bots-issue-{id} >> role:button "Change status"`)).to_be(true)
	end
	app:click("#bots-issue-status-tk-1")
	app:frames(20)
	expect(app:wait('role:option "Completed"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:option "Completed"')
	app:frames(30)
	local last = app:state("bots_account.last") :: any
	expect(last.method).to_be("SetTicketStatus")
	expect(last.params.ticketId).to_be("tk-1")
	expect(last.params.targetDeviceId).to_be("dev-other")
	expect(status_of(app, "tk-1")).to_be("done")
	expect(app:error()).to_be(nil)
end)

test("an issue row shows its pull request and clicking it opens the link without opening the worker", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	expect(app:has('#bots-issue-tk-2 >> role:button "Pull request 186, open"')).to_be(true)
	expect(app:has('#bots-issue-tk-1 >> role:button "Pull request 186, open"')).to_be(false)
	app:click('#bots-issue-pr-tk-2')
	app:frames(20)
	expect(app:state("links_last")).to_be("app:https://github.com/blankPen/Nia/pull/186")
	-- (The row underneath didn't open its worker tab.)
	local panel = ((app:state("panel_sessions") :: any)["chat:a1"] or {}).tabs or {}
	for _, tab in panel do
		expect(tab.kind).never.to_be("worker")
	end
	expect(app:state("shell_route_path")).to_be("/session/a1")
	expect(app:error()).to_be(nil)
end)

test("a pull request chip names its open, merged, closed or draft state", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	expect(app:has('#bots-issue-tk-2 >> role:button "Pull request 186, open"')).to_be(true)
	for _, state in ipairs({ "merged", "closed", "draft" }) do
		app:set_state("bot_tickets", {
			state = "ready",
			tickets = {
				ticket(2, "补 relay 单测", "waiting", {
					alias = "relay",
					needKind = "input",
					workerChatId = "b1",
					pullRequest = "https://github.com/blankPen/Nia/pull/186",
					pullRequestState = state,
				}),
			},
		} :: any)
		app:frames(10)
		expect(app:has(`#bots-issue-tk-2 >> role:button "Pull request 186, {state}"`)).to_be(true)
		expect(app:has(`#bots-issue-pr-tk-2`)).to_be(true)
	end
	expect(app:error()).to_be(nil)
end)

test("a placeholder pull request link is never shown on an issue row", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	expect(app:has("#bots-issue-tk-7")).to_be(true)
	expect(app:has("#bots-issue-pr-tk-7")).to_be(false)
	expect(app:has('#bots-issue-tk-7 >> "PR #7"')).to_be(false)
	expect(app:has('#bots-issue-tk-7 >> "PR"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("a ticket's status mark opens a menu that moves it by hand", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click("#bots-issue-status-tk-2")
	app:frames(20)
	expect(app:wait('role:option "Completed"', { timeout_ms = 3000 })).to_be(true)
	expect(app:has('role:option "Todo"')).to_be(true)
	expect(app:has('role:option "Cancelled"')).to_be(true)
	-- (Its own status, and the worker's states, are not offered.)
	expect(app:has('role:option "Awaiting decision"')).to_be(false)
	expect(app:has('role:option "In progress"')).to_be(false)
	app:click('role:option "Completed"')
	app:frames(30)
	expect(status_of(app, "tk-2")).to_be("done")
	-- (The emptied waiting group folds away; the row is still listed.)
	expect(app:has("#bots-issues-group-waiting")).to_be(false)
	expect(app:has("#bots-issue-tk-2")).to_be(true)
	-- (The main page stays the Bot's chat: the mark is not the row's click.)
	expect(app:state("shell_route_path")).to_be("/session/a1")
	expect(app:error()).to_be(nil)
end)

test("dragging a ticket onto another status group changes its status", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:drag("#bots-issue-tk-2", "#bots-issues-group-done")
	app:frames(40)
	expect(status_of(app, "tk-2")).to_be("done")
	expect(app:has("#bots-issues-group-waiting")).to_be(false)
	expect(app:has("#bots-issue-tk-2")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("marking a verified issue done opens manual confirmation without changing status", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = { ticket(6, "Legacy delivery", "waiting", { completionPolicy = "verified-pull-request" }) },
	} :: any)
	app:frames(20)
	app:click("#bots-issue-status-tk-6")
	app:frames(15)
	app:click('role:option "Completed"')
	app:frames(20)
	expect(app:tree()).to_contain("Confirm delivery by hand")
	expect(app:tree()).to_contain("Pull request URL")
	expect(status_of(app, "tk-6")).to_be("waiting")
	expect(app:error()).to_be(nil)
end)

test("a peer ticket's mark opens the status menu too, naming its device", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	expect(app:has('#bots-issue-tk-2 >> role:button "Change status"')).to_be(true)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(6, "别的设备的 Issue", "waiting", { deviceId = "dev-other" }),
		},
	} :: any)
	app:frames(20)
	expect(app:has("#bots-issue-tk-6")).to_be(true)
	expect(app:has('#bots-issue-tk-6 >> role:button "Change status"')).to_be(true)
	app:click("#bots-issue-status-tk-6")
	app:frames(20)
	expect(app:wait('role:option "Cancelled"', { timeout_ms = 3000 })).to_be(true)
	app:click('role:option "Cancelled"')
	app:frames(30)
	local last = app:state("bots_account.last") :: any
	expect(last.method).to_be("SetTicketStatus")
	expect(last.params.ticketId).to_be("tk-6")
	expect(last.params.targetDeviceId).to_be("dev-other")
	expect(status_of(app, "tk-6")).to_be("cancelled")
	expect(app:error()).to_be(nil)
end)

test("dragging a peer's ticket onto another status group changes its status there", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(6, "别的设备的 Issue", "waiting", { deviceId = "dev-other" }),
			ticket(3, "整理发布说明", "todo", { workerChatId = "a3" }),
			ticket(4, "发布 3.2.0", "done", { workerChatId = "z1" }),
		},
	} :: any)
	app:frames(20)
	app:drag("#bots-issue-tk-6", "#bots-issues-group-done")
	app:frames(40)
	local last = app:state("bots_account.last") :: any
	expect(last.method).to_be("SetTicketStatus")
	expect(last.params.ticketId).to_be("tk-6")
	expect(last.params.status).to_be("done")
	expect(last.params.targetDeviceId).to_be("dev-other")
	expect(status_of(app, "tk-6")).to_be("done")
	expect(app:has("#bots-issue-tk-6")).to_be(true)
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
	expect(app:has('role:alert >> ~"Issue NIA-7 is stuck"')).to_be(true)
	expect(app:has('role:alert >> ~"还没有设置基分支"')).to_be(true)
	expect(app:has('role:alert >> ~"no worker chat"')).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("waiting on external checks is its own read-only group and opens outcome details", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:set_state("bot_tickets", {
		state = "ready",
		tickets = {
			ticket(8, "等 CI 跑完", "waiting", {
				needKind = "external",
				displayState = "waiting-external",
				needNote = "等待外部证据；无需你操作。",
			}),
		},
	} :: any)
	app:frames(20)
	expect(app:has("#bots-issues-group-waiting-external")).to_be(true)
	expect(app:has("#bots-issue-tk-8")).to_be(true)
	expect(app:has('#bots-issue-tk-8 >> role:button "Change status"')).to_be(false)
	expect(app:has('#bots-issue-tk-8 >> role:button "Outcome details"')).to_be(true)
	app:click('#bots-issue-tk-8 >> role:button "Outcome details"')
	app:frames(20)
	expect(app:tree()).to_contain("Outcome details")
	expect(app:tree()).to_contain("Waiting on external checks")
	expect(app:error()).to_be(nil)
end)

test("a Bot's main chat keeps one Tasks tab, migrated and deduplicated across opens", function()
	local app = open()
	local function tabs(): { any }
		return ((app:state("panel_sessions") :: any)["chat:a1"] or {}).tabs or {}
	end
	local function tasks_tabs(): { any }
		local out = {}
		for _, tab in tabs() do
			if tab.kind == "tasks" then
				table.insert(out, tab)
			end
		end
		return out
	end
	local function rebuild_panel()
		local n = ((app:state("shell_boundary_generations") :: any) or {})["@app/screens/panel"] or 0
		app:set_state("shell_boundary_generations", { ["@app/screens/panel"] = n + 1 })
		app:frames(30)
	end
	local found = tasks_tabs()
	expect(#found).to_be(1)
	expect(found[1].bot).to_be("bot-main")
	-- Reopening the panel finds the same tabs, never another Tasks.
	rebuild_panel()
	found = tasks_tabs()
	expect(#found).to_be(1)
	expect(found[1].bot).to_be("bot-main")

	-- A panel saved by an older build: its Tasks tabs carry no Bot (and a
	-- second copy had already been added). Opening it collapses them to one,
	-- claiming it for the Bot.
	local sessions = table.clone(app:state("panel_sessions") :: any)
	local old = sessions["chat:a1"]
	local old_tabs = {}
	for _, tab in old.tabs do
		if tab.kind ~= "tasks" then
			table.insert(old_tabs, tab)
		end
	end
	table.insert(old_tabs, { id = "tab900", kind = "tasks" })
	table.insert(old_tabs, { id = "tab901", kind = "tasks" })
	sessions["chat:a1"] = {
		tabs = old_tabs,
		active = "tab901",
		visited = { "tab901", "tab900", old.active or old_tabs[1].id },
	}
	app:set_state("panel_sessions", sessions)
	rebuild_panel()
	found = tasks_tabs()
	expect(#found).to_be(1)
	expect(found[1].id).to_be("tab900")
	expect(found[1].bot).to_be("bot-main")
	expect((app:state("panel_sessions") :: any)["chat:a1"].active).to_be("tab900")
	expect(#tabs()).to_be(#old_tabs - 1)
	expect(app:error()).to_be(nil)
end)

test("a worker opens on the left as a temporary session with its workspace and terminal", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click("#bots-issue-tk-1")
	app:frames(30)
	local sessions = app:state("panel_sessions") :: any
	local worker = nil
	for _, tab in sessions["chat:a1"].tabs or {} do
		if tab.kind == "worker" and tab.chat == "a2" then
			worker = tab.id
		end
	end
	expect(worker ~= nil).to_be(true)
	expect(app:has(`#panel-tab-{worker}-open-left`)).to_be(true)
	app:click(`#panel-tab-{worker}-open-left`)
	app:frames(30)
	-- (The worker chat is now the page's session, its own panel open.)
	expect(app:state("shell_route_path")).to_be("/session/a2")
	local left = app:state("panel_sessions") :: any
	local files, terminal = nil, nil
	for _, tab in (left["chat:a2"] or {}).tabs or {} do
		if tab.kind == "files" then
			files = tab.id
		elseif tab.kind == "terminal" then
			terminal = tab.id
		end
	end
	expect(files ~= nil).to_be(true)
	expect(terminal ~= nil).to_be(true)
	expect(left["chat:a2"].active).to_be(files)
	local panels = app:state("shell_panel_open") :: any
	expect(panels["a2"]).to_be(true)
	-- (One temporary row says whose worker it is; the session list itself
	-- hasn't added any worker chat.)
	expect(app:has("#sidebar-worker")).to_be(true)
	expect(app:tree("#sidebar-worker")).to_contain("tk-1 · 修复登录超时")
	local tree = app:tree(SIDE)
	expect(tree).never.to_contain("Write the docs")
	expect(tree).never.to_contain("Ship the release")
	expect(tree).never.to_contain("Tidy the tests")
	expect(tree).to_contain("Answer the review")
	-- (Where the window would come back to is still the Bot's main chat.)
	app:frames(10)
	expect(app:state("shell_last_route")).to_be("/session/a1")
	-- (Exiting returns to the Bot's main chat, the worker's tab in front in
	-- its panel, and the temporary row gone.)
	app:click("#sidebar-worker-close")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/a1")
	expect(app:has("#sidebar-worker")).to_be(false)
	local back = app:state("panel_sessions") :: any
	expect(back["chat:a1"].active).to_be(worker)
	expect(app:has('#panel-strip >> role:tab "tk-1 · 修复登录超时"')).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("a worker on the left leaves with the page and never piles up in the sidebar", function()
	local app = open()
	app:click('#panel-strip >> role:tab "Issues"')
	app:frames(20)
	app:click("#bots-issue-tk-1")
	app:frames(30)
	local function quick_action(): string
		local sessions = app:state("panel_sessions") :: any
		for _, tab in sessions["chat:a1"].tabs or {} do
			if tab.kind == "worker" and tab.chat == "a2" then
				return `#panel-tab-{tab.id}-open-left`
			end
		end
		return ""
	end
	local button = quick_action()
	expect(button ~= "").to_be(true)
	-- (Opened, closed, opened again: still one temporary row, no session added.)
	app:click(button)
	app:frames(30)
	expect(app:has("#sidebar-worker")).to_be(true)
	app:click("#sidebar-worker-close")
	app:frames(30)
	expect(app:has("#sidebar-worker")).to_be(false)
	app:click(button)
	app:frames(30)
	expect(app:has("#sidebar-worker")).to_be(true)
	-- (Going to another session leaves the worker's page; the row goes with it.)
	app:click('#shell-sidebar >> role:button "Answer the review"')
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/session/b2")
	expect(app:has("#sidebar-worker")).to_be(false)
	app:click('#shell-sidebar >> role:button "Keeper"')
	app:frames(30)
	expect(app:has("#sidebar-worker")).to_be(false)
	local tree = app:tree(SIDE)
	expect(tree).never.to_contain("Write the docs")
	expect(tree).never.to_contain("Ship the release")
	expect(tree).never.to_contain("Tidy the tests")
	-- (The worker's tab is still in the Bot's home panel, now the page's
	-- worker tab just as before.)
	expect(app:has('#panel-strip >> role:tab "tk-1 · 修复登录超时"')).to_be(true)
	expect(app:error()).to_be(nil)
end)
