-- How Nia's surfaces stand: frosted (the window's glass; menus over the
-- platform's frosted material) or opaque (solid colours throughout). One
-- setting for the whole app, kept across launches.
--
-- `material.frosted` is the setting (what Settings → Appearance switches).
-- What draws reads `material.see_through()`: frosted, unless the system
-- asks for no transparency (macOS's Reduce transparency; Windows'
-- Transparency effects off, which the host reports, src/transparency.rs),
-- or the window is in the Mac's own full screen (nothing behind it worth
-- blurring; src/main.rs takes the window's glass away with it), when every
-- glass turns solid whatever the setting says.

local locale = require("@self/locale")

local prefers = require("@self/prefers")

local glass_tint = require("@self/glass_tint")

local M = {}

M.frosted = ui.persist("frosted", true)

-- How much the desktop blurs behind the window's glass, in points, where
-- the app can tell (Hyprland, by its blur settings: src/desktop_blur.rs);
-- nil elsewhere (macOS's glass is a 60-point blur).
M.blur = ui.shared("window.blur", nil :: number?)

-- Resolve against the palette before applying overrides to the window.
-- Uncustomised pickers and checks keep their original treatment.
local controls = {
	["nia.field.control"] = "nia.field.control_glass",
	["nia.field.control_hover"] = "nia.field.control_glass_hover",
	["nia.field.control_active"] = "nia.field.control_glass_active",
	["nia.check.bg"] = "nia.check.glass",
}

function M.glass_theme(): { [string]: any }?
	if not M.see_through() then return nil end
	local out: { [string]: any }? = nil
	for role, glass in controls do
		local value = ui.theme.get(glass)
		if value and value ~= ui.theme.get(role) then
			out = out or {}
			out[role] = value
		end
	end
	-- A desktop with less blur needs more tint to hide sharp detail.
	local keep = glass_tint.clarity(M.blur:get())
	if keep < 1 then
		local tint = ui.theme.get("glass.tint")
		local thicker = if tint == nil then nil else glass_tint.thicker(tostring(tint), keep)
		if thicker then
			out = out or {}
			out.background = thicker
		end
	end
	return out
end

-- What a theme wears where nothing shows through: the islands' solid fill,
-- and, for a theme whose glass tones would all but vanish on its solid
-- window (`nia.solid`), muted text that holds. Nil over glass. (The page
-- and sidebar keep the theme's own fill and edge.)
function M.solid_theme(): { [string]: any }?
	if M.see_through() then
		return nil
	end
	-- The islands' glass (ds/island) turns to the menus' solid fill,
	-- unblurred: by its tokens, so an island the engine animates (the title
	-- bar's, sliding in and out of full screen) runs no script per frame.
	local out: { [string]: any } = {
		["nia.island.tint"] = "$nia.menu.solid",
		["nia.island.blur"] = 0,
	}
	if ui.theme.get("nia.solid.secondary") ~= nil then
		out["text.secondary"] = "$nia.solid.secondary"
		out["text.tertiary"] = "$nia.solid.tertiary"
	end
	return out
end

-- Windows' Transparency effects off (zgx reports macOS's alone, as
-- `ui.prefers.reduced_transparency`). (Shared with plugins, which borrow
-- the design system, to read; a host that doesn't share it, none.)
local ok, shared = pcall(ui.shared, "system.reduced_transparency", false)
local system_solid: State<boolean>? = if ok then shared :: any else nil

-- Whether a popup's glass can blur what's under it (the host's word,
-- src/transparency.rs: not on Windows, where zgx's popup windows have no
-- system backdrop). Unknown, it can.
local ok_blur, popups_blur = pcall(ui.shared, "system.popups_blur", true)
local menus_blur: State<boolean>? = if ok_blur then popups_blur :: any else nil

-- Whether the window fills the screen (macOS's own full screen: the green
-- button, ⌃⌘F, Mission Control), as the host says (src/main.rs
-- `window_full_screen`, `ui.window` `full_screen`); nil where it doesn't.
-- (Maximized is not full screen: the glass stays.)
local ok_screen, screen = pcall(function(): any
	return (ui :: any).window.full_screen
end)
local full_screen: State<boolean>? = if ok_screen then screen :: any else nil

-- The setting and the system's own word on glass, which every glass follows.
local function wished(): boolean
	return M.frosted:get() and not prefers.reduced_transparency:get() and not (system_solid ~= nil and system_solid:get())
end

-- Whether glass shows what's behind it: read where a surface picks its
-- tint and blur, in a binding (it follows the setting and the system).
function M.see_through(): boolean
	return wished() and not M.in_full_screen()
end

-- The window's full screen, where it means no glass: a window filling the
-- screen has nothing behind it but the desktop's blur, so every glass turns
-- solid there, as Reduce transparency makes it. The Mac's alone (Windows and
-- Linux keep the glass their hosts draw them), and the system's word on the
-- window (`ui.window` `full_screen`, a maximized window counted apart).
function M.in_full_screen(): boolean
	if full_screen == nil or locale.platform() ~= "macos" then
		return false
	end
	return full_screen:get() == true
end

-- The same for the menus' glass (ds/glass `menu`: menus, popovers, tooltips,
-- hover cards, toasts), which stands in popups of its own: solid, too,
-- where a popup can't blur (translucent with nothing blurred, what's behind
-- shows through sharp). Full screen leaves them frosted, as the Mac's own
-- menus stand over a full-screen app: they stand in front of the window,
-- not the desktop.
function M.menus_see_through(): boolean
	return wished() and not (menus_blur ~= nil and menus_blur:get() == false)
end

-- A fill that follows `see_through()`: `tint` frosted, `solid` opaque (`bg =
-- material.pick("$nia.group.tint", "$nia.group.solid")`).
function M.pick(tint: string, solid: string): () -> string
	return function(): string
		return if M.see_through() then tint else solid
	end
end

return M
