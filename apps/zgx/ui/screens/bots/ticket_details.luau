local ds = require("@ds")
local bots = require("@account/bots")
local open_worker = require("@app/screens/bots/open_worker")

local M = {}

function M.new(scope: string): any
	local opened = ui.state(`bot_ticket_details_open_{scope}`, false)
	local selected = ui.state(`bot_ticket_details_selected_{scope}`, nil :: any)
	local detail = ui.state(`bot_ticket_details_reply_{scope}`, nil :: any)
	local error_key = ui.state(`bot_ticket_details_error_{scope}`, "")
	local busy = ui.state(`bot_ticket_details_busy_{scope}`, false)
	local checked_note = ui.state(`bot_ticket_details_checked_note_{scope}`, "")
	local generation = 0

	local function load(ticket: any)
		generation += 1
		local request = generation
		selected:set(ticket)
		detail:set(nil)
		error_key:set("")
		opened:set(true)
		bots.call("GetTicket", { ticketId = ticket.id, targetDeviceId = bots.owner_device(ticket) }):after(function(value: any)
			if request == generation then
				detail:set(value)
			end
		end, function()
			if request == generation then
				error_key:set("bots.outcome.details_unavailable")
			end
		end)
	end

	local function control(command: any, ticket: any)
		local request = generation
		busy:set(true)
		bots.call("ControlOutcome", {
			ticketId = ticket.id,
			goalRevision = ticket.goalRevision,
			controlRevision = ticket.controlRevision,
			command = command,
		}):after(function()
			busy:set(false)
			bots.refresh()
			if request == generation then
				checked_note:set("")
				load(ticket)
			end
		end, function()
			busy:set(false)
			if request == generation then
				load(ticket)
				error_key:set("bots.outcome.control_failed")
			end
		end)
	end

	local function dialog(): Node
		local values = ui.computed(function(): { any }
			return { { summary = selected:get(), reply = detail:get(), error = error_key:get() } }
		end)
		return ds.Dialog {
			open = opened,
			title = ui.t("bots.outcome.details"):get(),
			size = "sm",
			ui.each(values, function(value: any): Node
				local summary = value.summary
				local reply = value.reply
				local ticket = if reply then (reply.ticket or reply) else summary
				local outcome = reply and reply.view and reply.view.outcome
				local display = reply and reply.outcomeDisplay
				local evidence = outcome and outcome.evidence
				local unresolved = reply and reply.unresolvedAction
				local local_ticket = summary and not bots.is_remote_ticket(summary)
				local actions: { string } = {}
				if display and local_ticket and not ticket.archived then
					for _, action in display.actions or {} do
						if not unresolved or (action ~= "resume" and action ~= "reopen") then
							table.insert(actions, action)
						end
					end
				end
				local error = value.error
				return ui.column {
					gap = "$space.2",
					ds.Text { if ticket then `{ticket.id} · {ticket.title}` else "", style = "body" },
					if display and display.statusKey then ds.Text { ui.t(display.statusKey):get(), tone = "secondary" } else nil,
					if ticket and ticket.doneMeans and ticket.doneMeans ~= "" then ds.Text { ticket.doneMeans, style = "body", wrap = true } else nil,
					if outcome and outcome.nextStep then ds.Text { outcome.nextStep, tone = "secondary", wrap = true } else nil,
					if (reply and reply.view and reply.view.need and reply.view.need.note) or (summary and summary.needNote)
						then ds.Text { (reply and reply.view and reply.view.need and reply.view.need.note) or summary.needNote, style = "body", wrap = true }
						else nil,
					if display and display.evidenceKey then ds.Text {
						ui.t(display.evidenceKey):get(),
						style = "caption",
						tone = "secondary",
					} else nil,
					if evidence and evidence.observedAt then ds.Text {
						`{evidence.source} · {evidence.observedAt}`,
						style = "caption", tone = "secondary",
					} else nil,
					if evidence and evidence.summary then ds.Text { evidence.summary, style = "caption", tone = "secondary" } else nil,
					if unresolved then ui.column {
						gap = "$space.2",
						ds.Text { ui.t("bots.outcome.check_action"):get(), style = "label" },
						ds.Text {
							ui.t(if unresolved.delivered then "bots.outcome.action_delivered" else "bots.outcome.action_unknown"):get(),
							style = "body",
							wrap = true,
						},
						if local_ticket and unresolved.canResolve then ui.column {
							gap = "$space.2",
							ds.TextArea {
								value = checked_note,
								placeholder = ui.t("bots.outcome.check_note"):get(),
								w_full = true,
								rows = 2,
							},
							ds.Button {
								ui.t("bots.outcome.save_check"):get(), size = "sm",
								disabled = ui.computed(function(): boolean
									return busy:get() or checked_note:get():match("%S") == nil
								end),
								on_click = function()
									control({ kind = "resolve-action", attemptKey = unresolved.attemptKey, note = checked_note:get() }, ticket)
								end,
							},
						} elseif local_ticket then ds.Text { ui.t("bots.outcome.wait_to_check"):get(), tone = "secondary", wrap = true } else nil,
					} else nil,
					if error ~= "" then ds.Text { ui.t(error):get(), tone = "danger" } else nil,
					ui.row {
						gap = "$space.2",
						if ticket and ticket.workerChatId then ds.Button {
							ui.t("bots.board.open"):get(), tone = "ghost", size = "sm",
							on_click = function()
								if open_worker.open(ticket) then opened:set(false) end
							end,
						} else nil,
						ui.each(actions, function(action: string): Node
							return ds.Button {
								ui.t(`bots.outcome.action_{action}`):get(), tone = "ghost", size = "sm",
								disabled = busy,
								on_click = function() control({ kind = action }, ticket) end,
							}
						end),
					},
				}
			end),
			cancel = ui.t("bots.outcome.close"):get(),
		}
	end

	return {
		open = function(ticket: any)
			checked_note:set("")
			load(ticket)
		end,
		dialog = dialog,
	}
end

return M
