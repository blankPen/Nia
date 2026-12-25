-- Highlighted links to files: a link outside the session's folder (a host
-- path) opens in its own tab, read-only, with the folder's tree locked
-- away; a link inside opens just the file (its tree hidden until toggled),
-- once per file; a partial path resolves to the workspace's file. On the
-- panel in ui/panel_fixture.luau over the made-up disk of ui/files_stub.luau.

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

-- Whether the tree shows beside the file (its box reaches into the pane).
local function tree_out(app: any): boolean
	local line = string.match(app:tree("#files-tree-beside"), "[^\n]+") or ""
	local x, w = string.match(line, " (%-?%d+),%-?%d+ (%d+)x%d+")
	return x ~= nil and w ~= nil and tonumber(x) + tonumber(w) > 1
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

test("a link click opens its file once, with the tree hidden; the toggle shows it", function()
	local app = open_panel()
	-- Inside: a files tab with only the file; its tree is hidden.
	open_link(app, "notes.md")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "notes.md"
	end)).to_be(true)
	expect(app:wait('"Notes"', { timeout_ms = 15000 })).to_be(true)
	expect(tree_out(app)).to_be(false)
	app:click('role:button "Toggle File Tree"')
	expect(eventually(app, function(): boolean
		return tree_out(app)
	end)).to_be(true)
	expect(app:wait('role:treeitem "long.txt"', { timeout_ms = 15000 })).to_be(true)
	-- The same file again: its tab, not another one.
	open_link(app, "notes.md")
	app:frames(10)
	expect(tab_titles(app)).to_be("notes.md")
	-- Outside: one alone tab, without the tree, again reused.
	open_link(app, OUTSIDE)
	open_link(app, OUTSIDE)
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "notes.md,host-notes.md"
	end)).to_be(true)
	expect(eventually(app, function(): boolean
		return string.find(app:tree("#file-viewer"), "host line 2", 1, true) ~= nil
	end)).to_be(true)
	expect(app:has("#file-tree")).to_be(false)
	expect(app:has('role:button "Toggle File Tree"')).to_be(false)
end)

test("a link's partial path opens the workspace's own file", function()
	local app = open_panel()
	open_link(app, "d05.txt")
	expect(eventually(app, function(): boolean
		return tab_titles(app) == "d05.txt"
	end)).to_be(true)
	expect(eventually(app, function(): boolean
		return string.find(calls(app), "read:src/deep/d05.txt", 1, true) ~= nil
	end)).to_be(true)
	expect(tree_out(app)).to_be(false)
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
