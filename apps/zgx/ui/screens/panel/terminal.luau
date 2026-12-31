-- A terminal tab: a shell on the session's device, in its folder, through
-- the engine's terminal calls (src/terminal.rs), drawn by zgx's terminal.
--
-- The tab opens its engine terminal once and keeps its id (and the
-- command zgx runs for it) with the tab (screens/panel/state), and zgx
-- keeps its session by the tab's id: switching tabs, sessions or reloading
-- shows the same shell, running, at once. Closing the tab asks first if a
-- program is running in it (the host says), then ends both.
--
--   Terminal.Terminal { key, tab, project, session }
--   Terminal.title(tab)            what the shell calls itself, if anything
--   Terminal.closing(tab, done)    done(busy): whether closing ends a program
--   Terminal.close(tab)            the tab's terminal ended

local ds = require("@ds")
local ContextMenu = require("@ds/context_menu")
local locale = require("@ds/locale")
local Marks = require("@ds/marks")
local MarkCard = require("@ds/mark_card")
local ChatMarks = require("@app/screens/chat/marks")
local state = require("@app/screens/panel/state")
local api = require("@app/screens/panel/terminal_api")
local Find = require("@app/screens/panel/terminal_find")
local files_paths = require("@app/screens/files/paths")

type Tab = state.Tab

local M = {}

