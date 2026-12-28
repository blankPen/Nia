-- The Bot main chat's presentation view. The engine keeps every message for
-- the model and the ledger. This list only changes what the transcript draws.

local Bots = require("@account/bots")
local BotTickets = require("@app/screens/chat/bot_tickets")

local M = {}
local made = 0

local function is_report(text: string?): boolean
	return text ~= nil and string.match(text, "^%s*%[Issue 回报%]") ~= nil
end

local function copy_without_worker_parts(message: any): any?
	if message.role == "user" then
		return if is_report(message.text) then nil else message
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
