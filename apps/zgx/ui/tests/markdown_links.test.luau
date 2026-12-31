-- Links and file paths in a reply (ds/markdown): a web link (in prose, bare,
-- or in inline code) is the accent's, with its site's icon, and opens; a
-- file path (in prose or inline code, with or without a line) opens in the
-- panel, one outside the chat's folder too (by its whole path), and the
-- menu's Open in default app (a Command-click's) opens it with the system's
-- app. Plain inline code stays code. On ui/chat_fixture.luau's path turn,
-- in a chat whose folder is /work/atlas.

local function setup(): any
	local app = mount("chat_fixture.luau")
	app:resize(1400, 1100)
	app:command("go_s2")
	app:frames(30)
	app:command("set_links")
	app:command("set_opener")
	app:command("path_turn")
	app:frames(30)
	return app
end

local function width(app: any, selector: string): number
	local line = app:tree(selector)
	local w = tonumber(string.match(line, "%s(%d+)x%d+") or "")
	return w or 0
end

test("web links open where they point, in prose and in inline code", function()
	local app = setup()
	-- Inline code's URL: a link too, its words alone.
	app:click('role:link "https://github.com/blankPen/Nia/pull/99"')
	app:frames(5)
	expect(app:state("calls")).to_contain("opener:https://github.com/blankPen/Nia/pull/99")
	-- A bare URL in prose, its trailing full stop left out.
	app:click('role:link "https://github.com/zeronsh/example/pull/2"')
	app:frames(5)
	expect(app:state("calls")).to_contain("opener:https://github.com/zeronsh/example/pull/2")
	-- The site's icon sits beside the words (a github link is wider than
	-- its text alone).
	expect(width(app, 'role:link "https://github.com/blankPen/Nia/pull/99"') > 250).to_be(true)
	-- Plain code is not a link.
	expect(app:has('role:link ~"place()"')).to_be(false)
	expect(app:has('role:link ~"foo.bar"')).to_be(false)
	expect(app:has('role:link ~"HOME/x"')).to_be(false)
	expect(app:has('role:link ~"git branch"')).to_be(false)
	-- A command with arguments in inline code stays code; in prose only the
	-- script itself is linked.
	expect(app:has('role:link "scripts/dev.sh zgx-check-test"')).to_be(false)
	expect(app:has('role:link ~"zgx-check-test"')).to_be(false)
	expect(app:has('~"scripts/dev.sh zgx-check-test"')).to_be(true)
	expect(app:has('~"place()"')).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("file paths in prose and inline code open at their line", function()
	local app = setup()
	app:click('role:link "src/a.rs:10"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:src/a.rs:10")
	app:click('role:link "src/b.rs:12"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:src/b.rs:12")
	app:click('role:link "file:///tmp/notes.md#L3"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:/tmp/notes.md:3")
	-- Outside the chat's folder: in the panel too, by its whole path.
	app:click('role:link "/etc/hosts.conf"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:/etc/hosts.conf")
	app:click('role:link "/Users/pz/.config/billion-context/billion-context.json"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:/Users/pz/.config/billion-context/billion-context.json")
	-- A bare script path in prose links only the path, not its arguments.
	app:click('role:link "scripts/dev.sh"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:scripts/dev.sh")
	-- A bare file name (prose or inline code) and a partial path are links
	-- too, opening the workspace's own file.
	app:click('role:link "README.md"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:README.md")
	app:click('role:link "parse.rs"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:src/parse.rs")
	app:click('role:link "package.json"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:package.json")
	expect(app:error()).to_be_nil()
end)

-- The menu rows drawn now (a closed menu's are listed `hidden`).
local function rows(app: any): { string }
	local out = {}
	local text = app:tree()
	if app:has("role:menu") then
		text ..= "\n" .. app:tree("role:menu")
	end
	for line in string.gmatch(text, "[^\n]+") do
		if string.find(line, " menuitem ", 1, true) and not string.find(line, "hidden", 1, true) then
			table.insert(out, line)
		end
	end
	return out
end

local function shows(app: any, name: string): boolean
	for _, line in rows(app) do
		if string.find(line, `menuitem "{name}" `, 1, true) then
			return true
		end
	end
	return false
end

test("a path link's menu opens, reveals and copies its path", function()
	local app = setup()
	app:right_click('role:link "src/a.rs:10"')
	for _ = 1, 40 do
		if #rows(app) > 0 then
			break
		end
		app:wait("#no-such-node", { timeout_ms = 50 })
	end
	expect(shows(app, "Open")).to_be(true)
	expect(shows(app, "Open in default app")).to_be(true)
	expect(shows(app, "Reveal in Finder")).to_be(true)
	expect(shows(app, "Copy path")).to_be(true)
	app:click('role:menuitem "Copy path"')
	for _ = 1, 40 do
		if #rows(app) == 0 then
			break
		end
		app:wait("#no-such-node", { timeout_ms = 50 })
	end
	app:frames(5)
	expect(app:clipboard()).to_be("/work/atlas/src/a.rs")
	expect(app:error()).to_be_nil()
end)

test("a path link's menu opens it with the system's app on this Mac", function()
	local app = setup()
	app:right_click('role:link "src/a.rs:10"')
	for _ = 1, 40 do
		if #rows(app) > 0 then
			break
		end
		app:wait("#no-such-node", { timeout_ms = 50 })
	end
	app:click('role:menuitem "Open in default app"')
	for _ = 1, 40 do
		if #rows(app) == 0 then
			break
		end
		app:wait("#no-such-node", { timeout_ms = 50 })
	end
	app:frames(10)
	expect(app:state("calls")).to_contain("open_external:s2:src/a.rs")
	app:right_click('role:link "/etc/hosts.conf"')
	for _ = 1, 40 do
		if #rows(app) > 0 then
			break
		end
		app:wait("#no-such-node", { timeout_ms = 50 })
	end
	app:click('role:menuitem "Open in default app"')
	for _ = 1, 40 do
		if #rows(app) == 0 then
			break
		end
		app:wait("#no-such-node", { timeout_ms = 50 })
	end
	app:frames(10)
	expect(app:state("calls")).to_contain("open_path:s2:/etc/hosts.conf")
	expect(app:error()).to_be_nil()
end)

test("Command-click opens a web link outside; a plain click stays in the app", function()
	local app = setup()
	local url = "https://github.com/blankPen/Nia/pull/99"
	-- A plain click: the app's opener takes it, nothing goes outside.
	app:click(`role:link "{url}"`)
	app:frames(5)
	expect(app:state("calls")).to_contain(`opener:{url}`)
	expect(app:state("links_last")).to_be(`app:{url}`)
	expect(#app:opened()).to_be(0)
	-- With ⌘ held (the test host's clicks hold no keys: the fixture calls
	-- ds/links' click as a span's on_click is told them): the system's
	-- browser opens it (outside), the app's opener is not asked, and the
	-- href stays shut.
	local before = app:state("calls")
	app:set_state("test_click_url", url)
	app:set_state("test_click_cmd", true)
	app:command("link_click")
	app:frames(5)
	expect(app:state("calls")).to_be(before)
	expect(app:state("links_last")).to_be(`system:{url}`)
	-- A mail link goes to the system's mail app the same way, whatever
	-- "Open links in" says.
	app:set_state("test_open_links", "external")
	app:frames(5)
	app:set_state("test_click_url", "mailto:someone@example.com")
	app:command("link_click")
	app:frames(5)
	expect(app:state("calls")).to_be(before)
	expect(app:state("links_last")).to_be("system:mailto:someone@example.com")
	-- Under "Open links in" default browser, a plain click still opens
	-- outside through the href as before.
	app:click('role:link "https://github.com/zeronsh/example/pull/2"')
	app:frames(5)
	expect(app:opened()[1]).to_be("https://github.com/zeronsh/example/pull/2")
	expect(app:state("links_last")).to_be("system:https://github.com/zeronsh/example/pull/2")
	expect(app:error()).to_be_nil()
end)

test("Command-click opens a file link with the system's app; a plain click in the panel", function()
	local app = setup()
	-- A plain click: the panel (s2, at the line).
	app:click('role:link "src/a.rs:10"')
	app:frames(5)
	expect(app:state("calls")).to_contain("open_file:s2:src/a.rs:10")
	-- With ⌘ held: the link's click asks for the system's app (external),
	-- whose open_link runs open_external in the chat's folder and
	-- open_path outside it (the menu's Open in default app test above).
	app:set_state("test_click_cmd", false)
	app:set_state("test_click_file", "src/a.rs:10")
	app:command("file_click")
	app:frames(5)
	expect(app:state("calls")).to_contain("file_click:src/a.rs:10:panel")
	app:set_state("test_click_cmd", true)
	app:set_state("test_click_file", "/etc/hosts.conf")
	app:command("file_click")
	app:frames(5)
	expect(app:state("calls")).to_contain("file_click:/etc/hosts.conf:external")
	expect(app:error()).to_be_nil()
end)

test("an upload linked from another device is fetched and opened here", function()
	local app = mount("chat_fixture.luau")
	app:resize(1400, 1100)
	app:command("go_s2")
	app:command("session_on_box")
	app:frames(30)
	app:command("set_links")
	app:command("set_opener")
	app:command("uploads_turn")
	app:frames(30)
	local shot = "/Users/pz/.nia/workspace/uploads/8a5ac4ef-Clipboard_11.00.43_AM.png"
	local cached = "/Users/pz/.nia/picture-cache/9e97a72f-Clipboard_11.00.43_AM.png"
	app:click(`role:link "{shot}"`)
	app:frames(10)
	expect(app:state("calls")).to_contain(`attachment:s2:box:{shot}`)
	expect(app:state("calls")).to_contain(`open_file:s2:{cached}`)
	-- A file the other device can't read says so and opens nothing here.
	app:set_state("test_attachment_fails", true)
	app:frames(5)
	local before = app:state("calls")
	app:click(`role:link "{shot}"`)
	app:frames(10)
	local calls = app:state("calls")
	expect(string.sub(calls, 1, #before)).to_be(before)
	local added = string.sub(calls, #before + 1)
	expect(added).to_contain(`attachment:s2:box:{shot}`)
	expect(added).never.to_contain("open_file:")
	expect(app:has('~"That file is on another device"')).to_be(true)
	expect(app:error()).to_be_nil()
end)
