-- A worker shown on the left, as an ordinary session is: its chat in the
-- main page, its own workspace's files and terminal in the right panel.
-- A worker normally lives only as a panel tab of its Bot's home chat
-- (screens/bots/open_worker); the panel's quick action asks for this
-- instead, so the workspace and terminal of the worker's session can be
-- read.
--
-- It is not made a second session of the sidebar: the worker is kept out
-- of the session list (screens/shell/sidebar), and the temporary row here
-- (screens/shell/sidebar's notice) shows only while the page is on that
-- worker chat. Leaving the page, picking another session, closing the
-- window, or × on the row goes back to the Bot's home chat, where the
-- worker's panel tab is open again; nothing is added to the session list,
-- and the last route kept across launches never saves a worker chat
-- (screens/shell/route).

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local state = require("@app/screens/panel/state")

local shell_view: any = nil
do
	local ok, found = pcall(function()
		return (require :: any)("@app/screens/shell/view")
	end)
	if ok then
		shell_view = found
	end
end

local M = {}

-- The worker opened on the left, while it is: `{ chat, title, botId?,
-- home?, back? }`. Not persisted: a launch always comes back to an
-- ordinary route.
M.active = ui.state("shell_worker_left", nil :: any)

local function ticket_of_chat(chat: string?): any?
	if type(chat) ~= "string" or chat == "" then
		return nil
	end
	for _, t in bots.tickets:get() do
		if t.workerChatId == chat then
			return t
		end
	end
	return nil
end

local function label(ticket: any): string
	local code = if ticket.id and ticket.id ~= "" then ticket.id else string.format("tk-%d", ticket.number or 0)
	return string.format("%s · %s", code, ticket.title or "")
end

-- The worker on the page now, if it is one: by its ticket, or by `active`
-- (a worker chat just opened, while the route is still catching up).
M.current = ui.computed(function(): any?
	local s = route.session:get()
	if not s then
		return nil
	end
	local ticket = ticket_of_chat(s.id)
	local act = M.active:get()
	if act and act.chat == s.id then
		local title = if act.title and act.title ~= "" then act.title elseif ticket then label(ticket) else ""
		return {
			chat = s.id,
			ticket = ticket,
			title = title,
			bot = (ticket and bots.bot(ticket.botId)) or (act.botId and bots.bot(act.botId)) or nil,
		}
	end
	if ticket then
		return {
			chat = s.id,
			ticket = ticket,
			title = label(ticket),
			bot = bots.bot(ticket.botId),
		}
	end
	return nil
end)

-- Opens the panel for the chat a move just went to, once the route's
-- chat has followed it (route.chat follows the route a beat later, so
-- view.set_files right after open_session would open the one left behind).
local function open_panel(chat: string)
	ui.after(0, function()
		local c = route.chat:peek()
		if c.name == "session" and c.session == chat and shell_view and shell_view.set_files then
			shell_view.set_files(true)
		end
	end)
end

local function workspace_tabs(chat: string)
	local key = "chat:" .. chat
	local files, terminal = nil, nil
	for _, t in state.of(key).tabs do
		if t.kind == "files" then
			files = files or t.id
		elseif t.kind == "terminal" then
			terminal = terminal or t.id
		end
	end
	if not files then
		files = state.open(key, "files")
	end
	if not terminal then
		terminal = state.open(key, "terminal")
	end
	state.activate(key, files)
end

-- Shows the worker chat on the left, as the session of the page, with a
-- Files tab and a Terminal tab of its own waiting in the panel.
function M.open(chat: string?, opts: { title: string? }?)
	if type(chat) ~= "string" or chat == "" then
		return
	end
	local ticket = ticket_of_chat(chat)
	local bot = ticket and bots.bot(ticket.botId) or nil
	local before = M.active:peek()
	local at = route.chat:peek()
	local back = if at and at.name == "session" and at.session and at.session ~= chat then at.session else nil
	if not back and before and before.chat == chat then
		back = before.back
	end
	local title = if opts and opts.title and opts.title ~= "" then opts.title elseif ticket then label(ticket) else ""
	M.active:set({
		chat = chat,
		ticketId = ticket and ticket.id or nil,
		title = title,
		botId = (ticket and ticket.botId) or (bot and bot.id) or nil,
		home = (bot and bot.homeChatId) or (before and before.home) or nil,
		back = back,
	})
	route.open_session(chat)
	workspace_tabs(chat)
	open_panel(chat)
end

-- A click on the temporary row: the worker is already on the page, so
-- there is nothing to move; Files comes back in front.
function M.reveal()
	local cur = M.current:peek()
	if cur then
		M.open(cur.chat, { title = cur.title })
	end
end

-- Leaves the worker's page: back to its Bot's home chat, the worker's
-- panel tab in front there (where it lives as a tab, never a session).
function M.leave()
	local cur = M.current:peek()
	local act = M.active:peek()
	local chat = (cur and cur.chat) or (act and act.chat)
	if not chat then
		M.active:set(nil)
		return
	end
	local ticket = (cur and cur.ticket) or ticket_of_chat(chat)
	local title = (cur and cur.title) or (act and act.title) or ""
	local bot = (cur and cur.bot) or (ticket and bots.bot(ticket.botId)) or (act and act.botId and bots.bot(act.botId)) or nil
	local home = (bot and bot.homeChatId) or (act and act.home) or nil
	M.active:set(nil)
	if home and home ~= "" and home ~= chat then
		route.open_session(home)
		local key = "chat:" .. home
		local found = nil
		for _, t in state.of(key).tabs do
			if t.kind == "worker" and t.chat == chat then
				found = t.id
				break
			end
		end
		if found then
			state.activate(key, found)
		else
			state.open(key, "worker", { chat = chat, title = title })
		end
		open_panel(home)
		return
	end
	local back = act and act.back
	if back and back ~= "" and back ~= chat then
		route.open_session(back)
		return
	end
	route.new_chat()
end

-- The temporary row, in the sidebar's notice above the projects: there
-- only while the page is on a worker chat, one at most, marked temporary
-- so it doesn't read as a session kept in the list.
function M.view(): Node
	local shown = ui.computed(function(): boolean
		return M.current:get() ~= nil
	end)
	return ui.show(shown, ui.column {
		id = "sidebar-worker",
		w_full = true,
		gap = "$space.1",
		ui.row {
			id = "sidebar-worker-head",
			w_full = true,
			h = 24,
			items = "center",
			pl = "$space.2",
			pr = "$space.1",
			color = "$text.tertiary",
			ds.FadeText {
				ui.t("bots.worker_left.section"):get(),
				text_size = "$font.size.xs",
				weight = "$font.weight.medium",
			},
		},
		ds.Surface {
			id = "sidebar-worker-row",
			role = "button",
			kind = "plain",
			depth = "flat",
			selected = true,
			w_full = true,
			h = 30,
			shrink = 0,
			rounded = "$radius.lg",
			on_click = M.reveal,
			ui.row {
				w_full = true,
				h_full = true,
				shrink = 0,
				px = "$space.2",
				gap = "$nia.space.tight",
				items = "center",
				ds.Tile { size = 20, inside = ds.Icon { name = "side-chat", size = 14 } },
				ds.FadeText {
					function(): string
						local c = M.current:get()
						return if c then c.title else ""
					end,
					grow = 1,
					min_w = 0,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
				},
				ds.Text {
					ui.t("bots.worker_left.temporary"):get(),
					text_size = "$font.size.xs",
					color = "$text.tertiary",
				},
				ds.IconButton {
					id = "sidebar-worker-close",
					icon = "close",
					label = ui.t("bots.worker_left.close"),
					tooltip = ui.t("bots.worker_left.close_tooltip"):get(),
					tooltip_side = "bottom",
					size = "sm",
					tone = "quiet",
					on_click = function()
						M.leave()
					end,
				},
			},
		},
	})
end

return M