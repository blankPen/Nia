-- Onboarding: a step at a time in setup's window (ds.Onboarding.Frame),
-- each step its own module with its footer, the numbered ones with their
-- dots. The way in is another device's pairing code (or none at all): the
-- look, the projects this Mac's agents have worked in, and the agents. You're
-- all set ends it. A device already in a group starts on the look.

local ds = require("@ds")
local Onboarding = ds.Onboarding
local state = require("@self/state")
local actions = require("@self/actions")
local signin = require("@self/signin")
local auth = require("@account/auth")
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
-- Pairing has been shown in this launch (signed out, or handed over).
local signin_seen = ui.state("signin_seen", false)

local STEPS: { [state.Step]: () -> Node } = {
	signin = function()
		-- A launch already in a group goes straight to the look: Pairing
		-- (its scene) isn't drawn while the engine is read, nor once it
		-- turns out paired, until the step moves on. Once shown (signed
		-- out, or the intro's hand-off, whose copy shows it), it stays as
		-- a pairing screen from it moves on.
		-- (Kept as state: a hot reload in the moment after a pairing, Pairing
		-- still standing, keeps it standing.)
		ui.effect(function()
			local s = auth.state:get()
			if s == "signed_out" or not arrived:get() then
				signin_seen:set(true)
			end
		end)
		local hidden = ui.computed(function(): boolean
			-- A pairing installation is signed in as itself from its first
			-- run; its Pairing stands until it is in a group (or skipped).
			if auth.pairing:get() then
				return arrived:get() and auth.paired:get()
			end
			local s = auth.state:get()
			local shown_once = signin_seen:get() or s == "signed_out" or not arrived:get()
			return not shown_once and s == "signed_in"
		end)
		return ui.show(function()
			return not hidden:get()
		end, signin.screen {
			on_skip = actions.skip_sign_in,
		})
	end,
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
	-- A launch that finds this device in a group (the engine says so) has no
	-- Pairing to show: on past it, as a pairing would go. Not while the intro
	-- hands over: its copy of this window, which has no engine, shows Pairing,
	-- and the two must match until it's gone; the step moves on as the window
	-- becomes yours.
	local skipped = false
	ui.effect(function()
		if skipped or auth.state:get() ~= "signed_in" or not arrived:get() then
			return
		end
		-- A pairing installation is signed in as itself before it pairs;
		-- setup waits for the group.
		if auth.pairing:get() and not auth.paired:get() then
			return
		end
		skipped = true
		ui.after(0, function()
			if state.step:peek() ~= "signin" then
				return
			end
			actions.paired()
		end)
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
			local build = STEPS[s] or STEPS.signin
			return build()
		end, {
			w_full = true,
			h_full = true,
			mode = "wait",
			enter = { opacity = { 0, 1 }, y = { 12, 0 }, blur = { 8, 0 }, duration = 420, ease = "outExpo" },
			exit = { opacity = 0, y = -8, duration = 160, ease = "inQuad" },
		}),
	}
end
