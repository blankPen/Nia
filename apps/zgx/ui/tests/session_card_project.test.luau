-- A session card's project line: its tile's two letters keep clear of the
-- tile's edges, and its project's name reads as a title (first letter
-- upper-cased, the stored name untouched). On the shell in
-- ui/shell_fixture.luau.

local SIDE = "#shell-sidebar"
local ORGANIZE = "screens/shell/sidebar.luau::shell_sidebar_organize"

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:set_state(ORGANIZE, "device")
	app:frames(40)
	return app
end

-- A text node under the sidebar: its x, y, width and height.
local function text_box(app: any, label: string): { number }?
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		if line:find(` text "{label}"`, 1, true) then
			local x, y, w, h = line:match(" (%d+),(%d+) (%d+)x(%d+)")
			if x then
				return { tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number }
			end
		end
	end
	return nil
end

test("a project's tile letters stay clear of its tile's edges, centred in it", function()
	local app = open()
	local letters = text_box(app, "AS")
	local name = text_box(app, "Atlas")
	expect(letters).never.to_be_nil()
	expect(name).never.to_be_nil()
	local lx, ly, lw, lh = letters[1], letters[2], letters[3], letters[4]
	local nx, ny, nw, nh = name[1], name[2], name[3], name[4]
	-- The tile is 16 square, a space (4) left of the name, centred in the
	-- where row (the name's own line).
	local right = nx - 4
	local left = right - 16
	local top = ny + (nh - 16) / 2
	expect(lx >= left + 2).to_be(true)
	expect(lx + lw <= right - 2).to_be(true)
	-- (Its box, a point lifted optically, stays inside the tile.)
	expect(ly >= top - 1).to_be(true)
	expect(ly + lh <= top + 16).to_be(true)
	-- (Its font leaves a margin instead of filling the tile: no wider than
	-- 11, no taller than 13.)
	expect(lw <= 11).to_be(true)
	expect(lh <= 13).to_be(true)
	-- (Centred in the tile, within a point.)
	expect(math.abs((lx + lw / 2) - (left + 8)) <= 1).to_be(true)
	expect(math.abs((ly + lh / 2) - (top + 8)) <= 1).to_be(true)
end)

test("a project's name on a card starts upper-cased; what's stored isn't touched", function()
	local app = open()
	expect(app:has(`{SIDE} >> role:text "Atlas"`)).to_be(true)
	app:command("fixture.lowercase_project")
	app:frames(40)
	expect(app:has(`{SIDE} >> role:text "Ai-code-review-workspace"`)).to_be(true)
	expect(text_box(app, "ai-code-review-workspace")).to_be_nil()
	-- (Its tile still takes the name's first and last letters.)
	expect(text_box(app, "AE")).never.to_be_nil()
end)
