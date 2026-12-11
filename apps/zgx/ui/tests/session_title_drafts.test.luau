-- The top bar's title (a chat alone: its project, a slash, its name) and the
-- words left on the new chat's page.
--
-- The name is the window title's, so it takes no drag of its own and a click
-- on it does nothing; a double click renames the chat in place (Enter keeps
-- the name, Escape leaves it, an empty one is no rename). A new chat, from a
-- chat showing, switches the title over to its own instead of opening a tab
-- beside the chat's. And the words typed on the new page, left with it, are a
-- draft in the sidebar: the page comes back empty, the draft comes back to it.
-- On the shell in ui/shell_fixture.luau.

local SIDE = "#shell-sidebar"
local NAME = "#session-title-name"
local EDIT = "#session-title >> role:textbox"
local MESSAGE = 'role:textbox "Message"'

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	return app
end

local function row(title: string): string
	return `{SIDE} >> role:button "{title}"`
end

local function open_chat(app: any, title: string)
	app:click(row(title))
	app:frames(40)
end

-- Where the window is: a chat's id, or "/" for the new chat.
local function at(app: any): string
	return app:state("shell_route_path")
end

local function said(app: any): string
	return app:state("calls") or ""
end

test("a chat alone's name is the window title's, and a click on it does nothing", function()
	local app = open()
	open_chat(app, "Fix the build")
	expect(at(app)).to_be("/session/a1")
	expect(app:has(NAME)).to_be(true)
	app:click(NAME)
	app:frames(20)
	-- (No edit, and nowhere moved to.)
	expect(app:has(EDIT)).to_be(false)
	expect(at(app)).to_be("/session/a1")
end)

test("a double click on the title's name renames the chat in place", function()
	local app = open()
	open_chat(app, "Fix the build")
	app:double_click(NAME)
	app:frames(20)
	expect(app:has(EDIT)).to_be(true)
	app:fill(EDIT, "Renamed here")
	app:key("Enter")
	app:frames(20)
	-- (The engine's rename: the chat's own title, as the sidebar's rename does.)
	expect(said(app)).to_contain("rename:a1:Renamed here")
	expect(app:has(EDIT)).to_be(false)
end)

test("Escape leaves the title as it was, and so does an empty one", function()
	local app = open()
	open_chat(app, "Fix the build")
	app:double_click(NAME)
	app:frames(20)
	app:fill(EDIT, "Never mind")
	app:key("Escape")
	app:frames(20)
	expect(said(app)).never.to_contain("rename:a1:")
	expect(app:text(NAME)).to_be("Fix the build")
	-- (Emptied: the name it had stays — the engine's own title isn't the
	-- person's to empty.)
	app:double_click(NAME)
	app:frames(20)
	app:fill(EDIT, "  ")
	app:key("Enter")
	app:frames(20)
	expect(said(app)).never.to_contain("rename:a1:")
	expect(app:text(NAME)).to_be("Fix the build")
end)

test("a new chat switches the title over instead of opening a tab beside it", function()
	local app = open()
	open_chat(app, "Fix the build")
	expect(app:has("#session-tab-a1")).to_be(true)
	app:click(row("New chat"))
	app:frames(40)
	expect(at(app)).to_be("/")
	-- (The chat's tab is the new chat's title now: one tab, not two.)
	expect(app:has("#session-tab-a1")).to_be(false)
	expect(app:has("#session-tab-new-chat")).to_be(true)
end)

test("the words left on the new page are a draft in the sidebar; the page comes back empty", function()
	local app = open()
	expect(at(app)).to_be("/")
	app:type(MESSAGE, "Half a thought")
	app:frames(20)
	open_chat(app, "Fix the build")
	expect(app:has(row("Half a thought"))).to_be(true)
	app:click(row("New chat"))
	app:frames(40)
	expect(app:text(MESSAGE)).to_be("")
end)

test("a draft comes back to the new page, its words with it, its card kept where it was", function()
	local app = open()
	app:set_state("chat_project", "atlas")
	app:frames(20)
	app:type(MESSAGE, "Half a thought")
	app:frames(20)
	open_chat(app, "Fix the build")
	app:click(row("Half a thought"))
	app:frames(40)
	expect(at(app)).to_be("/")
	expect(app:text(MESSAGE)).to_be("Half a thought")
	expect(app:state("chat_project")).to_be("atlas")
	-- (Its card stays: the page holds its words, and the draft is still there
	-- to come back to (typed into, it's written back into the card).)
	expect(app:has(row("Half a thought"))).to_be(true)
end)

test("a draft opened on the page and left again keeps its one card, now saying what it says", function()
	local app = open()
	app:type(MESSAGE, "Half a thought")
	app:frames(20)
	open_chat(app, "Fix the build")
	app:click(row("Half a thought"))
	app:frames(40)
	app:type(MESSAGE, " and a bit more")
	app:frames(20)
	open_chat(app, "Fix the build")
	app:frames(40)
	-- (One card, saying the words as they were left — not a copy of them.)
	expect(app:has(row("Half a thought and a bit more"))).to_be(true)
	expect(app:has(row("Half a thought"))).to_be(false)
	app:click(row("Half a thought and a bit more"))
	app:frames(40)
	expect(at(app)).to_be("/")
	expect(app:text(MESSAGE)).to_be("Half a thought and a bit more")
end)

test("a draft's row offers no Archive under the pointer: it isn't a chat to put away", function()
	local app = open()
	app:type(MESSAGE, "Half a thought")
	app:frames(20)
	open_chat(app, "Fix the build")
	expect(app:has(row("Half a thought"))).to_be(true)
	-- (A chat's row does, so the pointer finding none is the draft's own.)
	app:hover(row("Ship the release"))
	app:frames(20)
	expect(app:has(`{row("Ship the release")} >> role:button "Archive"`)).to_be(true)
	app:hover(row("Half a thought"))
	app:frames(20)
	expect(app:has(`{row("Half a thought")} >> role:button "Archive"`)).to_be(false)
end)

test("a draft can be thrown away from its menu", function()
	local app = open()
	app:type(MESSAGE, "Never mind")
	app:frames(20)
	open_chat(app, "Fix the build")
	expect(app:has(row("Never mind"))).to_be(true)
	app:right_click(row("Never mind"))
	app:frames(20)
	app:click('role:menuitem "Delete draft"')
	app:frames(20)
	expect(app:has(row("Never mind"))).to_be(false)
end)
