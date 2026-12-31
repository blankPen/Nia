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
	-- Context rotation handover packet: model context, not a person's words.
	{ prefix = "[换脑]", kind = "internal" },
}

-- Notice kinds the person is not shown at all (no marker, no placeholder).
local HIDDEN_KINDS = {
	receipt = true,
	internal = true,
}

local QUESTION_PREFIX = "[提问]"
local QUESTION_MARKER = "<!--nia-question:"
local QUESTION_CUSTOM_PREFIX = "其他："

local function trim(text: string): string
	return (string.gsub(text, "^%s*(.-)%s*$", "%1"))
end

-- A Bot's question to the person (`[提问] … <!--nia-question:{json}-->`),
-- written by `bot_ask_question` into the chat document. The JSON payload is
-- the structured AskQuestion (question, options, multiSelect, allowCustom).
local function parse_question(text: any): any?
	if type(text) ~= "string" then
		return nil
	end
	local flat = string.gsub(text, "^%s+", "")
	if string.sub(flat, 1, #QUESTION_PREFIX) ~= QUESTION_PREFIX then
		return nil
	end
	local at = string.find(flat, QUESTION_MARKER, 1, true)
	if not at then
		return nil
	end
	local from = at + #QUESTION_MARKER
	local stop = string.find(flat, "-->", from, true)
	if not stop then
		return nil
	end
	local raw = string.sub(flat, from, stop - 1)
	local ok, decoded = pcall(ui.json.decode, raw)
	if not ok or type(decoded) ~= "table" then
		return nil
	end
	if type(decoded.question) ~= "string" or type(decoded.options) ~= "table" or #decoded.options == 0 then
		return nil
	end
	return decoded
end

local function split_parts(text: string): { string }
	local parts = {}
	for part in string.gmatch(text, "[^、]+") do
		table.insert(parts, trim(part))
	end
	return parts
end

local function custom_part(part: string): string?
	local head = string.sub(part, 1, #QUESTION_CUSTOM_PREFIX)
	if head == QUESTION_CUSTOM_PREFIX then
		return trim(string.sub(part, #QUESTION_CUSTOM_PREFIX + 1))
	end
	-- A colon typed as ASCII still means the same.
	local alt = string.sub(part, 1, #"其他:")
	if alt == "其他:" then
		return trim(string.sub(part, #"其他:" + 1))
	end
	return nil
end

-- How a person's message reads as an answer to this question, or nil when
-- it is not one of its answers:
--   "Merge PR"            an option's label
--   "A、B"                several labels (multi-select), in any order
--   "其他：…" / "A、其他：…" a typed answer, when the question allowed one
local function match_answer(text: string, q: any): any?
	local options = q.options or {}
	local exact = nil
	for _, o in options do
		if text == o.label then
			exact = o
		end
	end
	if exact then
		return { option_ids = { exact.id }, custom = nil }
	end
	local parts = split_parts(text)
	if #parts == 0 then
		return nil
	end
	local ids = {}
	local custom = nil
	for _, p in parts do
		local own = custom_part(p)
		if own ~= nil then
			if own == "" or custom ~= nil then
				return nil
			end
			custom = own
		else
			local hit = nil
			for _, o in options do
				if o.label == p then
					hit = o
				end
			end
			if not hit then
				return nil
			end
			table.insert(ids, hit.id)
		end
	end
	if custom ~= nil and q.allowCustom ~= true then
		return nil
	end
	if #ids == 0 and custom == nil then
		return nil
	end
	if #ids > 1 and q.multiSelect ~= true then
		return nil
	end
	return { option_ids = ids, custom = custom }
end

-- The terminal state of a question row, projected from what follows it:
-- the first message the person sent after it answers it (selected), or a
-- newer question / any other reply closes it (expired); nothing after it
-- yet leaves it waiting.
local function answer_of(rows: { any }, at: number, q: any): any
	local next_question = nil
	for j = at + 1, #rows do
		if rows[j].role == "question" then
			next_question = j
			break
		end
	end
	local reply = nil
	local limit = if next_question then next_question - 1 else #rows
	for j = at + 1, limit do
		if rows[j].role == "user" then
			reply = rows[j]
			break
		end
	end
	if not reply then
		if next_question then
			return { status = "expired", reason = "superseded", option_ids = {} }
		end
		return { status = "active", option_ids = {} }
	end
	local text = trim(reply.text or "")
	local matched = match_answer(text, q)
	if matched then
		return {
			status = "selected",
			option_ids = matched.option_ids,
			custom = matched.custom,
			text = text,
		}
	end
	return { status = "expired", reason = "typed", option_ids = {}, text = text }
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
	-- Only the engine's own assistant notice asks; words a person typed can
	-- never impersonate a card by pasting the marker.
	if message.role == "assistant" then
		local question = parse_question(message.text)
		if question then
			return { id = message.id, role = "question", text = "", question = question }
		end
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
		-- A question's terminal state is derived from the person's next
		-- message in the same conversation: no second ledger, the chat
		-- document stays the only record (persisted, synced, reloadable).
		for i, row in out do
			if row.role == "question" then
				row.answer = answer_of(out, i, row.question)
				-- The row's key carries its state: the transcript's list
				-- reuses a row's node by id, so a question that moves from
				-- waiting to answered (or closed) must read as a new row.
				row.source_id = row.id
				row.id = `{row.id}#{row.answer.status}`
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
