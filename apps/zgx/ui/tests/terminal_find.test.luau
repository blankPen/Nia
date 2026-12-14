-- Find in a terminal (screens/panel/terminal_find): ⌘F on a terminal whose
-- view has the keyboard opens a bar over it; typing asks the terminal to
-- search for what's typed, Enter and the arrows step through its matches,
-- and Escape ends the search and gives the keyboard back. On the panel in
-- ui/panel_fixture.luau, whose terminal stands in for zgx's and notes what
-- it's asked (`test_term_calls`), and whose `test.find` asks the panel as
-- the shell does.

local BAR = 'role:toolbar "Find in terminal"'

local function open_terminal(): any
	local app = mount("panel_fixture.luau")
	app:resize(900, 640)
	app:frames(10)
	expect(app:error()).to_be_nil()
	expect(app:wait("#panel-empty", { timeout_ms = 15000 })).to_be(true)
	app:click("#panel-open-terminal")
	expect(app:wait("#stub-terminal", { timeout_ms = 15000 })).to_be(true)
	app:frames(5)
	-- (The keyboard in it: what a person clicking the terminal does.)
	app:click("#stub-terminal")
	app:frames(5)
	return app
end

local function said(app: any): string
	return app:state("test_term_calls") or ""
end

local function said_it(app: any, what: string): boolean
	return said(app):find(what, 1, true) ~= nil
end

test("⌘F on a terminal opens its find bar over it, the keyboard given to its field", function()
	local app = open_terminal()
	expect(app:has(BAR)).to_be(false)
	app:command("test.find")
	expect(app:state("test_find_in_terminal")).to_be("true")
	expect(app:wait(BAR, { timeout_ms = 15000 })).to_be(true)
	-- (The keyboard taken from the terminal, for the field.)
	expect(said_it(app, "blur:tab1")).to_be(true)
	expect(app:error()).to_be(nil)
end)

test("typing searches the terminal; Enter and the arrows step; Escape ends it", function()
	local app = open_terminal()
	app:command("test.find")
	expect(app:wait(BAR, { timeout_ms = 15000 })).to_be(true)
	app:type('role:textbox "Find"', "error")
	app:frames(5)
	-- (Each change replaces the last search.)
	expect(said_it(app, "bind:search:error")).to_be(true)
	app:key("Enter")
	app:frames(3)
	expect(said_it(app, "bind:navigate_search:next")).to_be(true)
	app:key("shift+Enter")
	app:frames(3)
	expect(said_it(app, "bind:navigate_search:previous")).to_be(true)
	app:key("Escape")
	app:frames(3)
	expect(said_it(app, "bind:end_search")).to_be(true)
	expect(app:has(BAR)).to_be(false)
	expect(app:error()).to_be(nil)
end)

test("with its bar open, ⌘F stays the terminal's: the field's keyboard back, no second bar", function()
	local app = open_terminal()
	app:command("test.find")
	expect(app:wait(BAR, { timeout_ms = 15000 })).to_be(true)
	-- (The field has the keyboard now, not the terminal: the bar is still
	-- the one the app's Find means.)
	app:command("test.find")
	app:frames(3)
	expect(app:state("test_find_in_terminal")).to_be("true")
	local count = 0
	for _ in app:tree():gmatch("toolbar \"Find in terminal\"") do
		count += 1
	end
	expect(count).to_be(1)
	expect(app:error()).to_be(nil)
end)
