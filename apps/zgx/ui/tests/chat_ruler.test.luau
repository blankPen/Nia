-- The transcript's ruler (ds/ruler.luau): a tick for each message sent, a
-- window of them at a time, and a click on one takes the transcript to that
-- message. On the chat page's fixture (ui/chat_fixture.luau, the engine
-- stubbed), whose session s1 is thirty questions with a reply each -- so
-- the ticks stand on the odd rows (a question's row, never a reply's).

local function settle(app: any)
	app:frames(30)
end

local function open(app: any, id: string)
	app:command(`go_{id}`)
	settle(app)
end

-- The ticks the ruler keeps, by their message's row.
local function ticks(app: any): { number }
	local out = {}
	for index in app:tree():gmatch("#ruler%-tick%-(%d+)") do
		table.insert(out, tonumber(index) :: number)
	end
	return out
end

-- The ticks as they stand: the message's row, where the tick is, and how
-- long it is.
local function ladder(app: any): { { index: number, y: number, w: number } }
	local out = {}
	for index, y, w in app:tree():gmatch("#ruler%-tick%-(%d+)%s+[%d%.]+,([%d%.]+)%s+(%d+)x") do
		table.insert(out, { index = tonumber(index) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number })
	end
	return out
end

-- A node's own box, where the tree has one.
local function box_of(app: any, id: string): { x: number, y: number, w: number, h: number }?
	local line = app:tree():match("[^\n]*#" .. id:gsub("%-", "%%-") .. "[^\n]*")
	if not line then
		return nil
	end
	local x, y, w, h = line:match("([%d%.]+),([%d%.]+)%s+(%d+)x(%d+)")
	if not x then
		return nil
	end
	return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
end

test("a chat with one question shows no ruler", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	-- s2 is one question and a reply: one tick, and no ladder to walk.
	open(app, "s2")
	expect(app:wait('~"Hello there"', { timeout_ms = 2000 })).to_be(true)
	expect(#ticks(app)).to_be(0)
end)

test("the ruler shows a window of ticks, and a click goes to one", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	open(app, "s1")
	expect(app:wait('~"Question number 30"', { timeout_ms = 2000 })).to_be(true)

	-- A window of them at a time (24), never the whole conversation.
	local kept = ticks(app)
	expect(#kept).to_be(24)
	-- The window sits around the one being read: the newest is shown.
	expect(kept[#kept]).to_be(59)
	expect(kept[1]).to_be(13)

	-- Arrows at the ends: the conversation runs on past the window.
	expect(app:has("#ruler-earlier")).to_be(true)
	expect(app:has("#ruler-later")).to_be(false)

	-- The strip is the ladder's own box, not the whole column beside the
	-- conversation: the pointer's room is where the ticks are.
	local strip = box_of(app, "transcript-ruler")
	local transcript = box_of(app, "transcript")
	expect(strip ~= nil).to_be(true)
	expect(transcript ~= nil).to_be(true)
	if strip and transcript then
		expect(strip.h < transcript.h).to_be(true)
		expect(strip.y > transcript.y).to_be(true)
	end

	-- The ladder: even steps down the strip, one tick longer than the rest
	-- (the message the view is at).
	local rungs = ladder(app)
	expect(#rungs > 1).to_be(true)
	local step = rungs[2].y - rungs[1].y
	expect(step > 0).to_be(true)
	local longer = 0
	for _, r in rungs do
		if r.w > 9 then
			longer += 1
		end
	end
	local even = true
	for i, r in rungs do
		if i > 1 and math.abs(r.y - rungs[i - 1].y - step) > 0.5 then
			even = false
		end
	end
	expect(even).to_be(true)
	expect(longer).to_be(1)

	-- A click on a tick goes to that message.
	app:click("#ruler-tick-13")
	settle(app)
	expect(app:wait('~"Question number 7:"', { timeout_ms = 2000 })).to_be(true)
	-- And the tick they picked stands out -- the one they picked, not the
	-- one the view happens to be at.
	local longest, longest_at = 0, -1
	for _, r in ladder(app) do
		if r.w > longest then
			longest, longest_at = r.w, r.index
		end
	end
	expect(longest_at).to_be(13)
	-- The ladder follows the tick picked: it stands around it now, and the
	-- messages after it run past the window.
	local after = ticks(app)
	expect(after[1]).to_be(1)
	expect(after[#after]).to_be(47)
	expect(app:has("#ruler-later")).to_be(true)
	expect(app:has("#ruler-earlier")).to_be(false)

	-- An arrow turns the ladder to the messages after.
	app:click("#ruler-later")
	settle(app)
	local turned = ticks(app)
	expect(turned[1]).to_be(13)
	expect(#turned).to_be(24)

	-- A drag walks it: pulled down, it shows the messages before.
	app:drag("#ruler-tick-13", "#ruler-tick-27")
	settle(app)
	local dragged = ticks(app)
	expect(#dragged).to_be(24)
	expect(dragged[1] < turned[1]).to_be(true)
end)
