-- The ticket board: every Bot's tickets, in the order work happens —
-- waiting to start, running, waiting on you, finished. A worker's own chat
-- is one click away (that's where its questions are answered); a ticket
-- that is stuck can be retried or cancelled.

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local open_worker = require("@app/screens/bots/open_worker")
local details = require("@app/screens/bots/ticket_details").new("board")

local M = {}

local ORDER = { "waiting", "waiting-external", "running", "todo", "done" }

-- The column's name, in the language shown.
local function title_of(status: string): string
	if status == "todo" then
		return ui.t("bots.board.todo"):get()
	elseif status == "running" then
		return ui.t("bots.board.running"):get()
	elseif status == "waiting" then
		return ui.t("bots.board.waiting"):get()
	elseif status == "waiting-external" then
		return ui.t("bots.outcome.waiting_external"):get()
	else
		return ui.t("bots.board.done"):get()
	end
end

local function by_group(): { [string]: { bots.TicketSummary } }
	-- (Read the Bot list too so the board follows a Bot that comes from
	-- another device.)
	local _bots = bots.bots:get()
	local groups: { [string]: { bots.TicketSummary } } = {}
	for _, status in ORDER do
		groups[status] = {}
	end
	for _, ticket in bots.tickets:get() do
		local group = groups[bots.ticket_state(ticket)]
		if group and not ticket.archived then
			table.insert(group, ticket)
		end
	end
	return groups
end

local function act(ticket: bots.TicketSummary, method: string)
	-- (A ticket synced from another device names that device, so the call
	-- forwards to the ledger it lives in.)
	bots.call(method, {
		ticketId = ticket.id,
		targetDeviceId = bots.owner_device(ticket),
	}):after(function()
		bots.refresh()
	end, function()
		-- (The engine's words are the board's own line, next time it reads.)
	end)
end

local function row(ticket: bots.TicketSummary): Node
	local bot = bots.bot(ticket.botId)
	local open_chat = ticket.workerChatId
	return ds.Settings.Row {
		label = string.format("%s · %s", ticket.id, ticket.title),
		description = ticket.needNote or string.format("%s · %s", if bot then bot.name else "Bot", ticket.alias),
		control = ui.row {
			gap = "$space.1",
			items = "center",
			ds.Button {
				ui.t("bots.outcome.details"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					details.open(ticket)
				end,
			},
			ds.Button {
				ui.t("bots.board.open"):get(),
				tone = "ghost",
				size = "sm",
				disabled = open_chat == nil,
				on_click = function()
					if open_chat then
						open_worker.open(ticket)
					end
				end,
			},
			ui.show(function(): boolean
				return bots.ticket_state(ticket) == "waiting"
			end, ds.Button {
				ui.t("bots.board.retry"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					act(ticket, "RetryTicket")
				end,
			}),
			ui.show(function(): boolean
				return ticket.status == "todo" or ticket.status == "running" or ticket.status == "waiting"
			end, ds.Button {
				ui.t("bots.board.cancel"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					act(ticket, "CancelTicket")
				end,
			}),
		},
	}
end

function M.view(): Node
	local sections = {}
	for _, want in ORDER do
		local rows = ui.computed(function(): { bots.TicketSummary }
			return by_group()[want]
		end)
		table.insert(sections, ui.show(function(): boolean
			return #rows:get() > 0
		end, ds.Settings.Section {
			title = title_of(want),
			trail = ds.Text {
				function(): string
					return string.format("%d", #rows:get())
				end,
				style = "caption",
				tone = "tertiary",
			},
			ds.Settings.Group {
				ui.each(rows, function(ticket: bots.TicketSummary): Node
					return row(ticket)
				end, {
					key = function(ticket: bots.TicketSummary): string
						return string.format("%s/%s", ticket.botId, ticket.id)
					end,
				}),
			},
		}))
	end
	return ui.column {
		w_full = true,
		gap = "$space.6",
		details.dialog(),
		ui.show(function(): boolean
			return bots.tickets_now:get().state == "ready" and #bots.tickets:get() == 0
		end, ds.EmptyState {
			icon = "bot",
			title = ui.t("bots.board.empty_title"):get(),
			body = ui.t("bots.board.empty_body"):get(),
			action = {
				label = ui.t("bots.board.empty_action"):get(),
				on_click = function()
					route.bots("bots")
				end,
			},
		}),
		table.unpack(sections),
	}
end

return M
