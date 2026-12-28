-- The ticket board: every Bot's tickets, in the order work happens —
-- waiting to start, running, waiting on you, finished. A worker's own chat
-- is one click away (that's where its questions are answered); a ticket
-- that is stuck can be retried or cancelled.

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local open_worker = require("@app/screens/bots/open_worker")

local M = {}

local ORDER = { "waiting", "running", "todo", "done" }

-- The column's name, in the language shown.
local function title_of(status: string): string
	if status == "todo" then
		return ui.t("bots.board.todo"):get()
	elseif status == "running" then
		return ui.t("bots.board.running"):get()
	elseif status == "waiting" then
		return ui.t("bots.board.waiting"):get()
	else
		return ui.t("bots.board.done"):get()
	end
end

local function by_group(): { [string]: { bots.TicketSummary } }
	-- (Read the Bot list too so the board follows a Bot that comes from
	-- another device: its tickets stay read-only here.)
	local _bots = bots.bots:get()
	local groups: { [string]: { bots.TicketSummary } } = {}
	for _, status in ORDER do
		groups[status] = {}
	end
	for _, ticket in bots.tickets:get() do
		local group = groups[ticket.status]
		if group then
			table.insert(group, ticket)
		end
	end
	return groups
end

local function act(ticket: bots.TicketSummary, method: string)
	bots.call(method, { ticketId = ticket.id }):after(function()
		bots.refresh()
	end, function()
		-- (The engine's words are the board's own line, next time it reads.)
	end)
end

local function row(ticket: bots.TicketSummary): Node
	local bot = bots.bot(ticket.botId)
	local open_chat = ticket.workerChatId
	-- A ticket synced from another device (or belonging to a Bot that lives
	-- there) is read-only: its ledger lives there, so retry/cancel are not
	-- offered here.
	local remote = bots.is_remote_ticket(ticket)
	return ds.Settings.Row {
		label = string.format("%s · %s", ticket.id, ticket.title),
		description = string.format("%s · %s", if bot then bot.name else "Bot", ticket.alias),
		control = ui.row {
			gap = "$space.1",
			items = "center",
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
				return not remote and ticket.status == "waiting"
			end, ds.Button {
				ui.t("bots.board.retry"):get(),
				tone = "ghost",
				size = "sm",
				on_click = function()
					act(ticket, "RetryTicket")
				end,
			}),
			ui.show(function(): boolean
				return not remote
					and (ticket.status == "todo" or ticket.status == "running" or ticket.status == "waiting")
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
