-- The Bots screens (screens/bots), over the chats: the Bots themselves, the
-- board of their tickets, and the inbox of what waits on you. A tab is a
-- route of its own (`/bots/:tab`), so a step back from any of them is back
-- to where the chats were.

local ds = require("@ds")
local route = require("@app/screens/shell/route")
local bots = require("@account/bots")
local list = require("@app/screens/bots/list")
local board = require("@app/screens/bots/board")
local inbox = require("@app/screens/bots/inbox")
local panel = require("@app/screens/bots/panel")

local M = {}

local TABS = {
	{ value = "bots" },
	{ value = "board" },
	{ value = "inbox" },
}

local function tab(): string
	local c = route.current:get()
	return if c.name == "bots" and c.tab then c.tab else "bots"
end

local function tabs(which: string): Node
	local buttons = {}
	for _, option in TABS do
		local value = option.value
		local label = if value == "bots"
			then ui.t("bots.tab_bots"):get()
			elseif value == "board" then ui.t("bots.tab_board"):get()
			else ui.t("bots.tab_inbox"):get()
		table.insert(buttons, ds.Button {
			label,
			tone = if value == which then "secondary" else "ghost",
			size = "sm",
			on_click = function()
				route.bots(value)
			end,
		})
	end
	return ui.row {
		w_full = true,
		items = "center",
		gap = "$space.1",
		table.unpack(buttons),
	}
end

local function body(which: string): Node
	if which == "board" then
		return board.view()
	end
	if which == "inbox" then
		return inbox.view()
	end
	return list.view()
end

-- (A Bot's own settings take the page over: they are a page of their own,
-- with their groups down the side.)
local function page_key(): string
	local which = tab()
	if which == "bots" then
		local picked = panel.selected()
		if picked ~= "" then
			return `bot:{picked}`
		end
	end
	return which
end

function M.view(): Node
	-- (A watch may not have come yet on a cold open: read the lists once,
	-- so the page isn't empty while it waits for the first frame.)
	bots.refresh()
	return ui.column {
		w_full = true,
		h_full = true,
		ui.presence(page_key, function(which: string): Node
			if which:sub(1, 4) == "bot:" then
				return panel.view()
			end
			return ui.column {
				w_full = true,
				h_full = true,
				pt = "$space.4",
				pb = "$space.4",
				pl = "$space.5",
				pr = "$space.5",
				ui.scroll {
					grow = 1,
					min_h = 0,
					w_full = true,
					ui.column {
						w_full = true,
						max_w = ui.theme.get("nia.settings.measure") :: number?,
						gap = "$space.3",
						ds.Text { ui.t("bots.title"):get(), style = "title" },
						ds.Text {
							ui.t("bots.description"):get(),
							style = "body",
							tone = "secondary",
						},
						ui.presence(tab, tabs),
						ui.presence(tab, body),
					},
				},
			}
		end),
	}
end

return M
