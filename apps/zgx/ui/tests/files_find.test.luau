-- The panel's ⌘F in a file tab (screens/panel `find_in_files`, with
-- screens/files and ds/file_tree on the panel in ui/panel_fixture.luau):
-- with the file tab in front, ⌘F stays the panel's — the editor's own find
-- bar when the file on show has one (a code file, Markdown in source), the
-- tree's filter when it doesn't (an empty tab, a read-only preview), and
-- nothing at all when there's neither — never the chat's find behind it.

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
	app:resize(900, 640)
	app:frames(10)
	expect(app:error()).to_be_nil()
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	return app
end

local function open_files(app: any)
	app:click("#panel-open-files")
	expect(app:wait('role:treeitem "long.txt"', { timeout_ms = 15000 })).to_be(true)
end

-- Put the keyboard on the files tab's own strip chip (the panel's chrome,
-- not the tree or the editor): where ⌘F reaches the app rather than a
-- view's own keys.
local function focus_tab(app: any, title: string)
	app:click(`#panel-strip >> role:tab "{title}"`)
	app:frames(5)
end

local FIND_FIELD = 'role:textbox "Find"'
local FILTER_FIELD = 'role:textbox "Filter files"'

test("⌘F in a files tab with no file open puts the keyboard in the tree's filter", function()
	local app = open_panel()
	open_files(app)
	focus_tab(app, "Files")
	expect(app:tree("#files-header"):find("focused", 1, true)).to_be(nil)
	app:command("test.find_files")
	expect(app:state("test_find_in_files")).to_be("true")
	expect(eventually(app, function(): boolean
		return app:tree("#files-header"):find("focused", 1, true) ~= nil
	end)).to_be(true)
	expect(app:has(FILTER_FIELD)).to_be(true)
	expect(app:has(FIND_FIELD)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("⌘F in a code file's tab from the panel opens the editor's find bar", function()
	local app = open_panel()
	open_files(app)
	app:click('role:treeitem "code.luau"')
	expect(app:wait('role:textbox "code.luau"', { timeout_ms = 15000 })).to_be(true)
	app:frames(10)
	focus_tab(app, "code.luau")
	expect(app:has(FIND_FIELD)).to_be(false)
	app:command("test.find_files")
	expect(app:state("test_find_in_files")).to_be("true")
	expect(app:wait(FIND_FIELD, { timeout_ms = 15000 })).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("the editor's own ⌘F still opens its find bar", function()
	local app = open_panel()
	open_files(app)
	app:click('role:treeitem "code.luau"')
	expect(app:wait('role:textbox "code.luau"', { timeout_ms = 15000 })).to_be(true)
	app:frames(10)
	app:click('role:textbox "code.luau"')
	app:frames(5)
	app:key("cmd+f")
	app:frames(5)
	expect(app:wait(FIND_FIELD, { timeout_ms = 15000 })).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("⌘F on a Markdown preview opens no find bar there, and no chat find", function()
	local app = open_panel()
	open_files(app)
	app:click('role:treeitem "notes.md"')
	expect(app:wait('"Notes"', { timeout_ms = 15000 })).to_be(true)
	app:frames(10)
	focus_tab(app, "notes.md")
	app:command("test.find_files")
	expect(app:state("test_find_in_files")).to_be("true")
	expect(eventually(app, function(): boolean
		return app:has(FIND_FIELD) == false
	end)).to_be(true)
	expect(app:has("#chat-find")).to_be(false)
	expect(app:error()).to_be(nil)
end)
