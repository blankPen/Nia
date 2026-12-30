require("@app/test_english")

local ds = require("@ds")
local bots = require("@account/bots")
local details = require("@app/screens/bots/ticket_details").new("fixture")

ds.setup()

local last_control = ui.state("bot_outcome_last_control", {} :: any)
local pending = ui.state("bot_outcome_pending", true)
local remote = ui.state("bot_outcome_remote", false)
local ticket = {
	id = "NIA-12",
	title = "Repair PR #42",
	status = "waiting",
	goalRevision = 3,
	controlRevision = 5,
	doneMeans = "PR #42 passes its existing CI checks.",
}

bots.is_remote_ticket = function(): boolean return remote:get() end
bots.refresh = function() end
bots.call = function(method: string, params: any): any
	return {
		after = function(_self: any, ok: (any) -> ())
			if method == "GetTicket" then
				ok({
					ticket = ticket,
					view = { outcome = { kind = "paused" } },
					outcomeDisplay = {
						statusKey = "bots.outcome.paused",
						evidenceKey = "bots.outcome.evidence_unknown",
						actions = { "resume", "cancel" },
					},
					unresolvedAction = if pending:get() then {
						attemptKey = "repair-42",
						delivered = true,
						canResolve = true,
					} else nil,
				})
			elseif method == "ControlOutcome" then
				last_control:set(params)
				pending:set(false)
				ok(ticket)
			end
		end,
	}
end

return ui.component(function(): Node
	return ui.column {
		w_full = true,
		p = "$space.4",
		ds.Button { "Inspect issue", on_click = function() details.open(ticket) end },
		details.dialog(),
	}
end)({})
