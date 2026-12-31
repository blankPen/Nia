-- A session's lanes (screens/chat/lanes, ds/session_lanes) and their panel
-- tabs (screens/chat/lane_tab): the side chats newest first, the subagents
-- from the transcript's spawn chips (running first, the finished folded),
-- each opening a tab of its own (a side chat with a composer, a subagent to
-- read), and the shipping app's New side chat and Fork chat. On the page in
-- ui/lanes_fixture.luau. (Its panel's home lists the same lanes under the
-- same names, tests/panel_home.test.luau: the card's are named by
-- `#session-lanes`.)

local function open(): any
	local app = mount("lanes_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function calls(app: any): string
	return tostring(app:state("calls") or "")
end

-- A node's top in the window, by its kind and label.
local function top(app: any, what: string): number?
	for line in app:tree("#session-lanes"):gmatch("[^\n]+") do
		if line:find(what, 1, true) then
			return tonumber(line:match(" %-?%d+,(%-?%d+) "))
		end
	end
	return nil
end

test("side chats list newest first, subagents running first with the finished folded", function()
	local app = open()
	expect(app:has('#session-lanes >> "Side chats"')).to_be(true)
	local newer, older = top(app, 'button "Open side chat Looking at the tests"'), top(app, 'button "Open side chat New side chat"')
	expect(newer ~= nil and older ~= nil and newer < older).to_be(true)
	-- With side chats, New and Fork are the heading's buttons.
	expect(app:has('#session-lanes >> role:button "Fork chat"')).to_be(true)
	expect(app:has('#session-lanes >> "Subagents"')).to_be(true)
	expect(app:has('#session-lanes >> role:button \"Open subagent scan the repo"')).to_be(true)
	-- The finished one, folded.
	expect(app:has('#session-lanes >> role:button \"Open subagent read the docs"')).to_be(false)
	expect(app:has('role:button "Expand 1 finished subagents"')).to_be(true)
	app:click('role:button "Expand 1 finished subagents"')
	app:frames(20)
	expect(app:has('#session-lanes >> role:button \"Open subagent read the docs"')).to_be(true)
	expect(app:text("#subagent-count")).to_be("2")
end)

test("a subagent finishing folds into the finished, its row kept until then", function()
	local app = open()
	app:command("finish")
	app:frames(20)
	expect(app:has('#session-lanes >> role:button \"Open subagent scan the repo"')).to_be(false)
	expect(app:has('role:button "Expand 2 finished subagents"')).to_be(true)
end)

test("a side chat opens as a tab with its transcript and a composer of its own", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:side-a")
	expect(app:tree()).to_contain("This is side-a")
	expect(app:has(".side-chat-tab")).to_be(true)
	app:type('.side-chat-tab >> role:textbox', "hello there")
	app:key("Enter")
	app:frames(10)
	expect(calls(app)).to_contain("send:side-a:hello there")
	-- Opened again: the same tab.
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(20)
	local n = 0
	for _ in calls(app):gmatch("watch:side%-a") do
		n += 1
	end
	expect(n).to_be(1)
end)

test("a subagent opens as a tab to read, with no composer", function()
	local app = open()
	app:click('#session-lanes >> role:button \"Open subagent scan the repo"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--1")
	expect(app:tree()).to_contain("This is chat-1--sub--1")
	expect(app:has(".subagent-tab")).to_be(true)
	expect(app:has(".subagent-tab >> role:textbox")).to_be(false)
end)

test("New side chat opens at once and is made by its first message, not before", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	expect(app:has(".side-chat-tab")).to_be(true)
	-- Nothing written, nothing watched yet.
	expect(calls(app)).never.to_contain("create:")
	expect(calls(app)).never.to_contain("watch:")
	app:type('.side-chat-tab >> role:textbox', "first words")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)")
	expect(made).never.to_be_nil()
	expect(calls(app)).to_contain(`send:{made}:first words:fresh`)
	expect(calls(app)).to_contain(`watch:{made}`)
end)

test("Fork chat opens a Forking… tab at once, then its chat", function()
	local app = open()
	app:command("fork_hold")
	app:click('#session-lanes >> role:button "Fork chat"')
	app:frames(30)
	expect(app:tree()).to_contain("Forking…")
	local id = calls(app):match("fork:chat%-1:([%w%-]+)")
	expect(id).never.to_be_nil()
	expect(calls(app)).never.to_contain("watch:")
	app:command("fork_settle")
	app:frames(30)
	expect(app:tree()).never.to_contain("Forking…")
	expect(calls(app)).to_contain(`watch:{id}`)
end)

test("a fork that fails says why in its tab, and Retry is the same fork again", function()
	local app = open()
	app:command("fork_fails")
	app:click('#session-lanes >> role:button "Fork chat"')
	app:frames(30)
	expect(app:tree()).to_contain("Couldn't fork this chat")
	expect(app:tree()).to_contain("Wait for a completed response before starting a side chat")
	local id = calls(app):match("fork:chat%-1:([%w%-]+)")
	app:command("fork_ok")
	app:click('role:button "Retry"')
	app:frames(30)
	local n = 0
	for _ in calls(app):gmatch(`fork:chat%-1:{id:gsub("%-", "%%-")}`) do
		n += 1
	end
	expect(n).to_be(2)
	expect(calls(app)).to_contain(`watch:{id}`)
end)

test("a finished subagent is read from its upload; a running one watched live", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open subagent scan the repo"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--1")
	expect(calls(app)).never.to_contain("watch:chat-1--sub--1:frozen")
	app:click('role:button "Expand 1 finished subagents"')
	app:frames(20)
	app:click('#session-lanes >> role:button "Open subagent read the docs"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--2:frozen")
end)

test("a spawn chip in the transcript opens its subagent's tab", function()
	local app = open()
	expect(app:has('#fixture-chips >> role:button "Open subagent scan the repo"')).to_be(true)
	app:click('#fixture-chips >> role:button "Open subagent scan the repo"')
	app:frames(30)
	expect(calls(app)).to_contain("watch:chat-1--sub--1")
	expect(app:has(".subagent-tab")).to_be(true)
	-- Any other tool row opens as before (no lane).
	expect(app:has('#fixture-chips >> role:button "Open subagent a.rs"')).to_be(false)
end)

test("a long list shows 8, then the rest a page at a time", function()
	local app = open()
	app:command("many")
	app:frames(20)
	-- 12 side chats: 8 shown.
	expect(app:has('#session-lanes >> role:button "Open side chat Side 7"')).to_be(false)
	expect(app:has('#session-lanes >> role:button "Show 4 more"')).to_be(true)
	app:click('#session-lanes >> role:button "Show 4 more"')
	app:frames(20)
	expect(app:has('#session-lanes >> role:button "Open side chat Side 10"')).to_be(true)
	expect(app:has('#session-lanes >> role:button "Show 4 more"')).to_be(false)
end)

-- Where a node's top is in the window.
local function y_of(app: any, target: string): number?
	for line in app:tree(target):gmatch("[^\n]+") do
		local y = line:match(" %-?%d+,(%-?%d+) %d+x%d+")
		if y then
			return tonumber(y)
		end
	end
	return nil
end

test("a new side chat starts on its parent's agent and model, and its first message goes with them", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> role:button "Model" >> "Opus 5.5"')).to_be(true)
	app:type('.side-chat-tab >> role:textbox', "first words")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)")
	expect(made).never.to_be_nil()
	expect(calls(app)).to_contain(`send:{made}:first words:fresh`)
	expect(calls(app)).to_contain(`pick:{made}:claude-code/opus-5.5:claude-code:high`)
	expect(app:has('.side-chat-tab >> "Your message didn\'t send"')).to_be(false)
end)

