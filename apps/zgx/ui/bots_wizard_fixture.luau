-- The new Bot dialog on its own, for tests/bots_wizard.test.luau. The dialog
-- lives once for the window (the shell's, over every page) and draws nothing
-- while shut, so the fixture is a page's worth of nothing with the way in
-- that the sidebar's "+" is.
require("@app/test_english")

local bots = require("@account/bots")
local created = ui.state("fixture_created_bot", {} :: any)
local attempts = ui.state("attempts", 0)
local reply = ui.state("reply", "pending")
bots.refresh = function() end
bots.call = function(method: string, params: any?): any
	attempts:set(attempts:peek() + 1)
	if method == "CreateBot" then
		created:set(params)
	end
	local result = reply:peek()
	return { after = function(_: any, ok: () -> (), fail: ({ message: string }) -> ())
		if result == "now" then
			ok()
		elseif result ~= "pending" then
			ui.after(500, function()
				if result == "error" then
					fail({ message = "Check the Bot name" })
				else
					ok()
				end
			end)
		end
	end }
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
