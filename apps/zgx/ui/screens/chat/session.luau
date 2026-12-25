-- A session's page: its conversation, virtualized (ds/transcript), a reply
-- streaming into it in place, and room at its foot for the composer, which
-- docks there (screens/chat/composer: one composer for the window, its
-- height reported in `chat_dock_h`).
--
-- The session shown follows `id` (a string, a function or a state) or,
-- without one, the route's. Moving to another session watches that one
-- instead: its transcript comes, loading meanwhile, then shows from its
-- end. The page itself stays: only what shows a session's words changes.

local ds = require("@ds")
local T = require("@ds/transcript")
local store = require("@app/screens/chat/store")
local route = require("@app/screens/shell/route")
-- Its side chats and subagents, in a card at the top right (the title
-- bar's "Show session details").
local lanes = require("@app/screens/chat/lanes")
-- The session overview card, floating beside the conversation (its switch
-- is the title bar's overview button).
local overview = require("@ds/session_overview")
local TurnGlue = require("@app/screens/chat/turn_glue")
local shared = require("@app/screens/chat/shared")
local prefs = require("@app/screens/settings/prefs")
local ReplyImages = require("@app/screens/chat/reply_images")
local FileLinks = require("@app/screens/chat/file_links")
local files = require("@app/screens/files/api")
local LinkChips = require("@app/screens/chat/link_chips")
local LinkMenu = require("@app/screens/chat/link_menu")
local Find = require("@app/screens/chat/find")
local boundary = require("@app/screens/shell/boundary")
local BotMessages = require("@app/screens/chat/bot_messages")
local BotTickets = require("@app/screens/chat/bot_tickets")

-- The pictures replies show, read from the open chat's folder on its device.
local pictures = ReplyImages.for_session(function(): any
	local s = store.session:get()
	return if s and s.state ~= "missing" then s else nil
end)
-- The pictures sent with its messages: on another device, read from there.
local sessions = require("@account/sessions")
local Bots = require("@account/bots")
local toast = require("@ds/toast")
local sent_pictures = ReplyImages.for_attachments(function(): any
	local s = store.session:get()
	if not s or s.state == "missing" then
		return nil
	end
	return { id = s.id, device = s.device, cwd = s.cwd, here = sessions.here:get() }
end)

export type Id = string | () -> string? | State<string?> | nil

-- Dismissed context warnings, per chat, for this app run.
local rotate_dismissed = ui.shared("chat.rotate_dismissed", {} :: { [string]: boolean })
local rotating = ui.shared("chat.rotate_busy", false)

-- The Bot that owns the chat `chat_id`: the latest main chat via
-- `homeChatId`, otherwise the Bot that owns an old main chat (`bot_id`).
local function row_bot_id(chat_id: string): string?
	local now = sessions.now:get()
	for _, c in now.chats or {} do
		if c.id == chat_id then
			return c.bot_id
		end
	end
	for _, c in now.archived or {} do
		if c.id == chat_id then
			return c.bot_id
		end
	end
	return nil
end

-- The Bot's current main chat, when this chat is still the Bot's home chat
-- and its context has reached the configured threshold and the warning isn't
-- put away. Only the current main chat gets a prompt: ordinary chats and
-- already-archived old main chats don't. (The engine also rotates the main
-- chat automatically once it is idle past the budget.)
local function context_full(s: any): any?
	if not s or s.state == "missing" then
		return nil
	end
	local bot = Bots.for_chat(s.id)
	if not bot or Bots.is_remote(bot) or bot.homeChatId ~= s.id then
		return nil
	end
	local fraction = s.context
	if fraction == nil and s.context_tokens and s.context_window and s.context_window > 0 then
		fraction = s.context_tokens / s.context_window
	end
	if fraction == nil then
		return nil
	end
	local percent = bot.contextRotatePercent or 80
	if fraction * 100 < percent then
		return nil
	end
	if rotate_dismissed:get()[s.id] then
		return nil
	end
	return { bot = bot, percent = percent, fraction = fraction }
end

-- An old main chat of a Bot (archived, or revived by a reply): it still
-- belongs to the Bot, but the Bot's main chat is somewhere else now.
local function old_home(s: any): any?
	if not s or s.state == "missing" then
		return nil
	end
	local bot_id = row_bot_id(s.id)
	if not bot_id then
		return nil
	end
	local bot = Bots.bot(bot_id)
	if not bot or not bot.homeChatId or bot.homeChatId == s.id then
		return nil
	end
	return bot
end

-- The docked composer's geometry and the room the transcript keeps under
-- it (screens/chat/dock: a side chat's tab docks its composer the same).
local Dock = require("@app/screens/chat/dock")

local function resolve(id: Id): () -> string?
	if type(id) == "string" then
		return function()
			return id
		end
	elseif type(id) == "function" then
		return id :: () -> string?
	elseif id ~= nil then
		local s = id :: any
		return function()
			return s:get()
		end
	end
	return function()
		local now = route.current:get()
		return if now.name == "session" then now.session else nil
	end
end

-- Placeholder rows while a transcript comes: a prompt, a reply's lines.
-- How long a chat being read shows nothing before its skeleton: a chat
-- kept here has come by then.
local SKELETON_AFTER = 400
-- How many session pages have been made, naming each one's own state.
local made = 0

local function loading(): Node
	return ui.column {
		id = "chat-session-loading",
		w_full = true,
		h_full = true,
		items = "center",
		pt = "$space.8",
		px = "$space.5",
		ui.column {
			w_full = true,
			max_w = function(): number
				return prefs.conversation_measure()
			end,
			gap = "$space.3",
			ui.row { w_full = true, justify = "end", ds.Skeleton { w = 220, h = 36, rounded = "$nia.prose.bubble.radius" } },
			ds.Skeleton { w = 120 },
			ds.Skeleton { w_full = true },
			ds.Skeleton { w = "80%" },
			ds.Skeleton { w = "60%" },
		},
	}
end

local function Session(id: Id?): Node
	local which = resolve(id :: any)
	-- A file a reply links or a prompt mentions: opened in the session's
	-- panel (a link outside its folder stays as it is); a chat mentioned,
	-- that chat. A relative or partial path is resolved to the workspace's
	-- file first. A local HTML page opens in the browser (the system's own
	-- app); `viewer` (the menu's Open in File Viewer) opens it in the panel
	-- instead.
	local function open_link(target: string, external: boolean?, viewer: boolean?)
		local chat = string.match(target, "^nia%-chat:([%w%-_]+)$")
		if chat then
			route.open_session(chat)
			return
		end
		local terminal = string.match(target, "^nia%-terminal:([%w%-_]+)$")
		if terminal then
			local panel: any = boundary.load("@app/screens/panel")
			local s = store.session:peek()
			local id = which()
			if panel and panel.open_terminal and id then
				(panel.open_terminal :: any)(id, terminal, if s then s.device else nil, route.project:peek())
			end
			return
		end
		local s = store.session:peek()
		local r = FileLinks.resolve(target, if s then s.cwd else nil)
		if not r then
			return
		end
		local panel: any = boundary.load("@app/screens/panel")
		local id = which()
		local here = s ~= nil and (s.device == nil or s.device == sessions.now:peek().here)
		local function opened(path: string)
			local name = string.match(path, "([^/]+)/?$") or path
			local html = FileLinks.is_html(path)
			if external or (html and here and not viewer) then
				-- (Command-click or the menu, or a local HTML page: opened with
				-- the system's own app on this Mac; another device's, or one
				-- that can't be, says so.)
				if not (here and s) then
					ds.toast.show { title = ui.t("ds.links.file_elsewhere"), tone = "warning" }
					return
				end
				local opening = if r.outside
					then files.open_path({ chat = s.id, device = s.device }, path)
					else files.open_external({ chat = s.id, device = s.device, root = s.cwd }, path)
				opening:after(function() end, function()
					ds.toast.show { title = ui.t("files.workspace.not_opened", { name = name }), tone = "danger" }
				end)
				return
			end
			if r.outside and not here then
				ds.toast.show { title = ui.t("ds.links.file_elsewhere"), tone = "warning" }
				return
			end
			if panel and id then
				-- (Its line too, for the files pane to go to. One outside the
				-- session's folder goes by its whole path: read-only, in a tab
				-- of its own without the tree.)
				local open = panel.open_link or panel.open_file
				if open then
					open(id, path, route.project:peek(), { line = r.line, column = r.column, end_line = r.end_line }, true)
				end
			end
		end
		if r.outside or not s or not files.resolve then
			opened(r.path)
			return
		end
		files.resolve({ chat = s.id, device = s.device, root = s.cwd }, r.path):after(function(res: any)
			local found = if type(res) == "table" and type(res.path) == "string" and res.path ~= "" then res.path else r.path
			opened(found)
		end, function()
			opened(r.path)
		end)
	end
	-- Watch the session the page is on, and let it go as the page goes.
	ui.effect(function()
		store.open(which())
	end)
	-- Let go only once the route has left sessions: a page made again (a
	-- reload, a template saved) keeps watching, mid-reply included.
	ui.on_cleanup(function()
		ui.after(0, function()
			if route.current:peek().name ~= "session" then
				store.open(nil)
			end
		end)
	end)
	local offset = shared.offset
	local room = Dock.room(function(): number
		return shared.dock_h:get()
	end, function(): number
		return shared.dock_target:get()
	end)
	-- Another session opened: where it was left (its place kept as the
	-- reader left it), else its latest; the one left keeps its place for
	-- coming back. (Only when the id moves: what the route reads changes as
	-- sessions do, and a page made again by a reload stays where it was.)
	-- The transcript stays; its rows' list is made anew for it (its
	-- `session`, `shown`, below), which puts the view there.
	local entering: { id: string, at_end: boolean }? = nil
	ui.effect(function()
		local s = which()
		local left = shared.shown:peek()
		if s and s ~= left then
			ui.batch(function()
				local places = table.clone(shared.places:peek())
				if left then
					places[left] = shared.anchor:peek()
				end
				local back = places[s]
				shared.places:set(places)
				entering = { id = s, at_end = back == nil }
				offset:set(T.PAST_END)
				shared.anchor:set(back)
				shared.shown:set(s)
			end)
		end
	end)
	-- A chat still being read, for long enough to say so (`SKELETON_AFTER`):
	-- before then nothing shows at all. One kept on this device comes in a
	-- frame or two from its copy here (the engine reads it first, whatever
	-- its host's state), and shows no skeleton on its way.
	-- (A state of its own each page, made at the top level too: a page
	-- built outside a component.)
	made += 1
	local waited = ui.state(`chat_session_waited_{made}`, "")
	-- The room the chat itself has (its pane's width), followed as the
	-- panel opens, the sidebar folds or the window splits: the overview
	-- card keeps beside the conversation's column with it, not the window's.
	local span = ui.state(`chat_session_span_{made}`, 0)
	ui.effect(function()
		local want = which()
		waited:set("")
		if want then
			ui.after(SKELETON_AFTER, function()
				if which() == want then
					waited:set(want)
				end
			end)
		end
	end)
	-- What shows: the transcript once its session is the one asked for and
	-- has come; a word when it can't be had.
	local kind = ui.computed(function(): string
		local s = store.session:get()
		local want = which()
		if not want then
			return "missing"
		end
		if not s or s.id ~= want or s.state == "loading" then
			return if waited:get() == want then "loading" else "waiting"
		end
		return s.state
	end)
	-- The session it shows, for what lands inside the page (the transcript,
	-- the composer; a plugin's node): its id, which the host resolves.
	local session = ui.computed(function(): string?
		return which()
	end)
	-- Bot main chats keep the full transcript in the store. The presentation
	-- list removes worker reports, tool rows and system seams before the
	-- transcript virtualizer sees it.
	local visible_messages = BotMessages.for_session(store.messages, which)
	-- Files carried over the page (the transcript, under the composer)
	-- attach to the composer, as a drop on it does.
	local zone = shared.drop_zone("session")
	return ui.column {
		id = "chat-session",
		provide = { session = session },
		on_resize = function(size: { w: number, h: number })
			span:set(size.w)
		end,
		on_file_hover = zone.on_file_hover,
		on_file_drop = zone.on_file_drop,
		drop_when = zone.drop_when,
		on_drag_over = zone.on_drag_over,
		on_drag_leave = zone.on_drag_leave,
		on_hover = zone.on_hover,
		on_drop = zone.on_drop,
		w_full = true,
		h_full = true,
		min_h = 0,
		-- A bare Escape that reached the page (nothing inside took it): the
		-- setting's "Escape stops the agent".
		on_key = function(e): boolean
			if e.key == "Escape" and not e.shift and not e.cmd and not e.alt then
				return store.escape()
			end
			return false
		end,
		ui.presence(kind, function(k: string): Node
			if k == "waiting" then
				return ui.div { w_full = true, h_full = true }
			elseif k == "loading" then
				return loading()
			elseif k == "missing" then
				return ds.EmptyState {
					icon = "chat-round-line",
					title = ui.t("chat.session.missing_title") :: any,
					body = ui.t("chat.session.missing_body") :: any,
					action = {
						label = ui.t("chat.session.new_chat") :: any,
						on_click = function()
							route.new_chat(nil)
						end,
					},
					fill = true,
				}
			elseif k == "offline" then
				return ds.EmptyState {
					icon = "wifi-off",
					title = ui.t("chat.session.offline_title") :: any,
					body = ui.t("chat.session.offline_body") :: any,
					action = {
						label = ui.t("common.retry") :: any,
						on_click = function()
							store.open(nil)
							store.open(which())
						end,
					},
					fill = true,
				}
			end
			local tickets, has_tickets = BotTickets.view(which, room.foot)
			return ui.column {
				hook = "chat.transcript",
				w_full = true,
				h_full = true,
				min_h = 0,
				-- Under the composer, to its footer's line.
				pb = Dock.page_pad(),
				ui.column {
					w_full = true,
					ui.show(ui.computed(function(): boolean
						return old_home(store.session:get()) ~= nil
					end), ds.Banner {
						edge = true,
						tone = "info",
						title = ui.t("chat.session.old_home_title") :: any,
						body = ui.t("chat.session.old_home_body") :: any,
						action = {
							label = ui.t("chat.session.old_home_action") :: any,
							on_click = function()
								local bot = old_home(store.session:peek())
								if bot and bot.homeChatId then
									route.open_session(bot.homeChatId)
								end
							end,
						},
					}),
					ui.show(ui.computed(function(): boolean
						return context_full(store.session:get()) ~= nil
					end), ds.Banner {
						edge = true,
						tone = "warning",
						title = ui.t("chat.session.rotate_title") :: any,
						body = ui.t("chat.session.rotate_body") :: any,
						action = {
							label = ui.t("chat.session.rotate_action") :: any,
							on_click = function()
								local full = context_full(store.session:peek())
								if not full or rotating:get() then
									return
								end
								local from = store.session:peek()
								if not from then
									return
								end
								rotating:set(true)
								Bots.call("RotateBotHomeChat", { botId = full.bot.id, fromChatId = from.id }):after(function(res: any)
									rotating:set(false)
									Bots.refresh()
									if res and res.chatId then
										route.open_session(res.chatId)
									end
								end, function(err: any)
									rotating:set(false)
									local message = if type(err) == "table" and err.message then err.message else ui.t("chat.session.rotate_failed"):get()
									toast.show { title = message, tone = "danger" }
								end)
							end,
						},
						on_dismiss = function()
							local s = store.session:peek()
							if s then
								local next = {}
								for k, v in rotate_dismissed:get() do
									next[k] = v
								end
								next[s.id] = true
								rotate_dismissed:set(next)
							end
						end,
					}),
				},
				ui.column {
					w_full = true,
					grow = 1,
					min_h = 0,
					-- (The find bar floats over its top end.)
					relative = true,
					-- One for every session shown: its rows are each session's
					-- (`shown`, which the switch sets with its place), a chat
					-- switched to opening where it was left, or at its latest;
					-- the rest of it (its scrollbar, the way back to the latest,
					-- a selection's bar) stays as it is.
					T.Transcript {
						-- Settings' "Conversation width", followed as it moves.
						-- (A little wider than the composer each side, so it's
						-- seen fading as it passes behind.)
						measure = function(): number
							return prefs.conversation_measure() + 24
						end,
						side = 20,
						fade_lead = 12,
						messages = visible_messages,
						offset = offset,
						-- Made again (a reload, a template saved), it comes
						-- back where it was.
						keep = shared.anchor,
						-- The session shown: another one swaps its rows.
						session = shared.shown,
						-- (A chat switched back to: whether it was left at its end.)
						was_at_end = function(id: string): boolean?
							return if entering and entering.id == id then entering.at_end else nil
						end,
						-- When tickets sit below the list, they already reserve
						-- the composer's height.
						foot = function(): number
							return if has_tickets() then 0 else room.foot()
						end,
						foot_target = function(): number
							return if has_tickets() then 0 else (room.foot_target or room.foot)()
						end,
						-- (Its pair with the window's composer: shared's
						-- `pill_width_of`.)
						beside = function(): number?
							return shared.pill_width_of("waiting", "window"):get()
						end,
						on_jump_width = shared.pill_teller("jump", "page"),
						draft = store.draft,
						-- Settings' compact transcript: each reply's work
						-- folded into one group.
						compact = function(): boolean
							return prefs.compact_transcript:get()
						end,
						on_mention = shared.mention,
						chat_of = shared.chat_of,
						open_sender = function(chat: string, title: string)
							local s = which()
							if s then
								lanes.open(s, { kind = "side_chat", id = chat, title = title })
							end
						end,
						-- An unfinished turn whose host is gone says so, not
						-- its working word (screens/chat/turn_state).
						turn_state = TurnGlue.of(function(): any
							return store.session:get()
						end),
						on_retry = function(message: string)
							local s = which()
							if s then
								store.retry(s, message)
							end
						end,
						on_attach = shared.attach_quote,
						pictures = pictures,
						sent_pictures = sent_pictures,
						-- A subagent's spawn opens its lane, a panel tab
						-- (the shipping app's `OpenSubagent`).
						on_open_subagent = function(sub: any)
							local s = which()
							if s then
								lanes.open_subagent(s, sub)
							end
						end,
						open_link = open_link,
						-- Their context menus (screens/chat/link_menu).
						link_chip = LinkChips(function(): any
							return store.session:peek()
						end),
						link_menu = LinkMenu(open_link, function(): any
							return store.session:peek()
						end),
						-- ⌘F's find (screens/chat/find): its matches marked.
						find = Find.marks(),
					},
					Find.Bar(),
				},
				tickets,
			}
		end, { w_full = true, grow = 1, min_h = 0 }),
		lanes.Overlay(),
		-- The session overview card (ds/session_overview): the title bar's
		-- overview button opens and closes it.
		overview.Overlay(which, function(): number
			return span:get()
		end),
	}
end

return Session
