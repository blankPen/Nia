-- The conversation's width picks, at the chat's top right (screens/shell/page,
-- the page's top bar): the setting's own width, a step wider, the whole column;
-- kept across chats and launches (screens/settings/prefs).

-- A node's width, off its line in the tree.
local function width(app: any, target: string): number
	local line = app:tree(target):match("[^\n]+") :: string
	local w = line:match(" [%-%d%.]+,%-?[%d%.]+ ([%d%.]+)x[%d%.]+")
	return tonumber(w) :: number
end

-- The width picks on the top bar, beside the panel's toggle: the setting's
-- own width, a step wider (to the setting's ceiling), the whole column.
test("the width picks widen the conversation, and the pick is kept", function()
	local app = mount("shell_fixture.luau")
	-- (Wide enough that a step wider is not the whole column.)
	app:resize(1600, 900)
	app:frames(30)
	app:command("partner_chats")
	app:frames(10)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:frames(30)
	expect(app:has("#conversation-settings")).to_be(true)
	local narrow = width(app, "#chat-composer")
	expect(narrow).to_be(660)
	-- The chat's own settings, at its top right: a button, and the menu it
	-- opens (where the conversation's width is chosen).
	app:click("#conversation-settings")
	app:frames(20)
	expect(app:has("#conversation-settings-menu")).to_be(true)
	app:click('#conversation-settings-menu >> role:checkbox "Wide"')
	app:frames(120)
	local wide = width(app, "#chat-composer")
	expect(wide > narrow).to_be(true)
	app:click("#conversation-settings")
	app:frames(20)
	app:click('#conversation-settings-menu >> role:checkbox "Full"')
	app:frames(120)
	expect(width(app, "#chat-composer") > wide).to_be(true)
	-- Kept: the same pick shows on coming back to the bar.
	app:click('#shell-sidebar >> role:button "Write the docs"')
	app:frames(60)
	app:click('#shell-sidebar >> role:button "Fix the build"')
	app:frames(120)
	expect(width(app, "#chat-composer") > wide).to_be(true)
	-- And it is the setting under it that the pick rides on: back to default
	-- returns the setting's own width.
	app:click("#conversation-settings")
	app:frames(20)
	app:click('#conversation-settings-menu >> role:checkbox "Default"')
	app:frames(120)
	expect(width(app, "#chat-composer")).to_be(narrow)
end)
