local ds = require("@ds")
local bots = require("@account/bots")
local open_worker = require("@app/screens/bots/open_worker")
local pr_tag = require("@app/screens/bots/pr_tag")

local M = {}

function M.new(scope: string): any
	local opened = ui.state(`bot_ticket_details_open_{scope}`, false)
	local selected = ui.state(`bot_ticket_details_selected_{scope}`, nil :: any)
	local detail = ui.state(`bot_ticket_details_reply_{scope}`, nil :: any)
	local error_key = ui.state(`bot_ticket_details_error_{scope}`, "")
	local busy = ui.state(`bot_ticket_details_busy_{scope}`, false)
	local checked_note = ui.state(`bot_ticket_details_checked_note_{scope}`, "")
	local manual_open = ui.state(`bot_ticket_details_manual_open_{scope}`, false)
	local manual_preview = ui.state(`bot_ticket_details_manual_preview_{scope}`, nil :: any)
	local manual_pr = ui.state(`bot_ticket_details_manual_pr_{scope}`, "")
	local manual_note = ui.state(`bot_ticket_details_manual_note_{scope}`, "")
	local manual_error = ui.state(`bot_ticket_details_manual_error_{scope}`, "")
	local manual_busy = ui.state(`bot_ticket_details_manual_busy_{scope}`, false)
	local generation = 0

	local function load(ticket: any)
		generation += 1
		local request = generation
		selected:set(ticket)
		detail:set(nil)
		error_key:set("")
		manual_open:set(false)
		manual_preview:set(nil)
		manual_error:set("")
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
			targetDeviceId = bots.owner_device(ticket),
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

	local function begin_manual(ticket: any)
		local request = generation
		busy:set(true)
		manual_error:set("")
		bots.call("SetTicketStatus", {
			ticketId = ticket.id,
			status = "done",
			targetDeviceId = bots.owner_device(ticket),
			prepareManual = true,
		}):after(function(result: any)
			busy:set(false)
			if request ~= generation then return end
			if result and result.manualConfirmationRequired then
				manual_preview:set(result)
				manual_pr:set(result.pullRequest or "")
				manual_note:set("")
				manual_open:set(true)
			end
		end, function()
			busy:set(false)
			if request == generation then
				error_key:set("bots.outcome.control_failed")
			end
		end)
	end

	local function confirm_manual(ticket: any)
		local preview = manual_preview:get()
		if not preview then return end
		local request = generation
		manual_busy:set(true)
		manual_error:set("")
		bots.call("SetTicketStatus", {
			ticketId = ticket.id,
			targetDeviceId = bots.owner_device(ticket),
			status = "done",
			goalRevision = preview.goalRevision,
			controlRevision = preview.controlRevision,
			resultRevision = preview.resultRevision,
			pullRequest = manual_pr:get(),
			note = manual_note:get(),
		}):after(function()
			manual_busy:set(false)
			manual_open:set(false)
			manual_preview:set(nil)
			bots.refresh()
			if request == generation then load(ticket) end
		end, function(err: any)
			manual_busy:set(false)
			if request == generation then
				manual_error:set(if type(err) == "string" and err ~= "" then err else ui.t("bots.outcome.control_failed"):get())
			end
		end)
	end

	local function dialog(): Node
		local values = ui.computed(function(): { any }
			return { {
				summary = selected:get(),
				reply = detail:get(),
				error = error_key:get(),
				manual = manual_open:get(),
				manualError = manual_error:get(),
				-- (The list's latest row for this ticket, so its pull
				-- request state follows the same rows the list shows.)
				tickets = bots.tickets_now:get().tickets or {},
			} }
		end)
		return ds.Dialog {
			open = opened,
			title = ui.t("bots.outcome.details"):get(),
			size = "sm",
			ui.each(values, function(value: any): Node
				local summary = value.summary
				local reply = value.reply
				for _, row in value.tickets do
					if summary and row.id == summary.id then
						summary = row
						break
					end
				end
				local ticket = if reply then (reply.ticket or reply) else summary
				local pr_view = {
					id = if ticket then ticket.id else "",
					pullRequest = (summary and summary.pullRequest)
						or (ticket and ticket.pullRequest)
						or (ticket and ticket.result and ticket.result.pullRequest)
						or (reply and reply.delivery and reply.delivery.pullRequest),
					pullRequestState = (summary and summary.pullRequestState)
						or (ticket and ticket.pullRequestState),
				}
				local pr_url, pr_label, pr_number = pr_tag.of(pr_view)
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
					if pr_url and pr_label
						then ui.row {
							shrink = 0,
							items = "center",
							pr_tag.chip(pr_view, pr_url, pr_label, pr_number, {
								id_prefix = "bots-ticket-pr",
								class = "bot-ticket-pr",
							}),
						}
						else nil,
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
					if reply and reply.manualConfirmation and not value.manual then ds.Button {
						ui.t("bots.issues.manual_title"):get(), tone = "ghost", size = "sm",
						disabled = busy,
						on_click = function() begin_manual(ticket) end,
					} else nil,
					if value.manual then ui.column {
						gap = "$space.2",
						ds.Text { ui.t("bots.issues.manual_hint"):get(), wrap = true },
						ds.TextField { value = manual_pr, placeholder = ui.t("bots.issues.manual_pr"):get(), w_full = true },
						ds.TextArea { value = manual_note, placeholder = ui.t("bots.issues.manual_note"):get(), rows = 2, w_full = true },
						if value.manualError ~= "" then ds.Text { value.manualError, tone = "danger", wrap = true } else nil,
						ds.Button {
							ui.t("bots.issues.manual_confirm"):get(), size = "sm",
							disabled = ui.computed(function(): boolean
								return manual_busy:get() or manual_pr:get():match("%S") == nil or manual_note:get():match("%S") == nil
							end),
							on_click = function() confirm_manual(ticket) end,
						},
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
