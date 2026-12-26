-- The Bots in the sidebar, as Orca keeps them: a line of their own above the
-- projects saying "Bots", a "+" at its right that makes a Bot, and under it
-- each Bot's card (its face, its name, a line of what it is for). Choosing a
-- card opens that Bot's main chat, which is not listed again below.
--
-- And the row under them that opens the tickets' board and the inbox. On the
-- shell in ui/shell_fixture.luau.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

-- Where a row stands (its top), by its label.
local function top(app: any, label: string): number
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		if line:find(` button "{label}"`, 1, true) then
			return tonumber(line:match(" %-?%d+,(%-?%d+) ")) :: number
		end
	end
	error(`no "{label}" in the sidebar`)
end

test("bots: the tickets' row opens the board, where the chats were", function()
	local app = open()
	app:click('#shell-sidebar >> "Tickets"')
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/bots/board")
	-- (The page is there, in the chats' place: the chats themselves are put
	-- away, not drawn over it.)
	expect(app:has("#shell-bots")).to_be(true)
	expect((app:tree("#shell-page"):match("[^\n]+")) :: string).to_contain(" hidden")
end)

test("bots: a Bot is a card above the projects, and its chat is not listed twice", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1" } } } :: any)
	app:frames(40)
	-- (Its card stands above the projects; its chat is that card's, not a row
	-- of Atlas's.)
	expect(top(app, "Keeper") < top(app, "Atlas")).to_be(true)
	expect(app:tree(SIDE):find(' button "Fix the build"', 1, true)).to_be(nil)
	-- (A chat no Bot owns stays where its project puts it.)
	expect(top(app, "Write the docs") > top(app, "Atlas")).to_be(true)
end)

test("bots: the Bots line folds its cards away, and the way back is the line", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1" } } } :: any)
	app:frames(40)
	expect(top(app, "Keeper") > 0).to_be(true)
	app:click('#shell-sidebar >> "Bots"')
	app:frames(20)
	-- (Folded, its cards are away; the page is not opened — a fold, not a route.)
	expect(app:state("shell_route_path")).to_be("/")
	expect(app:tree(SIDE):find(' button "Keeper"', 1, true)).to_be(nil)
end)

test("bots: one Bots block, empty or not", function()
	local app = open()
	-- (The engine has answered: there are none.)
	app:set_state("bots", { state = "ready", bots = {} } :: any)
	app:frames(40)
	-- (No Bot yet: the line and the way in are there all the same.)
	expect(top(app, "Bots") > 0).to_be(true)
	expect(app:tree(SIDE):find("No Bots yet", 1, true) ~= nil).to_be(true)
end)

test("bots: a Bot's main chat shared from another device stays out of the sessions", function()
	local app = open()
	-- (No local Bots list: the chat alone says it is a Bot's.)
	app:set_state("bots", { state = "ready", bots = {} } :: any)
	app:command("fixture.remote_bot_chat")
	app:frames(40)
	expect(app:tree(SIDE):find(' button "Remote keeper"', 1, true)).to_be(nil)

	-- (The shared Bot is listed in the Bots module beside the local one, says
	-- which device it lives on, and its card opens its main chat.)
	app:set_state("bots", { state = "ready", bots = {
		{ id = "bot_1", name = "Keeper", homeChatId = "a1" },
		{ id = "bot_remote", name = "Remote keeper", homeChatId = "rb1", deviceId = "box", avatar = "preset:orbit" },
	} } :: any)
	app:frames(40)
	-- (Its card is the one row for it: the name and where it lives read as
	-- the card's label, and there is no second row for the chat below.)
	expect(app:tree(SIDE):find(' button "Remote keeper From devbox"', 1, true) ~= nil).to_be(true)
	expect(select(2, app:tree(SIDE):gsub(' button "Remote keeper', ""))) .to_be(1)
end)

test("bots: a main chat warns when context is nearly full, and other chats never do", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = {
		{ id = "bot_1", name = "Keeper", homeChatId = "a1", contextRotatePercent = 80 },
	} } :: any)
	app:set_state("fixture.chats", {
		a1 = { session = { id = "a1", state = "ready", title = "Fix the build", device = "mac", cwd = "/work/atlas", context = 0.5 } },
		a2 = { session = { id = "a2", state = "ready", title = "Write the docs", device = "mac", cwd = "/work/atlas", context = 0.99 } },
	} :: any)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Keeper"')
	app:frames(30)
	expect(app:tree()).never.to_contain("This chat is almost out of context")
	-- (Under the threshold: no prompt.)
	expect(app:tree()).never.to_contain("Switch to a new chat")
	-- (At the threshold: the non-blocking prompt and its button.)
	app:set_state("fixture.chats", {
		a1 = { session = { id = "a1", state = "ready", title = "Fix the build", device = "mac", cwd = "/work/atlas", context = 0.85 } },
		a2 = { session = { id = "a2", state = "ready", title = "Write the docs", device = "mac", cwd = "/work/atlas", context = 0.99 } },
	} :: any)
	app:frames(30)
	expect(app:tree()).to_contain("This chat is almost out of context")
	expect(app:tree()).to_contain("Switch to a new chat")
	-- (An ordinary chat over the same usage gets no prompt.)
	app:click('#shell-sidebar >> role:button "Write the docs"')
	app:frames(30)
	expect(app:tree()).never.to_contain("This chat is almost out of context")
end)

test("bots: the main chat title names Nia instead of the project", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1", avatar = "preset:orbit" } } } :: any)
	app:set_state("fixture.chats", {
		a1 = { session = { id = "a1", state = "ready", title = "Fix the build", device = "mac", cwd = "/work/atlas" } },
	} :: any)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Keeper"')
	app:frames(30)
	expect(app:tree()).to_contain("Nia / Main chat")
	expect(app:error()).to_be(nil)
end)

-- A Bot's main chat names itself on the card's head (its face and
-- "Nia / Main chat"): the conversation starts under that line, as an
-- ordinary chat's starts under the tab strip, so nothing is laid over the
-- first words.
local function rect(app: any, target: string): { x: number, y: number, w: number, h: number }
	local first = string.match(app:tree(target), "[^\n]+") or ""
	local x, y, w, h = string.match(first, " (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
	if not x then
		error(`no box for "{target}"`)
	end
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

local function rect_line(app: any, pattern: string): { x: number, y: number, w: number, h: number }
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(pattern, 1, true) then
			local x, y, w, h = line:match(" (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	error(`no line "{pattern}"`)
end

test("bots: the main chat's head leaves its line above the conversation", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1", avatar = "preset:orbit" } } } :: any)
	app:set_state("fixture.chats", {
		a1 = { session = { id = "a1", state = "ready", title = "Fix the build", device = "mac", cwd = "/work/atlas" } },
	} :: any)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Keeper"')
	app:frames(30)
	local page = rect(app, "#shell-page")
	local head = rect(app, "#session-header")
	local title = rect(app, "#page-title")
	local transcript = rect(app, "#transcript")
	local said = rect_line(app, 'text "This is a1"')
	expect(transcript.y >= head.y + head.h).to_be(true)
	expect(said.y >= title.y + title.h).to_be(true)
	expect(transcript.y + transcript.h <= page.y + page.h).to_be(true)
	-- (An ordinary chat is as it was: its transcript starts at the card's top.)
	app:set_state("fixture.chats", {
		a1 = { session = { id = "a1", state = "ready", title = "Fix the build", device = "mac", cwd = "/work/atlas" } },
		a2 = { session = { id = "a2", state = "ready", title = "Write the docs", device = "mac", cwd = "/work/atlas" } },
	} :: any)
	app:frames(30)
	app:click('#shell-sidebar >> role:button "Write the docs"')
	app:frames(30)
	local plain = rect(app, "#transcript")
	expect(plain.y <= page.y + 1).to_be(true)
	expect(plain.y < transcript.y).to_be(true)
	expect(app:error()).to_be(nil)
end)
