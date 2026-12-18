-- Settings' compact transcript while a reply is still streaming: its work
-- group is folded from the start (not only once the reply ends), and a
-- thought inside folds to one line instead of four. Opening either by hand
-- is remembered (GROUPS_CHOSEN / CALLS_OPEN), and with compact off the live
-- group stays open as before.

local LINE = 20
local BUTTON = 20
local ROOM = BUTTON + 6

local function box(app: any, pattern: string): (number, number, number, number)
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(pattern, 1, true) then
			local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
			return tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number
		end
	end
	error(`nothing like {pattern}`)
end

local function show_all(app: any): number?
	local n = app:tree():match('button "Show all (%d+) lines"')
	return if n then tonumber(n) else nil
end

local function clip_height(app: any, first_words: string): number
	local _, top = box(app, `text "{first_words}`)
	local _, b_y, _, b_h = box(app, 'button "Show')
	return b_y + b_h - ROOM - top
end

local function settle(app: any)
	app:frames(30)
end

local function live_chat()
	local app = mount("chat_fixture.luau")
	app:resize(960, 700)
	app:command("go_s2")
	settle(app)
	app:command("thinking_turn")
	settle(app)
	return app
end

test("compact mode folds a live work group while streaming; opening it is remembered", function()
	local app = live_chat()
	-- Compact off: live work is open, as before.
	expect(app:has('role:button ~"Thought process"')).to_be(true)
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	-- Compact on, still streaming: the group folds to its summary.
	app:set_state("settings_compact_transcript", true)
	settle(app)
	expect(app:has('role:button ~"Thought process"')).to_be(true)
	expect(app:has('~"Weighing the parser first."')).to_be(false)
	-- The user opens it by hand: their choice is remembered.
	app:click('role:button ~"Thought process"')
	settle(app)
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	local chosen = app:state("activity_groups_chosen")
	expect(chosen["th1:g:th"]).to_be(true)
	-- Their choice outranks the default: still open with compact toggled off
	-- and on again.
	app:set_state("settings_compact_transcript", false)
	settle(app)
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	app:set_state("settings_compact_transcript", true)
	settle(app)
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	-- Closing it by hand is remembered too.
	app:click('role:button ~"Thought process"')
	settle(app)
	expect(app:has('~"Weighing the parser first."')).to_be(false)
	expect(app:state("activity_groups_chosen")["th1:g:th"]).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("compact mode folds a live thought to one line; Show all opens it", function()
	local app = live_chat()
	app:command("thought_grows")
	settle(app)
	app:set_state("settings_compact_transcript", true)
	settle(app)
	-- The live group is folded first; open it by hand.
	expect(app:has('~"Weighing the parser first."')).to_be(false)
	app:click('role:button ~"Thought process"')
	settle(app)
	-- Inside, the thought folds to one line, not four.
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	local n = show_all(app)
	expect(n ~= nil).to_be(true)
	expect((n :: number) > 4).to_be(true)
	expect(clip_height(app, "Weighing the parser first.")).to_be(LINE)
	-- Show all: the whole thought, Show fewer folds it back to one line.
	app:click('role:button ~"Show all"')
	settle(app)
	expect(app:has('role:button "Show fewer lines"')).to_be(true)
	expect(show_all(app)).to_be(nil)
	expect(clip_height(app, "Weighing the parser first.") > LINE + LINE).to_be(true)
	app:click('role:button "Show fewer lines"')
	settle(app)
	expect(show_all(app)).to_be(n)
	expect(clip_height(app, "Weighing the parser first.")).to_be(LINE)
	expect(app:error()).to_be_nil()
end)

test("compact off: a live group stays open and its thought folds at four lines", function()
	local app = live_chat()
	app:command("thought_grows")
	settle(app)
	-- Compact off: the group is open and the thought folds at four lines.
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	expect(show_all(app) ~= nil).to_be(true)
	expect(clip_height(app, "Weighing the parser first.")).to_be(4 * LINE)
	-- Turn compact on and back off: the default returns to open.
	app:set_state("settings_compact_transcript", true)
	settle(app)
	expect(app:has('~"Weighing the parser first."')).to_be(false)
	app:set_state("settings_compact_transcript", false)
	settle(app)
	expect(app:has('~"Weighing the parser first."')).to_be(true)
	expect(clip_height(app, "Weighing the parser first.")).to_be(4 * LINE)
	expect(app:error()).to_be_nil()
end)
