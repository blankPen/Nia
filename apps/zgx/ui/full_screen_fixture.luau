-- The shell (ui/shell_fixture.luau) on the Mac, and the window's own full
-- screen as the host would say it (src/main.rs `window_full_screen`,
-- `ui.window` `full_screen`): what tests/full_screen_glass.test.luau drives.
-- (The platform is said before anything draws: ds/locale asks it once. And
-- what the glass asks of itself is read here, as the test runs outside the
-- window's own Lua.)

ui.shared("platform", "macos")

local shell = require("@app/shell_fixture")

local full = ui.shared("zgx.window.full_screen", false)

local read = ui.state("full_screen_read", {} :: { [string]: any })
local function tell()
	local material = require("@ds/material")
	read:set({
		full = material.in_full_screen(),
		glass = material.see_through(),
		menus = material.menus_see_through(),
	})
end

ui.command {
	id = "full_screen.enter",
	title = "The window in full screen",
	run = function()
		full:set(true)
		tell()
	end,
}
ui.command {
	id = "full_screen.leave",
	title = "The window out of full screen",
	run = function()
		full:set(false)
		tell()
	end,
}
ui.command {
	id = "full_screen.read",
	title = "Read the glass the window wears",
	run = tell,
}

return shell
