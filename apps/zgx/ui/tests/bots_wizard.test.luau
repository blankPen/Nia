-- The new Bot dialog (ui/screens/bots/wizard.luau): one dialog, four
-- fields — its name, who it is, the agent it thinks with and the computer it
-- works on. Everything else keeps a default, so there is nothing to walk
-- through and the confirm key makes it.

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
	expect(tree).to_contain("Templates")
	expect(tree).to_contain("Create")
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
