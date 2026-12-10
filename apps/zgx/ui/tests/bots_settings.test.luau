-- One Bot's own settings (ui/screens/bots/panel.luau): a page of its own,
-- with the groups down the side and the group's rows beside them — the
-- agent it thinks with, its limits, its persona and memory, and what it may
-- reach. The settings button on a Bot's row opens it.

local function open_settings(): any
	local app = mount("bots_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:click('role:button "Settings"')
	app:frames(20)
	return app
end

test("bots: the groups are down the side", function()
	local app = open_settings()
	local tree = app:tree()
	expect(tree).to_contain("Agent")
	expect(tree).to_contain("Items")
	expect(tree).to_contain("Soul & memory")
	expect(tree).to_contain("Access")
end)

test("bots: the agent's own rows are beside them", function()
	local app = open_settings()
	local tree = app:tree()
	expect(tree).to_contain("Which agent it thinks with.")
	expect(tree).to_contain("Same as the chat")
	expect(tree).to_contain("This Mac")
	expect(tree).to_contain("Enabled")
end)

test("bots: another group shows its own rows", function()
	local app = open_settings()
	app:click('role:tab "Items"')
	app:frames(20)
	local tree = app:tree()
	expect(tree).to_contain("Tickets at once")
	expect(tree).to_contain("How many tickets it may run together")
end)
