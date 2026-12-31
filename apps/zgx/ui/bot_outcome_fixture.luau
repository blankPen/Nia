require("@app/test_english")

local ds = require("@ds")
local bots = require("@account/bots")
local details = require("@app/screens/bots/ticket_details").new("fixture")

ds.setup()

local last_control = ui.state("bot_outcome_last_control", {} :: any)
local last_status = ui.state("bot_outcome_last_status", {} :: any)
local pending = ui.state("bot_outcome_pending", true)
local remote = ui.state("bot_outcome_remote", false)
local manual = ui.state("bot_outcome_manual", false)
local manual_fail = ui.state("bot_outcome_manual_fail", false)
local pr_state = ui.state("bot_outcome_pr_state", "open")
local ticket = {
	id = "NIA-12",
	title = "Repair PR #42",
	status = "waiting",
	goalRevision = 3,
	controlRevision = 5,
	resultRevision = 4,
	completionPolicy = "verified-pull-request",
	archived = false,
	doneMeans = "PR #42 passes its existing CI checks.",
	pullRequest = "https://github.com/acme/nia/pull/42",
}

bots.is_remote_ticket = function(): boolean return remote:get() end
bots.refresh = function() end
bots.call = function(method: string, params: any): any
	return {
		after = function(_self: any, ok: (any) -> (), fail: ((any) -> ())?)
			if method == "GetTicket" then
				ok({
					ticket = {
						id = ticket.id,
						title = ticket.title,
						status = ticket.status,
						goalRevision = ticket.goalRevision,
						controlRevision = ticket.controlRevision,
						resultRevision = ticket.resultRevision,
						completionPolicy = ticket.completionPolicy,
						archived = ticket.archived,
						doneMeans = ticket.doneMeans,
						pullRequest = ticket.pullRequest,
						pullRequestState = pr_state:get(),
					},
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
					manualConfirmation = manual:get(),
				})
			elseif method == "ControlOutcome" then
				last_control:set(params)
				pending:set(false)
				ok(ticket)
			elseif method == "SetTicketStatus" then
				last_status:set(params)
				if params.prepareManual then
					ok({
						manualConfirmationRequired = true,
						goalRevision = 3,
						controlRevision = 5,
						resultRevision = 4,
						pullRequest = "https://github.com/acme/nia/pull/42",
					})
				elseif manual_fail:get() then
					if fail then fail("outcome changed or the worker has not settled") end
				else
					ok(ticket)
				end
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
