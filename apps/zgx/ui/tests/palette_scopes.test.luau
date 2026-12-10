-- One search card, three keys: ⌘K's everything, ⌘P's files, ⌘⇧P's settings
-- (screens/shell/palette hands the card the scope the shell keeps), and ⌘N's
-- projects, each row naming the machine it is on.

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1400, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:frames(20)
	return app
end

test("⌘K, ⌘P and ⌘⇧P are one card at three scopes", function()
	local app = open()
	app:command("shell.palette")
	app:frames(20)
	expect(app:state("shell_palette_open")).to_be(true)
	expect(app:state("shell_palette_scope")).to_be("all")
	-- (The same card, its scope moved: no closing and reopening.)
	app:command("shell.search_files")
	app:frames(20)
	expect(app:state("shell_palette_open")).to_be(true)
	expect(app:state("shell_palette_scope")).to_be("files")
	app:command("shell.search_settings")
	app:frames(20)
	expect(app:state("shell_palette_scope")).to_be("settings")
	-- (⌘K opens it on everything again.)
	app:command("shell.palette")
	app:frames(10)
	expect(app:state("shell_palette_open")).to_be(false)
	app:command("shell.palette")
	app:frames(20)
	expect(app:state("shell_palette_scope")).to_be("all")
end)

test("⌘N opens the card on the projects, each naming its machine", function()
	local app = open()
	app:command("shell.new_chat_in")
	app:frames(20)
	expect(app:state("shell_palette_open")).to_be(true)
	expect(app:state("shell_palette_start")).to_be("projects")
	-- (The projects' page, not the root: its own title.)
	expect(app:has(`#shell-palette >> "MacBook Pro"`)).to_be(true)
end)
