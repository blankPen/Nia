-- A segmented control: one of a few options, in a filled track with a flat
-- thumb that springs to the chosen one, each segment as wide as its label
-- (the thumb taking the chosen one's place and width). For a choice of two or three
-- that sits beside other controls (a title bar's), where a switch needs a
-- label to say what it means.
-- `Segmented { value = state, options = { { value = false, label = "Light" }, { value = true, label = "Dark" } } }`.

-- (A label may be a message, `ui.t`, drawn as it is.)
export type Option = { value: any, label: string | Message | () -> string, icon: Icon.Name? }
export type Props = {
	value: State<any>,
	options: { Option },
	-- Each segment's width, if they should all be one (equal, so the thumb's
	-- travel is even); else each as wide as its label.
	segment: number?,
	-- The track's height (26 by default; the composer's footer keeps its
	-- chips one height, and this is one of them).
	h: number?,
	-- The segments show their icons alone, their labels foregone: for a
	-- control short of room, whose options are told apart by their marks
	-- (the composer's checkout switch, one word or the other).
	icon_only: boolean | (() -> boolean)?,
	-- The whole width it's given, shared equally by its segments (a
	-- dialog's choice across its column). Otherwise the track is exactly as
	-- wide as its segments, wherever it stands: a column that stretches its
	-- children never leaves room past the last one, so the thumb sits the
	-- same inset from every edge of the track.
	fill: boolean?,
	-- The track's id (its thumb's: `<id>-thumb`), for what measures them.
	id: string?,
	-- What assistive technology calls the group.
	label: Label?,
}

