-- The inbox: what the Bots' workers wait on a person for — a question, an
-- approval, a decision, something stuck. Each line says which Bot, which
-- ticket and what it wants; opening it goes to that worker's chat, where
-- the answer belongs (the ticket goes back to running the moment it's
-- given).

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local open_worker = require("@app/screens/bots/open_worker")
local details = require("@app/screens/bots/ticket_details").new("inbox")

local M = {}

-- What the worker waits on, in the language shown.
local function kind_of(kind: string): string
	if kind == "input" then
		return ui.t("bots.inbox.kind_input"):get()
	elseif kind == "approval" then
		return ui.t("bots.inbox.kind_approval"):get()
	elseif kind == "review" then
		return ui.t("bots.inbox.kind_review"):get()
	elseif kind == "unblock" then
		return ui.t("bots.inbox.kind_unblock"):get()
	else
		return ui.t("bots.inbox.kind_other"):get()
	end
end

local function open_chat(item: bots.InboxItem)
	bots.call("GetTicket", { ticketId = item.ticketId }):after(function(reply: any)
		if reply.view and reply.view.outcome and item.need.kind ~= "input" and item.need.kind ~= "approval" then
			details.open({
				id = item.ticketId, botId = item.botId, title = item.title, needNote = item.need.note,
			})
			return
		end
		local ticket = reply.ticket or reply
		if ticket.workerChatId and open_worker.open({
			botId = ticket.botId or item.botId,
			number = ticket.number or item.number,
			title = ticket.title or item.title,
			workerChatId = ticket.workerChatId,
		}) then
			return
		end
		route.bots("board")
	end, function()
		route.bots("board")
	end)
end

local function row(item: bots.InboxItem): Node
	local kind = kind_of(item.need.kind)
	return ds.Settings.Row {
		label = string.format("%s · %s · %s", item.botName, item.ticketId, item.title),
		description = item.need.note,
		badge = ds.Badge { kind, tone = if item.need.kind == "unblock" then "danger" else "accent" },
		on_click = function()
			open_chat(item)
		end,
	}
end

function M.view(): Node
	local decisions = ui.computed(function(): { bots.InboxItem }
		local rows = {}
		for _, item in bots.inbox:get() do
			if item.need.kind ~= "external" then
				table.insert(rows, item)
			end
		end
		return rows
	end)
	return ds.Settings.Section {
		title = ui.t("bots.inbox.title"):get(),
		details.dialog(),
		ds.Settings.Group {
			ui.show(function(): boolean
				return bots.inbox_now:get().state == "ready" and #decisions:get() == 0
			end, ds.Settings.Row {
				label = ui.t("bots.inbox.empty_label"):get(),
				description = ui.t("bots.inbox.empty_body"):get(),
			}),
			ui.each(decisions, function(item: bots.InboxItem): Node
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
