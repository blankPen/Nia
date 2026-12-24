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

test("bots: new Claude bots use the slim home and default worker effort", function()
	local app = open_wizard()
	expect(app:tree()).to_contain("Slim Claude Code")
	app:fill('role:textbox "Name"', "Desk")
	app:click('role:dialog >> role:button "Create"')
	app:frames(10)
	local runtime = app:state("fixture_created_bot").policy.runtime
	expect(runtime.slimClaude).to_be(true)
	expect(runtime.reasoning).to_be("low")
	expect(runtime.worker).to_be_nil()
end)

test("bots: choosing Pi does not carry Claude defaults into the new chat", function()
	local app = open_wizard()
	app:fill('role:textbox "Name"', "Desk")
	app:click('role:button "Agent"')
	app:frames(10)
	app:click("#select-option-4")
	app:frames(10)
	app:click('role:dialog >> role:button "Create"')
	app:frames(10)
	local saved = app:state("fixture_created_bot")
	expect(saved.harness).to_be("pi")
	expect(saved.policy.runtime.slimClaude).to_be(false)
	expect(saved.policy.runtime.reasoning).to_be_nil()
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
