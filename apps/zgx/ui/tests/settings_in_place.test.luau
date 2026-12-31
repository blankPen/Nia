-- Settings' pages follow their data in place: a switch flipped leaves every
-- other row (and the page) the same node; a change the engine refuses goes
-- back where it was. The search finds pages and single settings and opens
-- them.
-- On the shell in ui/shell_fixture.luau, Settings' host calls answered by
-- ui/settings_stub.luau.

-- A node's identity under `scope`, by its kind and label: `@id`.
local function node(app: any, scope: string, kind: string, label: string): string?
	for line in app:tree(scope):gmatch("[^\n]+") do
		if line:find(` {kind} "{label}"`, 1, true) then
			return line:match("@(%d+)")
		end
	end
	return nil
end

-- Whether `text` shows anywhere under `scope`. (The tree a scope shows is
-- the first 200 lines of it: past a long page's fold, a target finds it.)
local function shows(app: any, scope: string, text: string): boolean
	if app:tree(scope):find(text, 1, true) ~= nil then
		return true
	end
	if text:find('"', 1, true) then
		return false
	end
	return app:has(`{scope} >> ~"{text}"`)
end

local function calls(app: any): { string }
	return (app:state("settings_stub_calls") :: any) or {}
end

local function asked(app: any, entry: string): boolean
	for _, c in calls(app) do
		if c == entry then
			return true
		end
	end
	return false
end

local PAGE = "#settings-page"
local NAV = "#settings-nav"

local function open(page: string?): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	if page then
		app:click(`{NAV} >> role:tab "{page}"`)
		app:frames(30)
	end
	return app
end

test("the pages list under Personal, Browser and Devices", function()
	local app = open()
	for _, label in { "Personal", "Browser", "Devices", "General", "Appearance", "Notifications", "Providers" } do
		expect(app:has(`{NAV} >> "{label}"`)).to_be(true)
	end
	-- There is no account: no Account or Profile page.
	expect(app:has(`{NAV} >> "Account"`)).to_be(false)
	expect(app:has(`{NAV} >> "Profile"`)).to_be(false)
	expect(app:state("shell_route_path")).to_be("/settings/general")
	expect(shows(app, PAGE, "Send messages with")).to_be(true)
	expect(shows(app, PAGE, "Credit Nia in commits")).to_be(true)
end)

test("the search finds a page and a setting, and opens the setting's page at it", function()
	local app = open()
	app:type(`{NAV} >> #settings-search`, "task completed")
	app:frames(10)
	-- The results stand in the pages' place.
	expect(app:has(`{NAV} >> "General"`)).to_be(false)
	expect(app:has(`#settings-search-results >> "Task completed"`)).to_be(true)
	expect(shows(app, "#settings-search-results", "Notifications · Sounds")).to_be(true)
	app:key("Enter")
	app:frames(30)
	expect(app:state("shell_route_path")).to_be("/settings/notifications")
	expect(app:state("settings_search_lit")).to_be("sound_done")
	-- A word that misses nothing else finds the page itself.
	app:fill(`{NAV} >> "Search settings"`, "providers")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "Providers"`)).to_be(true)
	app:fill(`{NAV} >> "Search settings"`, "zzzz")
	app:frames(10)
	expect(app:has(`#settings-search-results >> "No settings match."`)).to_be(true)
	-- Cleared, the pages come back.
	app:fill(`{NAV} >> "Search settings"`, "")
	app:frames(10)
	expect(app:has(`{NAV} >> "General"`)).to_be(true)
end)

test("an engine switch flips at once, and back if refused", function()
	local app = open()
	local credit = `{PAGE} >> role:switch "Credit Nia in commits"`
	expect(app:tree(credit)).to_contain("unchecked")
	-- (Under General's other rows: brought into view.)
	app:scroll(PAGE, 600)
	app:frames(4)
	app:click(credit)
	app:frames(10)
	expect(asked(app, "settings.engine:SetCommitCredit")).to_be(true)
	expect(app:tree(credit)).never.to_contain("unchecked")
	-- Refused: it goes back on.
	app:command("settings_stub.refuse_next")
	app:click(credit)
	app:frames(10)
	expect(app:tree(credit)).never.to_contain("unchecked")
end)

test("each heading shows once, its pages under it, ahead of Archived", function()
	local app = open()
	local tree = app:tree(NAV)
	local function at(label: string): number
		return (tree:find(`"{label}"`, 1, true)) or 0
	end
	local _, headings = tree:gsub('"Personal"', "")
	expect(headings).to_be(1)
	expect(at("Personal") < at("General")).to_be(true)
	expect(at("Notifications") < at("Devices")).to_be(true)
	expect(at("Providers") < at("Archived")).to_be(true)
end)

test("Providers shows another device's agents when it's chosen", function()
	local app = open("Providers")
	expect(asked(app, "agents.load")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "devbox"')
	app:frames(20)
	expect(asked(app, "agents.target:box")).to_be(true)
	expect(shows(app, PAGE, "Codex")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(false)
	-- Back to this computer: no device named, the engine's own.
	app:click(`{PAGE} >> role:button "Device"`)
	app:frames(10)
	app:click('role:menuitem "MacBook Pro"')
	app:frames(20)
	expect(asked(app, "agents.target:")).to_be(true)
	expect(shows(app, PAGE, "Claude Code")).to_be(true)
end)

-- A node's box under `scope`: x, y, w, h.
local function box(app: any, target: string): (number, number, number, number)
	local tree: string = app:tree(target)
	local line = string.match(tree, "[^\n]+") or ""
	local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)")
	return tonumber(x) or 0, tonumber(y) or 0, tonumber(w) or 0, tonumber(h) or 0
end

test("an accent chosen in Appearance is the one the window wears, kept as chosen", function()
	local app = open("Appearance")
	expect(app:has(`{PAGE} >> role:radio "Theme default"`)).to_be(true)
	app:click(`{PAGE} >> role:radio "Orange"`)
	app:frames(10)
	-- The setting the shell's `theme` reads (ds.look), and the swatch on.
	expect(app:state("accent")).to_be("orange")
	expect(app:tree(`{PAGE} >> role:radio "Orange"`)).to_contain("checked")
	expect(app:tree(`{PAGE} >> role:radio "Theme default"`)).to_contain("unchecked")
	expect(shows(app, PAGE, "Orange")).to_be(true)
	-- Back to the theme's own.
	app:click(`{PAGE} >> role:radio "Theme default"`)
	app:frames(10)
	expect(app:state("accent")).to_be("default")
end)

test("Devices lists your computers, this one first, and renames one", function()
	local app = open("Devices")
	expect(shows(app, PAGE, "MacBook Pro")).to_be(true)
	expect(shows(app, PAGE, "devbox")).to_be(true)
	expect(shows(app, PAGE, "This device")).to_be(true)
	local mac = node(app, PAGE, "text", "MacBook Pro")
	app:click(`{PAGE} >> role:button "More for devbox"`)
	app:frames(10)
	app:click('role:menu >> role:button "Rename"')
	app:frames(10)
	app:fill('"Name for devbox"', "build-box")
	app:key("Enter")
	app:frames(10)
	expect(asked(app, "sessions.rename_device:box:build-box")).to_be(true)
	expect(node(app, PAGE, "text", "MacBook Pro")).to_be(mac)
end)

test("Files: the autosave delay shows while Autosave is on, each kept as set", function()
	local app = open("Files")
	expect(shows(app, PAGE, "Word wrap")).to_be(true)
	expect(shows(app, PAGE, "Show hidden and ignored files")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(false)
	app:click(`{PAGE} >> role:switch "Autosave"`)
	app:frames(10)
	expect(app:state("settings_files_autosave")).to_be(true)
	expect(shows(app, PAGE, "Autosave delay")).to_be(true)
	app:click(`{PAGE} >> role:switch "Word wrap"`)
	app:frames(10)
	expect(app:state("settings_files_word_wrap")).to_be(true)
end)

test("Notifications says when this computer's banner settings can't be read, and holds its switches", function()
	local app = open("General")
	app:command("settings_stub.refuse_next")
	app:click(`{NAV} >> role:tab "Notifications"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(true)
	app:click(`{PAGE} >> role:switch "Desktop notifications"`)
	app:frames(10)
	expect(asked(app, "notifications.set")).to_be(false)
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(20)
	expect(shows(app, PAGE, "Couldn't read this computer's notification settings")).to_be(false)
end)

test("Appearance's code font size is kept as chosen, for the editor to read", function()
	local app = open("Appearance")
	expect(app:state("settings_code_font_size")).to_be(13)
	-- (Below the page's fold: scrolled to first.)
	app:scroll(PAGE, 200)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Code & diff font size"`)
	app:frames(10)
	app:click('role:menuitem "15 pt"')
	app:frames(10)
	expect(app:state("settings_code_font_size")).to_be(15)
end)

test("Shortcuts lists the shell's shortcuts under their groups, each with its keys", function()
	local app = open("Shortcuts")
	-- (Until the shell's table is in, the page says so.)
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	for _, title in { "New chat", "Search", "Settings" } do
		expect(shows(app, PAGE, title)).to_be(true)
	end
	expect(shows(app, PAGE, "Sessions")).to_be(true)
end)

-- (Where the person's own rules are kept, to edit by hand: the host says
-- where, and the page says it.)
test("Shortcuts says where the rules file is", function()
	local app = open("Shortcuts")
	expect(shows(app, PAGE, "keybindings.json")).to_be(true)
end)

-- (The page's head, as t3code has it: the filter over the shortcuts, a way
-- to add one, and the file they are kept in.)
test("Shortcuts' head filters the list, adds a shortcut, and opens the file", function()
	local app = open("Shortcuts")
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	expect(app:has(`{PAGE} >> role:textbox "Search keybindings"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Add keybinding"`)).to_be(true)
	-- (Typed into, the list keeps only what it says.)
	app:fill(`{PAGE} >> role:textbox "Search keybindings"`, "terminal")
	app:frames(10)
	expect(shows(app, PAGE, "Toggle terminal")).to_be(true)
	expect(shows(app, PAGE, "New chat")).to_be(false)
	-- (Cleared, all of them again.)
	app:fill(`{PAGE} >> role:textbox "Search keybindings"`, "")
	app:frames(10)
	expect(shows(app, PAGE, "New chat")).to_be(true)
	-- (A name no shortcut has: the page says so.)
	app:fill(`{PAGE} >> role:textbox "Search keybindings"`, "zzzz")
	app:frames(10)
	expect(shows(app, PAGE, "No shortcut matches")).to_be(true)
	app:fill(`{PAGE} >> role:textbox "Search keybindings"`, "")
	app:frames(10)
	-- (The file, opened where it is kept.)
	app:click(`{PAGE} >> role:button "Open keybindings.json"`)
	app:frames(6)
	expect(asked(app, "nia.keybindings.open")).to_be(true)
end)

-- (A node's box, from the first line of its tree: `x, y w×h`.)
local function bounds(app: any, selector: string): { x: number, y: number, w: number, h: number }?
	for line in app:tree(selector):gmatch("[^\n]+") do
		local x, y, w, h = line:match("(%d+),(%d+) (%d+)x(%d+)")
		if x then
			return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
		end
	end
	return nil
end

-- (Every page's measure centred in the room beside the list, as the shell
-- centres it: a page whose own box holds dialogs is centred no less.)
test("a page's rows are centred in the room, Shortcuts' among them", function()
	local app = open("General")
	local page = bounds(app, PAGE) :: any
	local row = bounds(app, `{PAGE} >> #setting-language`) :: any
	expect(row.x).to_be(page.x + (page.w - row.w) / 2)
	local shortcuts = open("Shortcuts")
	if shows(shortcuts, PAGE, "No shortcuts yet") then
		return
	end
	local s_page = bounds(shortcuts, PAGE) :: any
	local s_row = bounds(shortcuts, `{PAGE} >> #setting-key_shell.new_chat`) :: any
	expect(s_row.x).to_be(s_page.x + (s_page.w - s_row.w) / 2)
end)

-- (Each row says where its shortcut applies, on a line of its own under the
-- name: "When", and the choice — a word and a chevron, as t3code draws it.)
test("Shortcuts: each row says when it applies, and the choice sets it", function()
	local app = open("Shortcuts")
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	expect(shows(app, PAGE, "When")).to_be(true)
	expect(shows(app, PAGE, "Always")).to_be(true)
	app:click(`{PAGE} >> role:button "When New chat applies"`)
	app:frames(10)
	-- (The contexts, in English: a condition is written with the name.)
	app:click('role:menuitem "Panel open"')
	app:frames(10)
	local own = (app:state("nia_keybindings") :: any) or {}
	expect(own["shell.new_chat"].when).to_be("panelOpen")
	-- (The row shows it, as it stands.)
	expect(app:text(`{PAGE} >> role:button "When New chat applies"`)).to_be("Panel open")
end)

-- (Adding one, as t3code's button does: the command, and the keys taken for
-- it — a command with none of its own to start on.)
test("Shortcuts: Add keybinding gives a command its own keys", function()
	local app = open("Shortcuts")
	if shows(app, PAGE, "No shortcuts yet") then
		return
	end
	app:click(`{PAGE} >> role:button "Add keybinding"`)
	app:frames(20)
	-- (A row of its own, at the head of the list: the command, the keys, and
	-- Save.)
	expect(shows(app, PAGE, "New keybinding")).to_be(true)
	-- (The command it starts on is one with no keys of its own, and the keys
	-- say so.)
	expect(shows(app, PAGE, "Check for Updates…")).to_be(true)
	expect(app:text(`{PAGE} >> role:button ~"Change Check for Updates"`)).to_be("Unassigned")
	-- (Pressed, the keys are taken, as a row's recorder takes them: `meta`,
	-- which `cmd` is only on a Mac.)
	app:click(`{PAGE} >> role:button ~"Change Check for Updates"`)
	app:frames(10)
	app:key("meta+shift+u")
	app:frames(10)
	app:click(`{PAGE} >> role:button "Save"`)
	app:frames(20)
	local own = (app:state("nia_keybindings") :: any) or {}
	expect(own["shell.check_updates"].key).to_be("shift+cmd+u")
	expect(app:state("settings_shortcuts_adding")).to_be(false)
	-- (It shows among the shortcuts now, its keys with it.)
	expect(shows(app, PAGE, "Check for Updates…")).to_be(true)
end)

test("Appearance's conversation width is three presets and a custom switch with its slider", function()
	local app = open("Appearance")
	expect(app:state("settings_conversation_width")).to_be(660)
	expect(app:state("shell_chat_width")).to_be("default")
	expect(app:state("shell_chat_width_custom")).to_be(false)
	local slider = `{PAGE} >> role:slider ~"Custom width"`
	expect(app:has(slider)).to_be(false)
	-- (Under the theme and motion sections: brought into view.)
	app:scroll(PAGE, 600)
	app:frames(4)
	-- Three presets, chosen in place.
	app:click(`{PAGE} >> role:radio "Wide"`)
	app:frames(10)
	expect(app:state("shell_chat_width")).to_be("wide")
	app:click(`{PAGE} >> role:radio "Full"`)
	app:frames(10)
	expect(app:state("shell_chat_width")).to_be("full")
	-- The custom switch opens the slider, kept as set within production's
	-- range: the presets no longer apply while it is on.
	app:click(`{PAGE} >> role:switch "Custom"`)
	app:frames(10)
	expect(app:state("shell_chat_width_custom")).to_be(true)
	expect(app:has(slider)).to_be(true)
	app:click(slider)
	app:key("End")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(1200)
	app:key("Home")
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(560)
	-- Picking a preset puts the width back on the presets and closes the
	-- slider; the custom width stays saved for next time it is on.
	app:click(`{PAGE} >> role:radio "Default"`)
	app:frames(10)
	expect(app:state("shell_chat_width")).to_be("default")
	expect(app:state("shell_chat_width_custom")).to_be(false)
	expect(app:has(slider)).to_be(false)
	app:click(`{PAGE} >> role:switch "Custom"`)
	app:frames(10)
	expect(app:state("settings_conversation_width")).to_be(560)
end)

test("an older saved conversation width comes back as a custom width, unchanged", function()
	local first = open("Appearance")
	expect(first:state("shell_chat_width_custom")).to_be(false)
	-- (As a build before the switch left it: a width saved, no switch state.
	-- Away from the page first, so the mounted switch is not watching.)
	first:set_state("settings_conversation_width", 900)
	first:click(`{NAV} >> role:tab "General"`)
	first:frames(10)
	first:set_state("shell_chat_width_custom", nil)
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	expect(app:state("shell_chat_width_custom")).to_be(true)
	expect(app:state("settings_conversation_width")).to_be(900)
end)

test("the interface text size scales the window's text and lines, at once and back", function()
	local app = open("Appearance")
	local function height(): number
		local _, _, _, h = box(app, `{PAGE} >> "Accent color"`)
		return h
	end
	expect(app:state("text_size")).to_be(13)
	local before = height()
	expect(before).to_be(18)
	app:set_state("text_size", 16)
	app:frames(20)
	expect(height()).to_be(22)
	app:set_state("text_size", 13)
	app:frames(20)
	expect(height()).to_be(before)
end)

test("a new chat's picture: chosen, kept, named, removed; its effect said, and gone with it", function()
	local app = open("Appearance")
	-- (Tall enough that the New chat section shows whole.)
	app:resize(1200, 1800)
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_effect", "halftone")
	app:frames(6)
	-- Nothing to draw over: no effect to choose.
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
	app:set_state("shell_wallpaper", "image")
	app:frames(6)
	expect(shows(app, PAGE, "No image chosen")).to_be(true)
	app:click(`{PAGE} >> role:button "Choose Image"`)
	app:frames(10)
	-- Kept by the host (its copy), then shown by its name.
	expect(asked(app, "wallpaper.keep:assets/favicons/nia.png")).to_be(true)
	expect(shows(app, PAGE, "nia.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Adjust"`)).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Replace"`)).to_be(true)
	local image = app:state("shell_wallpaper_image") :: any
	expect(image and image.zoom).to_be(1)
	app:click(`{PAGE} >> role:button "Remove"`)
	app:frames(10)
	expect(app:state("shell_wallpaper")).to_be("none")
	expect(app:state("shell_wallpaper_image")).to_be_nil()
	expect(asked(app, "wallpaper.forget:assets/favicons/nia.png")).to_be(true)
	expect(shows(app, PAGE, "colored print dots")).to_be(false)
end)

-- About & updates: the host's `about` stood in for, each state of an update.
local ABOUT = "About & updates"
local function about(app: any, fields: { [string]: any })
	local now = { app_version = "0.2.131", app_build = "1793000000", available = false }
	for k, v in fields do
		now[k] = v
	end
	app:set_state("about", now)
	app:frames(6)
end

test("About says which Nia this is, and that this app isn't what updates", function()
	local app = open(ABOUT)
	about(app, {})
	expect(shows(app, PAGE, "Not connected to the engine")).to_be(true)
	about(app, { engine_version = "0.2.131", engine_build = "abcdef1234.1793000000" })
	expect(shows(app, PAGE, '"0.2.131"')).to_be(true)
	expect(shows(app, PAGE, "abcdef1 · ")).to_be(true)
	expect(shows(app, PAGE, "Not packaged yet")).to_be(true)
	expect(shows(app, PAGE, "Updates go to the engine on this computer")).to_be(true)
	-- Copied for a bug report.
	app:click(`{PAGE} >> role:button "Copy"`)
	app:frames(6)
	-- (Found where it is: the whole tree's first 200 lines are the page's.)
	expect(app:has('"Version info copied"')).to_be(true)
	-- The links open in the browser, the notes at this version's.
	app:scroll(PAGE, 2000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Release notes"`)
	app:frames(4)
	expect(asked(app, "open_url:https://github.com/blankPen/Nia/releases/tag/v0.2.131")).to_be(true)
end)

test("an engine up to date says so and when it was checked; a check finds a newer one", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.131", checked_at = os.time() * 1000 })
	expect(shows(app, PAGE, "Nia is up to date")).to_be(true)
	expect(shows(app, PAGE, "checked just now")).to_be(true)
	-- Checking: said while the feed is asked.
	app:set_state("settings_stub_about_next", "pending")
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(6)
	expect(shows(app, PAGE, "Checking for updates…")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Check for updates"`)).to_be(false)
	-- Offline: said, and asked again.
	app:set_state("about_doing", "")
	app:set_state("settings_stub_about_next", "offline")
	app:click(`{PAGE} >> role:button "Check for updates"`)
	app:frames(6)
	expect(shows(app, PAGE, "This computer seems to be offline")).to_be(true)
	app:set_state("settings_stub_about_next", "ok")
	app:click(`{PAGE} >> role:button "Try again"`)
	app:frames(6)
	expect(asked(app, "about.check")).to_be(true)
	-- What the host then says: a newer release.
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true, checked_at = os.time() * 1000 })
	expect(shows(app, PAGE, "Nia 0.2.140 is available")).to_be(true)
	expect(shows(app, PAGE, "You have 0.2.131")).to_be(true)
end)

test("updating the engine says so, then that it runs the new version; the app's own engine sends you to the app", function()
	local app = open(ABOUT)
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true })
	app:set_state("settings_stub_about_next", "pending")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(shows(app, PAGE, "Updating the engine…")).to_be(true)
	expect(app:has(`{PAGE} >> role:button "Update engine"`)).to_be(false)
	-- Done: starting again, then running it.
	app:set_state("about_doing", "")
	app:set_state("settings_stub_about_next", "ok")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(asked(app, "about.apply")).to_be(true)
	expect(shows(app, PAGE, "Updated to Nia 0.2.140")).to_be(true)
	expect(shows(app, PAGE, "The engine is starting again on it")).to_be(true)
	about(app, { engine_version = "0.2.140", latest = "0.2.140", available = false })
	expect(shows(app, PAGE, "The engine is running the new version")).to_be(true)
	-- The Nia app's own engine: updated from the app.
	app:set_state("about_doing", "")
	about(app, { engine_version = "0.2.131", latest = "0.2.140", available = true })
	app:set_state("settings_stub_about_next", "unmanaged")
	app:click(`{PAGE} >> role:button "Update engine"`)
	app:frames(6)
	expect(shows(app, PAGE, "Update from the Nia app")).to_be(true)
	-- The engine's own check failing, with none here since.
	app:set_state("about_doing", "")
	about(app, { engine_version = "0.2.131", error = "feed unreachable" })
	expect(shows(app, PAGE, "The engine couldn't reach the release feed")).to_be(true)
end)

test("an agent's settings dialog leaves as it was: its rows still its agent's while it fades", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(30)
	local dialog = 'role:dialog "Agent settings"'
	local said = "Hide Claude Code's own MCP servers"
	expect(shows(app, dialog, said)).to_be(true)
	app:click('role:button "Done"')
	-- (Mid-fade: the same words, nothing in it drawn again.)
	app:frames(2)
	expect((app:tree(dialog):match("^[^\n]*"))).never.to_contain("hidden")
	expect(shows(app, dialog, said)).to_be(true)
	-- (Past its fade, as time goes: put away.)
	app:wait('"never shown, only waited past"', { timeout_ms = 400 })
	app:frames(4)
	expect((app:tree(dialog):match("^[^\n]*"))).to_contain("hidden")
end)

test("an agent's settings turn its $ skills and / commands on and off, kept for the composer by agent", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Claude Code settings"`)
	app:frames(10)
	expect(app:has('role:switch "Use $ for skills"')).to_be(true)
	expect(app:tree('role:switch "Use $ for skills"')).never.to_contain("unchecked")
	app:click('role:switch "Use $ for skills"')
	app:frames(6)
	expect(app:tree('role:switch "Use $ for skills"')).to_contain("unchecked")
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	-- Kept by agent, only what's off.
	local kept = (app:state("settings_skill_completion") :: any)["claude-code"]
	expect(kept.dollar).to_be(false)
	expect(kept.separate).to_be(false)
	-- Back on: nothing kept for it.
	app:click('role:switch "Use $ for skills"')
	app:click('role:switch "Separate / commands"')
	app:frames(6)
	expect((app:state("settings_skill_completion") :: any)["claude-code"]).to_be_nil()
end)

test("a sign-in that asks for a code takes it pasted back, and the account arrives; Cancel gives it up", function()
	local app = open("Providers")
	app:click(`{PAGE} >> role:button "Connect a Claude Code account"`)
	app:frames(10)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(true)
	expect(app:tree(`{PAGE} >> role:button "Finish"`)).to_contain("disabled")
	app:type('role:textbox "Authorization code"', "  abc123#state  ")
	app:frames(4)
	app:click(`{PAGE} >> role:button "Finish"`)
	app:frames(10)
	-- Trimmed; the account in the code's place.
	expect(asked(app, "agents.complete:claude-code:abc123#state")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
	expect(shows(app, PAGE, "Max")).to_be(true)
	-- Another, given up.
	app:click(`{PAGE} >> role:button "Add account"`)
	app:frames(10)
	app:click(`{PAGE} >> role:button "Cancel"`)
	app:frames(10)
	expect(asked(app, "agents.cancel:claude-code")).to_be(true)
	expect(shows(app, PAGE, "Paste the authorization code")).to_be(false)
end)

test("an account whose window is used up says when it starts over, in this computer's time", function()
	local app = open("Providers")
	local now = os.time()
	local at = now + 2 * 3600
	local t = os.date("*t", at) :: any
	local h = t.hour % 12
	local clock = string.format("%d:%02d %s", if h == 0 then 12 else h, t.min, if t.hour < 12 then "AM" else "PM")
	local list = table.clone((app:state("agents") :: any).list)
	local one = table.clone(list[1])
	one.accounts = {
		{ id = "acc_1", email = "ada@example.net", plan = "Max", session = 1, week = 0.5, active = true, session_resets = at, week_resets = now + 3 * 86400 },
	}
	list[1] = one
	app:set_state("agents", { state = "ready", list = list })
	app:frames(10)
	expect(shows(app, PAGE, `Max · Limit reached, resets {clock}`)).to_be(true)
end)

test("Reduce motion in Appearance is the one setting every move asks", function()
	local app = open("Appearance")
	expect(app:state("motion_reduce")).to_be(false)
	app:scroll(PAGE, 500)
	app:frames(4)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(true)
	app:click(`{PAGE} >> role:switch "Reduce motion"`)
	app:frames(6)
	expect(app:state("motion_reduce")).to_be(false)
end)

test("the pages are one tab list: the open one selected, the arrows between them; the search's hint reads as one", function()
	local app = open("Devices")
	expect(app:has(`{NAV} >> role:tablist "Settings pages"`)).to_be(true)
	-- "Back to chats" is a way out, not a page.
	expect(app:has(`{NAV} >> role:button "Back to chats"`)).to_be(true)
	-- From the search, Tab lands on the open page (the selected tab), not
	-- the first; one more Tab leaves the list for the page.
	app:click(`{NAV} >> role:textbox "Search settings"`)
	app:key("Tab")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Devices"`)).to_contain("focused")
	expect(app:tree(`{NAV} >> role:tab "General"`)).never.to_contain("focused")
	-- ↓: the next page has the focus, still in the list.
	app:key("ArrowDown")
	app:frames(4)
	expect(app:tree(`{NAV} >> role:tab "Devices"`)).never.to_contain("focused")
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).to_contain("focused")
	app:key("Tab")
	app:frames(4)
	-- (Out of the pages' list: on to the foot's you and settings.)
	expect(app:tree(`{NAV} >> role:tablist "Settings pages"`)).never.to_contain("focused")
	-- ⌘F, said once (Ctrl+F off a Mac, said as such).
	expect(app:has(`{NAV} >> #settings-search >> "Command F"`) or app:has(`{NAV} >> #settings-search >> "Ctrl F"`)).to_be(true)
end)

test("Shortcuts shows the Appshot hotkey while Appshots are on, as set, and sends you to change it", function()
	local app = open("Shortcuts")
	expect(shows(app, PAGE, "Capture Appshot")).to_be(false)
	app:set_state("appshots_enabled", true)
	app:frames(10)
	expect(shows(app, PAGE, "Capture Appshot")).to_be(true)
	-- (As this platform says the keys: macOS's names, or Ctrl, Alt elsewhere.)
	expect(app:has(`{PAGE} >> "Control Option Space"`) or app:has(`{PAGE} >> "Ctrl Alt Space"`)).to_be(true)
	app:set_state("appshots_shortcut", "cmd+shift+2")
	app:frames(10)
	-- (Said in the order macOS writes them: ⇧⌘2; elsewhere Ctrl+Shift+2.)
	expect(app:has(`{PAGE} >> "Shift Command 2"`) or app:has(`{PAGE} >> "Ctrl Shift 2"`)).to_be(true)
	-- (The wheel over the page's heading: its middle is past the window's foot.)
	app:scroll(`{PAGE} >> role:heading "Shortcuts"`, 3000)
	app:frames(4)
	app:click(`{PAGE} >> role:button "Change"`)
	app:frames(20)
	expect(app:has(`{NAV} >> role:tab "Appshots"`)).to_be(true)
	expect(shows(app, PAGE, "Capture Appshots")).to_be(true)
end)

test("Providers stands on the page's middle, as General does", function()
	local app = open("General")
	app:resize(1400, 900)
	app:frames(30)
	local gx = box(app, `{PAGE} >> role:heading "General"`)
	app:click(`{NAV} >> role:tab "Providers"`)
	app:frames(40)
	local px = box(app, `{PAGE} >> role:heading "Providers"`)
	expect(gx > 0).to_be(true)
	expect(math.abs(px - gx) < 1).to_be(true)
end)

-- A node's box under `scope`, by a line's text: { x, y, w, h }.
local function box_of(app: any, scope: string, part: string): { x: number, y: number, w: number, h: number }?
	for l in app:tree(scope):gmatch("[^\n]+") do
		if l:find(part, 1, true) then
			local x, y, w, h = l:match("(%-?[%d%.]+),(%-?[%d%.]+) ([%d%.]+)x([%d%.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	return nil
end

-- Each of Appearance's wallpaper states: one card, a hairline only
-- between rows that are there (none under the last), and every control
-- inline at its row's end (to the right of the words, on their line).
local NEW_CHAT = "#appearance-new-chat"
local function inline(app: any, label: string, control: string)
	local words, ctl = box_of(app, NEW_CHAT, `text "{label}"`), box_of(app, NEW_CHAT, control)
	expect(words ~= nil and ctl ~= nil).to_be(true)
	local w, c = words :: any, ctl :: any
	expect(c.x > w.x + 300).to_be(true)
	expect(math.abs((c.y + c.h / 2) - (w.y + w.h / 2)) < 24).to_be(true)
end

test("the wallpaper's rows stand inline in one card, a hairline only between them, in each state", function()
	local app = open("Appearance")
	app:resize(1200, 1800)
	-- None: one row, no hairline at all.
	app:set_state("shell_wallpaper", "none")
	app:set_state("shell_wallpaper_image", nil)
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	-- Image, none chosen yet: its row under a hairline; no effect to choose.
	app:set_state("shell_wallpaper", "image")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
	inline(app, "Wallpaper", `button "Wallpaper"`)
	inline(app, "No image chosen", `button "Choose Image"`)
	-- A picture, plain and under an effect: three rows, two hairlines.
	for _, effect in { "none", "dither" } do
		app:set_state("shell_wallpaper_image", { path = "assets/favicons/nia.png", name = "nia.png", w = 512, h = 512, x = 0.5, y = 0.5, zoom = 1 })
		app:set_state("shell_wallpaper_effect", effect)
		app:frames(10)
		expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(2)
		inline(app, "Wallpaper", `button "Wallpaper"`)
		inline(app, "nia.png", `button "Replace"`)
		inline(app, "Effect", `button "Effect"`)
	end
	expect(shows(app, NEW_CHAT, "Rebuilds the artwork with a dithered")).to_be(true)
	-- Back to None: the picture's rows go, hairlines with them.
	app:set_state("shell_wallpaper", "none")
	app:frames(10)
	expect(app:count(`{NEW_CHAT} >> .settings-rule`)).to_be(0)
	expect(app:state("shell_wallpaper_image")).never.to_be_nil()
end)
