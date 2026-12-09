-- The inbox: what the Bots' workers wait on a person for — a question, an
-- approval, a decision, something stuck. Each line says which Bot, which
-- ticket and what it wants; opening it goes to that worker's chat, where
-- the answer belongs (the ticket goes back to running the moment it's
-- given).

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")

local M = {}

local KIND = {
	input = "Question",
	approval = "Approval",
	review = "Review",
	unblock = "Stuck",
}

local function open_chat(item: bots.InboxItem)
	bots.call("GetTicket", { ticketId = item.ticketId }):after(function(ticket: any)
		local chat = ticket.workerChatId
		if chat then
			route.open_session(chat)
		else
			route.bots("board")
		end
	end, function()
		route.bots("board")
	end)
end

local function row(item: bots.InboxItem): Node
	local kind = KIND[item.need.kind] or "Waiting"
	return ds.Settings.Row {
		label = string.format("%s · tk-%d · %s", item.botName, item.number, item.title),
		description = item.need.note,
		badge = ds.Badge { kind, tone = if item.need.kind == "unblock" then "danger" else "accent" },
		on_click = function()
			open_chat(item)
		end,
	}
end

function M.view(): Node
	return ds.Settings.Section {
		title = "Inbox",
		ds.Settings.Group {
			ui.show(function(): boolean
				return bots.inbox_now:get().state == "ready" and #bots.inbox:get() == 0
			end, ds.Settings.Row {
				label = "Nothing waits on you",
				description = "When a worker asks something, it comes here.",
			}),
			ui.each(bots.inbox, function(item: bots.InboxItem): Node
				return row(item)
			end, {
				key = function(item: bots.InboxItem): string
					return item.ticketId
				end,
			}),
		},
	}
end

return M
