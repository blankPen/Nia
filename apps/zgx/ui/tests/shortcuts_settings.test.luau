-- The Shortcuts settings page: the add-a-keybinding row and the "when"
-- choice's menu, as the shipping app draws them.

-- A node's box, from the first line of its tree: `x, y w×h`.
local function bounds(app: any, selector: string): { x: number, y: number, w: number, h: number }?
	for line in app:tree(selector):gmatch("[^\n]+") do
		local x, y, w, h = line:match("(%d+),(%d+) (%d+)x(%d+)")
		if x then
			return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
		end
	end
	return nil
end

local function open(): any
	local app = mount("shell_fixture.luau")
	app:resize(1400, 900)
	app:frames(30)
	app:command("settings_stub.sign_in")
	app:command("shell.settings")
	app:frames(20)
	app:click(`#settings-nav >> role:tab "Shortcuts"`)
	app:frames(30)
	return app
end

test("a shortcut's when menu is a menu's width, not its trigger's", function()
	local app = open()
	app:click(`#settings-page >> role:button "When New chat applies"`)
	app:frames(10)
	-- (The list a `when` offers is long; each option open below the trigger,
	-- at a menu's width, so "Panel open" and its "Not…" are never clipped.)
	local option = bounds(app, `#settings-page >> role:menuitem "Panel open"`)
	expect(option).never.to_be_nil()
	expect(option.w >= 200).to_be(true)
end)

test("the new keybinding row gives its command room", function()
	local app = open()
	app:click(`#settings-page >> role:button "Add keybinding"`)
	app:frames(10)
	-- (The row opens on the first command without keys; the room is for the
	-- names that run long, so the command picked here has one of them.)
	app:click(`#settings-page >> role:button "Command"`)
	app:frames(10)
	app:click(`role:menuitem "Pin or unpin this session"`)
	app:frames(10)
	local command = bounds(app, `#settings-page >> role:button "Command"`)
	expect(command).never.to_be_nil()
	-- (It takes the rest of the controls' room, not a sliver: a command's
	-- name — "Pin or unpin this session" — fits.)
	expect(command.w >= 180).to_be(true)
end)

test("a saved keybinding shows among the list, marked Custom", function()
	local app = open()
	app:click(`#settings-page >> role:button "Add keybinding"`)
	app:frames(10)
	-- (The row opens on the first command without keys: New project's, now
	-- that it is given by whoever wants one.)
	app:click(`#settings-page >> role:button ~"Change New project"`)
	app:frames(10)
	app:key("cmd+shift+k")
	app:frames(10)
	app:click(`#settings-page >> role:button "Save"`)
	app:frames(30)
	-- (The row's gone; the command is now among the shortcuts, its keys and
	-- a Custom mark with it.)
	expect(app:state("settings_shortcuts_adding")).to_be(false)
	expect(app:has(`#settings-page >> "New project"`)).to_be(true)
	expect(app:has(`#settings-page >> "Custom"`)).to_be(true)
	expect(app:has(`#settings-page >> "⇧⌘K"`)).to_be(true)
end)

test("Always on a shortcut with a condition of its own clears it", function()
	local app = open()
	-- (The Find holds only away from a browser; its row says so. It is
	-- searched for, so it is the row under the hand.)
	app:fill(`#settings-page >> role:textbox "Search keybindings"`, "Find")
	app:frames(20)
	expect(app:text(`#settings-page >> role:button "When Find applies"`)).to_be("Not Browser focused")
	app:click(`#settings-page >> role:button "When Find applies"`)
	app:frames(10)
	-- (The menu opens on the choice it holds, far down the list; "Always" is
	-- at its head, so the list is scrolled back to it.)
	app:scroll(`role:menu >> role:scroll`, -300)
	app:frames(10)
	app:click(`#settings-page >> role:menuitem "Always"`)
	app:frames(10)
	-- (Its condition is cleared, and kept as a say of its own: an empty one,
	-- not the rule's.)
	local own = (app:state("nia_keybindings") :: any) or {}
	expect(own["shell.find"].when).to_be("")
	-- (And the row says so.)
	expect(app:text(`#settings-page >> role:button "When Find applies"`)).to_be("Always")
end)