-- The Bots screens, from the sidebar's row: the page of their own opens
-- where the chats were, the chats step aside, and the way back is a step
-- back. On the shell in ui/shell_fixture.luau.

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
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
