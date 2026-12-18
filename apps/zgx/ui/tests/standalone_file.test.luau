-- Highlighted links to files: a link outside the session's folder (a host
-- path) opens in its own tab, read-only, with the folder's tree locked
-- away; every link click its own tab. On the panel in ui/panel_fixture.luau
-- over the made-up disk of ui/files_stub.luau.

local function eventually(app: any, ok: () -> boolean, ms: number?): boolean
	local tries = math.ceil((ms or 15000) / 50)
	for _ = 1, tries do
		if ok() then
			return true
		end
		app:wait('"never shown, only waited past"', { timeout_ms = 50 })
	end
	return ok()
end

local function open_panel(): any
	local app = mount("panel_fixture.luau")
	app:resize(1400, 900)
	app:frames(10)
	expect(app:error()).to_be_nil()
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	return app
end

local function tab_titles(app: any): string
	if not app:has("#panel-strip") then
		return ""
	end
	local out: { string } = {}
	for name in app:tree("#panel-strip"):gmatch('tab "([^"]+)"') do
		table.insert(out, name)
	end
	return table.concat(out, ",")
end

local function calls(app: any): string
	return app:state("test_files_calls") or ""
end

local function open_link(app: any, path: string, at: any?)
	app:set_state("test_open_path", path)
	app:set_state("test_open_at", at)
	app:command("test.open_link")
end

local OUTSIDE = "/tmp/host-notes.md"

test("a link outside the session's folder opens alone, read-only, without the tree", function()
	local app = open_panel()
	local path = "/tmp/host-long.txt"
	open_link(app, path)
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "host-long.txt"
	end)).to_be(true)
	expect(app:wait("#code-viewer", { timeout_ms = 15000 })).to_be(true)
	expect(eventually(app, function(): boolean
		return string.find(app:tree("#file-viewer"), "host line 2", 1, true) ~= nil
	end)).to_be(true)
	expect(calls(app)).to_contain(`read:{path}`)
	-- No folder here to list or watch.
	expect(calls(app)).never.to_contain("list:")
	expect(calls(app)).never.to_contain("watch:")
	-- No tree, no toggle, and ⇧⌘E can't bring one out.
	expect(app:has("#file-tree")).to_be(false)
	expect(app:has('role:button "Toggle File Tree"')).to_be(false)
	app:key("shift+cmd+e")
	app:frames(8)
	expect(app:has("#file-tree")).to_be(false)
	-- Read-only: no Save button, no editable editor, and ⌘S writes nothing.
	expect(app:has('role:button "Save"')).to_be(false)
	expect(app:has("#code-editor")).to_be(false)
	app:click("#code-viewer")
	app:key("cmd+s")
	app:frames(8)
	expect(calls(app)).never.to_contain("write:")
end)

test("every link click opens its own tab, inside the folder or outside it", function()
	local app = open_panel()
	-- Inside: a files tab with the tree, each click a new tab.
	open_link(app, "notes.md")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "notes.md"
	end)).to_be(true)
	expect(app:wait('role:treeitem "long.txt"', { timeout_ms = 15000 })).to_be(true)
	expect(app:has("#file-tree")).to_be(true)
	open_link(app, "notes.md")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "notes.md,notes.md"
	end)).to_be(true)
	-- Outside: each click its own alone tab, neither with the tree.
	open_link(app, OUTSIDE)
	open_link(app, OUTSIDE)
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "notes.md,notes.md,host-notes.md,host-notes.md"
	end)).to_be(true)
	expect(eventually(app, function(): boolean
		return string.find(app:tree("#file-viewer"), "host line 2", 1, true) ~= nil
	end)).to_be(true)
	expect(app:has("#file-tree")).to_be(false)
	expect(app:has('role:button "Toggle File Tree"')).to_be(false)
end)

test("a link at a line in an outside file goes to it", function()
	local app = open_panel()
	local path = "/tmp/host-long.txt"
	open_link(app, path, { line = 40, column = 3 })
	local function status(): string
		return if app:has('role:button "Go to Line"') then app:text('role:button "Go to Line"') else ""
	end
	expect(app:wait("#code-viewer", { timeout_ms = 15000 })).to_be(true)
	expect(eventually(app, function(): boolean
		return string.find(status(), "Ln 40, Col 3", 1, true) ~= nil
	end)).to_be(true)
	expect(tab_titles(app)).to_be("host-long.txt")
	expect(app:has("#file-tree")).to_be(false)
end)

test("an outside file shows in Finder and opens in its app by its host path", function()
	local app = open_panel()
	open_link(app, OUTSIDE)
	expect(app:wait("#file-viewer", { timeout_ms = 15000 })).to_be(true)
	expect(eventually(app, function(): boolean
		return string.find(app:tree("#file-viewer"), "host line 2", 1, true) ~= nil
	end)).to_be(true)
	app:click('role:button "Reveal in Finder"')
	expect(eventually(app, function(): boolean
		return string.find(calls(app), `reveal_path:{OUTSIDE}`, 1, true) ~= nil
	end)).to_be(true)
	expect(calls(app)).never.to_contain("reveal:tmp")
	app:click('role:button "Open in Editor"')
	expect(eventually(app, function(): boolean
		return string.find(calls(app), `open_path:{OUTSIDE}`, 1, true) ~= nil
	end)).to_be(true)
	expect(calls(app)).never.to_contain("open_external:")
	app:frames(10)
	expect(app:tree()).never.to_contain("couldn't")
end)