test("a side chat's own model shows in its picker; a changed pick goes with its next message", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	-- (Its own: Codex's GPT-6.1, never its parent's.)
	expect(app:has('.side-chat-tab >> role:button "Model" >> "GPT-6.1"')).to_be(true)
	app:click('.side-chat-tab >> role:button "Model"')
	app:frames(30)
	-- (It lists the side chat's agent's models.)
	expect(app:has('role:option "GPT-6.1 mini"')).to_be(true)
	app:key("Escape")
	app:frames(10)
	-- Another picked (the picker's pick, kept by the chat).
	app:set_state("chat_lane_model_side-a", "codex/gpt-6.1-mini")
	app:frames(20)
	-- (Its label rolls in a letter at a time: read whole.)
	local label = {}
	for t in app:tree('.side-chat-tab >> role:button "Model"'):gmatch('text "([^"]*)"') do
		table.insert(label, t)
	end
	expect(table.concat(label)).to_be("GPT-6.1 mini")
	app:type('.side-chat-tab >> role:textbox', "again")
	app:key("Enter")
	app:frames(20)
	expect(calls(app)).to_contain("pick:side-a:codex/gpt-6.1-mini:codex:medium")
end)

test("a message that didn't go says so above the side chat's composer, never over it, and keeps its words", function()
	local app = open()
	app:command("send_fails")
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	app:type('.side-chat-tab >> role:textbox', "lost words")
	app:key("Enter")
	-- An alert of the composer's deck: in its pill, opened to read.
	local alerts = '.side-chat-tab >> role:button "Open Alerts"'
	-- The presence node exists on its first, transparent enter frame.
	-- Advance the test clock until it shows before trying to press it.
	local shown = false
	for _ = 1, 180 do -- At most the same three seconds, at 60 Hz.
		app:frames(1)
		if app:has(alerts) then
			local first = app:tree(alerts):match("[^\n]+") or ""
			if not first:find(" hidden", 1, true) then
				shown = true
				break
			end
		end
	end
	expect(shown).to_be(true)
	app:click(alerts)
	app:frames(30)
	expect(app:has('.side-chat-tab >> "Your message didn\'t send"')).to_be(true)
	-- Above the composer's box, not a toast over it.
	expect(calls(app)).never.to_contain("toast:")
	local said = y_of(app, '.side-chat-tab >> "Your message didn\'t send"') :: number
	local box = y_of(app, '.side-chat-tab >> role:textbox') :: number
	expect(said < box - 20).to_be(true)
	expect(app:text('.side-chat-tab >> role:textbox')).to_contain("lost words")
end)

-- The side chat composer's footer, read whole (labels roll in a letter at
-- a time).
local function footer_words(app: any): string
	local out = {}
	for t in app:tree(".side-chat-tab"):gmatch('text "([^"]*)"') do
		table.insert(out, t)
	end
	return table.concat(out)
