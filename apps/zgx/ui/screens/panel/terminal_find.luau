-- Find in a terminal (⌘F while the terminal has the keyboard): a bar over
-- the terminal, the chat's (screens/chat/find): a field, ↑ and ↓, and
-- Close. The search is the terminal's own: each change of the field sends
-- its `search:<text>` binding, ↑ and ↓ its `navigate_search:next` and
-- `navigate_search:previous`, and closing its `end_search`. The terminal
-- marks every match and scrolls the current one into view (on macOS
-- Ghostty draws it; where zgx draws the terminal itself, zgx-terminal does
-- the same) — nothing here draws a highlight or scrolls.
--
-- The terminal is a native view, and a field here hears keys only once the
-- terminal hands the keyboard over: opening blurs it, closing gives it
-- back.
--
-- Enter or ↑ walk up the log (older matches, the terminal's own `next`),
-- Shift+Enter or ↓ down it (newer). Escape closes.
--
--   find.open(term, tab)   the bar opened and its field focused
--   find.close(term)       closed, the search ended, the keyboard back
--   find.step(term, older) the match above (older) or below (newer)
--   find.shown(tab)        whether the bar is open over `tab`
--   find.forget(tab)       the tab went away: no bar over it
--   find.Bar(term, tab)    the bar (its holder is `relative`)

local ds = require("@ds")
local locale = require("@ds/locale")

local M: any = {}

-- The tab whose bar is open ("" for none), and what it searches for.
M.tab = ui.state("panel_terminal_find_tab", "")
M.query = ui.state("panel_terminal_find_query", "")
-- (Bumped as the bar opens: each ⌘F puts the field's keyboard back.)
local focus = ui.state("panel_terminal_find_focus", 0)

-- A binding for the terminal (nothing, while it isn't there).
local function tell(term: any, action: string)
	if term == nil then
		return
	end
	pcall(function()
		term:binding(action)
	end)
end

function M.shown(tab: string): boolean
	return M.tab:peek() == tab
end

function M.open(term: any, tab: string)
	-- (The field hears keys only once the terminal lets them go.)
	pcall(function()
		term:blur()
	end)
	M.tab:set(tab)
	focus:set(focus:peek() + 1)
end

function M.close(term: any)
	M.tab:set("")
	M.query:set("")
	tell(term, "end_search")
	-- (The keyboard back to the terminal.)
	pcall(function()
		term:focus()
	end)
end

function M.forget(tab: string)
	if M.tab:peek() == tab then
		M.tab:set("")
		M.query:set("")
	end
end

-- The terminal names its matches from its own end: `next` walks back
-- through the log (older), `previous` forward (newer).
function M.step(term: any, older: boolean)
	tell(term, if older then "navigate_search:next" else "navigate_search:previous")
end

function M.Bar(term: any, tab: string): Node
	local input = ui.ref()
	-- Typing searches: each change replaces the last (`search:` with
	-- nothing ends it).
	local sent: string? = ""
	ui.effect(function()
		local q = if M.tab:get() == tab then M.query:get() else ""
		if q ~= sent then
			sent = q
			tell(term, `search:{q}`)
		end
	end)
	ui.effect(function()
		if focus:get() > 0 and M.tab:peek() == tab then
			ui.after(0, function()
				local el = input:peek()
				if el then
					el:focus()
				end
			end)
		end
	end)
	local function glyph(label: string, icon: string, run: () -> ()): Node
		return ds.IconButton {
			icon = icon :: any,
			label = ui.t(label),
			tooltip = locale.s(label),
			size = "sm",
			tooltip_side = "bottom",
			on_click = run,
		}
	end
	return ui.show(function(): boolean
		return M.tab:get() == tab
	end, ui.row {
		id = `panel-terminal-find-{tab}`,
		role = "toolbar",
		label = ui.t("panel.terminal.find.toolbar"),
		absolute = true,
		top = 8,
		right = 16,
		w = 380,
		p = "$space.1",
		gap = "$space.1",
		items = "center",
		rounded = "$radius.lg",
		bg = "$surface.overlay",
		border = 1,
		border_color = "$border.subtle",
		shadow = "$shadow.lg",
		ui.div {
			w = "$nia.icon_button.sm",
			shrink = 0,
			items = "center",
			justify = "center",
			color = "$text.tertiary",
			ds.Icon { name = "search" :: any, size = 14 },
		},
		ds.TextField {
			input_ref = input,
			value = M.query,
			name = ui.t("panel.terminal.find.find") :: any,
			placeholder = function(): string
				return locale.s("panel.terminal.find.find")
			end,
			size = "sm",
			grow = 1,
			select_on_focus = true,
			on_key = function(e: any): boolean?
				local k = string.lower(e.key)
				if k == "enter" then
					M.step(term, not e.shift)
					return true
				elseif k == "arrowup" then
					M.step(term, true)
					return true
				elseif k == "arrowdown" then
					M.step(term, false)
					return true
				elseif k == "escape" then
					M.close(term)
					return true
				end
				return nil
			end,
		},
		glyph("panel.terminal.find.previous", "arrow-up", function()
			M.step(term, true)
		end),
		glyph("panel.terminal.find.next", "arrow-down", function()
			M.step(term, false)
		end),
		glyph("common.close", "close", function()
			M.close(term)
		end),
	})
end

return M
