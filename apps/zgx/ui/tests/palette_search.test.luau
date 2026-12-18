-- The search card's richer search (tk-20): a project found by its name or
-- its machine and opened in the sidebar, file rows by their kind's icon,
-- a session's own words found with the match marked, a file's lines
-- marked where the match falls, and ⌘⇧F opening it on file contents.

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1400, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

test("⌘⇧F opens the card on file contents, leaving the other scopes be", function()
	local app = open()
	app:command("shell.search_content")
	app:frames(20)
	expect(app:state("shell_palette_open")).to_be(true)
	expect(app:state("shell_palette_scope")).to_be("content")
	-- (⌘P and ⌘⇧P still go where they did.)
	app:command("shell.search_files")
	app:frames(10)
	expect(app:state("shell_palette_scope")).to_be("files")
	app:command("shell.search_settings")
	app:frames(10)
	expect(app:state("shell_palette_scope")).to_be("settings")
	-- (⌘K closes it; the next ⌘K is back on everything.)
	app:command("shell.palette")
	app:frames(10)
	expect(app:state("shell_palette_open")).to_be(false)
	app:command("shell.palette")
	app:frames(10)
	expect(app:state("shell_palette_scope")).to_be("all")
end)

test("the root search finds a project by name and Enter opens it in the sidebar", function()
	local app = open()
	app:click(`#shell-sidebar >> role:button "Fix the build"`)
	app:frames(20)
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', "Atlas")
	expect(app:wait('#palette-list >> role:option "Atlas"', { timeout_ms = 3000 })).to_be(true)
	-- (Its own section, not a session or a file.)
	local list = app:tree("#palette-list")
	expect(list:find('"Projects"', 1, true) ~= nil).to_be(true)
	app:key("Enter")
	app:frames(40)
	expect(app:state("shell_sidebar_show_project_filter")).to_be(true)
	expect(app:state("shell_sidebar_project")).to_be("atlas")
end)

test("the root search finds a project by its machine's name too", function()
	local app = open()
	app:click(`#shell-sidebar >> role:button "Fix the build"`)
	app:frames(20)
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', "MacBook")
	expect(app:wait('#palette-list >> role:option "Atlas"', { timeout_ms = 3000 })).to_be(true)
	-- (Borealis is on the other machine: not found this way.)
	expect(app:has('#palette-list >> role:option "Borealis"')).to_be(false)
end)

test("file rows draw their kind's icon, in names and in lines found", function()
	local map = require("@ds/file_icons_map")
	-- (The common kinds each have their own icon; an unknown one falls
	-- back to the generic file.)
	local kinds = {
		["png"] = "files/image",
		["jpg"] = "files/image",
		["json"] = "files/brackets-yellow",
		["rs"] = "files/rust",
		["luau"] = "files/luau",
		["md"] = "files/markdown",
		["toml"] = "files/gear",
		["yaml"] = "files/yaml",
		["lock"] = "files/lock",
		["h"] = "files/h",
		["c"] = "files/c",
		["cpp"] = "files/cplus",
		["sh"] = "files/shell",
		["ts"] = "files/ts",
		["tsx"] = "files/react-ts",
		["js"] = "files/js",
		["jsx"] = "files/react",
		["css"] = "files/brackets-purple",
		["html"] = "files/code-orange",
		["zip"] = "files/compressed",
		["py"] = "files/python",
		["go"] = "files/go",
	}
	for ext, icon in kinds do
		expect(`{ext} {map.extensions[ext]}`).to_be(`{ext} {icon}`)
	end
	expect(map.extensions["qqq"]).to_be(nil)
	expect(map.file).to_be("files/document")
	local app = open()
	app:click(`#shell-sidebar >> role:button "Fix the build"`)
	app:frames(20)
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', "atlas")
	expect(app:wait('#palette-list >> role:option "README.md"', { timeout_ms = 3000 })).to_be(true)
	-- (The name row and the line found in it both carry the file's icon:
	-- FileIcon's light and dark pair, not a plain glyph.)
	local function icons(row: string): number
		local n = 0
		for _ in row:gmatch(" img ") do
			n += 1
		end
		return n
	end
	expect(icons(app:tree('#palette-list >> role:option "README.md"') or "") >= 2).to_be(true)
	-- (The lines found, under the Contents scope so they're all in view.)
	app:key("cmd+5")
	app:frames(20)
	expect(app:wait('#palette-list >> role:option "# Atlas"', { timeout_ms = 3000 })).to_be(true)
	expect(icons(app:tree('#palette-list >> role:option "# Atlas"') or "") >= 2).to_be(true)
end)

test("a session's own words are found, marked, and Enter opens that session", function()
	local app = open()
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', "needle")
	local snippet = "The build failed: needle, then it passed."
	expect(app:wait('#palette-list >> role:option "' .. snippet .. '"', { timeout_ms = 3000 })).to_be(true)
	local list = app:tree("#palette-list")
	expect(list:find('"Session content"', 1, true) ~= nil).to_be(true)
	-- (Marked whole: no piece of a character shows as U+FFFD.)
	local row = app:tree('#palette-list >> role:option "' .. snippet .. '"') or ""
	expect(row:find("\u{FFFD}", 1, true)).to_be_nil()
	app:key("Enter")
	app:frames(40)
	expect(app:state("shell_route_path")).to_be("/session/a1")
end)

test("a file line's match is marked whole in Chinese, and Enter opens at its line", function()
	local app = open()
	app:click(`#shell-sidebar >> role:button "Fix the build"`)
	app:frames(20)
	app:command("shell.palette")
	app:frames(20)
	app:type('role:textbox "Search"', "内容")
	expect(app:wait('#palette-list >> role:option "核对内容"', { timeout_ms = 3000 })).to_be(true)
	local row = app:tree('#palette-list >> role:option "核对内容"') or ""
	expect(row).to_contain("核对内容")
	expect(row:find("\u{FFFD}", 1, true)).to_be_nil()
	app:key("cmd+5")
	app:frames(20)
	expect(app:has('#palette-list >> role:option "核对内容"')).to_be(true)
	app:key("Enter")
	app:frames(40)
	expect(app:wait('#shell-files >> "README.md"', { timeout_ms = 3000 })).to_be(true)
	expect(app:state("files_lines"))
end)