end

test("a new side chat's composer is the chat page's: where it works on the footer, the branch at its other end, the model on the pill, all as its parent", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	-- The parent's access, where it works as a picker (it isn't made yet),
	-- and the branch it runs on.
	expect(app:has('.side-chat-tab >> role:button "Access"')).to_be(true)
	expect(footer_words(app)).to_contain("Supervised")
	expect(app:has('.side-chat-tab >> role:button "Work in"')).to_be(true)
	expect(app:has('.side-chat-tab >> role:button "Branch"')).to_be(true)
	expect(footer_words(app)).to_contain("atlas")
	expect(footer_words(app)).to_contain("main")
	-- In the chat page's order: where it works leads the footer, the access
	-- mode follows it, the branch closes the other end, and the model is on
	-- the pill's foot, above the footer and before Send.
	local function x(target: string): number
		return tonumber((app:tree(target):match(" (%-?%d+),%-?%d+ %d+x%d+"))) or -1
	end
	local function y(target: string): number
		return tonumber((app:tree(target):match(" %-?%d+,(%-?%d+) %d+x%d+"))) or -1
	end
	local tab = ".side-chat-tab >> "
	expect(x(tab .. 'role:button "Work in"') < x(tab .. 'role:button "Access"')).to_be(true)
	expect(x(tab .. 'role:button "Access"') < x(tab .. 'role:button "Branch"')).to_be(true)
	expect(y(tab .. 'role:button "Model"') < y(tab .. 'role:button "Branch"')).to_be(true)
	expect(x(tab .. 'role:button "Model"') < x(tab .. 'role:button "Send message"')).to_be(true)
	-- Sent as it stands: made where its parent is (no place of its own), with
	-- the parent's access.
	app:type('.side-chat-tab >> role:textbox', "hi")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)") :: string
	expect(calls(app)).never.to_contain(`place:{made}`)
	expect(calls(app)).to_contain(`pick:{made}:claude-code/opus-5.5:claude-code:high:supervised`)
