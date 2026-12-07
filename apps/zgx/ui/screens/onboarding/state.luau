-- Onboarding's state. `step` is plain state, kept across hot reloads, so a
-- save shows the step being worked on; `NIA_ZGX_STEP` (through the host's
-- `onboarding.start`) picks where a launch starts.

export type Step = "appearance" | "projects" | "providers" | "done"
export type Appearance = "system" | "dark" | "light"

local M = {}

-- The way through, in order: the look, the projects this Mac's agents have
-- worked in, and the agents. It ends on done. (Pairing is in Settings →
-- Devices; setup itself has no account to ask for.)
M.ORDER = { "appearance", "projects", "providers", "done" } :: { Step }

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
-- `NIA_ZGX_REPLAY`: every page, as if none were finished.
M.replay = ui.shared("onboarding.replay", false):peek() == true

-- Whether the host named the step to open on (NIA_ZGX_STEP): then the run
-- opens there, not on the first page left.
M.fixed_start = ui.shared("onboarding.start", ""):peek() ~= ""
local start = ui.shared("onboarding.start", "appearance"):peek() :: Step
-- (A step an earlier version started on, "signin": the look, now.)
if not table.find(M.ORDER, start) then
	start = "appearance"
end
M.step = ui.state("step", start)
if not table.find(M.ORDER, M.step:peek()) then
	M.step:set("appearance")
end

-- Each time a step opens, a visit (screens/visits, as Settings' pages have
-- them): what a step asks the host is asked once a visit, not again as a
-- hot reload builds the step again.
local visits = require("@app/screens/visits").new("onboarding", function(): string?
	return M.step:get()
end)
M.visit = visits.visit
M.once_a_visit = visits.once
M.appearance = ui.persist("appearance", "system" :: Appearance)

-- The steps, in order.
function M.order(): { Step }
	return M.ORDER
end

-- Where a step stands among the numbered ones (done is the last), and how
-- many there are: the dots.
function M.position(step: Step): (number?, number)
	local count = #M.ORDER
	return table.find(M.ORDER, step), count
end

return M
