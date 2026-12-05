-- Onboarding's state. `step` is plain state, kept across hot reloads, so a
-- save shows the step being worked on; `NIA_ZGX_STEP` (through the host's
-- `onboarding.start`) picks where a launch starts.

export type Step = "signin" | "appearance" | "projects" | "providers" | "done"
export type Path = "signed_in" | "skipped"
export type Appearance = "system" | "dark" | "light"

local M = {}

-- The two ways through, in order: paired (the look, the projects this Mac's
-- agents have worked in, and the agents) and without a group (the same). Both
-- open on pairing and end on done. (The look is the one page a device
-- remembers: pairing is the identity, so there is no account to keep pages
-- on.)
M.PATHS = {
	signed_in = { "signin", "appearance", "projects", "providers", "done" },
	skipped = { "signin", "appearance", "projects", "providers", "done" },
} :: { [Path]: { Step } }

-- What each step asks as it opens: what a step asks the host as it opens is
-- asked once a visit, not again as a hot reload builds the step again.
M.PAGES = {
	appearance = true,
	projects = true,
	providers = true,
}
M.NEWS = {} :: { string }

-- The pages finished on this Mac.
M.device_done = ui.persist("onboarding_done", {} :: { [string]: boolean })
-- The pages finished before this run: the run opens on the first one left.
-- They stay in the path, so Back and Continue go through every step in order
-- from there, and the dots don't move. Taken once, as the run starts.
M.passed = ui.state("passed", {} :: { [string]: boolean })
-- `NIA_ZGX_REPLAY`: every page, as if none were finished.
M.replay = ui.shared("onboarding.replay", false):peek() == true

local start = ui.shared("onboarding.start", "signin"):peek() :: Step
M.step = ui.state("step", start)
-- Which way through: paired, or skipped at the pairing step.
M.path = ui.state("path", "skipped" :: Path)

-- Each time a step opens, a visit (screens/visits, as Settings' pages have
-- them): what a step asks the host is asked once a visit, not again as a hot
-- reload builds the step again.
local visits = require("@app/screens/visits").new("onboarding", function(): string?
	return M.step:get()
end)
M.visit = visits.visit
M.once_a_visit = visits.once
M.appearance = ui.persist("appearance", "system" :: Appearance)

-- The active path's steps.
function M.order(): { Step }
	return M.PATHS[M.path:get()]
end

-- Where a step stands among the numbered ones (all but sign-in; done is
-- the last), and how many there are: the dots. Nil for an unnumbered step.
function M.position(step: Step): (number?, number)
	local n: number? = nil
	local count = 0
	for _, s in M.PATHS[M.path:get()] do
		if s ~= "signin" then
			count += 1
			if s == step then
				n = count
			end
		end
	end
	return n, count
end

return M
