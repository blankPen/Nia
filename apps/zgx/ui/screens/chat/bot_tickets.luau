-- A quiet status line for the worker tickets behind a Bot's main chat.
--
-- It is a row in the conversation's own message stream (the last row of the
-- transcript, on a synthetic `tickets` message from chat/bot_messages), so
-- it scrolls with the conversation instead of floating over the composer.
-- It follows the live ticket list (`bots.tickets`): the workers running or
-- waiting on a person first, then queued and recently finished ones, at
-- most a few rows with a count for the rest. A row with a worker chat opens
-- that worker in the Bot's right panel (the Issues tab's own worker tab),
-- never switching the main page away from the conversation.

local Delegation = require("@ds/delegation")
local locale = require("@ds/locale")
local Bots = require("@account/bots")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local open_worker = require("@app/screens/bots/open_worker")

local M = {}
local MAX_ROWS = 3

-- A worker can be archived or restored without any change to its ticket.
local archived_ids = ui.computed(function(): { [string]: boolean }
	local ids = {}
	for _, chat in sessions.archived:get() do
		ids[chat.id] = true
	end
	return ids
end)

local function ticket_state(ticket: Bots.TicketSummary): (any, string, string)
	local status = ticket.status
	if status == "running" then
		return "working", "working", "chat.session.bot_tickets.running_detail"
	elseif status == "waiting" then
		if ticket.needKind == "review" then
			return "input", "input", "chat.session.bot_tickets.review_detail"
		end
		return "input", "input", "chat.session.bot_tickets.waiting_detail"
	elseif status == "done" then
		return "done", "done", "chat.session.bot_tickets.done_detail"
	elseif status == "cancelled" then
		return "stopped", "stopped", "chat.session.bot_tickets.cancelled_detail"
	end
	return "waiting", "waiting", "chat.session.bot_tickets.todo_detail"
end

-- A ticket has a worker chat only when its id is a real one: a ticket
-- cleared for retry or waiting on a person carries an empty string, which
-- must not become a session route or a clickable row.
local function worker_chat(ticket: Bots.TicketSummary): string?
	local id = ticket.workerChatId
	return if type(id) == "string" and id ~= "" then id else nil
end

local function code_of(ticket: Bots.TicketSummary): string
	if ticket.id and ticket.id ~= "" then
		return ticket.id
	end
	return string.format("tk-%d", ticket.number)
end

local function ticket_row(ticket: Bots.TicketSummary): Delegation.Row
	local state, icon, detail_key = ticket_state(ticket)
	return {
		id = ticket.id,
		title = `{code_of(ticket)} · {ticket.title}`,
		agent = nil,
		state = state,
		detail = locale.s(detail_key),
		wordless = true,
		chat = worker_chat(ticket),
		status_icon = icon,
	}
end

-- Whether this ticket counts toward the strip: the Bot's own, not cancelled,
-- not archived in the Issues tab, and not a worker the person archived in
-- the sidebar.
local function counted(ticket: Bots.TicketSummary, bot_id: string, archived: { [string]: boolean }): boolean
	if ticket.botId ~= bot_id or ticket.status == "cancelled" or ticket.archived == true then
		return false
	end
	local chat = worker_chat(ticket)
	return not (chat and archived[chat])
end

-- Whether a Bot main chat has any ticket for the strip (what bot_messages
-- asks before putting the strip's row at the end of the message stream).
function M.has_tickets(chat_id: string?): boolean
	local bot = if chat_id then Bots.for_chat(chat_id) else nil
	if not bot then
		return false
	end
	local archived = archived_ids:get()
	for _, ticket in Bots.tickets:get() do
		if counted(ticket, bot.id, archived) then
			return true
		end
	end
	return false
end

-- The ticket whose worker chat is `chat`, in the list the row came from.
local function ticket_for_worker(chat: string): Bots.TicketSummary?
	for _, ticket in Bots.tickets:get() do
		if worker_chat(ticket) == chat then
			return ticket
		end
	end
	return nil
end

-- The strip's content, drawn as the conversation's `tickets` row (the
-- transcript row already gives it the conversation's width and spacing).
function M.row(chat_id: () -> string?): Node
	local preview = ui.computed(function()
		local id = chat_id()
		local bot = if id then Bots.for_chat(id) else nil
		local summary = { rows = {} :: { Delegation.Row }, total = 0, running = 0 }
		if not bot then
			return summary
		end
		local archived = archived_ids:get()
		-- The feed is newest first. Keep its order within each group, but
		-- leave room for workers still running or waiting for a reply.
		local active, queued, done = {}, {}, {}
		for _, ticket in Bots.tickets:get() do
			if not counted(ticket, bot.id, archived) then
				continue
			end
			summary.total += 1
			if ticket.status == "running" then
				summary.running += 1
			end
			local group = if ticket.status == "done" then done
				elseif ticket.status == "todo" then queued
				else active
			if #group < MAX_ROWS then
				table.insert(group, ticket)
			end
		end
		for _, group in { active, queued, done } do
			for _, ticket in group do
				if #summary.rows == MAX_ROWS then
					return summary
				end
				table.insert(summary.rows, ticket_row(ticket))
			end
		end
		return summary
	end)
	local delegation = Delegation.Delegation {
		key = "bot-tickets",
		hook = "chat.bot_tickets",
		class = "bot-ticket-group",
		said = function(): string
			local summary = preview:get()
			if summary.total > #summary.rows then
				return locale.s("chat.session.bot_tickets.limited", { shown = #summary.rows, total = summary.total })
			end
			return locale.s("chat.session.bot_tickets.opened", { n = summary.total })
		end,
		note = function(): string?
			local n = preview:get().running
			return if n > 0 then locale.s("chat.session.bot_tickets.running", { n = n }) else nil
		end,
		rows = function(): { Delegation.Row }
			return preview:get().rows
		end,
		on_open = function(chat: string, _title: string)
			local ticket = ticket_for_worker(chat)
			if ticket and open_worker.open(ticket) then
				return
			end
			route.open_session(chat)
		end,
	}
	return ui.show(function(): boolean
		return preview:get().total > 0
	end, ui.column {
		w_full = true,
		delegation,
	})
end

return M
