-- Muted text darkens on light solid windows. Card outlines come from
-- the palette in either material, including when fills match the window.
-- Driven through Settings on the shell in ui/shell_fixture.luau.

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function appearance(scheme: string): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command(`fixture.{scheme}`)
	app:frames(5)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`{NAV} >> role:tab "Appearance"`)
	app:frames(30)
	return app
end

local function read(app: any): { [string]: any }
	app:command("settings_stub.read_theme")
	app:frames(2)
	return app:state("settings_stub_window_theme") or {}
end

local function muted(app: any): (string?, string?)
	local t = read(app)
	return t.secondary, t.tertiary
end

test("light: muted text is the solid window's when opaque, and glass's when frosted", function()
	local app = appearance("light")
	expect(muted(app)).to_be(nil)
	app:click(`{PAGE} >> role:switch "Frosted glass"`)
	app:frames(10)
	local secondary, tertiary = muted(app)
	expect(secondary).to_be("$nia.solid.secondary")
	expect(tertiary).to_be("$nia.solid.tertiary")
	-- The solid material leaves the palette's fill and edge in place.
	local t = read(app)
	expect(t.page_bg).to_be(nil)
	expect(t.page_edge).to_be(nil)
	app:click(`{PAGE} >> role:switch "Frosted glass"`)
	app:frames(10)
	expect(muted(app)).to_be(nil)
end)

test("window cards share a quiet outline across focus, glass and solid backgrounds", function()
	local function alpha(c: string): number
		return tonumber(c:sub(8, 9), 16) or 255
	end
	for _, scheme in { "light", "dark" } do
		local app = appearance(scheme)
		local glass = read(app)
		expect(glass.inset_edge:sub(1, 7)).to_be(glass.primary_ink:sub(1, 7))
		expect(alpha(glass.inset_edge) > 0).to_be(true)
		expect(alpha(glass.inset_edge) < alpha(glass.subtle_border)).to_be(true)
		expect(glass.focused_edge).to_be(glass.inset_edge)
		app:click(`{PAGE} >> role:switch "Frosted glass"`)
		app:frames(10)
		local opaque = read(app)
		expect(opaque.inset_edge).to_be(glass.inset_edge)
		expect(opaque.focused_edge).to_be(opaque.inset_edge)
	end
end)

test("dark: muted text keeps the theme's own when opaque", function()
	local app = appearance("dark")
	app:click(`{PAGE} >> role:switch "Frosted glass"`)
	app:frames(10)
	expect(muted(app)).to_be(nil)
	local t = read(app)
	expect(t.page_bg).to_be(nil)
	expect(t.page_edge).to_be(nil)
end)
