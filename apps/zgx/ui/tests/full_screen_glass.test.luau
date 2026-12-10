-- The Mac's own full screen (the green button, ⌃⌘F, Mission Control) takes
-- the glass away: a window filling the screen has the desktop's blur alone
-- behind it and nothing worth blurring, so it goes solid while it fills the
-- screen, and wears its glass again on leaving it. The menus keep theirs, as
-- the Mac's own stand over a full-screen app: they stand in front of the
-- window, not the desktop. (Maximized is not full screen, and the setting
-- still wins whatever the window does.)
-- Driven through Settings on the shell in ui/full_screen_fixture.luau.

local PAGE = "#settings-page"
local NAV = "#settings-nav"

-- The shell on the Mac, in the light theme (whose solid window's memorable
-- tones tell the solid theme from the glass's own), on Appearance.
local function shell(): any
	local app = mount("full_screen_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("fixture.light")
	app:frames(5)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Appearance"`)
	app:frames(30)
	return app
end

-- The glass the window wears now (ui/full_screen_fixture.luau).
local function glass(app: any): { [string]: any }
	app:command("full_screen.read")
	app:frames(2)
	return app:state("full_screen_read") or {}
end

-- The window's muted ink as the theme overrides it now: the solid window's
-- ($nia.solid.secondary) where nothing shows through, the theme's own (nil)
-- over glass.
local function muted(app: any): (string?, string?)
	app:command("settings_stub.read_theme")
	app:frames(2)
	local t = app:state("settings_stub_window_theme") or {}
	return t.secondary, t.tertiary
end

test("macOS full screen: the window goes solid, and glass comes back on leaving", function()
	local app = shell()
	local t = glass(app)
	expect(t.full).to_be(false)
	expect(t.glass).to_be(true)
	expect(muted(app)).to_be(nil)
	-- The Mac's glass: the full screen takes it.
	app:command("full_screen.enter")
	app:frames(5)
	t = glass(app)
	expect(t.full).to_be(true)
	expect(t.glass).to_be(false)
	local secondary, tertiary = muted(app)
	expect(secondary).to_be("$nia.solid.secondary")
	expect(tertiary).to_be("$nia.solid.tertiary")
	-- (The menus stand in front of the window, and keep their glass.)
	expect(t.menus).to_be(true)
	-- Out of it, the glass comes back.
	app:command("full_screen.leave")
	app:frames(5)
	t = glass(app)
	expect(t.full).to_be(false)
	expect(t.glass).to_be(true)
	expect(muted(app)).to_be(nil)
end)

test("the setting still has the last word on the window's glass", function()
	local app = shell()
	app:click(`{PAGE} >> role:switch "Frosted glass"`)
	app:frames(10)
	expect(glass(app).glass).to_be(false)
	-- Full screen and out of it again: solid either way, the setting's own.
	app:command("full_screen.enter")
	app:frames(5)
	expect(glass(app).glass).to_be(false)
	app:command("full_screen.leave")
	app:frames(5)
	expect(glass(app).glass).to_be(false)
	app:click(`{PAGE} >> role:switch "Frosted glass"`)
	app:frames(10)
	expect(glass(app).glass).to_be(true)
end)
