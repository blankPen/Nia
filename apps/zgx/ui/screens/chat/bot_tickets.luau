-- A quiet status line for the worker tickets behind a Bot's main chat.

local Delegation = require("@ds/delegation")
local locale = require("@ds/locale")
local Bots = require("@account/bots")
local route = require("@app/screens/shell/route")
local prefs = require("@app/screens/settings/prefs")

local M = {}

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

function M.view(chat_id: () -> string?, foot: () -> number): (Node, () -> boolean)
	local rows = ui.computed(function(): { Delegation.Row }
		local bot = Bots.for_chat(chat_id())
		if not bot then
			return {}
		end
		local out = {}
		for _, ticket in Bots.tickets:get() do
			if ticket.botId == bot.id and ticket.status ~= "cancelled" then
				local state, icon, detail_key = ticket_state(ticket.status)
				table.insert(out, {
					id = ticket.id,
					title = `tk-{ticket.number} · {ticket.title}`,
					agent = nil,
					state = state,
					detail = locale.s(detail_key),
					wordless = true,
					chat = ticket.workerChatId,
					status_icon = icon,
				})
			end
		end
		return out
	end)
	local count = ui.computed(function(): number
		return #rows:get()
	end)
	local running = ui.computed(function(): number
		local n = 0
		for _, ticket in Bots.tickets:get() do
			local bot = Bots.for_chat(chat_id())
			if bot and ticket.botId == bot.id and ticket.status == "running" then
				n += 1
			end
		end
		return n
	end)
	local delegation = Delegation.Delegation {
		key = "bot-tickets",
		hook = "chat.bot_tickets",
		class = "bot-ticket-group",
		said = function(): string
			return locale.s("chat.session.bot_tickets.opened", { n = count:get() })
		end,
		note = function(): string?
			local n = running:get()
			return if n > 0 then locale.s("chat.session.bot_tickets.running", { n = n }) else nil
		end,
		rows = function(): { Delegation.Row }
			return rows:get()
		end,
		on_open = function(chat: string, _title: string)
			route.open_session(chat)
		end,
	}
	local function visible(): boolean
		return count:get() > 0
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