local H = 26
-- The track's corner (the thumb's is this less its inset).
local TRACK_RADIUS = "$radius.md"-- A segment's ink: the chosen one's full; the others quieter, coming up
-- under the pointer. On the segment, so its label takes it (a hover there
-- can restyle it; a colour on the label itself couldn't). Focused from the
-- keys, zgx's control ring, inset.
local motion = require("@self/motion")
local control = require("@self/control")
local Icon = require("@self/icon")

local recipe = ui.variants {
	base = {
		cursor = "pointer",
		rounded = "$radius.sm",
		focus = { outline = 1, outline_offset = -1, outline_color = "$focus.ring" },
	},
	variants = {
		chosen = {
			[true] = { color = "$text.primary" },
			[false] = { color = "$text.secondary", hover = { color = "$text.primary" } },
		},
	},
	defaults = { chosen = false },
}

return ui.component(function(props: Props): Node
	local value = props.value
	local fixed = props.segment
	-- The track's height (26 unless the caller says otherwise: the
	-- composer's footer keeps every one of its chips the same height).
	local h = props.h or H
	-- Whether the segments show their icons alone (a caller may say so as
	-- it changes: a control short of room).
	local function icon_only(): boolean
		local v = props.icon_only
		if type(v) == "function" then
			return (v :: () -> boolean)()
		end
		return v == true
	end
	-- The thumb's inset in its track.
	local PAD = ui.theme.get("nia.space.hair") :: number
	local index = ui.computed(function(): number
		local v = value:get()
		for i, option in props.options do
			if option.value == v then
				return i - 1
			end
		end
		return 0
	end)
	-- What a segment says: its label, or (a control short of room) its
	-- icon alone, the label foregone.
	local function label_of(option: Option): Node
		local text = ui.text {
			option.label,
			text_size = "$font.size.sm",
			weight = "$font.weight.medium",
		}
		if not option.icon then
			return text
		end
		return ui.show(icon_only, Icon { name = option.icon, size = 14 }, text)
	end
	local segments: { Node } = {}
	local refs: { any } = {}
	for _, option in props.options do
		local function chosen(): boolean
			return value:get() == option.value
		end
		local ref = ui.ref()
		table.insert(refs, ref)
		table.insert(
			segments,
			ui.div {
				ref = ref,
				role = "radio",
				-- (What it says, for a reader: the label's own words, even
				-- where a short track shows the icon alone.)
				label = if type(option.label) == "string"
					then option.label
					elseif typeof(option.label) == "MessageUd" then (option.label :: any):get()
					else nil,
				checked = chosen,
				focusable = true,
				variants = recipe { chosen = chosen },
				w = if props.fill then nil else fixed,
				-- (Filling: equal shares, from nothing, whatever each says.)
				grow = if props.fill then 1 else nil,
				basis = if props.fill then 0 else nil,
				min_w = if props.fill then 0 else nil,
				px = if fixed or props.fill then nil else "$space.3",
				shrink = if props.fill then 1 else 0,
				h_full = true,
				items = "center",
				justify = "center",
				on_click = function()
					value:set(option.value)
				end,
				on_key = function(e)
					if e.key == " " or e.key == "Enter" then
						value:set(option.value)
						return true
					end
					return false
				end,
				label_of(option),
			}
		)
	end
	-- Each segment's laid out width, where the chosen one starts, and
	-- whether they have widths yet (the thumb waits for them, so it doesn't
	-- spring in from nothing as the control opens).
	local function width(i: number): number
		return refs[i].width or 0
	end
	local function measured(): boolean
		for i in refs do
			if width(i) <= 0 then
				return false
			end
		end
		return true
	end
	local SPRING: SpringOptions = { stiffness = 380, damping = 30 }
	local track: ContainerProps = {
		role = "radiogroup",
		id = props.id,
		label = props.label,
		h = h,
		shrink = 0,
		-- Its width: the column's (filling), else its segments' and its
		-- inset each side, so nothing stretches it past them.
		w_full = props.fill or nil,
		w = if props.fill
			then nil
			elseif fixed then fixed * #props.options + PAD * 2
			else function(): number?
				if not measured() then
					return nil
				end
				local sum = PAD * 2
				for i in refs do
					sum += width(i)
				end
				return sum
			end,
		-- The thumb's containing block. It sits in a `ui.show`'s wrapper, so
		-- without this it places against the nearest `relative` ancestor
		-- outside (a FilesPane's box), not this track.
		relative = true,
		bg = "$nia.secondary.bg",
		-- The thumb, under the labels: flat, the selected wash alone (as a
		-- sidebar's selected row); concentric with the track (its radius less
		-- the inset).
		ui.show(
			measured,
			function(): Node
				-- Built once the segments have their widths: the thumb's
				-- springs then start where they land (its width, its
				-- place), so it doesn't grow in from nothing as the control
				-- opens (nor again when a reload rebuilds it).
				--
				-- Its width is the chosen segment's. Where the segments share
				-- the track's width (filling) or have one of their own (a
				-- fixed width), that width is the layout's, and the thumb
				-- takes it as it is: a spring there would make it lag the
				-- segment it stands on (and play that lag again after a
				-- reload rebuilds the control). Where the segments are as
				-- wide as their labels, the width changes with the choice,
				-- and the thumb glides to it.
				local function thumb_w(): number
					return width(index:get() + 1)
				end
				return ui.div {
					id = if props.id then `{props.id}-thumb` else nil,
					absolute = true,
					left = PAD,
					top = PAD,
					h = h - PAD * 2,
					rounded = ui.raw(control.nest(TRACK_RADIUS, PAD), "the track's corner less the thumb's inset: concentric"),
					bg = "$nia.segmented.thumb",
					w = if fixed or props.fill
						then ui.computed(thumb_w)
						else motion.spring(ui.computed(thumb_w), SPRING),
					x = motion.spring(ui.computed(function(): number
						local x = 0
						for i = 1, index:get() do
							x += width(i)
						end
						return x
					end), SPRING),
				}
			end
		),
		table.unpack(segments),
	}
	control.contain(track, { radius = TRACK_RADIUS, inset = "$nia.space.hair" })
	return ui.row(track)
end)
