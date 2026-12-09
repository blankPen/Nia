-- The Bots screens, from the sidebar's row: the page of their own opens
-- where the chats were, the chats step aside, and the way back is a step
-- back. On the shell in ui/shell_fixture.luau.

local SIDE = "#shell-sidebar"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

local function shows(app: any, label: string): boolean
	return app:has(`{SIDE} >> role:button "{label}"`)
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

test("bots: the sidebar's row opens the Bots page, where the chats were", function()
	local app = open()
	app:click('#shell-sidebar >> "Bots"')
	app:frames(20)
	expect(app:state("shell_route_path")).to_be("/bots/bots")
	-- (The page is there, in the chats' place: the chats themselves are put
	-- away, not drawn over it.)
	expect(app:has("#shell-bots")).to_be(true)
	expect((app:tree("#shell-page"):match("[^\n]+")) :: string).to_contain(" hidden")
end)

test("bots: a Bot's chats stand under it, ahead of the projects", function()
	local app = open()
	app:set_state("bots", { state = "ready", bots = { { id = "bot_1", name = "Keeper", homeChatId = "a1" } } } :: any)
	app:set_state("bot_tickets", { state = "ready", tickets = { { id = "tk-1", botId = "bot_1", workerChatId = "b1" } } } :: any)
	app:frames(40)
	-- Its main chat and its worker under it, ahead of every project.
	expect(shows(app, "Keeper")).to_be(true)
	expect(top(app, "Keeper") < top(app, "Fix the build")).to_be(true)
	expect(top(app, "Fix the build") < top(app, "Ship the release")).to_be(true)
	expect(top(app, "Ship the release") < top(app, "Atlas")).to_be(true)
	-- (A chat no Bot owns stays where its project puts it.)
	expect(top(app, "Write the docs") > top(app, "Atlas")).to_be(true)
end)
