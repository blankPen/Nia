-- The new Bot dialog on its own, for tests/bots_wizard.test.luau. The dialog
-- lives once for the window (the shell's, over every page) and draws nothing
-- while shut, so the fixture is a page's worth of nothing with the way in
-- that the sidebar's "+" is.
require("@app/test_english")

local bots = require("@account/bots")
bots.call = function(_method: string, _params: any?): any
	-- (The engine's answer stays on its way: nothing is made here.)
	return { after = function() end }
end

local ds = require("@ds")
ds.setup()

local wizard = require("@app/screens/bots/wizard")

return ui.component(function(): Node
	return ui.column {
		w_full = true,
		h_full = true,
		gap = "$space.3",
		p = "$space.4",
		ds.Button {
			ui.t("bots.list.new"):get(),
			tone = "primary",
			size = "sm",
			on_click = function()
				wizard.open()
			end,
		},
		wizard.view(),
	}
end)({})
