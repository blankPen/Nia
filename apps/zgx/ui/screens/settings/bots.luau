-- Bots, in Settings (Settings → Devices → Bots): the same list the Bots
-- screen shows — every Bot, its persona and what it is doing — so the Bots
-- are where one goes looking for them, beside the other devices.

local ds = require("@ds")
local list = require("@app/screens/bots/list")

local M = {}

M.ID = "bots"
M.TITLE = "Bots"

function M.view(): Node
	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = "Bots",
			description = "Each Bot keeps its own folder, its own persona and the tickets it works on. Say what you want done in its chat; it opens the tickets and runs the workers.",
			list.view(),
		},
	}
end

return M
