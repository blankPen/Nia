-- The new Bot wizard (ui/screens/bots/wizard.luau): six steps in one dialog.
-- The dialog stays open as it goes (the confirm key would close it), and each
-- step says what it wants before it takes it.

local function open_wizard(): any
	local app = mount("bots_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:click('role:button "New Bot"')
	app:frames(20)
	return app
end

test("bots_wizard: it walks the six steps without closing", function()
	local app = open_wizard()
	expect(app:tree()).to_contain("What is it called")

	app:type('role:textbox "Name"', "Repo keeper")
	app:frames(10)
	app:click('role:button "Continue"')
	app:frames(10)
	expect(app:tree()).to_contain("What is it for")

	app:type("role:textbox", "Keeps the relay's tests green.")
	app:frames(10)
	app:click('role:button "Continue"')
	app:frames(10)
	expect(app:tree()).to_contain("Which agent")

	app:click('role:button "Continue"')
	app:frames(10)
	expect(app:tree()).to_contain("Which projects?")

	app:click('role:button "Continue"')
	app:frames(10)
	expect(app:tree()).to_contain("How much at once?")

	app:click('role:button "Continue"')
	app:frames(10)
	expect(app:tree()).to_contain("Ready")
end)
