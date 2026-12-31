-- Marks in the conversation: quoting a passage from anywhere (the
-- transcript, a file, a terminal) into the composer, and sending a mark as
-- a message of its own. The one place that reaches the chat's store: ds/
-- marks and ds/mark_card stay free of the chat screens, and the file and
-- terminal pages come through here as the conversation does.
--
--   ChatMarks.attach_quote(source, text)   quoted into the composer (ds/quote)
--   ChatMarks.send(mark, chat?)             sent as its own message
--
-- A mark's message is ds/marks' `with_marks("", { mark })`: the host splits
-- it back out (apps/zgx/src/chat.rs `split_marks`) and shows it as a card
-- row (role "mark"), whoever the mark came from.

local Marks = require("@ds/marks")
local T = require("@ds/transcript")
local toast = require("@ds/toast")
local locale = require("@ds/locale")
local store = require("@app/screens/chat/store")
local shared = require("@app/screens/chat/shared")

local M = {}

local function failed(why: any, text: string)
	local body = if type(why) == "table" and why.message then tostring(why.message) else tostring(why)
	toast.show { title = locale.s("ds.mark.send_failed"), body = body, tone = "danger" }
	-- (The words are not lost: they wait in the composer to be sent again.)
	store.insert(text)
end

-- Ask the host to send; when it cannot even be asked (a panel shown on its
-- own, with no chat page and so no chat.send), the mark waits in the
-- composer's draft instead. The promise, or nil when the call itself failed.
local function deliver(req: any, text: string): any
	local ok, p = pcall(store.send, req)
	if not ok or type(p) ~= "table" or type(p.after) ~= "function" then
		failed(if not ok then p else "not sent", text)
		return nil
	end
	return p
end

local function afterwards(p: any, text: string)
	p:after(function() end, function(e: any)
		failed(e, text)
	end)
end

-- Quote a selection into the chat's composer (its chip there, its words in
-- the prompt). Whether there was a chat page to take it.
function M.attach_quote(source: Marks.Source, text: string): boolean
	shared.attach_quote(Marks.quote(source, text))
	return true
end

-- Send a mark as its own message: to `chat` (when given and live), else to
-- the chat shown. While a turn runs the host queues it at the turn's end
-- (the way a typed message waits). Without a chat it goes into the
-- composer's draft, to send when there is one. "sent", "draft", or nil.
function M.send(mark: Marks.Mark, chat: string?): string?
	local text = Marks.with_marks("", { mark })
	local sid = if chat and chat ~= "" then chat else shared.showing()
	if not sid or sid == "" then
		store.insert(text)
		return "draft"
	end
	local s = store.session:peek()
	local live = if s and s.id == sid then s else nil
	if live and live.running then
		local p = deliver({ session = sid, text = text, attachments = {} }, text)
		if not p then
			return "draft"
		end
		afterwards(p, text)
		return "sent"
	end
	local mid = store.new_id()
	local req: { [string]: any } = { session = sid, text = text, attachments = {}, message_id = mid }
	if not live then
		-- (Not the conversation on screen: nothing to show its card in.)
		local p = deliver(req, text)
		if not p then
			return "draft"
		end
		afterwards(p, text)
		return "sent"
	end
	-- (Its card joins the conversation at once, as a typed prompt does; the
	-- host's copy arrives with the same id, the same row.)
	local sent = false
	T.send(function()
		local p = deliver(req, text)
		if not p then
			return
		end
		sent = true
		local list = store.messages
		if list:index_of("id", mid) == nil then
			list:push { id = mid, role = "mark", text = "", marks = { mark }, waiting = "sending" }
		end
		afterwards(p, text)
	end, mid)
	return if sent then "sent" else "draft"
end

return M
