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
local state = require("@app/screens/panel/state")
local api = require("@app/screens/panel/terminal_api")
local Find = require("@app/screens/panel/terminal_find")
local files_paths = require("@app/screens/files/paths")

type Tab = state.Tab

local M = {}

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
-- what was on it) and read it. Nothing new on the clipboard means nothing
-- was selected.
local function selected_text(term: any): string?
	local clip = ui.clipboard
	if not clip or type(clip.read) ~= "function" or type(term.binding) ~= "function" then
		return nil
	end
	local ok_before, before = pcall(clip.read)
	before = if ok_before and type(before) == "string" then before :: string else ""
	local copied = pcall(function()
		term:binding("copy_to_clipboard")
	end)
	if not copied then
		return nil
	end
	local ok_after, after = pcall(clip.read)
	if not ok_after or type(after) ~= "string" or after == "" or after == before then
		return nil
	end
	if type(clip.write) == "function" then
		pcall(clip.write, before)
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
local function menu_entries(term: any): { any }
	local function act(action: string): () -> ()
		return function()
			pcall(function()
				term:binding(action)
			end)
		end
	end
	return {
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
			return menu_entries(term)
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
			-- (The room round it on a box of its own: zgx's terminal fits its
			-- grid to its node and lays its rows out from that node's corner,
			-- so it takes no padding itself. And `relative`: its rows are
			-- placed absolutely, and would otherwise hang from the nearest
			-- placed box above it, the window's top, under the tab strip. The
			-- find bar floats in that box, over the terminal.)
			return ui.column {
				w_full = true,
				grow = 1,
				min_h = 0,
				px = "$space.2",
				pt = "$space.2",
				relative = true,
				bg = "$nia.terminal.pane",
				api.view {
					term = term,
					label = ui.t("panel.terminal.label"),
					relative = true,
					w_full = true,
					grow = 1,
					min_h = 0,
				},
				Find.Bar(term, id),
			}
		end, { w_full = true, grow = 1, min_h = 0 }),
	}
end)

return M
