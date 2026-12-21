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

test("a scan still looking says so, and never reads as an empty list", function()
	local app = open()
	-- The engine answers after a wait, with the 97 worktrees a real device
	-- has (46 clean, 22 holding local files, 29 blocked).
	app:command("settings_stub.workspaces_delayed")
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(2)
	-- While the engine is out looking, the panel says so; nothing to clean
	-- is not claimed until the answer is in.
	expect(app:tree(`role:dialog`):find("Scanning…", 1, true)).never.to_be(nil)
	expect(app:has(`role:dialog >> "Nothing in this list."`)).to_be(false)
	app:frames(40)
	expect(app:has(`role:dialog >> "Nothing in this list."`)).to_be(false)
	-- Every tab counts and lists what it holds, oldest first.
	local scan = app:state("settings_workspaces_scan")
	expect(#scan.candidates).to_be(97)
	expect(app:tree(`role:dialog >> role:tab "No local content"`)).to_contain("46")
	expect(app:tree(`role:dialog >> role:tab "Has local files"`)).to_contain("22")
	expect(app:tree(`role:dialog >> role:tab "Can't delete"`)).to_contain("29")
	expect(app:has(`role:dialog >> "swift-zeron"`)).to_be(true)
	app:click(`role:dialog >> role:tab "Has local files"`)
	app:frames(5)
	expect(app:has(`role:dialog >> "calm-maple"`)).to_be(true)
	app:click(`role:dialog >> role:tab "Can't delete"`)
	app:frames(5)
	expect(app:has(`role:dialog >> "device-attribution-missing"`)).to_be(true)
	expect(app:has(`role:dialog >> "calm-maple"`)).to_be(false)
	-- All of them there to pick from (a session running in one holds it back).
	app:click(`role:dialog >> role:checkbox "all"`)
	app:frames(5)
	local picked = app:state("settings_workspaces_picked")
	local n = 0
	for _ in pairs(picked or {}) do
		n += 1
	end
	expect(n).to_be(28)
end)

test("opening a workspace reveals its folder in Finder, and a failure says why", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	app:click(`role:dialog >> role:button "Open workspace"`)
	app:frames(5)
	expect(asked(app, "files.reveal_path:/Users/ada/.nia/worktrees/nia/feature-login")).to_be(true)
	-- A folder that is gone says so, in words, in a toast.
	app:command("settings_stub.reveal_fails")
	app:click(`role:dialog >> role:button "Open workspace"`)
	app:frames(5)
	expect(app:has(`"Couldn't open the workspace"`)).to_be(true)
	expect(app:has(`"That file isn't there any more"`)).to_be(true)
end)

test("deleting keeps the panel open and takes the row out at once", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	app:click(`role:dialog >> role:checkbox "feature-login"`)
	app:frames(5)
	app:click(`role:dialog >> role:button "Delete 1 workspace"`)
	app:frames(5)
	-- The panel stays; the row is gone and the list says it is empty; the
	-- toast says how many went.
	expect(app:has(`role:dialog`)).to_be(true)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(false)
	expect(app:has(`role:dialog >> "Nothing in this list."`)).to_be(true)
	expect(app:has(`"Deleted 1 workspaces"`)).to_be(true)
	local scan = app:state("settings_workspaces_scan")
	expect(#scan.candidates).to_be(2)
	local picked = app:state("settings_workspaces_picked")
	expect(picked["/Users/ada/.nia/worktrees/nia/feature-login"]).to_be(nil)
end)

test("a kept workspace stays in the list with its reason", function()
	local app = open()
	app:command("settings_stub.delete_kept")
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	app:click(`role:dialog >> role:checkbox "feature-login"`)
	app:frames(5)
	app:click(`role:dialog >> role:button "Delete 1 workspace"`)
	app:frames(5)
	expect(app:has(`role:dialog`)).to_be(true)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(true)
	local outcomes = app:state("settings_workspaces_outcomes")
	expect(outcomes["/Users/ada/.nia/worktrees/nia/feature-login"].kind).to_be("kept")
	expect(app:tree(`role:dialog`)).to_contain("Not deleted:")
	expect(app:has(`"1 kept"`)).to_be(true)
end)

test("a failed delete stays in the list and says it failed", function()
	local app = open()
	app:command("settings_stub.delete_fails")
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	app:click(`role:dialog >> role:checkbox "feature-login"`)
	app:frames(5)
	app:click(`role:dialog >> role:button "Delete 1 workspace"`)
	app:frames(5)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(true)
	local outcomes = app:state("settings_workspaces_outcomes")
	expect(outcomes["/Users/ada/.nia/worktrees/nia/feature-login"].kind).to_be("failed")
	expect(app:tree(`role:dialog`)).to_contain("Couldn't delete: permission denied")
	expect(app:has(`"0 kept · 1 failed"`)).to_be(true)
end)

test("a rescan over an old list says it is refreshing, and keeps the list", function()
	local app = open()
	app:click(`{PAGE} >> role:button "Check workspaces"`)
	app:frames(20)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(true)
	-- The next scan answers after a wait.
	app:command("settings_stub.workspaces_delayed")
	app:click(`role:dialog >> role:button "Refresh"`)
	app:frames(2)
	expect(app:has(`role:dialog >> "feature-login"`)).to_be(true)
	expect(app:has(`role:dialog >> "Nothing in this list."`)).to_be(false)
	expect(app:tree(`role:dialog`)).to_contain("Refreshing workspaces…")
	app:frames(40)
	expect(#(app:state("settings_workspaces_scan")).candidates).to_be(97)
end)
