-- A quiet status line for the worker tickets behind a Bot's main chat.

local Delegation = require("@ds/delegation")
local locale = require("@ds/locale")
local Bots = require("@account/bots")
local sessions = require("@account/sessions")
local route = require("@app/screens/shell/route")
local prefs = require("@app/screens/settings/prefs")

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

local function ticket_state(status: string): (any, string, string)
	if status == "running" then
		return "working", "working", "chat.session.bot_tickets.running_detail"
	elseif status == "waiting" then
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

local function ticket_row(ticket: Bots.TicketSummary): Delegation.Row
	local state, icon, detail_key = ticket_state(ticket.status)
	return {
		id = ticket.id,
		title = `tk-{ticket.number} · {ticket.title}`,
		agent = nil,
		state = state,
		detail = locale.s(detail_key),
		wordless = true,
		chat = worker_chat(ticket),
		status_icon = icon,
	}
end

function M.view(chat_id: () -> string?, foot: () -> number): (Node, () -> boolean)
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
			if ticket.botId ~= bot.id or ticket.status == "cancelled" then
				continue
			end
			local chat = worker_chat(ticket)
			if chat and archived[chat] then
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
			route.open_session(chat)
		end,
	}
	local function visible(): boolean
		return preview:get().total > 0
	end
	return ui.show(visible, ui.row {
		shrink = 0,
		pb = function(): any
			return ui.raw(foot(), "the docked composer below the ticket group")
		end,
		w_full = true,
		justify = "center",
		ui.column {
			w_full = true,
			max_w = function(): number
				return prefs.conversation_measure() + 24
			end,
			delegation,
		},
	}), visible
end

return M
