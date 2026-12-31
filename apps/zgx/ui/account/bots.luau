-- The Bots behind the main window, as the host keeps them (src/bots.rs):
-- each Bot's folder, persona and counts, the tickets it opened, and the
-- inbox of what waits on a person. Every row carries an `id`, so a page
-- keys its rows by it and they update in place.
--
--   bots.now:get()      { state = "loading" | "ready", bots = { { id, name,
--                        folder, harness, model?, soulSummary, homeChatId?,
--                        projectCount, runningTickets, todoTickets,
--                        paused, avatar?, deviceId?, avatarFile? } } }
--   A Bot shared from another device carries `deviceId` (its source
--   device; nil on the Bot's own device); its settings are edited there.
--   bots.tickets:get()  { state, tickets = { { id, botId, number, title,
--                        status, alias, needKind?, needNote?, pullRequest?,
--                        pullRequestState?, workerChatId?, archived?,
--                        updatedAt, deviceId? } } }
--   A ticket's `pullRequestState` ("open" | "merged" | "closed" | "draft")
--   is its GitHub pull request's state, read by the host and put on the
--   list rows and a ticket's details alike; absent while unknown.
--   A ticket from another device carries `deviceId` (or belongs to a Bot
--   that carries one): its ledger lives there, so edits here name that
--   device as `targetDeviceId` and the engine forwards them there; see
--   bots.owner_device.
--   bots.inbox:get()    { state, items = { { ticketId, botId, botName,
--                        number, title, need, updatedAt } } }
--   bots.tasks_now:get() { state, tasks = { { id, botId, number, title,
--                        status, project?, chatId?, resultSummary,
--                        updatedAt } } }  (background tasks; status:
--                        "running" | "done" | "failed" | "cancelled")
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
	-- Dedicated Feishu/Channel session: same Bot memory, separate history
	-- from the main chat.
	channelChatId: string?,
	projectCount: number,
	runningTickets: number,
	todoTickets: number,
	paused: boolean,
	avatar: string?,
	deviceId: string?,
	avatarFile: string?,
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
	needNote: string?,
	displayState: string?,
	pullRequest: string?,
	pullRequestState: string?,
	workerChatId: string?,
	archived: boolean?,
	updatedAt: string,
	deviceId: string?,
}

function M.ticket_state(ticket: TicketSummary): string
	return ticket.displayState or (if ticket.status == "waiting" and ticket.needKind == "external"
		then "waiting-external" else ticket.status)
end

export type InboxItem = {
	ticketId: string,
	botId: string,
	botName: string,
	number: number,
	title: string,
	need: Need,
	updatedAt: string,
}

export type BotTaskSummary = {
	id: string,
	botId: string,
	number: number,
	title: string,
	status: string,
	project: string?,
	chatId: string?,
	resultSummary: string,
	updatedAt: string,
}

M.now = ui.shared("bots", { state = "loading", bots = {} } :: { state: string, bots: { BotSummary } })
M.tickets_now = ui.shared("bot_tickets", { state = "loading", tickets = {} } :: { state: string, tickets: { TicketSummary } })
M.inbox_now = ui.shared("bot_inbox", { state = "loading", items = {} } :: { state: string, items: { InboxItem } })
M.tasks_now = ui.shared("bot_tasks", { state = "loading", tasks = {} } :: { state: string, tasks: { BotTaskSummary } })

M.bots = ui.computed(function(): { BotSummary }
	return M.now:get().bots or {}
end)
M.tickets = ui.computed(function(): { TicketSummary }
	return M.tickets_now:get().tickets or {}
end)
M.inbox = ui.computed(function(): { InboxItem }
	return M.inbox_now:get().items or {}
end)
M.tasks = ui.computed(function(): { BotTaskSummary }
	return M.tasks_now:get().tasks or {}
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

-- Whether a Bot comes from another device (its row is shared here, its
-- ledger and folder live there).
function M.is_remote(bot: BotSummary?): boolean
	return bot ~= nil and bot.deviceId ~= nil and bot.deviceId ~= ""
end

-- The device that owns a ticket's ledger: the device the row was synced
-- from (`deviceId`), or the one its Bot lives on when the row itself
-- carries none; nil for this device's own tickets. Edits name it as
-- `targetDeviceId` so that device applies them to the ledger and the
-- updated row comes back through sync.
function M.owner_device(ticket: TicketSummary?): string?
	if ticket == nil then
		return nil
	end
	if ticket.deviceId ~= nil and ticket.deviceId ~= "" then
		return ticket.deviceId
	end
	local bot = M.bot(ticket.botId)
	if M.is_remote(bot) then
		return bot.deviceId
	end
	return nil
end

-- Whether a ticket was synced from another device (its ledger and worker
-- live there; edits here are forwarded there).
function M.is_remote_ticket(ticket: TicketSummary?): boolean
	return M.owner_device(ticket) ~= nil
end

-- The name the person gave a device ("" for no device id). Known devices
-- come from the sessions list; an unknown one still says it's elsewhere.
function M.device_name(device_id: string?): string
	if device_id == nil or device_id == "" then
		return ""
	end
	local ok, sessions = pcall(require, "@account/sessions")
	if ok then
		for _, d in sessions.devices:get() do
			if d.id == device_id then
				return d.name or ""
			end
		end
	end
	return ui.t("shell.sidebar.unknown_device"):get()
end

-- What a ticket's status is called in the screens. One canonical word per
-- status, shared by every screen, the ticket strip and the Bot's replies:
-- 待办 / 进行中 / 等你决定 / 已完成 / 已取消.
M.STATUS = {
	todo = "待办",
	running = "进行中",
	waiting = "等你决定",
	done = "已完成",
	cancelled = "已取消",
}

-- Whether this chat is a Bot's dedicated Channel session (not its main
-- chat, not an archived old main chat).
function M.is_channel_chat(chat_id: string): boolean
	for _, bot in M.bots:get() do
		if bot.channelChatId == chat_id then
			return true
		end
	end
	return false
end

-- The name a ticket is shown by everywhere (issue rows, worker tabs, the
-- ticket strip, Bot replies): always `NIA-<number>`, never `tk-<number>`.
function M.code(ticket: { number: number?, id: string? }?): string
	local number = if ticket then ticket.number else nil
	if type(number) == "number" and number > 0 then
		return string.format("NIA-%d", number)
	end
	local id = if ticket then ticket.id else nil
	if type(id) == "string" and id ~= "" then
		local found = string.match(id, "(%d+)$")
		if found then
			return "NIA-" .. found
		end
		return string.upper(id)
	end
	return "NIA-0"
end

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
