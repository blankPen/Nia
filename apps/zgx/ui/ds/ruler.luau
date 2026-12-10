-- The conversation's ruler: a short tick down the transcript's trailing edge
-- for each of the person's own messages, in the order they were sent, and a
-- click that takes the view to the one under the pointer.
--
-- The ticks are a ladder, even: one for each message, the same distance from
-- the one before it, so the shape of a conversation reads at a glance and no
-- two ticks ever crowd each other. When there are more messages than the
-- strip holds, some are thinned (every few messages one is kept -- the first,
-- the newest and the one being read always), so the ladder stays even
-- however long the conversation runs. A short ladder stands in the strip's
-- middle, near the middle of the reading, rather than spread over it.
--
-- The one the view is at (the message under the view's middle) has a longer
-- tick: the one being read. Resting, the ticks are quiet gray; the pointer
-- on the strip lights them all (it can be used); the tick under the pointer
-- is longer still, and a card beside it says what its message says (a few
-- lines at most, an ellipsis for the rest). A press scrolls there.
--
-- The moves are eased: a tick grows and shrinks as the pointer passes it, and
-- the card fades in with it and out when the pointer leaves.
--
-- It stands beside the scrollbar, not on it: the rail's strip is the
-- window's edge (ds/rail: 10 wide), the ticks just inside that, so neither
-- steals the other's pointer.
--
-- `Ruler { marks, current, track, on_pick }`: `marks` is a function of the
-- person's messages in order (`{ index, at, text }`: its row, how far into
-- the conversation it starts, what it says), `current` the row the view is
-- at, `track` how tall the list is, and `on_pick` takes a row and scrolls
-- there.
local motion = require("@self/motion")

export type Mark = {
	index: number,
	at: number,
	text: string,
}

export type Props = {
	marks: () -> { Mark },
	current: (() -> number?)?,
	-- The tick the person picked (clicked): it stands out while they are
	-- there, whatever else the view is at.
	selected: (() -> number?)?,
	track: (() -> number) | State<number>,
	on_pick: (index: number) -> (),
	id: string?,
}

