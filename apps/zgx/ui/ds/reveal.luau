-- Something shown or hidden in place, changing the room it takes smoothly
-- rather than jumping: a form's extra fields when a choice calls for them,
-- an editor opened under its row, a chooser under its button. The content
-- stays mounted while it folds away and leaves the tree once it is gone
-- (`ui.show`), so what is hidden takes no room, no gap and no Tab stop.
--
-- `Reveal { open = state, … }`: `open` a boolean, a state or a function.
-- Height only travels with motion allowed; with motion reduced it lands at
-- once. Width changes (a narrower window rewrapping the words) follow the
-- content without a jump.
--
-- (kubai-layout-shift 1c/1j: conditional fields reveal with animated
-- height; kubai-elastic-entrances 2g: the height eases out, the content
-- fades in a beat later.)

local control = require("@self/control")
local motion = require("@self/motion")

export type Props = {
	-- Whether what it holds shows (a boolean, state or function).
	open: any,
	-- How long opening takes; closing is the short exit move.
	duration: number?,
	-- What it holds, as children (`Reveal { open = …, field }`).
	[number]: Child,
}

local OPEN_MS = 240
-- (Its fade starts a step behind the height, as an accordion's line does.)
local FADE_DELAY_MS = 40
local FADE_MS = 180

return ui.component(function(props: Props): Node
	local function wanted(): boolean
		return control.value(props.open) == true
	end
	local duration = props.duration or OPEN_MS
	local tall = ui.use_state(0)
	local h = ui.use_state(0)
	local ink = ui.use_state(1)
	-- (Mounted from the start when open at first build: a dialog opening
	-- with its extra fields already asked for does not grow from nothing.)
	local shown = ui.use_state(wanted())
	local first = wanted()
	local was_open = false
	local opening: any = nil
	local fading: any = nil
	local closing: any = nil
	local forget: any = nil

	local function stop_runs()
		if opening then
			opening:cancel()
			opening = nil
		end
		if fading then
			fading:cancel()
			fading = nil
		end
		if closing then
			closing:cancel()
			closing = nil
		end
		if forget then
			forget()
			forget = nil
		end
	end

	ui.on_cleanup(stop_runs)

	ui.effect(function()
		local want = wanted()
		local goal = if want then tall:get() else 0
		stop_runs()
		if want and not shown:peek() then
			shown:set(true)
		end
		if want then
			if goal <= 0 then
				-- (Waiting for the first measure of what it holds.)
				was_open = true
				return
			end
			if first then
				first = false
				was_open = true
				h:set(goal)
				ink:set(1)
				return
			end
			if was_open and math.abs(h:peek() - goal) < 0.5 then
				return
			end
			was_open = true
			if motion.reduced_now() then
				h:set(goal)
				ink:set(1)
				return
			end
			local fresh = h:peek() < 1
			opening = anime.animate(h, { value = goal, duration = duration, ease = motion.ENTER_EASE })
			if fresh then
				-- (Words follow the height, a beat behind it.)
				ink:set(0)
				fading = anime.animate(ink, { value = 1, duration = FADE_MS, ease = "out(3)", delay = FADE_DELAY_MS })
			elseif ink:peek() < 1 then
				fading = anime.animate(ink, { value = 1, duration = motion.FADE, ease = "out(3)" })
			end
			return
		end
		if not was_open then
			return
		end
		was_open = false
		if motion.reduced_now() then
			h:set(0)
			ink:set(0)
			shown:set(false)
			return
		end
		closing = anime.animate(h, { value = 0, duration = motion.EXIT_MS, ease = "in(2)" })
		fading = anime.animate(ink, { value = 0, duration = 100, ease = "in(2)" })
		forget = ui.after(motion.EXIT_MS + 40, function()
			forget = nil
			if not wanted() then
				shown:set(false)
			end
		end)
	end)

	-- (What it holds is a column of its own so its natural height can be
	-- read, at full width, while the box round it clips it to the animated
	-- height.)
	local inner: { any } = {
		w_full = true,
		shrink = 0,
		on_resize = function(size: { w: number, h: number })
			tall:set(size.h)
		end,
	}
	local n = 0
	for _, child in ipairs(props) do
		n += 1
		inner[n] = child
	end
	if props.body then
		n += 1
		inner[n] = props.body
	end

	return ui.show(function(): boolean
		return shown:get()
	end, ui.column {
		w_full = true,
		shrink = 0,
		h = function(): number
			return h:get()
		end,
		overflow = "hidden",
		opacity = function(): number
			return ink:get()
		end,
		ui.column(inner),
	})
end)
