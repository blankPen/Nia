-- Where a new chat works (screens/chat/where, the composer's Work in
-- panel): the device's projects, the project's refs from git where it is,
-- the chip naming the ref, and a send carrying the device, project, checkout
-- and ref to the host (ui/chat_fixture.luau notes each: `refs:path:device`,
-- `made:project|device|branch|cwd` for the chat made, `run:cwd|checkout|ref`
-- for its first run).

local function settle(app: any)
	app:frames(30)
end

-- Settled, and a label's roll (RollText, about 750 ms) run out.
local function rested(app: any)
	app:wait("#never-shown", { timeout_ms = 900 })
	settle(app)
end

-- Whether a node is on screen (the tree marks one that isn't).
local function showing(app: any, sel: string): boolean
	if not app:has(sel) then
		return false
	end
	local first = string.match(app:tree(sel), "[^\n]+") or ""
	return string.find(first, " hidden", 1, true) == nil
end

-- A new chat, its panel open.
local function home(app: any)
	app:resize(960, 760)
	app:command("go_home")
	settle(app)
end

local function panel(app: any)
	if not showing(app, 'role:textbox "Search projects…"') then
		app:click('role:button "Work in"')
		settle(app)
	end
end

-- Picks a project directly from the grouped list (the old two-level
-- cascade's row name, when passed, is ignored).
local function pick_in(app: any, ...)
	local args = { ... }
	local option = args[#args]
	panel(app)
	app:click(`role:option ~"{option}"`)
	settle(app)
end

-- What the chip says: the project and the device chosen.
local function chosen(app: any, row: string): string
	rested(app)
	local id = if row == "Device" then "#composer-place-device" else "#composer-place-project"
	return app:text(id .. "[1]") or ""
end

-- What the chip at the footer's right end names, once it has rolled to it:
-- the branch it runs on, or "No project" when there is none to run on.
local function chip(app: any): string
	rested(app)
	local said = {}
	for line in app:tree('role:button "Branch"'):gmatch("[^\n]+") do
		local t = line:match('text "([^"]*)"')
		if t then
			table.insert(said, t)
		end
	end
	return table.concat(said, " ")
end

-- The branches' list, opened from the chip at the footer's right end.
local function branches(app: any)
	if not showing(app, 'role:textbox "Search branches…"') then
		app:click('role:button "Branch"')
		settle(app)
	end
end

local function send(app: any, words: string)
	app:key("Escape")
	app:key("Escape")
	settle(app)
	app:type('role:textbox "Message"', words)
	app:key("Enter")
	settle(app)
end

test("a new chat names the project's current branch, read from git where it is", function()
	local app = mount("chat_fixture.luau")
	home(app)
	expect(app:state("calls")).to_contain("refs:/tmp/atlas:here")
	expect(chip(app)).to_be("main")
	branches(app)
	-- Its branches, the current first, tagged.
	expect(app:has('role:option "main Current"')).to_be(true)
	expect(app:has('role:option "fix/render-loop Worktree"')).to_be(true)
	expect(app:has('role:option "release/2.4"')).to_be(true)
	-- A branch picked: the chip names it.
	app:click('role:option "release/2.4"')
	settle(app)
	expect(chip(app)).to_be("release/2.4")
end)

test("another device brings its projects and their branches", function()
	local app = mount("chat_fixture.luau")
	home(app)
	-- The Work in chip opens the project list directly: every device's
	-- projects, grouped under its own title, with no cascading first level.
	panel(app)
	expect(showing(app, 'role:textbox "Search projects…"')).to_be(true)
	expect(app:has('role:menuitem "Device"')).to_be(false)
	expect(app:has('role:menuitem "Project"')).to_be(false)
	expect(app:has('role:option ~"Borealis"')).to_be(true)
	expect(app:has('role:option ~"Atlas"')).to_be(true)
	expect(app:has('.dropdown-group >> ~"MacBook Pro"')).to_be(true)
	expect(app:has('.dropdown-group >> ~"Build box"')).to_be(true)
	pick_in(app, "Borealis")
	expect(chosen(app, "Device")).to_contain("Build box")
	expect(chosen(app, "Project")).to_contain("Borealis")
	-- The box's project's branches, asked of the box.
	expect(app:state("calls")).to_contain("refs:/srv/borealis:box")
	expect(chip(app)).to_be("trunk")
	-- Picking another device's project moves the device with it.
	panel(app)
	app:click('role:option ~"Atlas"')
	settle(app)
	expect(chosen(app, "Device")).to_contain("MacBook Pro")
	expect(chosen(app, "Project")).to_contain("Atlas")
	expect(chip(app)).to_be("main")
end)

test("the project list is one searchable list, grouped by device", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	-- Every device's projects, under its own title.
	expect(app:has('role:option ~"Borealis"')).to_be(true)
	expect(app:has('role:option ~"Atlas"')).to_be(true)
	expect(app:has('.dropdown-group >> ~"MacBook Pro"')).to_be(true)
	expect(app:has('.dropdown-group >> ~"Build box"')).to_be(true)
	-- Each device's group ends in working in no project on that device.
	expect(app:has('role:option "Don\'t work in a project"[1]')).to_be(true)
	expect(app:has('role:option "Don\'t work in a project"[2]')).to_be(true)
	-- The search narrows the one list; a device's title goes with its rows.
	app:click('role:textbox "Search projects…"')
	app:type('role:textbox "Search projects…"', "bore")
	settle(app)
	expect(app:has('role:textbox "Search projects…"')).to_be(true)
	expect(app:has('role:option ~"Borealis"')).to_be(true)
	expect(app:has('role:option ~"Atlas"')).to_be(false)
	expect(app:has('.dropdown-group >> ~"Build box"')).to_be(true)
	expect(app:has('.dropdown-group >> ~"MacBook Pro"')).to_be(false)
	-- "New project" stays at the foot while searching too; the no-project
	-- rows are searched with the groups' other rows.
	expect(app:has('~"New project"')).to_be(true)
	expect(app:has('~"Don\'t work in a project"')).to_be(false)
end)

test("a device out of reach shows why, and can't be picked", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	-- The device out of reach is a group title, its project warned and not
	-- to be picked.
	expect(app:has('.dropdown-group >> ~"Old laptop"')).to_be(true)
	-- Search narrows the list so the out-of-reach group is in view.
	app:click('role:textbox "Search projects…"')
	app:type('role:textbox "Search projects…"', "attic")
	settle(app)
	expect(app:tree('role:option ~"Attic"')).to_contain("Offline · last seen")
	app:click('role:option ~"Attic"')
	settle(app)
	expect(chosen(app, "Device")).to_contain("MacBook Pro")
	expect(chosen(app, "Project")).to_contain("Atlas")
end)

test("the branch search filters the branches", function()
	local app = mount("chat_fixture.luau")
	home(app)
	branches(app)
	app:type('role:textbox "Search branches…"', "rel")
	settle(app)
	expect(app:has('role:option "release/2.4"')).to_be(true)
	expect(app:has('role:option "main Current"')).to_be(false)
	app:type('role:textbox "Search branches…"', "zzz")
	settle(app)
	expect(app:has('~"No branch matches “relzzz”"')).to_be(true)
end)

test("a send in a new worktree goes off the chosen ref", function()
	local app = mount("chat_fixture.luau")
	home(app)
	branches(app)
	app:click('role:option "release/2.4"')
	settle(app)
	pick_in(app, "Checkout", "Worktree An isolated")
	send(app, "Cut the release")
	local calls = app:state("calls")
	expect(calls).to_contain("made:atlas|-|release/2.4|-")
	expect(calls).to_contain("run:/tmp/atlas|worktree|release/2.4")
end)

test("a folder with no git runs in place, though a worktree was picked", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Checkout", "Worktree An isolated")
	pick_in(app, "Project", "Notes")
	expect(showing(app, 'role:menuitem "Checkout"')).to_be(false)
	expect(app:has("#composer-place-lead >> .place-lead-folder")).to_be(true)
	expect(app:has("#composer-place-lead >> .place-lead-worktree")).to_be(false)
	send(app, "Tidy the notes")
	local calls = app:state("calls")
	expect(calls).to_contain("made:notes|-|-|/tmp/notes")
	expect(calls).to_contain("run:/tmp/notes|local|-")
end)

test("a worktree picked waits out a folder with no git for the next repository", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Checkout", "Worktree An isolated")
	pick_in(app, "Project", "Notes")
	pick_in(app, "Project", "Atlas")
	panel(app)
	expect(showing(app, 'role:menuitem "Checkout"')).to_be(true)
	expect(app:has("#composer-place-lead >> .place-lead-worktree")).to_be(true)
	send(app, "Cut the release")
	local calls = app:state("calls")
	expect(calls).to_contain("run:/tmp/atlas|worktree|main")
end)

test("a local checkout of a ref with its own worktree runs there", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Checkout", "Local checkout Work in")
	branches(app)
	app:click('role:option "fix/render-loop Worktree"')
	settle(app)
	send(app, "Look at the loop")
	local calls = app:state("calls")
	expect(calls).to_contain("made:atlas|-|fix/render-loop|/tmp/atlas-wt/render-loop")
	expect(calls).to_contain("run:/tmp/atlas-wt/render-loop|local|fix/render-loop")
end)

test("a send on another device's project goes to that project there", function()
	local app = mount("chat_fixture.luau")
	home(app)
	pick_in(app, "Device", "Build box")
	pick_in(app, "Checkout", "Local checkout Work in")
	send(app, "Sync it")
	local calls = app:state("calls")
	expect(calls).to_contain("made:borealis|-|trunk|/srv/borealis")
	expect(calls).to_contain("run:/srv/borealis|local|trunk")
end)

test("no project: made on the device chosen, no ref", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	-- The no-project row under the first device, this one.
	app:click('role:option "Don\'t work in a project"[1]')
	settle(app)
	expect(chosen(app, "Device")).to_contain("MacBook Pro")
	expect(chosen(app, "Project")).to_contain("No project")
	send(app, "Just a question")
	local calls = app:state("calls")
	expect(calls).to_contain("made:-|mac|-|-")
	expect(calls).to_contain("run:-|local|-")
end)

test("no project under another device: moves the device with it", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	app:click('role:option "Don\'t work in a project"[2]')
	settle(app)
	expect(chosen(app, "Device")).to_contain("Build box")
	expect(chosen(app, "Project")).to_contain("No project")
	send(app, "Just a question")
	local calls = app:state("calls")
	expect(calls).to_contain("made:-|box|-|-")
	expect(calls).to_contain("run:-|local|-")
end)

test("picking a project closes the panel, with no cascading first level", function()
	local app = mount("chat_fixture.luau")
	home(app)
	panel(app)
	expect(showing(app, 'role:textbox "Search projects…"')).to_be(true)
	expect(app:has('role:menuitem "Device"')).to_be(false)
	expect(app:has('role:menuitem "Project"')).to_be(false)
	app:click('role:option ~"Borealis"')
	settle(app)
	expect(showing(app, 'role:textbox "Search projects…"')).to_be(false)
	expect(chosen(app, "Device")).to_contain("Build box")
	expect(chosen(app, "Project")).to_contain("Borealis")
	-- Reopened: the grouped list, the chosen project among it.
	panel(app)
	expect(app:has('.dropdown-group >> ~"Build box"')).to_be(true)
	expect(showing(app, 'role:option ~"Borealis"')).to_be(true)
end)

test("the device comes first: first on the chip", function()
	local app = mount("chat_fixture.luau")
	home(app)
	expect(app:text("#composer-place-device[1]")).to_contain("MacBook Pro")
	pick_in(app, "Borealis")
	-- (Its name rolls in, a letter at a time: wait for it.)
	app:wait('#composer-place-device >> ~"Build"', { timeout_ms = 2000 })
	expect(string.find(app:tree("#composer-place-device[1]"), "Build", 1, true) ~= nil).to_be(true)
end)
