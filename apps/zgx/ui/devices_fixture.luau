-- Settings → Devices on its own, for tests/pairing_settings.rs: the shell's
-- fixture doesn't load the real Settings pages, so the pairing section is
-- mounted here. The test drives the page's own states with `set_state`; the
-- engine's answers stay on their way (a promise that never settles) instead of
-- failing as unknown host actions in a test host.
require("@app/test_english")

local host = require("@app/screens/settings/host")
host.call = function(_name: string, _arg: any?): any
	return { after = function() end }
end
host.invoke = function(_name: string, _arg: any?) end

local ds = require("@ds")
ds.setup()
local sessions = require("@account/sessions")

-- One other device, so the page's list has a row to build.
sessions.devices:set({
	{ id = "fixture-mac", name = "Test Mac", platform = "macos", here = true, online = true },
	{ id = "fixture-phone", name = "Test Phone", platform = "ios", here = false, seen = 1 },
})

return ui.component(function(): Node
	return require("@app/screens/settings/devices").view()
end)({})
