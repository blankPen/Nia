-- The Bots behind the main window, as the host keeps them (src/bots.rs):
-- each Bot's folder, persona and counts, the tickets it opened, and the
-- inbox of what waits on a person. Every row carries an `id`, so a page
-- keys its rows by it and they update in place.
--
--   bots.now:get()      { state = "loading" | "ready", bots = { { id, name,
--                        folder, harness, model?, soulSummary, homeChatId?,
--                        projectCount, runningTickets, todoTickets,
--                        paused } } }
--   bots.tickets:get()  { state, tickets = { { id, botId, number, title,
--                        status, alias, needKind?, workerChatId?, updatedAt } } }
--   bots.inbox:get()    { state, items = { { ticketId, botId, botName,
--                        number, title, need, updatedAt } } }
--   bots.call(method, params)  one of the engine's Bot methods, as a promise
--                        (`:after(ok, err)`; `err.message` an outcome word
--                        or the engine's own words)
--   bots.refresh()      reads the three lists again (the screens do this
--                        when they open, in case a watch hasn't come)
--
-- A ticket's `status`: "todo" | "running" | "waiting" | "done" |
-- "cancelled"; `need` what a waiting one waits for ({ kind, note,
-- question?, options }).

local M = {}

export type BotSummary = {
	id: string,
	name: string,
	folder: string,
	harness: string,
	model: string?,
	soulSummary: string,
	homeChatId: string?,
	projectCount: number,
	runningTickets: number,
	todoTickets: number,
	paused: boolean,
}

export type Need = { kind: string, note: string, question: string?, options: { string }? }

export type TicketSummary = {
	id: string,
	botId: string,
	number: number,
	title: string,
	status: string,
	alias: string,
	needKind: string?,
	workerChatId: string?,
	updatedAt: string,
}

export type InboxItem = {
	ticketId: string,
	botId: string,
	botName: string,
	number: number,
	title: string,
	need: Need,
	updatedAt: string,
}

M.now = ui.shared("bots", { state = "loading", bots = {} } :: { state: string, bots: { BotSummary } })
M.tickets_now = ui.shared("bot_tickets", { state = "loading", tickets = {} } :: { state: string, tickets: { TicketSummary } })
M.inbox_now = ui.shared("bot_inbox", { state = "loading", items = {} } :: { state: string, items: { InboxItem } })

M.bots = ui.computed(function(): { BotSummary }
	return M.now:get().bots or {}
end)
M.tickets = ui.computed(function(): { TicketSummary }
	return M.tickets_now:get().tickets or {}
end)
M.inbox = ui.computed(function(): { InboxItem }
	return M.inbox_now:get().items or {}
end)
M.state = ui.computed(function(): string
	return M.now:get().state
end)

function M.bot(id: string?): BotSummary?
	for _, bot in M.bots:get() do
		if bot.id == id then
			return bot
		end
	end
	return nil
end

-- What a ticket's status is called in the screens.
M.STATUS = {
	todo = "待办",
	running = "进行中",
	waiting = "等你",
	done = "完成",
	cancelled = "取消",
}

-- The Bot whose main chat this is, if it is one's.
function M.for_chat(chat_id: string): BotSummary?
	for _, bot in M.bots:get() do
		if bot.homeChatId == chat_id then
			return bot
		end
	end
	return nil
end

function M.call(method: string, params: any?): any
	return ui.call("bots.call", { method = method, params = params or {} })
end

function M.refresh()
	-- (A test host has no such action: the screens read what the fixture
	-- set, and that's enough there.)
	pcall(ui.invoke, "bots.refresh")
end

-- A Bot taken away: its own chat goes with it. The engine archives that chat
-- (src: bot/host.rs `delete_bot`), so the window closes it here — its tab,
-- or its pane of one — the panel's settings tab for it too, and a window
-- showing it goes back to a new chat.
-- (Its requires here, not at the top: this module is read as the window
-- loads, and the shell's own read it.)
function M.gone(chat_id: string?)
	if chat_id == nil or chat_id == "" then
		return
	end
	local route = require("@app/screens/shell/route")
	local splits = require("@app/screens/shell/split")
	local panel = require("@app/screens/panel/state")
	local at = route.chat:peek()
	if at.name == "session" and at.session == chat_id then
		-- (First: nothing focused on it, so no tab is made for it again.)
		route.new_chat()
	end
	splits.forget(chat_id)
	local key = panel.key(chat_id, nil, nil)
	for _, tab in panel.of(key).tabs do
		if tab.kind == "bot" then
			panel.close(key, tab.id)
		end
	end
end

return M
