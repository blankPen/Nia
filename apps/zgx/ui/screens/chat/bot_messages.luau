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
	{ prefix = "[Issue 异常]", kind = "exception" },
	{ prefix = "[Issue 交付]", kind = "delivery" },
	{ prefix = "[工单等待]", kind = "waiting" },
	{ prefix = "[工单进展]", kind = "progress" },
	{ prefix = "[后台任务回报]", kind = "task" },
	{ prefix = "[交付已核验]", kind = "verified" },
	{ prefix = "[交付需要确认]", kind = "needs_decision" },
	{ prefix = "[工单需要确认]", kind = "needs_decision" },
	{ prefix = "[Channel 投递失败]", kind = "warning" },
	-- A frontdesk tool call was rejected/failed: the engine's visible error
	-- marker (which action, why, what to do next), not the Bot's words.
	{ prefix = "[工具调用失败]", kind = "tool_failure" },
	{ prefix = "[心跳]", kind = "heartbeat" },
	-- A Bot-created scheduled task finished: a quiet tip, never a user message.
	{ prefix = "[定时任务回报]", kind = "scheduled" },
	-- Context rotation handover packet: model context, not a person's words.
	{ prefix = "[换脑]", kind = "internal" },
}

-- Notice kinds the person is not shown at all (no marker, no placeholder).
local HIDDEN_KINDS = {
	receipt = true,
	internal = true,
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
	body = body or ""
	if kind == "heartbeat" then
		-- `[心跳] {bot}\n触发时间：{at}\n{summary}\n建议：\n- ...`
		-- Older rows had no trigger time line.
		local at = nil
		local summary = {}
		for line in string.gmatch(body, "[^\n]+") do
			local l = trim(line)
			local hit = string.match(l, "^触发时间：(.*)$")
			if hit then
				at = trim(hit)
			elseif l ~= "" and not string.match(l, "^建议：") and not string.match(l, "^%- ") then
				table.insert(summary, l)
			end
		end
		local text_summary = trim(table.concat(summary, " "))
		return {
			kind = "heartbeat",
			id = first,
			title = "",
			detail = if text_summary ~= "" then text_summary else nil,
			at = at,
		}
	end
	if kind == "scheduled" then
		-- `[定时任务回报] {task}\n触发时间：{at}\n{已完成|失败}：{summary}`
		local at = nil
		local summary = {}
		for line in string.gmatch(body, "[^\n]+") do
			local l = trim(line)
			local hit = string.match(l, "^触发时间：(.*)$")
			if hit then
				at = trim(hit)
			elseif l ~= "" then
				table.insert(summary, l)
			end
		end
		if first == "" then
			return nil
		end
		return {
			kind = "scheduled",
			id = "",
			title = first,
			detail = if #summary > 0 then trim(table.concat(summary, " ")) else nil,
			at = at,
		}
	end
	if kind == "warning" then
		local line = if first ~= "" then first else trim(body)
		if line == "" then
			return nil
		end
		return { kind = kind, id = "", title = line, detail = nil }
	end
	if kind == "tool_failure" then
		-- `[工具调用失败] {动作}\n原因：{错误原文}\n下一步：{建议}`
		if first == "" then
			return nil
		end
		local reason, hint = nil, nil
		for line in string.gmatch(body, "[^\n]+") do
			local l = trim(line)
			local r = string.match(l, "^原因：(.*)$")
			local h = string.match(l, "^下一步：(.*)$")
			if r then
				reason = trim(r)
			elseif h then
				hint = trim(h)
			end
		end
		return { kind = "tool_failure", id = "", title = first, detail = reason, hint = hint }
	end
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
	local fallback = nil
	for line in string.gmatch(body, "[^\n]+") do
		local l = trim(line)
		local hit = string.match(l, "^简述：(.*)$")
			or string.match(l, "^原因：(.*)$")
			or string.match(l, "^Issue 没能开工：(.*)$")
			or string.match(l, "^PR：(.+)$")
			or string.match(l, "^PR [^：]+：(.*)$")
			or string.match(l, "^正在执行：(.*)$")
		if hit then
			detail = trim(hit)
			break
		end
		if fallback == nil and l ~= ""
			and not string.match(l, "^worker 会话")
			and not string.match(l, "^完整证据见")
			and not string.match(l, "^Issue 状态变化")
			and not string.match(l, "^Issue 有新的回执")
			and not string.match(l, "^进展与最终结论")
			and not string.match(l, "^请在 Bot")
			and not string.match(l, "^Bot 会按")
			and not string.match(l, "^已在 Issue")
			and not string.match(l, "^后台任务")
		then
			fallback = l
		end
	end
	if detail == nil then
		detail = fallback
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
		and (string.match(id, "^bot%-notice%-") ~= nil or string.match(id, "^bot%-heartbeat%-") ~= nil)
		and parse_notice(item.text) ~= nil
end

local function is_notice_id(id: any): boolean
	return type(id) == "string"
		and (string.match(id, "^bot%-notice%-") ~= nil or string.match(id, "^bot%-heartbeat%-") ~= nil)
end

local function copy_without_worker_parts(message: any): any?
	-- Heartbeat prompt rows (`bot-heartbeat-*`) are engine instructions for
	-- the model. New heartbeat turns run in their own session, and old rows
	-- already in the history are skipped here, never shown as the person's.
	if type(message.id) == "string" and string.match(message.id, "^bot%-heartbeat%-") ~= nil then
		return nil
	end
	if type(message.text) == "string"
		and (string.find(message.text, "这是 Bot 的定时巡检", 1, true) ~= nil
			or string.find(message.text, "我刚刚建好你", 1, true) ~= nil)
	then
		return nil
	end
	local notice = parse_notice(message.text)
	if notice then
		if HIDDEN_KINDS[notice.kind] then
			return nil
		end
		return { id = message.id, role = "ticket", text = "", ticket = notice }
	end
	if is_notice_id(message.id) then
		-- Any other engine notice (model switch, channel delivery warning…)
		-- is never drawn as a message the person wrote; keep it as a quiet tip.
		local text = trim(type(message.text) == "string" and message.text or "")
		if text == "" then
			return nil
		end
		local first, rest = string.match(text, "^([^\n]*)\n?(.*)$")
		first = trim(first or "")
		rest = trim(rest or "")
		return {
			id = message.id,
			role = "ticket",
			text = "",
			ticket = { kind = "notice", id = "", title = first, detail = if rest ~= "" then rest else nil },
		}
	end
	if message.role == "user" or message.role == "mark" then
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