-- A terminal's selection and its mark, kept by the tab's id in shared state
-- so streaming output (zgx's terminal redrawing its rows), a title change or
-- the tab showing again never drops them: `{ text, x, y, dx, dy, mode =
-- "bar" | "bubble", terminal }`. (`x`/`y` are the release point, `dx`/`dy`
-- the press's, in the pane's own points.)
local SELECTIONS = ui.shared("ds.marks.terminal", {} :: { [string]: any })
local DEMO = ui.shared("ds.marks.terminal_demo", nil :: any)
-- (A primary drag over a terminal's native view ended: `{ seq, moved }`,
-- written by the host (src/terminal.rs) where zgx draws the terminal
-- itself, as the pane's pointer handlers never hear it there.)
local DRAG_EVENTS = ui.shared("terminal.drag_select", nil :: any)
local DRAGS: { [string]: any } = {}
local LAST_AT: { [string]: any } = {}
local DRAG_SEEN: { [string]: number } = {}
local DEMO_APPLIED: { [string]: any } = {}
-- The pane's padding round the terminal (`$space.2`), where its node starts
-- in the pane: the terminal's own pointer is from its node's corner.
local PAD = 8

local function set_selection(tab_id: string, entry: any?)
	local all = table.clone(SELECTIONS:peek())
	all[tab_id] = entry
	SELECTIONS:set(all)
end

-- Where the bar and the bubble stand in the pane: under the selection, or
-- over it when the pane's foot is near, kept inside it.
local function bar_pos(e: any, r: any): (number, number)
	local w, h = r.w or 0, r.h or 0
	local bw, bh = 154, 34
	local x = math.clamp((e.x or 40) - 24, 8, math.max(8, w - bw - 8))
	local below = (e.y or 40) + 14
	local y = if below + bh <= h - 8 then below else math.max(8, (e.dy or e.y or 40) - bh - 8)
	return x, y
end

local function bubble_pos(e: any, r: any): (number, number, number)
	local w, h = r.w or 0, r.h or 0
	local bw = math.min(380, math.max(240, w - 16))
	local bh = 178
	local x = math.clamp((e.x or 40) - 24, 8, math.max(8, w - bw - 8))
	local below = (e.y or 40) + 14
	local y = if below + bh <= h - 8 then below else math.max(8, (e.dy or e.y or 40) - bh - 8)
	y = math.clamp(y, 8, math.max(8, h - bh - 8))
	return x, y, bw
end

local function in_overlay(e: any, x: number, y: number, r: any): boolean
	if e.mode == "bubble" then
		local bx, by, bw = bubble_pos(e, r)
		return x >= bx - 4 and x <= bx + bw + 4 and y >= by - 4 and y <= by + 194
	end
	local bx, by = bar_pos(e, r)
	return x >= bx - 4 and x <= bx + 166 and y >= by - 4 and y <= by + 40
end

local function terminal_source(tab: Tab?): any
	if not tab then
		return { kind = "terminal" }
	end
	return {
		kind = "terminal",
		terminal = tab.terminal or tab.id,
		title = M.title(tab),
	}
end

-- Where the terminal runs (as the files pane works): the session's chat on
-- its device, or a project's folder with none open.
local target_of = files_paths.target_of

-- zgx's session for a tab (looked up, not started).
local function session_of(tab_id: string): any?
	local ok, t = pcall(api.term, tab_id)
	return if ok then t else nil
end

-- The words selected in a terminal, if any: Ghostty has no call that
-- hands a selection back, so copy it through the clipboard (putting back
-- what was on it) and read it. Ghostty's copy-on-select (on by default on
-- macOS) and a right click's own copy may already have put the selection
-- there, so a change on the clipboard says nothing: a mark of our own is
-- put on it first, and whatever copy leaves in its place is the selection.
local COPY_SEQ = 0
local function selected_text(term: any): string?
	local clip = ui.clipboard
	if not clip or type(clip.read) ~= "function" or type(term.binding) ~= "function" then
		return nil
	end
	local ok_before, before = pcall(clip.read)
	before = if ok_before and type(before) == "string" then before :: string else ""
	local can_write = type(clip.write) == "function"
	local sentinel: string? = nil
	if can_write then
		COPY_SEQ += 1
		sentinel = `\0nia-terminal-copy-{COPY_SEQ}-{ui.now()}`
		local ok, wrote = pcall(clip.write, sentinel)
		if not ok or wrote == false then
			sentinel = nil
		end
	end
	local copied = pcall(function()
		term:binding("copy_to_clipboard")
	end)
	local ok_after, after = pcall(clip.read)
	if can_write then
		pcall(clip.write, before)
	end
	if not copied or not ok_after or type(after) ~= "string" or after == "" then
		return nil
	end
	if sentinel ~= nil then
		-- (Nothing was selected: copy wrote nothing, so our mark stays.)
		if after == sentinel then
			return nil
		end
		return after
	end
	-- (No clipboard to write a mark on: only a change says what was copied.)
	if after == before then
		return nil
	end
	return after
end

-- Put the terminal's selection into the chat's draft (the way a plugin's
-- nia.compose.insert or a shortcut does: on a line of its own, composer
-- focused), if there is one.
local function add_selection_to_chat(term: any)
	local text = selected_text(term)
	if not text then
		return
	end
	local ok, store = pcall(require, "@app/screens/chat/store")
	if ok and store and type(store.insert) == "function" then
		store.insert(text)
	end
end

-- The terminal's menu: what a secondary click (or Control-click) on it
-- offers. Each action is a Ghostty binding; only the tab's terminal being
-- shown has one, so the menu opens none before it is ready.
local function menu_entries(term: any, tab: Tab?): { any }
	local function act(action: string): () -> ()
		return function()
			pcall(function()
				term:binding(action)
			end)
		end
	end
	return {
		{
			label = locale.s("ds.transcript.attach"),
			icon = "paperclip",
			on_select = function()
				local text = selected_text(term)
				if text then
					ChatMarks.attach_quote(terminal_source(tab), text)
				end
			end,
		},
		{
			label = locale.s("ds.mark.mark"),
			icon = "tag",
			on_select = function()
				local text = selected_text(term)
				if not text or not tab then
					return
				end
				Marks.reset_draft()
				local p = term.pointer
				local at = if type(p) == "table" then { x = PAD + (p.x or 0), y = PAD + (p.y or 0) } else LAST_AT[tab.id] or { x = 64, y = 64 }
				set_selection(tab.id, {
					text = text,
					x = at.x,
					y = at.y,
					dx = at.x,
					dy = at.y - 24,
					mode = "bubble",
					terminal = tab.terminal or tab.id,
				})
			end,
		},
		{
			label = locale.s("ds.file_tree.add_to_chat"),
			icon = "chat-add",
			on_select = function()
				add_selection_to_chat(term)
			end,
		},
		{
			label = locale.s("common.copy"),
			icon = "copy",
			shortcut = "cmd+c",
			on_select = act("copy_to_clipboard"),
		},
		{
			label = locale.s("ds.editor_menu.paste"),
			icon = "clipboard",
			shortcut = "cmd+v",
			on_select = act("paste_from_clipboard"),
		},
		{
			label = locale.s("ds.selection_menu.select_all"),
			icon = "wrap-text",
			shortcut = "cmd+a",
			on_select = act("select_all"),
		},
		{
			label = locale.s("ds.transcript.jump_to_latest"),
			icon = "alt-arrow-down",
			on_select = act("scroll_to_bottom"),
		},
	}
end

function M.title(tab: Tab): string?
	local t = session_of(tab.id)
	if not t then
		return nil
	end
	local ok, title = pcall(function()
		return t.title
	end)
	return if ok and type(title) == "string" and title ~= "" then title else nil
end

function M.closing(tab: Tab, done: (boolean) -> ())
	if not tab.terminal then
		-- (Still opening: nothing running in it yet.)
		done(false)
		return
	end
	api.status(tab.terminal, tab.device):after(function(s: any)
		done(s ~= nil and s.busy == true)
	end, function()
		-- (Not known: ask, rather than end something by surprise.)
		done(true)
	end)
end

function M.close(tab: Tab)
	local t = session_of(tab.id)
	if t then
		pcall(function()
			t:close()
		end)
	end
	if tab.terminal then
		api.close(tab.terminal, tab.device):after(function() end, function() end)
	end
end

export type Props = { key: string, tab: string, project: any?, session: any?, [any]: any }

M.Terminal = ui.component(function(props: Props): Node
	local key, id = props.key, props.tab
	local function tab(): Tab?
		state.of(key)
		return state.find(key, id)
	end
	-- Why it didn't open: one of ours (a message key), or the engine's own
	-- words. (Plain strings: state holds no messages.)
	local failed = ui.use_state(nil :: { key: string?, text: string? }?)
	-- The pane's box, for keeping the selection's bar and bubble inside it.
	local room = ui.use_state({ w = 0, h = 0 })
	-- (A fixture's stand-in for dragging out a selection: `{ text, x, y,
	-- mode, draft? }` in the pane's points, or `{ clear = true }`. Nothing
	-- in the app sets it.)
	ui.effect(function()
		local d = DEMO:get()
		if type(d) ~= "table" then
			return
		end
		local t = tab()
		if not t or not t.command then
			return
		end
		if DEMO_APPLIED[id] == d then
			return
		end
		DEMO_APPLIED[id] = d
		if d.clear then
			set_selection(id, nil)
			Marks.reset_draft()
		elseif type(d.text) == "string" then
			Marks.reset_draft()
			if type(d.draft) == "string" then
				Marks.draft:set(d.draft)
			end
			set_selection(id, {
				text = d.text,
				x = d.x or 64,
				y = d.y or 96,
				dx = d.dx or 64,
				dy = d.dy or 60,
				mode = d.mode or "bar",
				terminal = t.terminal or id,
			})
		end
	end)
	-- Opened once: its engine terminal and command kept with the tab. (A
	-- beat after it's made: nothing is written while it's built.)
	local t0 = tab()
	ui.after(0, function()
	if t0 and not t0.command then
		local target = target_of(props.project, props.session)
		-- A page's panel (a plugin's board) has no session: its terminal is
		-- this Mac's, opening where a new terminal opens (the engine's
		-- home folder for a terminal of no chat it knows).
		if not target and (string.sub(key, 1, 5) == "page:" or key == state.NO_PROJECT) then
			target = { chat = key }
		end
		if not target then
			failed:set({ key = "panel.terminal.no_session" })
		else
			local function fail(err: any)
				local m = if type(err) == "table" and err.message then tostring(err.message) else tostring(err)
				if m == "offline" then
					failed:set({ key = "panel.terminal.offline" })
				elseif string.find(string.lower(m), "unknown method", 1, true) then
					-- (An engine from before terminals: what to do, not why.)
					failed:set({ key = "panel.terminal.update" })
				else
					failed:set({ text = m })
				end
			end
			local known = t0.terminal
			local run = t0.run
			if not known and run then
				-- A run action (the panel home's): the engine opens its
				-- terminal, then the bridge attaches to it. (Its id kept with
				-- the tab first: a reload attaches, never runs it again.)
				local home_api = require("@app/screens/panel/home_api")
				home_api.run_action(run.space, run.chat, run.device, run.action):after(function(terminal: string)
					if not state.find(key, id) then
						api.close(terminal, run.device):after(function() end, function() end)
						return
					end
					state.set_terminal(key, id, terminal, run.device, nil)
					api.command(terminal, run.device):after(function(command: string)
						if state.find(key, id) then
							state.set_terminal(key, id, terminal, run.device, command)
						end
					end, fail)
				end, fail)
			elseif known then
				-- (Its engine terminal known, its bridge not running: one
				-- that attaches. Where it lives, when the tab was opened from
				-- a mention of it; else where this panel's session works.)
				local device = t0.device or target.device
				api.command(known, device):after(function(command: string)
					state.set_terminal(key, id, known, device, command)
				end, fail)
			else
				-- A new one: its bridge opens it at the size zgx gives it
				-- (a shell started at another size draws its first prompt
				-- for that width), and leaves its id to be claimed.
				api.start(target):after(function(r: any)
					state.set_terminal(key, id, nil, target.device, r.command, r.claim)
					api.claimed(r.claim):after(function(terminal: string)
						local now = state.find(key, id)
						if now then
							state.set_terminal(key, id, terminal, now.device, now.command)
							-- (From now on, a bridge started for it attaches to
							-- this one rather than opening another.)
							api.command(terminal, target.device):after(function(command: string)
								local still = state.find(key, id)
								if still then
									state.set_terminal(key, id, terminal, still.device, command)
								end
							end, function() end)
						else
							-- (Closed before it was claimed: ended now.)
							api.close(terminal, target.device):after(function() end, function() end)
						end
					end, function() end)
				end, fail)
			end
		end
	end
	end)
	-- Which shows: the terminal, once there's one to show (a real swap).
	local function kind(): string
		if failed:get() then
			return "failed"
		end
		local t = tab()
		return if t and t.command then "ready" else "opening"
	end
	return ContextMenu {
		id = `panel-terminal-{id}`,
		w_full = true,
		grow = 1,
		min_h = 0,
		items = function(): { any }?
			if kind() ~= "ready" then
				return nil
			end
			local term = session_of(id)
			if not term or type(term.binding) ~= "function" then
				return nil
			end
			local t = tab()
			if not t then
				return nil
			end
			return menu_entries(term, t)
		end,
		ui.presence(kind, function(which: string): Node
			if which == "failed" then
				local why = failed:peek()
				return ds.EmptyState {
					icon = "terminal",
					size = "sm",
					fill = true,
					title = ui.t("panel.terminal.failed") :: any,
					body = (if why and why.key then ui.t(why.key) else (if why then why.text else nil) or "") :: any,
				}
			elseif which == "opening" then
				return ui.column { w_full = true, grow = 1 }
			end
			local t = tab() :: Tab
			local term = api.term(id, {
				command = t.command,
				cwd = "~",
			})
			-- The keyboard, when a person opened or turned to this tab.
			ui.on_cleanup(state.focuser(props.key, id, function()
				if term and term.focus then
					term:focus()
				end
			end))
			-- (Its find bar ends with it.)
			ui.on_cleanup(function()
				Find.forget(id)
			end)
			-- (The same drag over the terminal's native view: the host saw
			-- it end and says so here; the selection is read through the
			-- terminal's own copy binding, and the bar stands by where the
			-- pointer left off. Only the terminal under the pointer answers.)
			ui.effect(function()
				local ev = DRAG_EVENTS:get()
				local seq = if type(ev) == "table" then ev.seq else 0
				local seen = DRAG_SEEN[id]
				if seen == nil then
					DRAG_SEEN[id] = seq
					return
				end
				if seq == seen then
					return
				end
				DRAG_SEEN[id] = seq
				local p = term.pointer
				if type(p) ~= "table" then
					return
				end
				local x, y = PAD + (p.x or 0), PAD + (p.y or 0)
				local cur = SELECTIONS:peek()[id]
				if cur and in_overlay(cur, x, y, room:peek()) then
					return
				end
				LAST_AT[id] = { x = x, y = y }
				if ev.moved == false then
					if cur then
						set_selection(id, nil)
						Marks.reset_draft()
					end
					return
				end
				if type(term.binding) ~= "function" then
					return
				end
				local text = selected_text(term)
				if not text then
					return
				end
				Marks.reset_draft()
				local now = tab()
				set_selection(id, {
					text = text,
					x = x,
					y = y,
					dx = x,
					dy = y,
					mode = "bar",
					terminal = (now and now.terminal) or id,
				})
			end)
			local function source_for(e: any): any
				local now = tab() or t
				local title = if now then M.title(now) else nil
				return {
					kind = "terminal",
					terminal = (e and e.terminal) or t.terminal or id,
					title = title or (e and e.title),
				}
			end
			local TermBar = ui.component(function(): Node
				local e = SELECTIONS:get()[id]
				if not e or e.mode ~= "bar" then
					return ui.div { w = 0, h = 0 }
				end
				local x, y = bar_pos(e, room:get())
				return MarkCard.Bar {
					id = "terminal-selection-mark-bar",
					top = y,
					left = x,
					on_quote = function()
						local cur = SELECTIONS:peek()[id]
						if not cur then
							return
						end
						ChatMarks.attach_quote(source_for(cur), cur.text)
						set_selection(id, nil)
					end,
					on_mark = function()
						local cur = SELECTIONS:peek()[id]
						if not cur then
							return
						end
						Marks.reset_draft()
						local nxt = table.clone(cur)
						nxt.mode = "bubble"
						set_selection(id, nxt)
					end,
				}
			end)
			local TermBubble = ui.component(function(): Node
				local e = SELECTIONS:get()[id]
				if not e or e.mode ~= "bubble" then
					return ui.div { w = 0, h = 0 }
				end
				local x, y, w = bubble_pos(e, room:get())
				local src = source_for(e)
				local function back()
					Marks.reset_draft()
					local cur = SELECTIONS:peek()[id]
					if cur then
						local nxt = table.clone(cur)
						nxt.mode = "bar"
						set_selection(id, nxt)
					end
				end
				return MarkCard.Bubble {
					id = "terminal-selection-mark-bubble",
					top = y,
					left = x,
					w = w,
					kind = "terminal",
					label = Marks.label(src),
					text = e.text,
					value = Marks.draft,
					on_submit = function(comment: string)
						local cur = SELECTIONS:peek()[id]
						Marks.reset_draft()
						set_selection(id, nil)
						if not cur then
							return
						end
						local source = source_for(cur)
						local mark = Marks.make(source, cur.text, comment)
						local target = target_of(props.project, props.session)
						ChatMarks.attach_mark(mark, target and target.chat)
					end,
					on_cancel = back,
				}
			end)
			-- (The room round it on a box of its own: zgx's terminal fits its
			-- grid to its node and lays its rows out from that node's corner,
			-- so it takes no padding itself. And `relative`: its rows are
			-- placed absolutely, and would otherwise hang from the nearest
			-- placed box above it, the window's top, under the tab strip. The
			-- find bar and the selection's bar/bubble float in that box, over
			-- the terminal.)
			return ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = "$space.2",
				pt = "$space.2",
				relative = true,
				bg = "$nia.terminal.pane",
				on_resize = function(size: any)
					local r = room:peek()
					if size.w ~= r.w or size.h ~= r.h then
						room:set({ w = size.w, h = size.h })
					end
				end,
				-- (A primary drag over the terminal: its selection is read on
				-- the release, through the terminal's own copy binding; the
				-- bar floats by where it ended. A plain click in the terminal
				-- puts away one standing elsewhere; a press on the bar or the
				-- bubble is theirs.)
				on_press = function(e: any)
					local x, y = e.local_x or 0, e.local_y or 0
					local cur = SELECTIONS:peek()[id]
					if cur and in_overlay(cur, x, y, room:peek()) then
						return
					end
					DRAGS[id] = { x = x, y = y, moved = false }
				end,
				on_pointer_move = function(e: any)
					local d = DRAGS[id]
					if not d then
						return
					end
					local x, y = e.local_x or 0, e.local_y or 0
					if math.abs(x - d.x) + math.abs(y - d.y) > 4 then
						d.moved = true
					end
				end,
				on_release = function(e: any)
					local d = DRAGS[id]
					DRAGS[id] = nil
					if not d then
						return
					end
					local x, y = e.local_x or 0, e.local_y or 0
					local cur = SELECTIONS:peek()[id]
					if cur and in_overlay(cur, d.x, d.y, room:peek()) then
						return
					end
					LAST_AT[id] = { x = x, y = y }
					if not d.moved then
						if cur then
							set_selection(id, nil)
							Marks.reset_draft()
						end
						return
					end
					if type(term.binding) ~= "function" then
						return
					end
					local text = selected_text(term)
					if not text then
						return
					end
					Marks.reset_draft()
					local now = tab()
					set_selection(id, {
						text = text,
						x = x,
						y = y,
						dx = d.x,
						dy = d.y,
						mode = "bar",
						terminal = (now and now.terminal) or id,
					})
				end,
				api.view {
					term = term,
					label = ui.t("panel.terminal.label"),
					relative = true,
					w_full = true,
					grow = 1,
					min_h = 0,
				},
				Find.Bar(term, id),
				ui.show(function(): boolean
					local e = SELECTIONS:get()[id]
					return e ~= nil and e.mode == "bar"
				end, TermBar {}),
				ui.show(function(): boolean
					local e = SELECTIONS:get()[id]
					return e ~= nil and e.mode == "bubble"
				end, TermBubble {}),
			}
		end, { w_full = true, grow = 1, min_h = 0 }),
	}
end)

return M
