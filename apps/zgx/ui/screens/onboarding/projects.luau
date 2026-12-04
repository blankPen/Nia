-- Setup's Projects step: what this Mac's coding agents have already worked
-- in, ready to add in one go. The engine reads Claude Code's, Codex's and
-- OpenCode's session logs, folds worktrees into their main repositories,
-- drops temporary folders and leaves out folders this Mac already has a
-- project for; the five most recently used of what it finds are listed
-- ticked (Settings → Projects has the same scan, in a dialog). Importing
-- makes a project for each on this Mac, then setup goes on; Skip for now
-- moves on without any.
--
-- The scan starts as the step opens. It is Nia's (`account/project_scan`),
-- and stays for the run: going back and forward doesn't read the logs again.
-- When the scan finds nothing (or can't run), the page says so and Continue
-- goes on — setup never waits on it.

local ds = require("@ds")
local Onboarding = ds.Onboarding
local toast = require("@ds/toast")
local scan = require("@account/project_scan")
local scan_list = require("@app/screens/project_scan")

export type Props = { step: number?, count: number?, on_back: () -> (), on_continue: () -> () }

-- One scan a run (a hot reload starts its own).
local started = false

return function(props: Props): Node
	ui.effect(function()
		local state = scan.state:get()
		if not started and (state == "idle" or state == "failed") then
			started = true
			scan.scan()
		end
	end)

	local function go()
		if scan.selected_count:peek() == 0 then
			props.on_continue()
			return
		end
		scan.import(function(result: { imported: number, failed: number })
			if result.failed > 0 then
				toast.show {
					title = ui.t("onboarding.projects.couldnt_add_some", { n = result.failed }):get(),
					tone = "danger",
				}
			end
			props.on_continue()
		end)
	end

	return Onboarding.Step {
		step = props.step,
		count = props.count,
		back = Onboarding.Back { on_click = props.on_back },
		aside = Onboarding.Quiet { label = ui.t("onboarding.projects.skip"), on_click = props.on_continue },
		continue = {
			label = function(): string
				local n = scan.selected_count:get()
				if scan.importing:get() then
					return ui.t("onboarding.projects.importing"):get()
				elseif n == 0 then
					return ui.t("common.continue"):get()
				end
				return ui.t("onboarding.projects.import", { n = n }):get()
			end,
			-- (Importing needs the engine's answer for which device this is;
			-- with nothing ticked, Continue goes on at once.)
			disabled = function(): boolean
				return scan.importing:get() or (scan.selected_count:get() > 0 and not scan.ready:get())
			end,
			on_click = go,
		},
		top = true,
		Onboarding.Form {
			wide = true,
			title = ui.t("onboarding.projects.title"),
			body = ui.t("onboarding.projects.body"),
			scan_list.list(),
		},
	}
end
