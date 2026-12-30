-- The Bot main chat's presentation view. The engine keeps every message for
-- the model and the ledger. This list only changes what the transcript draws.
--
-- Issue notices are hidden status reminders from the engine, not something
-- the person said. Receipts (worker completion reports) are machine-to-machine
-- traffic and never reach the transcript; the other kinds (progress, waiting,
-- blocked starts and failures) are drawn as a compact issue marker instead of
-- a user bubble. Switch seams, wake notices and other system rows stay out of
-- the person-to-Bot conversation.
--
-- This is a presentation filter only: the engine still keeps every receipt
-- for the model and the ledger, and older receipts already written into a
-- chat history are skipped here when drawn, never deleted.

local Bots = require("@account/bots")
local BotTickets = require("@app/screens/chat/bot_tickets")

local M = {}
local made = 0

local PREFIXES = {
	{ prefix = "[Issue 回报]", kind = "receipt" },
	{ prefix = "[Issue 进展]", kind = "progress" },
	{ prefix = "[Issue 等待]", kind = "waiting" },
	{ prefix = "[Issue 卡住]", kind = "blocked" },
	{ prefix = "[Issue 失败]", kind = "failure" },
	{ prefix = "[交付已核验]", kind = "verified" },
	{ prefix = "[交付需要确认]", kind = "needs_decision" },
	{ prefix = "[工单需要确认]", kind = "needs_decision" },
}

-- Notice kinds the person is not shown at all (no marker, no placeholder).
local HIDDEN_KINDS = {
	receipt = true,
}

local function trim(text: string): string
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

local function parse_notice(text: any): any?
	if type(text) ~= "string" then
		return nil
	end
	local flat = string.gsub(text, "^%s+", "")
	local kind = nil
	local rest = ""
	for _, entry in PREFIXES do
		if string.sub(flat, 1, #entry.prefix) == entry.prefix then
			kind = entry.kind
			rest = string.sub(flat, #entry.prefix + 1)
			break
		end
	end
	if not kind then
		return nil
	end
	local first, body = string.match(rest, "^([^\n]*)\n?(.*)$")
	first = trim(first or "")
	local at = string.find(first, " · ", 1, true)
	local id, title
	if at then
		id = trim(string.sub(first, 1, at - 1))
		title = trim(string.sub(first, at + 3))
	else
		id = first
		title = ""
	end
	if id == "" then
		return nil
	end
	local detail = nil
	for line in string.gmatch(body or "", "[^\n]+") do
		local hit = string.match(trim(line), "^简述：(.*)$")
			or string.match(trim(line), "^原因：(.*)$")
			or string.match(trim(line), "^Issue 没能开工：(.*)$")
			or string.match(trim(line), "^PR：(.*)$")
		if hit then
			detail = trim(hit)
			break
		end
	end
	return { kind = kind, id = id, title = title, detail = detail }
end

function M.is_ticket_notice(text: any): boolean
	return parse_notice(text) ~= nil
end

-- A queued engine notice is not a queued message the person wrote. The tray
-- keeps it out until the engine dispatches it as a hidden reminder.
function M.is_hidden_queue_row(item: any): boolean
	if type(item) ~= "table" then
		return false
	end
	local id = item.id
	return type(id) == "string"
		and string.match(id, "^bot%-notice%-") ~= nil
		and parse_notice(item.text) ~= nil
end

local function copy_without_worker_parts(message: any): any?
	local notice = parse_notice(message.text)
	if notice then
		if HIDDEN_KINDS[notice.kind] then
			return nil
		end
		return { id = message.id, role = "ticket", text = "", ticket = notice }
	end
	if message.role == "user" then
		return message
	end
	if message.role ~= "assistant" then
		-- Switch seams, wake notices and other system rows are not part of the
		-- person-to-Bot conversation.
		return nil
	end

	local text_blocks = {}
	for _, block in message.blocks or {} do
		if block.kind == "text" and (block.text or "") ~= "" then
			table.insert(text_blocks, block)
		end
	end
	local has_text = (message.text or "") ~= "" or #text_blocks > 0
	-- Keep a live reply so the draft can continue to appear while the host is
	-- streaming it. Its worker/tool blocks are still removed below.
	if not has_text and not message.streaming then
		return nil
	end
	local copy = table.clone(message)
	copy.tools = nil
	copy.compact = nil
	copy.runs = nil
	copy.blocks = if #text_blocks > 0 then text_blocks else nil
	return copy
end

-- Keep a real list state for `ui.list`. The native list insists on receiving
-- a state object, so the filtered array is copied into one from an effect.
function M.for_session(source: any, chat_id: () -> string?): any
	made += 1
	local function filtered(): { any }
		local id = chat_id()
		local bot = if id then Bots.for_chat(id) else nil
		if not bot then
			return source:get()
		end
		local out = {}
		for _, message in source:get() do
			local shown = copy_without_worker_parts(message)
			if shown then
				table.insert(out, shown)
			end
		end
		-- The ticket strip is the message stream's last row (the transcript
		-- draws it as a `tickets` row), so it scrolls with the conversation.
		if BotTickets.has_tickets(id) then
			table.insert(out, { id = "bot-ticket-strip", role = "tickets", text = "" })
		end
		return out
	end
	local list = ui.state(`chat.bot_visible_messages_{made}`, filtered())
	ui.effect(function()
		list:set(filtered())
	end)
	return list
end

return M
