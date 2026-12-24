-- Onboarding: a step at a time in setup's window (ds.Onboarding.Frame),
-- each step its own module with its footer, the numbered ones with their
-- dots. The way through is the look, the projects this Mac's agents have
-- worked in, and the agents. You're all set ends it. Pairing with other
-- devices is in Settings → Devices.

local ds = require("@ds")
local motion = require("@ds/motion")
local Onboarding = ds.Onboarding
local state = require("@self/state")
local actions = require("@self/actions")
local appearance = require("@self/appearance")
local projects = require("@self/projects")
local providers = require("@self/providers")
local done = require("@self/done")

-- The ways back and on. (The dots are the frame's, drawn once over every
-- step, so a step draws none of its own.)
local function nav(_step: state.Step): { [string]: any }
	return { on_back = actions.back, on_continue = actions.next }
end

-- While the intro hands over (the host's `onboarding.arrived` false), the
-- window holds opaque: the intro's copy of it, drawn over it, has no glass
-- under it, and the two must match until the copy goes.
local arrived = ui.shared("onboarding.arrived", true)
-- A run opened once (a hot reload keeps the step it was on).
local begun = ui.state("onboarding_run_begun", false)

local STEPS: { [state.Step]: () -> Node } = {
	appearance = function()
		return appearance(nav("appearance") :: any)
	end,
	projects = function()
		return projects(nav("projects") :: any)
	end,
	providers = function()
		return providers(nav("providers") :: any)
	end,
	done = function()
		return done(nav("done") :: any)
	end,
}


return function(): Node
	-- A launch opens on the first page not finished here (unless the host
	-- named one).
	ui.effect(function()
		if begun:get() or state.fixed_start then
			return
		end
		begun:set(true)
		actions.start_run()
	end)
	-- The scheme chosen, from the start and as it's picked (Make it yours
	-- sets it; every step is seen in it).
	ui.effect(function()
		actions.apply_scheme(state.appearance:get())
	end)
	return Onboarding.Frame {
		opaque = function()
			return not arrived:get()
		end,
		steps = {
			count = function(): number
				local _, count = state.position(state.step:get())
				return count
			end,
			current = function(): number?
				local n = state.position(state.step:get())
				return n
			end,
		},
		ui.presence(state.step, function(s: state.Step)
			local build = STEPS[s] or STEPS.appearance
			return build()
		end, {
			w_full = true,
			h_full = true,
			mode = "wait",
			enter = motion.transition { opacity = { 0, 1 }, y = { 8, 0 }, duration = 260, ease = motion.ENTER_EASE },
			exit = motion.transition { opacity = 0, y = -8, duration = motion.EXIT_MS, ease = "in(2)" },
		}),
	}
end
