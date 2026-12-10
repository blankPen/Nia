-- The transcript's ruler (ds/ruler.luau): a tick for each message sent, where
-- it stands in the conversation, and a click on one takes the transcript to
-- that message. On the chat page's fixture (ui/chat_fixture.luau, the engine
-- stubbed), whose session s1 is thirty questions with a reply each.

local function settle(app: any)
	app:frames(30)
end

local function open(app: any, id: string)
	app:command(`go_{id}`)
	settle(app)
end

-- The ticks the ruler keeps, by their message's index.
local function ticks(app: any): { number }
	local out = {}
	for index in app:tree():gmatch("#ruler%-tick%-(%d+)") do
		table.insert(out, tonumber(index) :: number)
	end
	return out
end

-- The ticks as they stand: the message's index, where the tick is, and how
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

test("the ruler keeps a tick for each question sent, and a click goes to it", function()
	local app = mount("chat_fixture.luau")
	app:resize(900, 700)
	open(app, "s1")
	expect(app:wait('~"Question number 30"', { timeout_ms = 2000 })).to_be(true)
	-- A tick a question (never a reply): the thirty of them, the last showing.
	local kept = ticks(app)
	expect(#kept > 0).to_be(true)
	expect(#kept <= 30).to_be(true)
	expect(app:has("#ruler-tick-1")).to_be(true)
	expect(app:has("#ruler-tick-2")).to_be(false)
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

	-- Up the conversation: the first question is in view, the last is not.
	app:click("#ruler-tick-1")
	settle(app)
	expect(app:wait('~"Question number 1:"', { timeout_ms = 2000 })).to_be(true)
	expect(app:has('~"Question number 30"')).to_be(false)
	-- And the tick they picked stands out -- the one they picked, not the
	-- one the view happens to be at.
	local longest, longest_at = 0, -1
	for _, r in ladder(app) do
		if r.w > longest then
			longest, longest_at = r.w, r.index
		end
	end
	expect(longest_at).to_be(1)
end)