end)

test("a new side chat keeps its parent's existing worktree without a place override", function()
	local app = open()
	app:command("parent_in_worktree")
	app:frames(20)
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	expect(footer_words(app)).to_contain("feature")
	-- Rebuilding the tab must keep the inherited branch too.
	app:command("panel_home")
	app:frames(10)
	app:command("panel_back")
	app:frames(30)
	expect(footer_words(app)).to_contain("feature")
	app:type('.side-chat-tab >> role:textbox', "stay in this worktree")
	app:key("Enter")
	app:frames(30)
	local made = calls(app):match("create:chat%-1:([%w%-]+)") :: string
	expect(made).never.to_be_nil()
	-- No explicit place: sessions.create inherits the parent's exact cwd.
	expect(calls(app)).never.to_contain(`place:{made}`)
	expect(calls(app)).to_contain(`send:{made}:stay in this worktree:fresh`)
	expect(calls(app)).never.to_contain(`pick:{made}:claude-code/opus-5.5:claude-code:high:supervised:worktree`)
end)

test("a side chat can explicitly leave its parent's worktree for the main checkout", function()
	local app = open()
	app:command("parent_in_worktree")
	app:frames(20)
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	local chat = ""
	for id, parent in ((app:state("chat_lanes_unsent") :: any) or {}) do
		if parent == "chat-1" then
			chat = id
		end
	end
	expect(chat).never.to_be("")
	app:set_state(`chat_lane_branch_{chat}`, "main")
	app:frames(20)
	app:type('.side-chat-tab >> role:textbox', "use main instead")
	app:key("Enter")
	app:frames(30)
	expect(calls(app)).to_contain(`place:{chat}:p1:d:main:/proj:`)
end)

test("a side chat's access and place picks stick per chat and go with its first message; then it's fixed", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(40)
	local chat = ""
	for key, v in ((app:state("chat_lanes_unsent") :: any) or {}) do
		if v == "chat-1" then
			chat = key
		end
	end
	expect(chat).never.to_be("")
	-- Picked: auto-accept edits, the other project, a new worktree off feature.
	app:set_state(`chat_lane_access_{chat}`, "edits")
	app:set_state(`chat_lane_project_{chat}`, "p2")
	app:frames(20)
	app:set_state(`chat_lane_checkout_{chat}`, "worktree")
	app:set_state(`chat_lane_branch_{chat}`, "feature")
	app:frames(20)
	expect(footer_words(app)).to_contain("Auto-accept edits")
	expect(footer_words(app)).to_contain("zephyr")
	-- Kept by the chat: its tab closed to the panel's home and back, the same.
	app:command("panel_home")
	app:frames(10)
	app:command("panel_back")
	app:frames(30)
	expect(footer_words(app)).to_contain("Auto-accept edits")
	expect(footer_words(app)).to_contain("zephyr")
	app:type('.side-chat-tab >> role:textbox', "over there")
	app:key("Enter")
	app:frames(30)
	expect(calls(app)).to_contain(`place:{chat}:p2:d:feature:/zephyr:`)
	expect(calls(app)).to_contain(`pick:{chat}:claude-code/opus-5.5:claude-code:high:edits:worktree`)
	-- Made: where it works is said, no longer picked.
	expect(app:has('.side-chat-tab >> role:button "Work in"')).to_be(false)
	expect(app:has('.side-chat-tab >> "Branch feature"')).to_be(true)
end)

