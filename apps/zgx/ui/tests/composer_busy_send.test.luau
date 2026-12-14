-- The send button's layer while the agent works (ds/composer): rested on, it
-- says the two ways a message can go (into the live turn, or parked for its
-- end), the one in use marked, and a pick sends the draft in the way picked.
-- On ui/chat_fixture.luau.

local function chat(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	app:command("go_s2")
	app:frames(20)
	return app
end

-- A turn running, and a draft to send with it (with a draft, the send
-- button is there: without one, the stop button takes its place).
local function working(): any
	local app = chat()
	app:command("delegating")
	app:frames(20)
	app:type('role:textbox "Message"', "hello")
	app:frames(20)
	return app
end

-- A row of the layer: whether it shows, and whether it is the one in use.
local function row(app: any, id: string): { shown: boolean, marked: boolean }
	local ok, text = pcall(function(): string
		return app:tree(id)
	end)
	if not ok then
		return { shown = false, marked = false }
	end
	local shown = string.find(text, "hidden", 1, true) == nil
	return {
		shown = shown,
		marked = shown and string.find(text, " checked", 1, true) ~= nil,
	}
end

test("rested on, the send button says what a message does while the agent works", function()
	local app = working()
	-- (The mode in use is the one the button says: into the turn.)
	expect(app:has('role:button "Send now"')).to_be(true)
	-- (Not rested on, no layer.)
	expect(app:has("#composer-busy-steer")).to_be(false)
	app:hover('role:button "Send now"')
	app:frames(20)
	-- (The two ways a message can go, the one in use marked.)
	expect(row(app, "#composer-busy-steer").shown).to_be(true)
	expect(row(app, "#composer-busy-steer").marked).to_be(true)
	expect(row(app, "#composer-busy-queue").shown).to_be(true)
	expect(row(app, "#composer-busy-queue").marked).to_be(false)
end)

test("a pick sends the draft in the way picked", function()
	local app = working()
	app:hover('role:button "Send now"')
	app:frames(20)
	app:click("#composer-busy-queue")
	app:frames(30)
	expect(app:state("calls")).to_contain("busy:queue")
	-- (The way picked is the one in use afterwards: the button says so.)
	app:type('role:textbox "Message"', "more")
	app:frames(20)
	expect(app:has('role:button "Queue"')).to_be(true)
end)

test("the layer waits for the pointer, and goes when the turn ends", function()
	local app = working()
	-- (Rested on, it takes a moment to come: a brush past is not a stay.)
	app:hover('role:button "Send now"')
	app:frames(5)
	expect(app:has("#composer-busy-steer")).to_be(false)
	app:frames(20)
	expect(app:has("#composer-busy-steer")).to_be(true)
	-- (A turn over: nothing to steer into, so the layer goes.)
	app:command("delegating_done")
	app:frames(30)
	expect(row(app, "#composer-busy-steer").shown).to_be(false)
	-- (And the button says what it does when nothing is running.)
	expect(app:has('role:button "Send message"')).to_be(true)
end)
