-- The conversation's ruler: a short tick down the transcript's trailing edge
-- for each of the person's own messages, in the order they were sent, and a
-- click that takes the view to the one under the pointer.
--
-- Only so many ticks at a time: the strip holds at most WINDOW of them, the
-- ones near the message being read. When the conversation runs on past that,
-- an arrow stands at the ladder's ends: a click turns the ladder to the
-- messages before or after, and a drag -- the ladder held down and pulled --
-- walks it that way, a tick at a time.
--
-- The ticks are a ladder, even: the same distance from one to the next, so
-- the shape of a stretch of conversation reads at a glance and no two ticks
-- ever crowd each other. The ladder stands in the strip's middle, near the
-- middle of the reading.
--
-- The one the view is at (the message under the view's middle) has a longer
-- tick: the one being read. Resting, the ticks are quiet gray and the one
-- picked or being read is white, so it reads at a glance.
--
-- The pointer on the strip lights them all, and the tick under it is the
-- widest: the ones near it less so, the far ones back to their rest -- a
-- wave, easing along as the pointer moves. A card beside the pointer's tick
-- says what its message says (a few lines at most, an ellipsis for the rest).
-- A press scrolls there.
--
-- It stands beside the scrollbar, not on it: the rail's strip is the
-- window's edge (ds/rail: 10 wide), the ticks just inside that, so neither
-- steals the other's pointer.
--
-- `Ruler { marks, current, selected, track, on_pick }`: `marks` is a function
-- of the person's messages in order (`{ index, at, text }`: its row, how far
-- into the conversation it starts, what it says), `current` the row the view
-- is at, `selected` the row the person picked, `track` how tall the list is,
-- and `on_pick` takes a row and scrolls there.
local motion = require("@self/motion")
local Icon = require("@self/icon")
local locale = require("@self/locale")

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
-- The strip's width (the room the wave has) and a tick's length: at rest (the
-- wave's trough), under the pointer (the wave's crest), and the one picked or
-- being read.
local STRIP, REST, PEAK, CHOSEN = 30, 9, 20, 14
local TICK_H = 2
-- How close to a tick the pointer has to be to be on it.
local SLOP = 8
-- How far apart the ticks stand.
local GAP = 11
-- How far the strip's ends keep off the ladder.
local END = 8
-- The wave: how quickly a tick goes back to its rest as the pointer moves
-- away from it. (A curve, not a line: a straight fall reads as a step.)
local SIGMA = 2.4
-- How many ticks the strip holds at once, and how many an arrow turns it by.
local WINDOW, PAGE = 24, 8
-- The arrows at the ladder's ends: how tall they are, how far they stand off.
local ARROW_H, ARROW_GAP = 14, 3
-- How far the pointer has to move for a press to be a drag, not a press.
local DRAG_SLOP = 4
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

