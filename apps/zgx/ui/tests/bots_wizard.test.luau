-- The new Bot dialog (ui/screens/bots/wizard.luau): one dialog — its name,
-- who it is, and where it works. The main session always uses the built-in
-- native frontdesk, so there is no agent choice or slim switch to walk through.

local function open_wizard(): any
	local app = mount("bots_wizard_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:click('role:button "New Bot"')
	app:frames(20)
	return app
end

test("bots: one dialog holds the whole Bot", function()
	local app = open_wizard()
	local tree = app:tree()
	expect(tree).to_contain("New Bot")
	expect(tree).to_contain("Who it is, what it does")
	expect(tree).to_contain("This Mac")
	expect(tree).to_contain("Built-in native frontdesk")
	expect(tree).to_contain("Templates")
	expect(app:has('text "Slim Claude Code"')).to_be(false)
	expect(app:has('text "Agent"')).to_be(false)
	expect(tree).to_contain("Create")
end)

test("bots: new bots use the native frontdesk without choosing a harness", function()
	local app = open_wizard()
	app:fill('role:textbox "Name"', "Desk")
	app:click('role:dialog >> role:button "Create"')
	app:frames(10)
	local saved = app:state("fixture_created_bot")
	expect(saved.name).to_be("Desk")
	expect(saved.harness).to_be_nil()
	expect(saved.policy.runtime).to_be_nil()
	expect(saved.policy.maxConcurrentTickets).to_be(10)
	expect(app:error()).to_be_nil()
end)

test("bots: a template fills the persona in", function()
	local app = open_wizard()
	app:click('role:button "Templates"')
	app:frames(10)
	expect(app:tree()).to_contain("Repo keeper")
	app:click('role:button "Repo keeper"')
	app:frames(10)
	expect(app:tree()).to_contain("Keeps the repo's tests green")
end)
