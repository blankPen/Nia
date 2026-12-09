-- Bots, in Settings (Settings → Devices → Bots): the same list the Bots
-- screen shows — every Bot, its persona and what it is doing — so the Bots
-- are where one goes looking for them, beside the other devices.

local ds = require("@ds")
local search = require("@app/screens/settings/search")
local list = require("@app/screens/bots/list")

local M = {}

M.ID = "bots"
M.TITLE = "Bots"

search.index(M.ID, ui.t("settings.bots.title"), ui.t("settings.bots.terms"), {})

function M.view(): Node
	return ui.column {
		w_full = true,
		items = "center",
		ds.Settings.Page {
			title = ui.t("settings.bots.title"),
			description = ui.t("settings.bots.description"),
			list.view(),
		},
	}
end

return M