return ui.component(function(props: Props): Node
	local hovered = ui.use_state(nil :: number?)
	local inside = ui.use_state(false)
	-- The ladder's own place, when the person turns it (an arrow, a drag):
	-- the first tick shown, and the message it was turned for.
	local turned = ui.use_state(nil :: { at: number?, first: number }?)
	-- A press: where it landed, and the window as it was then.
	local press = ui.use_state(nil :: { y: number, first: number }?)

	local all = ui.computed(function(): { any }
		return props.marks()
	end)

	-- The tick that stands out: the one the person picked, or -- while there
	-- is none -- the one being read.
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

	-- Where a message sits among the person's messages: its place in the
	-- ladder, counting from the oldest.
	local function place(index: number?): number?
		if index == nil then
			return nil
		end
		for i, mark in all:get() do
			if mark.index == index then
				return i - 1
			end
		end
		return nil
	end

	-- The window: which of the messages the strip shows at once (at most
	-- WINDOW of them), and the first of them.
	local function window(): { first: number, count: number, total: number }
		local total = #all:get()
		local count = math.min(WINDOW, total)
		local most = math.max(0, total - count)
		local at = chosen()
		local was = turned:get()
		local first: number
		if was ~= nil and was.at == at then
			-- (Where the person turned it, until the one being read moves.)
			first = was.first
		else
			-- (Around the one being read, or around the newest when there is
			-- none.)
			local here = place(at)
			local anchor = if here then here else total - 1
			first = anchor - math.floor((count - 1) / 2)
		end
		return { first = math.clamp(first, 0, most), count = count, total = total }
	end

	-- The ladder: the window's ticks, even, in the strip's middle.
	--
	-- `{ { index, at, text, y } }`, in the order they were sent.
	local ticks = ui.computed(function(): { any }
		local marks = all:get()
		local win = window()
		local span = read(props.track)
		-- (One tick is no ladder: nothing to walk along.)
		if win.count <= 1 or span <= 0 then
			return {}
		end
		-- (Whole points: a ladder whose rungs sit on pixels halves itself
		-- into two-pixel steps on none of them, and the eye reads the wobble.)
		local height = GAP * (win.count - 1)
		local first = math.max(END, math.floor((span - height) / 2 + 0.5))
		local out = {}
		for i = 1, win.count do
			local mark = marks[win.first + i]
			out[i] = {
				index = mark.index,
				at = mark.at,
				text = mark.text,
				y = first + GAP * (i - 1),
			}
		end
		return out
	end)

	-- The strip's own box: the ladder, and the arrows that stand off its
	-- ends when the conversation runs on past the window.
	local pad = ui.computed(function(): { top: number, h: number, up: boolean, down: boolean }
		local rungs = ticks:get()
		if #rungs == 0 then
			return { top = 0, h = 0, up = false, down = false }
		end
		local win = window()
		local ladder_top = rungs[1].y
		local ladder_h = rungs[#rungs].y - rungs[1].y + TICK_H
		local up = win.first > 0
		local down = win.first + win.count < win.total
		local above = if up then ARROW_H + ARROW_GAP else 0
		local below = if down then ARROW_H + ARROW_GAP else 0
		return {
			top = ladder_top - above,
			h = ladder_h + above + below,
			up = up,
			down = down,
		}
	end)

	-- (One tick is no ladder: nothing to walk along.)
	local function shown(): boolean
		return #ticks:get() > 1
	end

	local function lit(): boolean
		return inside:get()
	end

	-- The tick under the pointer's row (or nothing), from where the pointer is
	-- in the strip: the nearest of them within SLOP, its own center.
	local function find(local_y: number): number?
		local best, best_gap = nil, SLOP + 1
		local top = pad:get().top
		for _, tick in ticks:get() do
			local gap = math.abs(local_y - (tick.y - top + TICK_H / 2))
			if gap <= best_gap then
				best, best_gap = tick.index, gap
			end
		end
		return best
	end

	-- How many ticks' worth of distance two ticks are (the ladder is even, so
	-- the distance in rows is the distance in ticks).
	local function apart(one: any, other: any): number
		return math.abs(one.y - other.y) / GAP
	end

	-- How long a tick is: the wave under the pointer (the crest the longest,
	-- the ones near it shorter, the far ones back to their rest), and the one
	-- picked or being read never shorter than it is.
	local function width_of(tick: any, hovered: number?, lit: boolean, chosen: number?): number
		local is_chosen = chosen == tick.index
		if hovered == nil then
			return if is_chosen then CHOSEN else REST
		end
		local under = nil
		for _, other in ticks:get() do
			if other.index == hovered then
				under = other
				break
			end
		end
		if under == nil then
			return if is_chosen then CHOSEN else REST
		end
		-- (A curve, not a line: the fall is quicker near the crest and
		-- levels off away from it, so the wave reads as one.)
		local fall = math.exp(-((apart(tick, under) / SIGMA) ^ 2))
		local width = REST + (PEAK - REST) * fall
		if is_chosen then
			width = math.max(width, CHOSEN)
		end
		return width
	end

	-- A tick's color: quiet at rest, brighter on a lit strip, brightest for
	-- the one being read, picked or under the pointer.
	local function color_of(tick: any, hovered: number?, lit: boolean, chosen: number?): string
		if hovered == tick.index or chosen == tick.index then
			return "$text.primary"
		end
		return if lit then "$text.secondary" else "$text.tertiary"
	end

	-- The ladder's place, when the person turns it: the window holds where
	-- they left it, until the one being read moves on.
	local function turn_to(first: number)
		local win = window()
		local most = math.max(0, win.total - win.count)
		turned:set({ at = chosen(), first = math.clamp(first, 0, most) })
	end

	-- Whether a press landed on one of the arrows (they are their own
	-- buttons; a press on one is not a drag of the ladder).
	local function on_arrow(local_y: number): boolean
		local p = pad:get()
		if p.up and local_y <= ARROW_H then
			return true
		end
		if p.down and local_y >= p.h - ARROW_H then
			return true
		end
		return false
	end

	-- An arrow at one end of the ladder: it turns the ladder to the messages
	-- before or after the ones shown.
	local function arrow(id: string, name: string, up: boolean, label: string): Node
		return ui.div {
			id = id,
			absolute = true,
			left = 0,
			top = function(): number
				return if up then 0 else pad:get().h - ARROW_H
			end,
			w = STRIP,
			h = ARROW_H,
			justify = "center",
			items = "center",
			color = "$text.tertiary",
			role = "button",
			label = label,
			cursor = "pointer",
			on_press = function()
				local win = window()
				turn_to(win.first + (if up then -PAGE else PAGE))
			end,
			Icon { name = name, size = 12 },
		}
	end

	-- The tick of a row, of the ladder (the card's subject).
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

	return ui.div {
		id = props.id,
		absolute = true,
		top = function(): number
			return pad:get().top
		end,
		right = INSET,
		h = function(): number
			return pad:get().h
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
			if hovered:get() ~= nil then
				return "pointer"
			end
			return if inside:get() then "grab" else "default"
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
			local y = event.local_y or event.y or 0
			-- (A pull walks the ladder: the pointer up shows the messages
			-- after, down the ones before.)
			local held = press:peek()
			if held then
				local dy = y - held.y
				if math.abs(dy) >= DRAG_SLOP then
					turn_to(held.first - math.floor(dy / GAP + 0.5))
					return
				end
			end
			local hit = find(y)
			if hit ~= hovered:peek() then
				hovered:set(hit)
			end
		end,
		-- (Where the press is, not where the pointer was last heard: a
		-- press of its own says where it landed.)
		on_press = function(event: any)
			local y = event.local_y or event.y or 0
			if on_arrow(y) then
				return
			end
			press:set({ y = y, first = window().first })
		end,
		on_release = function(event: any)
			local held = press:peek()
			press:set(nil)
			if held == nil then
				return
			end
			local y = event.local_y or event.y or 0
			if math.abs(y - held.y) >= DRAG_SLOP then
				-- (A drag, not a press: it walked the ladder instead.)
				return
			end
			local hit = find(y) or hovered:peek()
			if hit then
				hovered:set(hit)
				-- (The ladder follows the tick picked: it is the one being
				-- read now.)
				turned:set(nil)
				props.on_pick(hit)
			end
		end,
		-- The arrows: at the ladder's ends, when the conversation runs on
		-- past the window.
		ui.show(function(): boolean
			return pad:get().up
		end, arrow("ruler-earlier", "arrow-up", true, locale.t("ds.ruler.earlier"))),
		ui.show(function(): boolean
			return pad:get().down
		end, arrow("ruler-later", "arrow-down", false, locale.t("ds.ruler.later"))),
		-- The ticks: a ladder down the strip's middle.
		ui.each(ticks, function(tick: any): Node
			-- (A tick's length is eased: it grows as the pointer comes to it,
			-- and shrinks away as it goes.)
			local length = motion.tween(ui.computed(function(): number
				return width_of(tick, hovered:get(), lit(), chosen())
			end), { duration = MOVE, ease = "outQuad" })
			-- (The strip's own width, with the tick centred in it: the tick
			-- grows and shrinks about its middle, the way a rung of a ladder
			-- does, and the ladder stays one column.)
			return ui.row {
				absolute = true,
				top = function(): number
					return ui.raw(tick.y - pad:get().top, "the message's place in the ladder")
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
				return tick.y - pad:get().top - card_h() / 2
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
