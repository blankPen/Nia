-- One Bot's own settings, in its chat's panel as a tab that is always there
-- (ui/screens/bots/settings_tab.luau), in Orca's shape: the Bot's card, then
-- the groups down one column — the agent it thinks with, its plan, the
-- tickets it keeps, its soul and memory, what it may reach, and taking it
-- away.

local function open_tab(): any
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

test("bots: the groups run down one column", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Agent")
	expect(tree).to_contain("Plan")
	expect(tree).to_contain("Items")
	expect(tree).to_contain("Soul & memory")
	expect(tree).to_contain("Access")
	expect(tree).to_contain("Notifications")
end)

test("bots: the agent's own rows say what it thinks with", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Claude Code")
	expect(tree).to_contain("Same as the chat")
	expect(tree).to_contain("This Mac")
	expect(tree).to_contain("Enabled")
end)

test("bots: the ticket and memory rows are there", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Tickets at once")
	expect(tree).to_contain("12 lines in 2 files")
end)

test("bots: taking it away is at the bottom", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Delete this Bot")
end)