test("a side chat that's made shows where it works, fixed, and its own access", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> role:button "Work in"')).to_be(false)
	expect(app:has('.side-chat-tab >> "Branch feature"')).to_be(true)
	expect(footer_words(app)).to_contain("Auto-accept edits")
	app:type('.side-chat-tab >> role:textbox', "next")
	app:key("Enter")
	app:frames(20)
	expect(calls(app)).to_contain("pick:side-a:codex/gpt-6.1:codex:medium:edits")
end)

test("a side chat's composer has the chat page's context ring, from its own numbers", function()
	local app = open()
	-- New, it has run nothing: no ring.
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> #composer-context')).to_be(false)
	-- One that has run: its ring ("Context used"), at the footer's end
	-- after the model, as the chat page's.
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(app:has('.side-chat-tab >> #composer-context')).to_be(true)
	expect(app:has('.side-chat-tab >> "Context used"')).to_be(true)
	local function x(target: string): number
		return tonumber((app:tree(target):match(" (%-?%d+),%-?%d+ %d+x%d+"))) or -1
	end
	expect(x('.side-chat-tab >> #composer-context') > x('.side-chat-tab >> role:button "Model"')).to_be(true)
end)

test("a side chat's tab has the sidebar's menu for its chat: rename, copy, archive, delete; no pin or move", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	app:set_state("test_menu_of", "side-a")
	app:command("tab_menu")
	local labels = tostring(app:state("test_menu_labels"))
	for _, item in { "Rename", "Copy", "Archive", "Delete…" } do
		expect(labels).to_contain(item)
	end
	expect(labels).never.to_contain("Pin")
	expect(labels).never.to_contain("Move to")
	app:set_state("test_menu_pick", "Archive")
	app:command("tab_menu_pick")
	app:frames(20)
	expect(calls(app)).to_contain("archive:side-a")
end)

test("a new side chat's tab, not made yet, has only the tab's own menu", function()
	local app = open()
	app:click('#session-lanes >> role:button "New side chat"')
	app:frames(30)
	local made = ""
	for key in ((app:state("chat_lanes_unsent") :: any) or {}) do
		made = key
	end
	app:set_state("test_menu_of", made)
	app:command("tab_menu")
	expect(tostring(app:state("test_menu_labels"))).to_be("")
end)

-- A lane's selection (NIA-98): as on the chat page, the bar offers Quote and
-- Mark; Mark opens the comment bubble, and Send puts a mark chip on the
-- draft that goes with its chat's next message (a subagent, read only, has
-- none of its own: it goes on its parent's, where it was spawned).

-- The chips on chat `key`'s draft, wherever the draft is kept (the window
-- composer's, or kept for the chat while another is shown).
local function cargo_of(app: any, key: string): { any }
	if (app:state("chat.composer.here") or "") == key then
		return app:state("chat.composer.cargo") or {}
	end
	local drafts = app:state("chat.composer.drafts") or {}
	local d = drafts[key]
	return if type(d) == "table" and type(d.cargo) == "table" then d.cargo else {}
end

local function select_lane(app: any, row: string, text: string)
	app:set_state("test_lane_row", row)
	app:set_state("test_lane_text", text)
	app:set_state("test_lane_mode", "bar")
	app:command("lane_select")
	app:frames(30)
end