-- The strip's room, just inside the scrollbar's (ds/rail's HIT).
local INSET = 10
-- The strip's width (the room its pointer has), and a tick's length: at rest
-- (the strip quiet), lit (the pointer on the strip), and the longer one (the
-- one being read, or the one under the pointer) in each.
local STRIP, TICK, LONG, LIT, LONG_LIT = 16, 9, 12, 12, 16
local TICK_H = 2
-- How close to a tick the pointer has to be to be on it.
local SLOP = 8
-- How far apart the ticks stand (the least, the most), and how far the strip's
-- ends keep off them. Close together: a ladder of short rungs, not a scatter.
local MIN_GAP, MAX_GAP, END = 7, 11, 8
-- The card: its most, how far it stands off the ticks, and what it holds.
local CARD_W, CARD_GAP, CARD_CHARS = 420, 4, 400
-- How long a move takes: a tick's length, a fade.
local MOVE, FADE = 140, 120

-- How far up the strip is, whether it is a function or a state.
local function read(value: (() -> number) | State<number>): number
	return if type(value) == "function" then (value :: any)() else (value :: any):get()
end

-- All the whitespace a message's words hold, one space: a card's lines wrap
-- their own, and a truth's line breaks would each start a new one.
local function one_line(text: string): string
	local clean = string.gsub(text, "%s+", " ")
	clean = string.gsub(clean, "^ ", "")
	clean = string.gsub(clean, " $", "")
	if #clean <= CARD_CHARS then
		return clean
	end
	local last = utf8.offset(clean, CARD_CHARS + 1) or #clean + 1
	return string.sub(clean, 1, last - 1) .. "…"
end

-- What the strip's ladder holds: the messages thinned so no two ticks stand
-- closer than MIN_GAP, and where each stands -- even, in the strip's middle.
--
-- `{ { index, at, text, y, current } }`, in the order they were sent.
local function ladder(marks: { any }, current: number?, span: number): { any }
	if #marks == 0 or span <= 0 then
		return {}
	end
	-- How many the strip holds, and which of them (evenly) it keeps: the
	-- first, every `take`th, and never the newest or the one being read out.
	local most = math.max(1, math.floor(span / MIN_GAP) + 1)
	local take = if #marks > most then math.ceil(#marks / most) else 1
	local kept: { any } = {}
	local kept_at: { [number]: boolean } = {}
	local function keep(mark: any)
		if kept_at[mark.index] then
			return
		end
		kept_at[mark.index] = true
		kept[#kept + 1] = mark
	end
	for i = 1, #marks, take do
		keep(marks[i])
	end
	keep(marks[#marks])
	for _, mark in marks do
		if mark.index == current then
			keep(mark)
			break
		end
	end
	table.sort(kept, function(a: any, b: any): boolean
		return a.index < b.index
	end)
	-- (One tick is no ladder: nothing to walk along.)
	if #kept <= 1 then
		return {}
	end
	-- The ladder's shape: the same gap between every two, as far apart as
	-- the strip reads best, and the whole of it in the strip's middle.
	-- (Whole points: a ladder whose rungs sit on pixels halves itself into
	-- two-pixel steps on none of them, and the eye reads the wobble.)
	local gap = if #kept > 1 then math.max(MIN_GAP, math.floor(math.clamp(span / (#kept - 1), MIN_GAP, MAX_GAP))) else 0
	local height = gap * (#kept - 1)
	local first = math.max(END, math.floor(math.min(span - END - height, (span - height) / 2) + 0.5))
	local out = {}
	for i, mark in kept do
		out[i] = {
			index = mark.index,
			at = mark.at,
			text = mark.text,
			y = first + gap * (i - 1),
		}
	end
	return out
end

-- How long a tick is: the one being read, or the one under the pointer,
-- longer; the strip lit (the pointer on it) a little longer than at rest.
local function length_of(tick: any, hovered: number?, lit: boolean, chosen: number?): number
	local picked = hovered == tick.index or chosen == tick.index
	if lit then
		return if picked then LONG_LIT else LIT
	end
	return if picked then LONG else TICK
end

-- A tick's color: quiet at rest, brighter on a lit strip, brightest for the
-- one being read or under the pointer.
local function color_of(tick: any, hovered: number?, lit: boolean, chosen: number?): string
	-- (The one under the pointer, brightest; the one picked or being read, a
	-- step above the rest; the rest, quiet at rest and a step up when the
	-- strip is lit.)
	if hovered == tick.index then
		return "$text.primary"
	end
	if chosen == tick.index then
		return if lit then "$text.primary" else "$text.secondary"
	end
	return if lit then "$text.secondary" else "$text.tertiary"
end

return ui.component(function(props: Props): Node
	local hovered = ui.use_state(nil :: number?)
	local inside = ui.use_state(false)

	-- Where the ladder stands, and which tick the pointer is on (one of them,
	-- and it is inside SLOP of it): the nearest, its own row's.
	local ticks = ui.computed(function(): { any }
		return ladder(props.marks(), if props.current then props.current() else nil, read(props.track))
	end)

	-- The ladder's own box: the strip is only as tall as the ticks, so the
	-- pointer's room is the ladder and not the whole column beside it.
	local bounds = ui.computed(function(): { first: number, height: number }
		local rungs = ticks:get()
		if #rungs == 0 then
			return { first = 0, height = 0 }
		end
		return { first = rungs[1].y, height = rungs[#rungs].y - rungs[1].y + TICK_H }
	end)

	local function tick_at(index: number?): any?
		if index == nil then
			return nil
		end
		for _, tick in ticks:get() do
			if tick.index == index then
				return tick
			end
		end
		return nil
	end

	-- The card's own height, once it has one (its top centers it on its tick).
	local card = ui.ref()
	local function card_h(): number
		if card.current then
			return (card :: any).height or 0
		end
		return 0
	end

	-- (One tick is no ladder: nothing to walk along.)
	local function shown(): boolean
		return #ticks:get() > 1
	end

	local function lit(): boolean
		return inside:get()
	end

	-- The tick that stands out: the one the person picked, or -- while
	-- there is none -- the one being read.
	local function chosen(): number?
		if props.selected then
			local picked = props.selected()
			if picked ~= nil then
				return picked
			end
		end
		if props.current then
			return props.current()
		end
		return nil
	end

	-- The tick under the pointer's row (or nothing), from where the pointer is
	-- in the strip: the nearest of them within SLOP, its own center.
	local function find(local_y: number): number?
		local best, best_gap = nil, SLOP + 1
		local first = bounds:get().first
		for _, tick in ticks:get() do
			local gap = math.abs(local_y - (tick.y - first + TICK_H / 2))
			if gap <= best_gap then
				best, best_gap = tick.index, gap
			end
		end
		return best
	end

	return ui.div {
		id = props.id,
		absolute = true,
		top = function(): number
			return bounds:get().first
		end,
		right = INSET,
		h = function(): number
			return bounds:get().height
		end,
		w = STRIP,
		-- (Nothing to take when there is nothing to show.)
		pointer_events = function(): string
			return if shown() then "auto" else "none"
		end,
		opacity = function(): number
			return if shown() then 1 else 0
		end,
		cursor = function(): string
			return if hovered:get() then "pointer" else "default"
		end,
		on_hover = function(is_inside: boolean)
			inside:set(is_inside)
			if not is_inside then
				hovered:set(nil)
			end
		end,
		-- (Where the pointer is in here, the strip's own coordinates: its
		-- move reports are the window's.)
		on_pointer_move = function(event: any)
			local hit = find(event.local_y or event.y or 0)
			if hit ~= hovered:peek() then
				hovered:set(hit)
			end
		end,
		-- (Where the press is, not where the pointer was last heard: a
		-- press of its own says where it landed.)
		on_press = function(event: any)
			local hit = find(event.local_y or event.y or 0) or hovered:peek()
			if hit then
				hovered:set(hit)
				props.on_pick(hit)
			end
		end,
		-- The ticks: a ladder down the strip's middle.
		ui.each(ticks, function(tick: any): Node
			-- (A tick's length is eased: it grows as the pointer comes to it,
			-- and shrinks away as it goes.)
			local length = motion.tween(ui.computed(function(): number
				return length_of(tick, hovered:get(), lit(), chosen())
			end), { duration = MOVE, ease = "outQuad" })
			-- (The strip's own width, with the tick centred in it: the tick
			-- grows and shrinks about its middle, the way a rung of a ladder
			-- does, and the ladder stays one column.)
			return ui.row {
				absolute = true,
				top = function(): number
					return ui.raw(tick.y - bounds:get().first, "the message's place in the ladder")
				end,
				left = 0,
				w = STRIP,
				h = TICK_H,
				justify = "center",
				pointer_events = "none",
				aria_hidden = true,
				ui.div {
					-- (One for a test, or a person reading it: its row, its
					-- place, its message.)
					id = `ruler-tick-{tick.index}`,
					w = length,
					h = TICK_H,
					rounded = "$radius.full",
					bg = function(): string
						return color_of(tick, hovered:get(), lit(), chosen())
					end,
				},
			}
		end, { key = function(tick: any): number
			return tick.index
		end }),
		-- The card, beside the tick under the pointer: its message's words,
		-- a few lines of them (an ellipsis for the rest), and the tick's
		-- own middle.
		ui.div {
			ref = card,
			absolute = true,
			-- (To the tick's left, over the page: the strip is too narrow
			-- for it, and it must not hide the ticks it describes.)
			right = STRIP + CARD_GAP,
			w = CARD_W,
			top = function(): number
				local tick = tick_at(hovered:get())
				if tick == nil then
					return 0
				end
				-- (Centred on its tick: the card may reach past the ladder's
				-- own ends, and the strip lets it.)
				return tick.y - bounds:get().first - card_h() / 2
			end,
			px = "$space.3",
			py = "$space.2",
			rounded = "$radius.lg",
			bg = "$nia.menu.solid",
			border = 1,
			border_color = "$border.subtle",
			shadow = "$nia.menu.shadow",
			-- (A card that fades in and out: the pointer leaving takes it.)
			opacity = motion.tween(ui.computed(function(): number
				return if hovered:get() ~= nil then 1 else 0
			end), { duration = FADE, ease = "outQuad" }),
			pointer_events = "none",
			ui.text {
				function(): string
					local tick = tick_at(hovered:get())
					return if tick then one_line(tick.text) else ""
				end,
				wrap = true,
				lines = 4,
				color = "$text.primary",
				text_size = "$font.size.md",
			},
		},
	}
end)
