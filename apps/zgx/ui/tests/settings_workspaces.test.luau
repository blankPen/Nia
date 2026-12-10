-- Settings → Workspace cleanup: the rules are the engine's, and this page
-- asks it what would go. Nothing is removed on the way — the preview says
-- what matches, and the removal is a second word.
--
-- On the shell in ui/shell_fixture.luau.

local PAGE = "#settings-page"

local function asked(app: any, entry: string): boolean
	for _, c in (app:state("settings_stub_calls") :: any) or {} do
		if c == entry then
			return true
		end
	end
	return false
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click('#shell-settings >> role:tab "Workspace cleanup"')
	app:frames(20)
	return app
end

test("the workspaces page asks the engine for the rules", function()
	local app = open()
	expect(asked(app, "settings.engine:GetWorktreeCleanup")).to_be(true)
	expect(app:tree(PAGE):find("Delete merged workspaces", 1, true)).never.to_be(nil)
	expect(app:tree(PAGE):find("Delete unchanged workspaces", 1, true)).never.to_be(nil)
	expect(app:tree(PAGE):find("Delete inactive workspaces", 1, true)).never.to_be(nil)
end)

test("a flip of a workspaces rule goes to the engine", function()
	local app = open()
	local sw = `{PAGE} >> role:switch "Delete inactive workspaces"`
	app:click(sw)
	app:frames(10)
	expect(asked(app, "settings.engine:SetWorktreeCleanup")).to_be(true)
end)

test("checking the workspaces lists them, and removes nothing", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	-- What the engine knows about, said before anything goes.
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(true)
	expect(app:has(`role:dialog >> "feature-search"`)).to_be(true)
	expect(asked(app, "settings.engine:PreviewWorktreeCleanup")).to_be(true)
	expect(asked(app, "settings.engine:DeleteWorktrees")).to_be(false)
end)