local function mark_in_lane(app: any, comment: string)
	app:click("#transcript-mark")
	app:frames(30)
	expect(app:has("#mark-bubble")).to_be(true)
	app:set_state("ds.mark.draft", comment)
	app:frames(20)
	app:click("#mark-send")
	app:frames(40)
	expect(app:has("#mark-bubble")).to_be(false)
end

test("lane mark: a side chat's selection offers Quote and Mark; its mark goes on its composer and with its message", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	expect(app:tree()).to_contain("This is side-a")
	select_lane(app, "side-a-m", "This is side-a")
	expect(app:has("#transcript-quote")).to_be(true)
	expect(app:has("#transcript-mark")).to_be(true)
	expect(app:tree("#transcript-quote")).to_contain("Quote")
	expect(app:tree("#transcript-mark")).to_contain("Mark")
	mark_in_lane(app, "Where is the test for this?")
	local cargo = cargo_of(app, "side-a")
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.text).to_be("This is side-a")
	expect(cargo[1].mark.comment).to_be("Where is the test for this?")
	-- Sent with its next message: the mark's block after the words.
	app:type('.side-chat-tab >> role:textbox', "please check")
	app:key("Enter")
	app:frames(40)
	local said = calls(app)
	expect(said).to_contain("send:side-a:please check")
	expect(said).to_contain("Where is the test for this?")
	expect(said).to_contain("This is side-a")
	expect(#cargo_of(app, "side-a")).to_be(0)
end)

test("lane mark: a side chat's selection Quote puts the passage on its composer", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open side chat Looking at the tests"')
	app:frames(30)
	select_lane(app, "side-a-m", "This is side-a")
	app:click("#transcript-quote")
	app:frames(30)
	local cargo = cargo_of(app, "side-a")
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("annotation")
	expect(cargo[1].quote).to_be("This is side-a")
end)

test("lane mark: a worker tab's selection offers Quote and Mark; its mark goes on its composer", function()
	local app = open()
	app:command("open_worker")
	app:frames(40)
	expect(calls(app)).to_contain("watch:side-a")
	expect(app:tree()).to_contain("This is side-a")
	expect(app:has(".side-chat-tab")).to_be(true)
	select_lane(app, "side-a-m", "This is side-a")
	expect(app:has("#transcript-quote")).to_be(true)
	expect(app:has("#transcript-mark")).to_be(true)
	mark_in_lane(app, "Does this cover the worker?")
	local cargo = cargo_of(app, "side-a")
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.comment).to_be("Does this cover the worker?")
	app:type('.side-chat-tab >> role:textbox', "worker follow-up")
	app:key("Enter")
	app:frames(40)
	expect(calls(app)).to_contain("send:side-a:worker follow-up")
	expect(calls(app)).to_contain("Does this cover the worker?")
	expect(#cargo_of(app, "side-a")).to_be(0)
end)

test("lane mark: a subagent's selection offers Quote and Mark; its mark goes on its parent's composer", function()
	local app = open()
	app:click('#session-lanes >> role:button "Open subagent scan the repo"')
	app:frames(30)
	expect(app:has(".subagent-tab")).to_be(true)
	expect(app:tree()).to_contain("This is chat-1--sub--1")
	select_lane(app, "chat-1--sub--1-m", "This is chat-1--sub--1")
	expect(app:has("#transcript-quote")).to_be(true)
	expect(app:has("#transcript-mark")).to_be(true)
	mark_in_lane(app, "Is this still running?")
	local cargo = cargo_of(app, "chat-1")
	expect(#cargo).to_be(1)
	expect(cargo[1].kind).to_be("mark")
	expect(cargo[1].mark.text).to_be("This is chat-1--sub--1")
	expect(cargo[1].mark.comment).to_be("Is this still running?")
	-- Nothing lands on the subagent's own id (it has no draft).
	expect(#cargo_of(app, "chat-1--sub--1")).to_be(0)
end)
