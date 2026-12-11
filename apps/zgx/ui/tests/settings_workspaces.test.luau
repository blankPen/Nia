-- Settings → Workspace cleanup: the rules are the engine's, and this page
-- asks it what would go. Nothing is removed on the way — a rule says how many
-- it hits now, the panel lists every workspace, and the removal is a second
-- word.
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

test("each rule says what it would take right now", function()
	local app = open()
	-- The stub's merged workspace matches, the busy one matches nothing.
	expect(asked(app, "settings.engine:PreviewWorktreeCleanup")).to_be(true)
	expect(app:tree(PAGE):find("1 matching now", 1, true)).never.to_be(nil)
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
	expect(asked(app, "settings.engine:PreviewWorktreeCleanup")).to_be(true)
	expect(asked(app, "settings.engine:DeleteWorktrees")).to_be(false)
	-- One a session is running in stands apart from the free ones.
	app:click(`role:dialog >> role:tab "Can't delete"`)
	app:frames(10)
	expect(app:has(`role:dialog >> "feature-search"`)).to_be(true)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(false)
end)

test("an inactive rule says how long quiet counts, and the chip writes it", function()
	local app = open()
	-- The rule ships off; its row still says what "inactive" would mean.
	expect(app:has(`{PAGE} >> role:button "7 d"`)).to_be(true)
	app:click(`{PAGE} >> role:button "7 d"`)
	app:frames(10)
	expect(asked(app, "settings.engine:SetWorktreeCleanup")).to_be(true)
end)

test("the rules can be run now, and say when they run by themselves", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Run rules now"`)
	app:frames(10)
	expect(asked(app, "settings.engine:RunWorktreeCleanup:all")).to_be(true)
	-- Once automatic cleanup is on, the page says when it next runs.
	app:click(`{PAGE} >> role:switch "Clean up on its own"`)
	app:frames(10)
	expect(app:tree(PAGE):find("Next run in", 1, true)).never.to_be(nil)
end)

test("picking a workspace and saying so again removes it, and only it", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	app:click(`role:dialog >> role:checkbox "feature-login"`)
	app:frames(5)
	app:click(`role:dialog >> role:button "Delete 1 workspace"`)
	app:frames(10)
	expect(asked(app, "settings.engine:DeleteWorktrees:/Users/ada/.nia/worktrees/nia/feature-login:gentle"))
		.to_be(true)
end)

test("a workspace with unsaved files goes only when it is said twice", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	-- One with edits in it stands in "Can't delete": taking it asks again.
	app:click(`role:dialog >> role:tab "Can't delete"`)
	app:frames(10)
	app:click(`role:dialog >> role:checkbox "feature-notes"`)
	app:frames(5)
	app:click(`role:dialog >> role:button "Delete 1 workspace"`)
	app:frames(10)
	expect(asked(app, "settings.engine:DeleteWorktrees")).to_be(false)
	local asking = `role:dialog "Delete these workspaces anyway?"`
	expect(app:has(asking)).to_be(true)
	app:click(`{asking} >> role:button "Delete anyway"`)
	app:frames(10)
	expect(asked(app, "settings.engine:DeleteWorktrees:/Users/ada/.nia/worktrees/nia/feature-notes:force"))
		.to_be(true)
end)

test("the panel's search narrows the list, and clearing drops the picks", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	app:fill(`role:dialog >> role:textbox "Search workspaces"`, "login")
	app:frames(10)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(true)
	expect(app:has(`role:dialog >> "feature-search"`)).to_be(false)
	-- Every row shown can be taken at once, and dropped at once.
	app:click(`role:dialog >> role:checkbox "all"`)
	app:frames(5)
	expect(app:has(`role:dialog >> role:button "Delete 1 workspace"`)).to_be(true)
	app:click(`role:dialog >> role:button "Clear"`)
	app:frames(5)
	expect(app:has(`role:dialog >> role:button "Delete 1 workspace"`)).to_be(false)
end)

test("a workspace opens to say where it is on disk", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	expect(app:has(`role:dialog >> "/Users/ada/.nia/worktrees/nia/feature-login"`)).to_be(false)
	app:click(`role:dialog >> role:button "Details"`)
	app:frames(10)
	expect(app:tree(`role:dialog`):find("worktrees/nia/feature-login", 1, true)).never.to_be(nil)
end)

test("nothing to clean is said, not shown as an empty list", function()
	local app = open()
	app:command("settings_stub.workspaces_empty")
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	expect(app:tree(`role:dialog`):find("Nothing in this list.", 1, true)).never.to_be(nil)
end)

test("a scan that fails is said where it happened", function()
	local app = open()
	app:command("settings_stub.workspaces_fail")
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	expect(app:tree(`role:dialog`):find("could not be read", 1, true)).never.to_be(nil)
end)
