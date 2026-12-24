-- Exercise a context menu handing focus to a dialog, without a live engine.
require("@ds/locale")
ui.locale:set("en")
local ds = require("@ds")
local ContextMenu = require("@ds/context_menu")
ds.setup()

local menu = ui.state("menu", false)
local open = ui.state("open", false)
local picks = ui.state("picks", 0)
local commits = ui.state("commits", 0)
local function choose()
	picks:set(picks:peek() + 1)
	open:set(true)
end
local danger = ui.state("danger", false)
local toggled = ui.state("wrap", true)
local behind = ui.state("behind", 0)
local pending = ui.state("pending", false)
local function count()
	commits:set(commits:peek() + 1)
end
for _, scheme in { "light", "dark" } do
	ui.command {
		id = "theme_" .. scheme,
		title = scheme,
		run = function()
			ui.theme.follow_system(false)
			ui.theme.current:set("nia-" .. scheme)
		end,
	}
end
return ui.column {
	w_full = true, h_full = true,
	ui.row {
		gap = "$space.2",
		ds.ToggleButton { label = "Wrap", icon = "wrap-text", on = toggled },
		ds.IconButton { label = "Delete", tone = "danger", icon = "trash-bin-minimalistic", on_click = count },
		ds.Button { "Wait", busy = pending, on_click = count },
		ds.Button { "Edit", on_click = function() open:set(true) end },
	},
	ds.Button {
		"Behind",
		w_full = true, grow = 1, tone = "ghost",
		on_click = function()
			behind:set(behind:peek() + 1)
		end,
	},
	ContextMenu {
		open = menu,
		items = function()
			return {
				{ label = "Edit", on_select = choose },
				{ label = "Remove", danger = true, confirm = "Remove this item?", on_select = choose },
			}
		end,
		ui.text { "Item" },
	},
	ds.Dialog {
		open = open,
		title = "Edit item",
		aside = { label = "Later", on_click = count },
		confirm = { label = "Apply", on_click = count },
	},
	ds.Dialog {
		open = danger,
		title = "Discard branch",
		tone = "danger",
		confirm_text = "main",
		confirm = { label = "Discard", on_click = count },
	},
}
