-- The Bots in the sidebar: one fold above the projects holding every Bot's
-- main chat (its header folds them away, its "+" makes a Bot), and the row
-- under them that opens the tickets' board and the inbox. On the shell in
-- ui/shell_fixture.luau.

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

test("bots: a Bot's main chat stands in the Bots fold, ahead of the projects", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1" } } } :: any)
	app:frames(40)
	-- Its main chat, gathered above the projects it would otherwise stand in.
	expect(top(app, "Bots") < top(app, "Fix the build")).to_be(true)
	expect(top(app, "Fix the build") < top(app, "Atlas")).to_be(true)
	-- (A chat no Bot owns stays where its project puts it.)
	expect(top(app, "Write the docs") > top(app, "Atlas")).to_be(true)
end)

test("bots: the fold folds its Bots away, and the way back is the header", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1" } } } :: any)
	app:frames(40)
	expect(top(app, "Fix the build") > 0).to_be(true)
	app:click('#shell-sidebar >> "Bots"')
	app:frames(20)
	-- (Folded, its chats are away; the page is not opened — a fold, not a route.)
	expect(app:state("shell_route_path")).to_be("/")
end)

test("bots: one Bots section, whatever device its chats were started on", function()
	local app = open()
	app:set_state("bots", {
		state = "ready",
		bots = {
			{ id = "bot_1", name = "Keeper", homeChatId = "a1" },
			{ id = "bot_2", name = "Scribe", homeChatId = "b1" },
		},
	} :: any)
	app:frames(40)
	-- (The two chats run on different devices; the section stays one.)
	local heads = 0
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		if line:find(' button "Bots"', 1, true) then
			heads = heads + 1
		end
	end
	expect(heads).to_be(1)
	expect(top(app, "Fix the build") < top(app, "Atlas")).to_be(true)
	expect(top(app, "Ship the release") < top(app, "Atlas")).to_be(true)
end)
